//! Advisors: the database linter, like Supabase's, at `/platform/v1/advisors?type=security|performance` (also
//! `/platform/v1/advisors/security` and `/platform/v1/advisors/performance`; no type gives both).
//!
//! Each lint is `{name, title, level, facing, categories, description, detail, remediation, remediation_sql,
//! metadata: {schema, name, type}, cache_key}`, levels `ERROR`, `WARN`, `INFO`, as Supabase's management API answers
//! (`remediation_sql` is ours: SQL that fixes it, or a starting point). They are read from the catalog in one pass
//! (`Snapshot::load`), then judged in Rust, so the same rules run on Postgres 16 and on the Chronos engine. A
//! catalog the database lacks makes the lints that need it `skipped`, each with the reason, rather than a failure.
//!
//! Security: Forkbase's own schemas served by the API, tables open to `anon`/`authenticated` without row-level
//! security, policies on tables without it, row-level security with no policy, writes allowed by `true` for `anon`,
//! views that run as their owner, materialized views served, security definer functions callable by the API's roles,
//! functions with a mutable search_path, write grants to `anon`, keys written into function bodies.
//!
//! Performance: foreign keys without a covering index, indexes never used, duplicate indexes, tables without a
//! primary key, policies calling `auth.uid()` once per row, several permissive policies for one role and action.

use crate::App;
use crate::studio::service;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Json;
use axum::routing::get;
use fb_auth::{Fail, Res};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const PREFIX: &str = crate::studio::PREFIX;

/// Forkbase's own schemas: never to be served, and not the app's to tune.
pub const INTERNAL: &[&str] =
    &["auth", "storage", "forkbase", "agents", "jobs", "mcp", "observe", "chat", "evals", "vectors", "vault", "realtime"];

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/advisors"), get(advisors))
        .route(&format!("{PREFIX}/advisors/security"), get(|s: State<App>, h: HeaderMap| by_kind(s, h, Kind::Security)))
        .route(&format!("{PREFIX}/advisors/performance"), get(|s: State<App>, h: HeaderMap| by_kind(s, h, Kind::Performance)))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Security,
    Performance,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Security => "security",
            Kind::Performance => "performance",
        }
    }
    fn category(self) -> &'static str {
        match self {
            Kind::Security => "SECURITY",
            Kind::Performance => "PERFORMANCE",
        }
    }
}

async fn advisors(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    let kinds = match q.get("type").map(String::as_str) {
        Some("security") => vec![Kind::Security],
        Some("performance") => vec![Kind::Performance],
        None | Some("") | Some("all") => vec![Kind::Security, Kind::Performance],
        Some(t) => return Err(Fail::bad(format!("type: security or performance, not {t}"))),
    };
    run(&app, &h, &kinds).await
}

async fn by_kind(State(app): State<App>, h: HeaderMap, kind: Kind) -> Res<Json<Value>> {
    run(&app, &h, &[kind]).await
}

async fn run(app: &App, h: &HeaderMap, kinds: &[Kind]) -> Res<Json<Value>> {
    service(app, h).await?;
    let snap = Snapshot::load(app).await?;
    let served: Vec<String> = app.rest.schemas().to_vec();
    let (mut lints, mut skipped) = (vec![], vec![]);
    for k in kinds {
        let (l, s) = match k {
            Kind::Security => security(&snap, &served),
            Kind::Performance => performance(&snap),
        };
        lints.extend(l);
        skipped.extend(s);
    }
    lints.sort_by(|a, b| {
        a.level.rank().cmp(&b.level.rank()).then_with(|| a.name.cmp(&b.name)).then_with(|| a.cache_key.cmp(&b.cache_key))
    });
    // a catalog missing for two kinds names its lints once
    let mut seen = BTreeSet::new();
    skipped.retain(|s: &Skip| seen.insert(s.name));
    let errors = lints.iter().filter(|l| l.level == Level::Error).count();
    let warnings = lints.iter().filter(|l| l.level == Level::Warn).count();
    Ok(Json(json!({
        "type": if kinds.len() == 1 { kinds[0].as_str() } else { "all" },
        "mode": app.mode.as_str(),
        "counts": { "error": errors, "warn": warnings, "info": lints.len() - errors - warnings },
        "lints": lints.iter().map(Lint::json).collect::<Vec<_>>(),
        "skipped": skipped.iter().map(|s: &Skip| json!({ "name": s.name, "title": s.title, "reason": s.reason })).collect::<Vec<_>>(),
    })))
}

// ---- what a lint is -----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Error,
    Warn,
    Info,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
        }
    }
    fn rank(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone)]
pub struct Lint {
    pub name: &'static str,
    pub title: &'static str,
    pub level: Level,
    pub kind: Kind,
    pub description: &'static str,
    pub detail: String,
    pub remediation: &'static str,
    pub remediation_sql: Option<String>,
    pub schema: String,
    pub object: String,
    pub object_type: &'static str,
    pub cache_key: String,
}

impl Lint {
    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "level": self.level.as_str(),
            "facing": "EXTERNAL",
            "categories": [self.kind.category()],
            "description": self.description,
            "detail": self.detail,
            "remediation": self.remediation,
            "remediation_sql": self.remediation_sql,
            "metadata": { "schema": self.schema, "name": self.object, "type": self.object_type },
            "cache_key": self.cache_key,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Skip {
    pub name: &'static str,
    pub title: &'static str,
    pub reason: String,
}

/// A lint's fixed words.
struct Rule {
    name: &'static str,
    title: &'static str,
    level: Level,
    kind: Kind,
    description: &'static str,
    remediation: &'static str,
}

impl Rule {
    fn lint(&self, schema: &str, object: &str, object_type: &'static str, detail: String, sql: Option<String>) -> Lint {
        self.lint_at(self.level, schema, object, object_type, detail, sql)
    }
    fn lint_at(&self, level: Level, schema: &str, object: &str, object_type: &'static str, detail: String, sql: Option<String>) -> Lint {
        Lint {
            name: self.name,
            title: self.title,
            level,
            kind: self.kind,
            description: self.description,
            detail,
            remediation: self.remediation,
            remediation_sql: sql,
            schema: schema.to_string(),
            object: object.to_string(),
            object_type,
            cache_key: format!("{}_{}_{}", self.name, schema, object),
        }
    }
    fn skip(&self, what: &str, why: &str) -> Skip {
        Skip { name: self.name, title: self.title, reason: format!("this database has no {what} ({why})") }
    }
}

const SCHEMA_EXPOSED: Rule = Rule {
    name: "forkbase_schema_exposed",
    title: "Forkbase schema served by the API",
    level: Level::Error,
    kind: Kind::Security,
    description: "One of Forkbase's own schemas is in rest.schemas, so its tables are reachable over /rest/v1.",
    remediation: "Take the schema out of rest.schemas (forkbase.toml or FORKBASE_REST_SCHEMAS) and restart.",
};
const RLS_DISABLED: Rule = Rule {
    name: "rls_disabled_in_public",
    title: "RLS disabled in a served schema",
    level: Level::Error,
    kind: Kind::Security,
    description: "A table the API serves is open to anon or authenticated, and row-level security is off, so every row is.",
    remediation: "Enable row-level security on the table, then add a policy for each role and action.",
};
const POLICY_RLS_OFF: Rule = Rule {
    name: "policy_exists_rls_disabled",
    title: "Policies exist but RLS is disabled",
    level: Level::Error,
    kind: Kind::Security,
    description: "The table has row-level security policies, but row-level security is off, so they do nothing.",
    remediation: "Enable row-level security on the table.",
};
const RLS_NO_POLICY: Rule = Rule {
    name: "rls_enabled_no_policy",
    title: "RLS enabled, no policy",
    level: Level::Info,
    kind: Kind::Security,
    description: "Row-level security is on but no policy is defined, so no row is visible to the API's roles.",
    remediation: "Add a policy for each role and action that should see rows, or leave it if the table is for the service key only.",
};
const ALWAYS_TRUE: Rule = Rule {
    name: "rls_policy_always_true",
    title: "Policy lets anon write any row",
    level: Level::Warn,
    kind: Kind::Security,
    description: "A policy for anon (or public) allows inserts, updates or deletes with a condition of true.",
    remediation: "Give the policy a real condition, or drop it and let only signed-in users write.",
};
const ANON_WRITES: Rule = Rule {
    name: "anon_write_grants",
    title: "anon can write",
    level: Level::Warn,
    kind: Kind::Security,
    description: "The anon role (anyone with the anon key) has insert, update or delete on a served table or view.",
    remediation: "Revoke the writes from anon unless the public must write here, and keep row-level security on.",
};
const DEFINER_VIEW: Rule = Rule {
    name: "security_definer_view",
    title: "Security definer view",
    level: Level::Error,
    kind: Kind::Security,
    description: "A served view runs with its owner's rights, so it skips the row-level security of the tables it reads.",
    remediation: "Make the view run as the caller (security_invoker = true), or revoke it from anon and authenticated.",
};
const MATVIEW: Rule = Rule {
    name: "materialized_view_in_api",
    title: "Materialized view in the API",
    level: Level::Warn,
    kind: Kind::Security,
    description: "A materialized view the API serves has no row-level security: anon or authenticated read every row.",
    remediation: "Revoke select from anon and authenticated, or move the view out of the served schemas.",
};
const DEFINER_FN: Rule = Rule {
    name: "security_definer_function",
    title: "Security definer function callable by the API",
    level: Level::Warn,
    kind: Kind::Security,
    description: "A function that runs with its owner's rights can be called by anon or authenticated over /rest/v1/rpc.",
    remediation: "Make it security invoker, or revoke execute from public, anon and authenticated.",
};
const SEARCH_PATH: Rule = Rule {
    name: "function_search_path_mutable",
    title: "Function search_path mutable",
    level: Level::Warn,
    kind: Kind::Security,
    description: "The function doesn't set search_path, so a caller's search_path decides which tables and functions its names mean.",
    remediation: "Set an empty search_path on the function and qualify the names it uses with their schema.",
};
const LEAKED_KEY: Rule = Rule {
    name: "secret_in_function_body",
    title: "Key in a function body",
    level: Level::Error,
    kind: Kind::Security,
    description: "A function's source holds what looks like an API key or private key; any role can read function sources.",
    remediation: "Rotate the key, keep it in the vault, and read it in the function from vault.decrypted_secrets.",
};
const FK_INDEX: Rule = Rule {
    name: "unindexed_foreign_keys",
    title: "Unindexed foreign key",
    level: Level::Info,
    kind: Kind::Performance,
    description: "No index starts with the foreign key's columns, so joins on it and deletes of the rows it points at scan the table.",
    remediation: "Create an index on the foreign key's columns.",
};
const UNUSED_INDEX: Rule = Rule {
    name: "unused_index",
    title: "Unused index",
    level: Level::Info,
    kind: Kind::Performance,
    description: "The index has not been used since the statistics started; it still slows every write and takes space.",
    remediation: "Drop it if no query needs it (check after the app has run its usual load).",
};
const DUP_INDEX: Rule = Rule {
    name: "duplicate_index",
    title: "Duplicate index",
    level: Level::Warn,
    kind: Kind::Performance,
    description: "Two or more indexes on the table are the same; every write keeps all of them.",
    remediation: "Drop all but one.",
};
const NO_PK: Rule = Rule {
    name: "no_primary_key",
    title: "No primary key",
    level: Level::Info,
    kind: Kind::Performance,
    description: "The table has no primary key: rows can't be addressed one at a time, and the table editor can't change them.",
    remediation: "Add a primary key.",
};
const INITPLAN: Rule = Rule {
    name: "auth_rls_initplan",
    title: "Auth function called per row",
    level: Level::Warn,
    kind: Kind::Performance,
    description: "The policy calls auth.uid(), auth.jwt(), auth.role() or current_setting() directly, so it runs once per row instead of once per query.",
    remediation: "Wrap the call in a select: (select auth.uid()).",
};
const MULTI_PERMISSIVE: Rule = Rule {
    name: "multiple_permissive_policies",
    title: "Multiple permissive policies",
    level: Level::Warn,
    kind: Kind::Performance,
    description: "Several permissive policies apply to one role and action on a table; each is checked for every row.",
    remediation: "Combine them into one policy whose condition joins theirs with or.",
};

// ---- the catalog --------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Privs {
    pub select: bool,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

impl Privs {
    fn any(&self) -> bool {
        self.select || self.insert || self.update || self.delete
    }
    fn writes(&self) -> Vec<&'static str> {
        [("insert", self.insert), ("update", self.update), ("delete", self.delete)].into_iter().filter(|p| p.1).map(|p| p.0).collect()
    }
    fn words(&self) -> String {
        let mut w = vec![];
        if self.select {
            w.push("select");
        }
        w.extend(self.writes());
        w.join(", ")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Rel {
    pub schema: String,
    pub name: String,
    /// r table, p partitioned table, v view, m materialized view
    pub kind: char,
    pub rls: bool,
    pub options: String,
    pub anon: Privs,
    pub authed: Privs,
    pub has_pk: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub permissive: bool,
    pub roles: Vec<String>,
    /// ALL, SELECT, INSERT, UPDATE, DELETE
    pub cmd: String,
    pub qual: Option<String>,
    pub check: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Func {
    pub schema: String,
    pub name: String,
    pub args: String,
    pub definer: bool,
    pub config: String,
    pub src: String,
    pub anon: bool,
    pub authed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Fk {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub cols: Vec<i32>,
}

#[derive(Debug, Clone, Default)]
pub struct Idx {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub cols: Vec<i32>,
    pub primary: bool,
    pub unique: bool,
    pub def: String,
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub schema: String,
    pub table: String,
    pub index: String,
    pub scans: i64,
}

/// What the lints read; each part is the rows, or why the database couldn't give them.
#[derive(Debug)]
pub struct Snapshot {
    pub rels: Result<Vec<Rel>, String>,
    pub policies: Result<Vec<Policy>, String>,
    pub funcs: Result<Vec<Func>, String>,
    pub fks: Result<Vec<Fk>, String>,
    pub idxs: Result<Vec<Idx>, String>,
    pub usage: Result<Vec<Usage>, String>,
    /// (schema, table, attnum) -> column name
    pub cols: Result<HashMap<(String, String, i32), String>, String>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            rels: Ok(vec![]),
            policies: Ok(vec![]),
            funcs: Ok(vec![]),
            fks: Ok(vec![]),
            idxs: Ok(vec![]),
            usage: Ok(vec![]),
            cols: Ok(HashMap::new()),
        }
    }
}

const NOT_SYSTEM: &str = "n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\\_toast%' and n.nspname not like 'pg\\_temp%'";

fn q_rels() -> String {
    let p = |role: &str, what: &str| format!("has_table_privilege('{role}', c.oid, '{what}')");
    format!(
        "select n.nspname::text, c.relname::text, c.relkind::text, c.relrowsecurity, coalesce(array_to_string(c.reloptions, ','), ''), \
         {}, {}, {}, {}, {}, {}, {}, {}, \
         exists (select 1 from pg_constraint k where k.conrelid = c.oid and k.contype = 'p') \
         from pg_class c join pg_namespace n on n.oid = c.relnamespace \
         where c.relkind in ('r', 'p', 'v', 'm') and {NOT_SYSTEM}",
        p("anon", "select"), p("anon", "insert"), p("anon", "update"), p("anon", "delete"),
        p("authenticated", "select"), p("authenticated", "insert"), p("authenticated", "update"), p("authenticated", "delete"),
    )
}

const Q_POLICIES: &str = "select schemaname::text, tablename::text, policyname::text, permissive::text, \
     coalesce(array_to_string(roles, ','), ''), cmd::text, qual::text, with_check::text from pg_policies";

fn q_funcs() -> String {
    format!(
        "select n.nspname::text, p.proname::text, pg_get_function_identity_arguments(p.oid)::text, p.prosecdef, \
         coalesce(array_to_string(p.proconfig, ','), ''), coalesce(p.prosrc, ''), \
         has_function_privilege('anon', p.oid, 'execute'), has_function_privilege('authenticated', p.oid, 'execute') \
         from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
         where p.prokind in ('f', 'p') and {NOT_SYSTEM} \
         and not exists (select 1 from pg_depend d where d.classid = 'pg_proc'::regclass and d.objid = p.oid and d.deptype = 'e')"
    )
}

fn q_fks() -> String {
    format!(
        "select n.nspname::text, c.relname::text, k.conname::text, coalesce(array_to_string(k.conkey, ' '), '') \
         from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace \
         where k.contype = 'f' and {NOT_SYSTEM}"
    )
}

fn q_idxs() -> String {
    format!(
        "select n.nspname::text, c.relname::text, ic.relname::text, i.indkey::text, i.indisprimary, i.indisunique, \
         pg_get_indexdef(i.indexrelid)::text \
         from pg_index i join pg_class c on c.oid = i.indrelid join pg_class ic on ic.oid = i.indexrelid \
         join pg_namespace n on n.oid = c.relnamespace where {NOT_SYSTEM}"
    )
}

const Q_USAGE: &str =
    "select schemaname::text, relname::text, indexrelname::text, coalesce(idx_scan, 0)::bigint from pg_stat_user_indexes";

fn q_cols() -> String {
    format!(
        "select n.nspname::text, c.relname::text, a.attnum::integer, a.attname::text \
         from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace \
         where a.attnum > 0 and not a.attisdropped and c.relkind in ('r', 'p') and {NOT_SYSTEM}"
    )
}

fn nums(s: &str) -> Vec<i32> {
    s.split(|c: char| c == ' ' || c == ',').filter_map(|x| x.trim().parse().ok()).collect()
}

impl Snapshot {
    pub async fn load(app: &App) -> Res<Snapshot> {
        let c = app.db.conn().await?;
        let read = |e: fb_db::tokio_postgres::Error| fb_db::sql_words(&e);
        let rels = c.query(&q_rels(), &[]).await.map_err(read).map(|rows| {
            rows.iter()
                .map(|r| Rel {
                    schema: r.get(0),
                    name: r.get(1),
                    kind: r.get::<_, String>(2).chars().next().unwrap_or('r'),
                    rls: r.get(3),
                    options: r.get(4),
                    anon: Privs { select: r.get(5), insert: r.get(6), update: r.get(7), delete: r.get(8) },
                    authed: Privs { select: r.get(9), insert: r.get(10), update: r.get(11), delete: r.get(12) },
                    has_pk: r.get(13),
                })
                .collect()
        });
        let policies = c.query(Q_POLICIES, &[]).await.map_err(read).map(|rows| {
            rows.iter()
                .map(|r| Policy {
                    schema: r.get(0),
                    table: r.get(1),
                    name: r.get(2),
                    permissive: r.get::<_, String>(3).eq_ignore_ascii_case("permissive"),
                    roles: r.get::<_, String>(4).split(',').map(|x| x.trim().trim_matches('"').to_string()).filter(|x| !x.is_empty()).collect(),
                    cmd: r.get::<_, String>(5).to_ascii_uppercase(),
                    qual: r.get(6),
                    check: r.get(7),
                })
                .collect()
        });
        let funcs = c.query(&q_funcs(), &[]).await.map_err(read).map(|rows| {
            rows.iter()
                .map(|r| Func {
                    schema: r.get(0),
                    name: r.get(1),
                    args: r.get(2),
                    definer: r.get(3),
                    config: r.get(4),
                    src: r.get(5),
                    anon: r.get(6),
                    authed: r.get(7),
                })
                .collect()
        });
        let fks = c.query(&q_fks(), &[]).await.map_err(read).map(|rows| {
            rows.iter().map(|r| Fk { schema: r.get(0), table: r.get(1), name: r.get(2), cols: nums(r.get(3)) }).collect()
        });
        let idxs = c.query(&q_idxs(), &[]).await.map_err(read).map(|rows| {
            rows.iter()
                .map(|r| Idx {
                    schema: r.get(0),
                    table: r.get(1),
                    name: r.get(2),
                    cols: nums(r.get(3)),
                    primary: r.get(4),
                    unique: r.get(5),
                    def: r.get(6),
                })
                .collect()
        });
        let usage = c.query(Q_USAGE, &[]).await.map_err(read).map(|rows| {
            rows.iter().map(|r| Usage { schema: r.get(0), table: r.get(1), index: r.get(2), scans: r.get(3) }).collect()
        });
        let cols = c.query(&q_cols(), &[]).await.map_err(read).map(|rows| {
            rows.iter().map(|r| ((r.get::<_, String>(0), r.get::<_, String>(1), r.get::<_, i32>(2)), r.get::<_, String>(3))).collect()
        });
        Ok(Snapshot { rels, policies, funcs, fks, idxs, usage, cols })
    }
}

// ---- judging ------------------------------------------------------------------------------------------------------

fn is_system(s: &str) -> bool {
    matches!(s, "pg_catalog" | "information_schema") || s.starts_with("pg_toast") || s.starts_with("pg_temp")
}

fn is_internal(s: &str) -> bool {
    INTERNAL.contains(&s)
}

/// The app's own schemas: not the system's, not Forkbase's.
fn is_user(s: &str) -> bool {
    !is_system(s) && !is_internal(s)
}

/// A name quoted for SQL.
fn id(s: &str) -> String {
    let plain = s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain { s.to_string() } else { format!("\"{}\"", s.replace('"', "\"\"")) }
}

fn qn(schema: &str, name: &str) -> String {
    format!("{}.{}", id(schema), id(name))
}

/// `(true)`, ` TRUE `: an expression that is the constant true.
fn is_true(e: &Option<String>) -> bool {
    e.as_deref().is_some_and(|e| e.trim().trim_start_matches('(').trim_end_matches(')').trim().eq_ignore_ascii_case("true"))
}

fn on_view_options(o: &str) -> bool {
    o.split(',').any(|kv| {
        let kv = kv.trim().to_ascii_lowercase();
        matches!(kv.as_str(), "security_invoker=true" | "security_invoker=on" | "security_invoker=1" | "security_invoker=yes")
    })
}

fn sets_search_path(config: &str) -> bool {
    config.split(',').any(|kv| kv.trim().to_ascii_lowercase().starts_with("search_path="))
}

/// The security lints, and those that couldn't run.
pub fn security(s: &Snapshot, served: &[String]) -> (Vec<Lint>, Vec<Skip>) {
    let (mut out, mut skip) = (vec![], vec![]);
    let is_served = |x: &str| served.iter().any(|s| s == x);

    for sc in served.iter().filter(|x| is_internal(x)) {
        out.push(SCHEMA_EXPOSED.lint(
            sc,
            sc,
            "schema",
            format!("The schema {sc} is Forkbase's own and is in rest.schemas: the API serves its tables to every role granted them."),
            None,
        ));
    }

    let none = vec![];
    let policies_of = |p: &Result<Vec<Policy>, String>| -> HashMap<(String, String), usize> {
        let mut m = HashMap::new();
        for x in p.as_ref().unwrap_or(&none) {
            *m.entry((x.schema.clone(), x.table.clone())).or_insert(0) += 1;
        }
        m
    };
    let counts = policies_of(&s.policies);

    match &s.rels {
        Err(e) => {
            for r in [&RLS_DISABLED, &POLICY_RLS_OFF, &RLS_NO_POLICY, &ANON_WRITES, &DEFINER_VIEW, &MATVIEW] {
                skip.push(r.skip("pg_class row-level security or table privileges", e));
            }
        }
        Ok(rels) => {
            for r in rels {
                let table = matches!(r.kind, 'r' | 'p');
                let reach = r.anon.any() || r.authed.any();
                let name = qn(&r.schema, &r.name);
                if table && is_served(&r.schema) && !r.rls && reach {
                    let who: Vec<String> = [("anon", &r.anon), ("authenticated", &r.authed)]
                        .into_iter()
                        .filter(|(_, p)| p.any())
                        .map(|(w, p)| format!("{w} ({})", p.words()))
                        .collect();
                    out.push(RLS_DISABLED.lint(
                        &r.schema,
                        &r.name,
                        "table",
                        format!("Table {name} is served by the API and granted to {}, with row-level security off: they reach every row.", who.join(" and ")),
                        Some(format!(
                            "alter table {name} enable row level security;\n\n-- then a policy for each role and action, for example:\n\
                             create policy \"read own rows\" on {name} for select to authenticated\n  using (owner_id = (select auth.uid()));"
                        )),
                    ));
                }
                if s.policies.is_ok() && table && is_user(&r.schema) {
                    let n = counts.get(&(r.schema.clone(), r.name.clone())).copied().unwrap_or(0);
                    if n > 0 && !r.rls {
                        out.push(POLICY_RLS_OFF.lint(
                            &r.schema,
                            &r.name,
                            "table",
                            format!("Table {name} has {n} row-level security {} but row-level security is off.", if n == 1 { "policy" } else { "policies" }),
                            Some(format!("alter table {name} enable row level security;")),
                        ));
                    }
                    if n == 0 && r.rls {
                        out.push(RLS_NO_POLICY.lint(
                            &r.schema,
                            &r.name,
                            "table",
                            format!("Table {name} has row-level security on and no policy: anon and authenticated see no rows of it."),
                            Some(format!(
                                "create policy \"read own rows\" on {name} for select to authenticated\n  using (owner_id = (select auth.uid()));"
                            )),
                        ));
                    }
                }
                if is_served(&r.schema) && matches!(r.kind, 'r' | 'p' | 'v') && !r.anon.writes().is_empty() {
                    let w = r.anon.writes();
                    let (level, why) = if table && r.rls {
                        (Level::Info, "row-level security is on, so its policies decide which rows")
                    } else if table {
                        (Level::Warn, "row-level security is off, so on every row")
                    } else {
                        (Level::Warn, "a view has no row-level security of its own")
                    };
                    out.push(ANON_WRITES.lint_at(
                        level,
                        &r.schema,
                        &r.name,
                        if table { "table" } else { "view" },
                        format!("anon can {} {name}: {why}.", w.join(", ")),
                        Some(format!("revoke {} on {name} from anon;", w.join(", "))),
                    ));
                }
                if r.kind == 'v' && is_served(&r.schema) && !on_view_options(&r.options) && (r.anon.select || r.authed.select) {
                    out.push(DEFINER_VIEW.lint(
                        &r.schema,
                        &r.name,
                        "view",
                        format!("View {name} runs as its owner and anon or authenticated can read it: the row-level security of the tables it reads is skipped."),
                        Some(format!("alter view {name} set (security_invoker = true);")),
                    ));
                }
                if r.kind == 'm' && is_served(&r.schema) && (r.anon.select || r.authed.select) {
                    out.push(MATVIEW.lint(
                        &r.schema,
                        &r.name,
                        "materialized view",
                        format!("Materialized view {name} is served and anon or authenticated can read all of it."),
                        Some(format!("revoke select on {name} from anon, authenticated;")),
                    ));
                }
            }
        }
    }
    if let Err(e) = &s.policies {
        for r in [&POLICY_RLS_OFF, &RLS_NO_POLICY, &ALWAYS_TRUE] {
            skip.push(r.skip("pg_policies", e));
        }
    }

    if let Ok(ps) = &s.policies {
        for p in ps.iter().filter(|p| is_user(&p.schema)) {
            let for_anon = p.roles.iter().any(|r| r == "anon" || r == "public");
            let writes_true = match p.cmd.as_str() {
                "INSERT" => is_true(&p.check),
                "DELETE" => is_true(&p.qual),
                "UPDATE" | "ALL" => is_true(&p.qual) || is_true(&p.check),
                _ => false,
            };
            if for_anon && p.permissive && writes_true {
                let t = qn(&p.schema, &p.table);
                out.push(ALWAYS_TRUE.lint(
                    &p.schema,
                    &format!("{}.{}", p.table, p.name),
                    "policy",
                    format!("Policy \"{}\" on {t} ({} for {}) allows any row: anyone with the anon key can write it.", p.name, p.cmd.to_lowercase(), p.roles.join(", ")),
                    Some(format!("drop policy {} on {t};\n-- or give it a condition:\n-- alter policy {} on {t} with check (owner_id = (select auth.uid()));", id(&p.name), id(&p.name))),
                ));
            }
        }
    }

    match &s.funcs {
        Err(e) => {
            for r in [&DEFINER_FN, &SEARCH_PATH, &LEAKED_KEY] {
                skip.push(r.skip("pg_proc", e));
            }
        }
        Ok(fs) => {
            for f in fs {
                let sig = format!("{}({})", qn(&f.schema, &f.name), f.args);
                let object = format!("{}({})", f.name, f.args);
                if f.definer && is_served(&f.schema) && (f.anon || f.authed) {
                    out.push(DEFINER_FN.lint(
                        &f.schema,
                        &object,
                        "function",
                        format!("Function {sig} is security definer and {} can call it over /rest/v1/rpc.", match (f.anon, f.authed) {
                            (true, true) => "anon and authenticated",
                            (true, false) => "anon",
                            _ => "authenticated",
                        }),
                        Some(format!("alter function {sig} security invoker;\n-- or keep it a definer and let only the service key call it:\n-- revoke execute on function {sig} from public, anon, authenticated;")),
                    ));
                }
                if is_user(&f.schema) && !sets_search_path(&f.config) {
                    out.push(SEARCH_PATH.lint(
                        &f.schema,
                        &object,
                        "function",
                        format!("Function {sig} has no search_path of its own."),
                        Some(format!("alter function {sig} set search_path = '';\n-- then write every name it uses with its schema: public.items, auth.uid()")),
                    ));
                }
                if is_user(&f.schema)
                    && let Some(what) = key_in(&f.src)
                {
                    out.push(LEAKED_KEY.lint(
                        &f.schema,
                        &object,
                        "function",
                        format!("Function {sig} holds what looks like {what}. Its source is readable by every role in pg_proc."),
                        Some(format!(
                            "-- rotate the key first, then keep the new one in the vault:\nselect vault.create_secret('<the new key>', '{}_key');\n\
                             -- and read it in the function (a security definer one, as only the service role reads the vault):\n\
                             -- (select decrypted_secret from vault.decrypted_secrets where name = '{}_key')",
                            f.name, f.name
                        )),
                    ));
                }
            }
        }
    }
    (out, skip)
}

/// What a function body's text holds that looks like a key, if anything; never the key itself.
pub fn key_in(src: &str) -> Option<&'static str> {
    let token_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let b64_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if src.contains("-----BEGIN") && src.contains("PRIVATE KEY-----") {
        return Some("a private key (-----BEGIN ... PRIVATE KEY-----)");
    }
    // (prefix, at least this many token characters after it, what it is)
    const PREFIXES: &[(&str, usize, &str)] = &[
        ("sk_live_", 16, "a Stripe live secret key (sk_live_...)"),
        ("rk_live_", 16, "a Stripe restricted key (rk_live_...)"),
        ("sk_test_", 16, "a Stripe test secret key (sk_test_...)"),
        ("sk-ant-", 20, "an Anthropic API key (sk-ant-...)"),
        ("sk-", 20, "an OpenAI-style API key (sk-...)"),
        ("ghp_", 30, "a GitHub token (ghp_...)"),
        ("gho_", 30, "a GitHub token (gho_...)"),
        ("ghs_", 30, "a GitHub token (ghs_...)"),
        ("github_pat_", 30, "a GitHub token (github_pat_...)"),
        ("xoxb-", 20, "a Slack bot token (xoxb-...)"),
        ("xoxp-", 20, "a Slack user token (xoxp-...)"),
        ("AIza", 35, "a Google API key (AIza...)"),
        ("fbtm_", 32, "a Forkbase member key (fbtm_...)"),
    ];
    for (prefix, min, what) in PREFIXES {
        let mut from = 0;
        while let Some(i) = src[from..].find(prefix) {
            let at = from + i;
            let before_ok = src[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
            let rest = &src[at + prefix.len()..];
            let n = rest.chars().take_while(|c| token_char(*c)).count();
            if before_ok && n >= *min {
                return Some(what);
            }
            from = at + prefix.len();
        }
    }
    // AWS access key ids: AKIA and 16 upper-case letters or digits
    let mut from = 0;
    while let Some(i) = src[from..].find("AKIA") {
        let at = from + i;
        let rest = &src[at + 4..];
        let n = rest.chars().take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).count();
        if n == 16 && src[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric()) {
            return Some("an AWS access key id (AKIA...)");
        }
        from = at + 4;
    }
    // a JWT made for the service role: three base64url parts, the middle one naming the role
    let mut from = 0;
    while let Some(i) = src[from..].find("eyJ") {
        let at = from + i;
        let tok: String = src[at..].chars().take_while(|c| b64_char(*c)).collect();
        let parts: Vec<&str> = tok.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
            use base64::Engine;
            if let Ok(payload) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[1].trim_end_matches('='))
                && let Ok(v) = serde_json::from_slice::<Value>(&payload)
                && v["role"] == "service_role"
            {
                return Some("a service_role JWT (the service key)");
            }
        }
        from = at + 3;
    }
    None
}

/// `expr` with each direct call of an auth function wrapped in a select, and whether any was direct.
pub fn wrap_auth_calls(expr: &str) -> (String, bool) {
    const CALLS: &[&str] = &["auth.uid()", "auth.jwt()", "auth.role()"];
    let lower = expr.to_ascii_lowercase();
    let mut out = String::with_capacity(expr.len() + 16);
    let mut direct = false;
    let mut i = 0;
    while i < expr.len() {
        let hit = CALLS.iter().find(|c| lower[i..].starts_with(*c));
        if let Some(c) = hit {
            let call = &expr[i..i + c.len()];
            if wrapped(&lower[..i]) {
                out.push_str(call);
            } else {
                direct = true;
                out.push_str(&format!("(select {call})"));
            }
            i += c.len();
            continue;
        }
        let ch = expr[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    // current_setting(...) can't be rewritten blindly (its arguments vary): it is only reported
    let mut from = 0;
    while let Some(p) = lower[from..].find("current_setting(") {
        let at = from + p;
        if !wrapped(&lower[..at]) {
            direct = true;
        }
        from = at + 1;
    }
    (out, direct)
}

/// Whether the text before a call ends with `(select` (or `( SELECT`), so the call is evaluated once.
fn wrapped(before: &str) -> bool {
    let t = before.trim_end();
    let Some(t) = t.strip_suffix("select") else { return false };
    t.trim_end().ends_with('(')
}

/// The performance lints, and those that couldn't run.
pub fn performance(s: &Snapshot) -> (Vec<Lint>, Vec<Skip>) {
    let (mut out, mut skip) = (vec![], vec![]);
    let col_name = |sc: &str, t: &str, n: i32| -> String {
        s.cols.as_ref().ok().and_then(|m| m.get(&(sc.to_string(), t.to_string(), n)).cloned()).unwrap_or_else(|| format!("column {n}"))
    };

    // foreign keys
    match (&s.fks, &s.idxs) {
        (Err(e), _) | (_, Err(e)) => skip.push(FK_INDEX.skip("pg_constraint or pg_index", e)),
        (Ok(fks), Ok(idxs)) => {
            for fk in fks.iter().filter(|f| is_user(&f.schema) && !f.cols.is_empty()) {
                let want: BTreeSet<i32> = fk.cols.iter().copied().collect();
                let covered = idxs.iter().any(|i| {
                    i.schema == fk.schema && i.table == fk.table && i.cols.len() >= fk.cols.len() && {
                        let lead: BTreeSet<i32> = i.cols[..fk.cols.len()].iter().copied().collect();
                        lead == want
                    }
                });
                if !covered {
                    let names: Vec<String> = fk.cols.iter().map(|n| col_name(&fk.schema, &fk.table, *n)).collect();
                    let t = qn(&fk.schema, &fk.table);
                    let ix = format!("{}_{}_idx", fk.table, names.join("_"));
                    out.push(FK_INDEX.lint(
                        &fk.schema,
                        &format!("{}.{}", fk.table, fk.name),
                        "table",
                        format!("Foreign key {} on {t} ({}) has no index that starts with its columns.", fk.name, names.join(", ")),
                        Some(format!(
                            "create index {} on {t} ({});",
                            id(&ix.chars().take(63).collect::<String>()),
                            names.iter().map(|n| id(n)).collect::<Vec<_>>().join(", ")
                        )),
                    ));
                }
            }
        }
    }

    // unused and duplicate indexes
    match &s.idxs {
        Err(e) => {
            skip.push(UNUSED_INDEX.skip("pg_index", e));
            skip.push(DUP_INDEX.skip("pg_index", e));
        }
        Ok(idxs) => {
            match &s.usage {
                Err(e) => skip.push(UNUSED_INDEX.skip("pg_stat_user_indexes", e)),
                Ok(usage) => {
                    for u in usage.iter().filter(|u| is_user(&u.schema) && u.scans == 0) {
                        let Some(i) = idxs.iter().find(|i| i.schema == u.schema && i.table == u.table && i.name == u.index) else { continue };
                        if i.primary || i.unique {
                            continue;
                        }
                        out.push(UNUSED_INDEX.lint(
                            &i.schema,
                            &i.name,
                            "index",
                            format!(
                                "Index {} on {} has not been scanned since the statistics started (on the Chronos engine, since it last started).",
                                qn(&i.schema, &i.name),
                                qn(&i.schema, &i.table)
                            ),
                            Some(format!("drop index {};", qn(&i.schema, &i.name))),
                        ));
                    }
                }
            }
            let mut groups: BTreeMap<(String, String, String), Vec<&Idx>> = BTreeMap::new();
            for i in idxs.iter().filter(|i| is_user(&i.schema)) {
                groups.entry((i.schema.clone(), i.table.clone(), shape(&i.def, &i.name))).or_default().push(i);
            }
            for ((sc, t, _), mut same) in groups.into_iter().filter(|(_, v)| v.len() > 1) {
                // keep the primary key or a unique one if there is one, else the first by name
                same.sort_by(|a, b| (!a.primary, !a.unique, &a.name).cmp(&(!b.primary, !b.unique, &b.name)));
                let names: Vec<&str> = same.iter().map(|i| i.name.as_str()).collect();
                for extra in &same[1..] {
                    out.push(DUP_INDEX.lint(
                        &sc,
                        &extra.name,
                        "index",
                        format!("Indexes {} on {} are the same; {} can go.", names.join(", "), qn(&sc, &t), extra.name),
                        Some(if extra.primary || extra.unique {
                            format!("-- {} backs a constraint: drop the constraint instead\n-- alter table {} drop constraint {};", extra.name, qn(&sc, &t), id(&extra.name))
                        } else {
                            format!("drop index {};", qn(&sc, &extra.name))
                        }),
                    ));
                }
            }
        }
    }

    // tables without a primary key
    match &s.rels {
        Err(e) => skip.push(NO_PK.skip("pg_class", e)),
        Ok(rels) => {
            for r in rels.iter().filter(|r| matches!(r.kind, 'r' | 'p') && is_user(&r.schema) && !r.has_pk) {
                let t = qn(&r.schema, &r.name);
                out.push(NO_PK.lint(
                    &r.schema,
                    &r.name,
                    "table",
                    format!("Table {t} has no primary key."),
                    Some(format!("alter table {t} add primary key (id);\n-- or, with no id column yet:\n-- alter table {t} add column id bigint generated always as identity primary key;")),
                ));
            }
        }
    }

    // policies
    match &s.policies {
        Err(e) => {
            skip.push(INITPLAN.skip("pg_policies", e));
            skip.push(MULTI_PERMISSIVE.skip("pg_policies", e));
        }
        Ok(ps) => {
            for p in ps.iter().filter(|p| is_user(&p.schema)) {
                let (q, qd) = p.qual.as_deref().map(wrap_auth_calls).unwrap_or_default();
                let (c, cd) = p.check.as_deref().map(wrap_auth_calls).unwrap_or_default();
                if qd || cd {
                    let t = qn(&p.schema, &p.table);
                    let mut sql = format!("alter policy {} on {t}", id(&p.name));
                    if qd {
                        sql += &format!("\n  using ({})", strip_outer(&q));
                    }
                    if cd {
                        sql += &format!("\n  with check ({})", strip_outer(&c));
                    }
                    sql.push(';');
                    out.push(INITPLAN.lint(
                        &p.schema,
                        &format!("{}.{}", p.table, p.name),
                        "policy",
                        format!("Policy \"{}\" on {t} calls an auth function directly, so it runs for every row.", p.name),
                        Some(sql),
                    ));
                }
            }
            let mut groups: BTreeMap<(String, String, String, &'static str), Vec<&str>> = BTreeMap::new();
            for p in ps.iter().filter(|p| p.permissive && is_user(&p.schema)) {
                let actions: &[&'static str] = match p.cmd.as_str() {
                    "SELECT" => &["SELECT"],
                    "INSERT" => &["INSERT"],
                    "UPDATE" => &["UPDATE"],
                    "DELETE" => &["DELETE"],
                    _ => &["SELECT", "INSERT", "UPDATE", "DELETE"],
                };
                for role in &p.roles {
                    for a in actions {
                        groups.entry((p.schema.clone(), p.table.clone(), role.clone(), a)).or_default().push(&p.name);
                    }
                }
            }
            for ((sc, t, role, action), names) in groups.into_iter().filter(|(_, v)| v.len() > 1) {
                let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
                out.push(MULTI_PERMISSIVE.lint(
                    &sc,
                    &format!("{t}.{role}.{}", action.to_lowercase()),
                    "table",
                    format!("Table {} has {} permissive policies for {role} on {}: {}.", qn(&sc, &t), names.len(), action.to_lowercase(), quoted.join(", ")),
                    Some(format!(
                        "-- one policy for {role} on {}, its condition the others' joined with or:\ncreate policy \"{} {}\" on {} for {} to {role}\n  using ((<condition of {}>) or (<condition of {}>));\n-- then drop the ones it replaces:\n{}",
                        action.to_lowercase(),
                        role,
                        action.to_lowercase(),
                        qn(&sc, &t),
                        action.to_lowercase(),
                        names[0],
                        names[1],
                        names.iter().map(|n| format!("-- drop policy {} on {};", id(n), qn(&sc, &t))).collect::<Vec<_>>().join("\n")
                    )),
                ));
            }
        }
    }
    (out, skip)
}

/// An index's definition with its own name taken out, so two that differ only by name compare equal.
pub fn shape(def: &str, name: &str) -> String {
    let lower = def.to_ascii_lowercase();
    let Some(at) = lower.find(" index ") else { return def.to_string() };
    let rest = &def[at + 7..];
    let Some(on) = rest.to_ascii_lowercase().find(" on ") else { return def.to_string() };
    let named = rest[..on].trim().trim_matches('"');
    if named != name {
        return def.to_string();
    }
    format!("{} index{}", &def[..at], &rest[on..])
}

/// `(a = b)` as `a = b`: a policy's expression as `using (...)` takes it.
fn strip_outer(e: &str) -> String {
    let t = e.trim();
    if t.starts_with('(') && t.ends_with(')') {
        // only when the first parenthesis closes at the end
        let mut depth = 0;
        for (i, c) in t.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i != t.len() - 1 {
                        return t.to_string();
                    }
                }
                _ => {}
            }
        }
        return t[1..t.len() - 1].trim().to_string();
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(schema: &str, name: &str, kind: char) -> Rel {
        Rel { schema: schema.into(), name: name.into(), kind, has_pk: true, ..Default::default() }
    }

    fn names(l: &[Lint]) -> Vec<&str> {
        l.iter().map(|x| x.name).collect()
    }

    #[test]
    fn auth_calls_are_wrapped() {
        assert_eq!(wrap_auth_calls("(owner = auth.uid())"), ("(owner = (select auth.uid()))".into(), true));
        assert_eq!(wrap_auth_calls("(owner = ( SELECT auth.uid() AS uid))").1, false);
        assert_eq!(wrap_auth_calls("(owner = (select auth.uid()))").1, false);
        assert!(wrap_auth_calls("(current_setting('x') = 'y')").1);
        assert!(!wrap_auth_calls("((select current_setting('x')) = 'y')").1);
        assert_eq!(wrap_auth_calls("true"), ("true".into(), false));
        assert_eq!(strip_outer("(a = b)"), "a = b");
        assert_eq!(strip_outer("(a) or (b)"), "(a) or (b)");
    }

    #[test]
    fn keys_in_function_bodies() {
        // (made from pieces, so no key-shaped text sits in the repository for scanners to flag)
        let stripe = ["sk", "_live_", "abcdefghijklmnopqrstuvwx"].concat();
        assert!(key_in(&format!("select '{stripe}'")).is_some());
        let aws = ["AK", "IA", "IOSFODNN7EXAMPLE"].concat();
        assert!(key_in(&format!("select '{aws}'")).is_some());
        assert!(key_in("-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----").is_some());
        assert!(key_in("select 'task-runner-with-a-long-name-here'").is_none(), "not after a letter");
        assert!(key_in("select 1").is_none());
        assert!(key_in("select 'sk_live_short'").is_none());
        // a service_role JWT: {"alg":"HS256"} . {"role":"service_role"} . sig
        let svc = ["ey", "JhbGciOiJIUzI1NiJ9.eyJyb2xlIjoic2VydmljZV9yb2xlIn0.c2lnbmF0dXJl"].concat();
        assert!(key_in(&format!("select '{svc}'")).unwrap().contains("service_role"));
        // an anon one is public anyway
        let anon = ["ey", "JhbGciOiJIUzI1NiJ9.eyJyb2xlIjoiYW5vbiJ9.c2lnbmF0dXJl"].concat();
        assert!(key_in(&format!("select '{anon}'")).is_none());
    }

    #[test]
    fn index_shapes() {
        assert_eq!(shape("CREATE INDEX b_x ON public.b USING btree (id)", "b_x"), "CREATE index ON public.b USING btree (id)");
        assert_eq!(shape("CREATE INDEX b_x ON public.b USING btree (id)", "b_x"), shape("CREATE INDEX b_y ON public.b USING btree (id)", "b_y"));
        assert_ne!(shape("CREATE UNIQUE INDEX u ON public.b USING btree (id)", "u"), shape("CREATE INDEX b_y ON public.b USING btree (id)", "b_y"));
        assert_eq!(shape("CREATE INDEX \"Odd\" ON public.b USING btree (id)", "Odd"), "CREATE index ON public.b USING btree (id)");
    }

    #[test]
    fn security_rules() {
        let mut open = rel("public", "notes", 'r');
        open.anon = Privs { select: true, insert: true, ..Default::default() };
        let mut closed = rel("public", "private", 'r');
        closed.rls = false; // no grants: only the service key reaches it
        let mut nopol = rel("public", "locked", 'r');
        nopol.rls = true;
        let mut view = rel("public", "v", 'v');
        view.authed.select = true;
        let mut invoker = rel("public", "v2", 'v');
        invoker.authed.select = true;
        invoker.options = "security_invoker=true".into();
        let mut mv = rel("public", "mv", 'm');
        mv.anon.select = true;
        let pol = |table: &str, name: &str, cmd: &str, roles: &[&str], qual: Option<&str>, check: Option<&str>| Policy {
            schema: "public".into(),
            table: table.into(),
            name: name.into(),
            permissive: true,
            roles: roles.iter().map(|r| r.to_string()).collect(),
            cmd: cmd.into(),
            qual: qual.map(String::from),
            check: check.map(String::from),
        };
        let snap = Snapshot {
            rels: Ok(vec![open, closed, nopol, view, invoker, mv]),
            policies: Ok(vec![pol("notes", "anyone", "INSERT", &["anon"], None, Some("true"))]),
            funcs: Ok(vec![
                Func { schema: "public".into(), name: "f".into(), definer: true, anon: true, config: "search_path=".into(), ..Default::default() },
                Func { schema: "public".into(), name: "g".into(), src: format!("select '{}'", ["sk", "_live_", "0123456789abcdefghij"].concat()), ..Default::default() },
                Func { schema: "auth".into(), name: "uid".into(), ..Default::default() },
            ]),
            ..Default::default()
        };
        let (l, skipped) = security(&snap, &["public".into(), "vault".into()]);
        assert!(skipped.is_empty(), "{skipped:?}");
        let n = names(&l);
        assert!(n.contains(&"forkbase_schema_exposed"));
        assert_eq!(l.iter().filter(|x| x.name == "rls_disabled_in_public").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["notes"]);
        assert!(l.iter().any(|x| x.name == "policy_exists_rls_disabled" && x.object == "notes"));
        assert!(l.iter().any(|x| x.name == "rls_enabled_no_policy" && x.object == "locked"));
        assert!(l.iter().any(|x| x.name == "rls_policy_always_true"));
        assert!(l.iter().any(|x| x.name == "anon_write_grants" && x.level == Level::Warn));
        assert_eq!(l.iter().filter(|x| x.name == "security_definer_view").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["v"]);
        assert!(n.contains(&"materialized_view_in_api"));
        assert!(l.iter().any(|x| x.name == "security_definer_function" && x.object == "f()"));
        assert_eq!(l.iter().filter(|x| x.name == "function_search_path_mutable").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["g()"]);
        let leak = l.iter().find(|x| x.name == "secret_in_function_body").unwrap();
        assert!(!leak.detail.contains("0123456789"), "the key itself is never shown");
        // a catalog the database lacks: those lints are skipped, said why
        let snap = Snapshot { rels: Err("no".into()), policies: Ok(vec![]), funcs: Err("no pg_proc".into()), ..Default::default() };
        let (_, skipped) = security(&snap, &["public".into()]);
        assert!(skipped.iter().any(|s| s.name == "function_search_path_mutable" && s.reason.contains("no pg_proc")));
        assert!(skipped.iter().any(|s| s.name == "rls_disabled_in_public"));
    }

    #[test]
    fn performance_rules() {
        let mut nopk = rel("public", "logs", 'r');
        nopk.has_pk = false;
        let idx = |t: &str, name: &str, cols: &[i32], primary: bool, def: &str| Idx {
            schema: "public".into(),
            table: t.into(),
            name: name.into(),
            cols: cols.to_vec(),
            primary,
            unique: primary,
            def: def.into(),
        };
        let mut cols = HashMap::new();
        cols.insert(("public".into(), "b".into(), 2), "a_id".to_string());
        cols.insert(("public".into(), "c".into(), 1), "a_id".to_string());
        let pol = |name: &str, cmd: &str, qual: &str| Policy {
            schema: "public".into(),
            table: "a".into(),
            name: name.into(),
            permissive: true,
            roles: vec!["authenticated".into()],
            cmd: cmd.into(),
            qual: Some(qual.into()),
            check: None,
        };
        let snap = Snapshot {
            rels: Ok(vec![rel("public", "a", 'r'), nopk]),
            fks: Ok(vec![
                Fk { schema: "public".into(), table: "b".into(), name: "b_a_id_fkey".into(), cols: vec![2] },
                Fk { schema: "public".into(), table: "c".into(), name: "c_a_id_fkey".into(), cols: vec![1] },
            ]),
            idxs: Ok(vec![
                idx("a", "a_pkey", &[1], true, "CREATE UNIQUE INDEX a_pkey ON public.a USING btree (id)"),
                idx("b", "b_x", &[1], false, "CREATE INDEX b_x ON public.b USING btree (id)"),
                idx("b", "b_y", &[1], false, "CREATE INDEX b_y ON public.b USING btree (id)"),
                idx("c", "c_a", &[1, 2], false, "CREATE INDEX c_a ON public.c USING btree (a_id, n)"),
            ]),
            usage: Ok(vec![
                Usage { schema: "public".into(), table: "a".into(), index: "a_pkey".into(), scans: 0 },
                Usage { schema: "public".into(), table: "b".into(), index: "b_x".into(), scans: 3 },
                Usage { schema: "public".into(), table: "b".into(), index: "b_y".into(), scans: 0 },
            ]),
            cols: Ok(cols),
            policies: Ok(vec![pol("p1", "SELECT", "(owner = auth.uid())"), pol("p2", "ALL", "(owner = ( SELECT auth.uid() AS uid))")]),
            ..Default::default()
        };
        let (l, skipped) = performance(&snap);
        assert!(skipped.is_empty(), "{skipped:?}");
        let fk: Vec<_> = l.iter().filter(|x| x.name == "unindexed_foreign_keys").collect();
        assert_eq!(fk.len(), 1, "c's is covered by c_a: {fk:?}");
        assert_eq!(fk[0].remediation_sql.as_deref(), Some("create index b_a_id_idx on public.b (a_id);"));
        assert_eq!(l.iter().filter(|x| x.name == "unused_index").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["b_y"]);
        assert_eq!(l.iter().filter(|x| x.name == "duplicate_index").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["b_y"]);
        assert_eq!(l.iter().filter(|x| x.name == "no_primary_key").map(|x| x.object.as_str()).collect::<Vec<_>>(), vec!["logs"]);
        let init: Vec<_> = l.iter().filter(|x| x.name == "auth_rls_initplan").collect();
        assert_eq!(init.len(), 1);
        assert_eq!(init[0].remediation_sql.as_deref(), Some("alter policy p1 on public.a\n  using (owner = (select auth.uid()));"));
        assert_eq!(l.iter().filter(|x| x.name == "multiple_permissive_policies").count(), 1, "select: p1 and p2");
        let snap = Snapshot { usage: Err("no stats".into()), idxs: Ok(vec![]), fks: Ok(vec![]), rels: Ok(vec![]), policies: Ok(vec![]), ..Default::default() };
        let (_, skipped) = performance(&snap);
        assert_eq!(skipped.iter().map(|s| s.name).collect::<Vec<_>>(), vec!["unused_index"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(qn("public", "notes"), "public.notes");
        assert_eq!(qn("public", "Notes"), "public.\"Notes\"");
        assert_eq!(id("a\"b"), "\"a\"\"b\"");
        assert!(is_true(&Some("(true)".into())));
        assert!(!is_true(&Some("(owner = auth.uid())".into())));
        assert!(sets_search_path("search_path=\"\""));
        assert!(on_view_options("security_invoker=true"));
    }
}
