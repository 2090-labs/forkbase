//! Your app's migrations and its types, at `/platform/v1` (the service key, or an admin; anyone on the team reads):
//!
//! - `GET /migrations`: the migrations applied, oldest first, each with the checksum of its SQL (and, with
//!   `?sql=true`, the SQL itself, kept since 0.7 so dev branches can be set up and merged: see `branches`);
//! - `POST /migrations {version, name, sql, dry_run}`: applies one in a transaction (or without one when its SQL
//!   starts with `-- forkbase:no-transaction`) and records it. A version applied before with the same SQL is a no-op;
//!   with other SQL it is a 409, so a file edited after it ran is caught. `dry_run` runs it and rolls it back.
//! - `GET /types?lang=typescript&schemas=`: the served schemas as a TypeScript `Database` type, shaped like
//!   `supabase gen types typescript`'s, so `createClient<Database>(...)` types tables, views, functions and enums.
//!
//! `forkbase migration new|list|push` and `forkbase gen types` are the CLI's side.

use crate::App;
use crate::studio::service;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use fb_auth::Fail;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

const PREFIX: &str = crate::studio::PREFIX;
/// A migration's time limit: longer than the SQL editor's, for a backfill or an index on a big table.
const MIGRATION_TIME: Duration = Duration::from_secs(600);
/// The first line that runs a migration outside a transaction (`create index concurrently`, ...).
const NO_TRANSACTION: &str = "-- forkbase:no-transaction";
/// The most SQL one migration may hold.
const MAX_SQL: usize = 4 * 1024 * 1024;

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/migrations"), get(list).post(apply))
        .route(&format!("{PREFIX}/types"), get(types))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

/// A version: 1 to 32 digits (`20261205120000`, the CLI's timestamp, or `0001`).
fn version_ok(v: &str) -> bool {
    !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_digit())
}

fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 100 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn checksum(sql: &str) -> String {
    hex::encode(Sha256::digest(sql.as_bytes()))
}

async fn list(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(f) = service(&app, &h).await {
        return f.into_response();
    }
    let c = match app.db.conn().await {
        Ok(c) => c,
        Err(e) => return Fail::new(StatusCode::SERVICE_UNAVAILABLE, "database", e.to_string()).into_response(),
    };
    match c
        .query("select version, name, checksum, applied_at, applied_by, ms, sql, merged_from from forkbase.app_migrations", &[])
        .await
    {
        Ok(rows) => {
            let with_sql = q.get("sql").is_some_and(|v| v == "true" || v == "1");
            let mut list: Vec<Value> = rows
                .iter()
                .map(|r| {
                    let mut m = json!({
                        "version": r.get::<_, String>(0), "name": r.get::<_, String>(1), "checksum": r.get::<_, String>(2),
                        "applied_at": r.get::<_, i64>(3), "applied_by": r.get::<_, Option<String>>(4), "ms": r.get::<_, i32>(5),
                        "merged_from": r.get::<_, Option<String>>(7),
                    });
                    if with_sql {
                        m["sql"] = json!(r.get::<_, Option<String>>(6));
                    }
                    m
                })
                .collect();
            // by version as a number: "9" before "10", whatever their lengths
            list.sort_by(|a, b| by_version(a["version"].as_str().unwrap_or(""), b["version"].as_str().unwrap_or("")));
            Json(json!({ "migrations": list })).into_response()
        }
        Err(e) => Fail::internal(fb_db::sql_words(&e)).into_response(),
    }
}

/// Who applies a migration, as `applied_by` keeps it: a member's email, or `service_role` for the service key.
pub fn applied_by(h: &HeaderMap) -> String {
    crate::team::me(h)["email"].as_str().unwrap_or("service_role").to_string()
}

/// Versions in numeric order (digits only, so a longer one is a larger number once leading zeros are gone).
pub fn by_version(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn sql_error(e: &fb_db::tokio_postgres::Error, ms: u64) -> Response {
    let mut v = json!({ "error": "sql", "message": fb_db::sql_words(e), "ms": ms });
    if let Some(d) = e.as_db_error() {
        v["code"] = d.code().code().into();
        v["detail"] = d.detail().into();
        v["hint"] = d.hint().into();
        if let Some(fb_db::tokio_postgres::error::ErrorPosition::Original(p)) = d.position() {
            v["position"] = (*p).into();
        }
    }
    (StatusCode::BAD_REQUEST, Json(v)).into_response()
}

async fn apply(State(app): State<App>, h: HeaderMap, b: Bytes) -> Response {
    if let Err(f) = service(&app, &h).await {
        return f.into_response();
    }
    let req: Value = match serde_json::from_slice(&b) {
        Ok(v) => v,
        Err(e) => return Fail::bad(format!("send JSON {{\"version\", \"name\", \"sql\"}}: {e}")).into_response(),
    };
    let (Some(version), Some(name), Some(sql)) = (req["version"].as_str(), req["name"].as_str(), req["sql"].as_str()) else {
        return Fail::bad("version, name and sql are needed").into_response();
    };
    if !version_ok(version) {
        return Fail::bad("version: 1 to 32 digits (the CLI's are timestamps: 20261205120000)").into_response();
    }
    if !name_ok(name) {
        return Fail::bad("name: letters, digits, _ and -").into_response();
    }
    if sql.trim().is_empty() || sql.len() > MAX_SQL {
        return Fail::bad(format!("sql: 1 byte to {} MB", MAX_SQL / 1024 / 1024)).into_response();
    }
    let dry = req["dry_run"].as_bool().unwrap_or(false);
    let sum = checksum(sql);
    let by = applied_by(&h);

    let c = match app.db.own().await {
        Ok(c) => c,
        Err(e) => return Fail::new(StatusCode::SERVICE_UNAVAILABLE, "database", e.to_string()).into_response(),
    };
    // applied before: the same SQL is nothing to do; other SQL is a file changed after it ran
    match c.query("select checksum, applied_at from forkbase.app_migrations where version = $1", &[&version]).await {
        Ok(rows) => {
            if let Some(r) = rows.first() {
                let (was, at): (String, i64) = (r.get(0), r.get(1));
                if was == sum {
                    return Json(json!({ "version": version, "name": name, "status": "already_applied", "applied_at": at })).into_response();
                }
                let message = format!("migration {version} was applied with other SQL: write a new migration instead of changing one that ran");
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "changed", "message": message, "checksum": sum, "applied_checksum": was })),
                )
                    .into_response();
            }
        }
        Err(e) => return Fail::internal(fb_db::sql_words(&e)).into_response(),
    }
    let setup = format!("set statement_timeout = '{}s'; {}", MIGRATION_TIME.as_secs(), crate::studio::search_path(app.rest.schemas()));
    if let Err(e) = c.batch_execute(&setup).await {
        tracing::warn!("a migration's session: {}", fb_db::sql_words(&e));
    }
    let in_tx = !sql.trim_start().starts_with(NO_TRANSACTION);
    if dry && !in_tx {
        return Fail::bad(format!("a migration marked {NO_TRANSACTION} can't be tried: it can't be rolled back")).into_response();
    }
    let record = "insert into forkbase.app_migrations (version, name, checksum, applied_at, applied_by, ms, sql) values ($1, $2, $3, $4, $5, $6, $7)";
    let started = Instant::now();
    let ms = || started.elapsed().as_millis() as u64;
    let token = c.cancel_token();
    let run = async {
        if in_tx {
            c.batch_execute("begin").await?;
            // the row first: a second push of the same version waits here, then finds it
            c.execute(record, &[&version, &name, &sum, &crate::oauth::now_ms(), &by, &0i32, &sql]).await?;
            c.batch_execute(sql).await?;
            c.execute("update forkbase.app_migrations set ms = $2 where version = $1", &[&version, &(ms() as i32)]).await?;
            c.batch_execute(if dry { "rollback" } else { "commit" }).await
        } else {
            c.batch_execute(sql).await?;
            c.execute(record, &[&version, &name, &sum, &crate::oauth::now_ms(), &by, &(ms() as i32), &sql]).await.map(|_| ())
        }
    };
    let ran = tokio::time::timeout(MIGRATION_TIME + Duration::from_secs(5), run).await;
    match ran {
        Err(_) => {
            if let Err(e) = app.db.cancel(&token).await {
                tracing::warn!("cancelling a timed-out migration: {e}");
            }
            Fail::new(StatusCode::REQUEST_TIMEOUT, "timeout", format!("migration {version} ran longer than {} s and was stopped", MIGRATION_TIME.as_secs()))
                .into_response()
        }
        Ok(Err(e)) => {
            let _ = c.batch_execute("rollback").await;
            if e.as_db_error().map(|d| d.code().code()) == Some("23505") {
                return Fail::new(StatusCode::CONFLICT, "busy", format!("migration {version} was just applied by another push")).into_response();
            }
            sql_error(&e, ms())
        }
        Ok(Ok(())) => {
            if !dry && let Err(e) = app.rest.reload().await {
                tracing::warn!("reloading the schema after a migration: {}", e.message);
            }
            let status = if dry { "tried" } else { "applied" };
            Json(json!({ "version": version, "name": name, "status": status, "checksum": sum, "ms": ms(), "transaction": in_tx })).into_response()
        }
    }
}

// ---- types ---------------------------------------------------------------------------------------------------------

/// TypeScript for a column's type: `number`, `string`, `Json`, an enum by name, an array of one.
fn ts_type(ty: &str, enums: &BTreeMap<(String, String), Vec<String>>, schema: &str) -> String {
    if let Some(inner) = ty.strip_suffix("[]") {
        let t = ts_type(inner, enums, schema);
        return if t.contains(' ') { format!("({t})[]") } else { format!("{t}[]") };
    }
    let bare = ty.trim_matches('"');
    // an enum: by its own name in its schema, or schema-qualified (`"other"."mood"`)
    let (es, en) = match bare.split_once("\".\"") {
        Some((s, n)) => (s.to_string(), n.to_string()),
        None => (schema.to_string(), bare.to_string()),
    };
    if enums.contains_key(&(es.clone(), en.clone())) {
        return format!("Database[{}][\"Enums\"][{}]", q(&es), q(&en));
    }
    let base = ty.split('(').next().unwrap_or(ty).trim();
    match base {
        "smallint" | "integer" | "bigint" | "real" | "double precision" | "numeric" | "decimal" | "oid" | "int2" | "int4" | "int8"
        | "float4" | "float8" | "money" => "number".into(),
        "boolean" | "bool" => "boolean".into(),
        "json" | "jsonb" => "Json".into(),
        "text" | "character varying" | "character" | "varchar" | "char" | "name" | "citext" | "uuid" | "date" | "time without time zone"
        | "time with time zone" | "timestamp without time zone" | "timestamp with time zone" | "interval" | "bytea" | "inet" | "cidr"
        | "macaddr" | "tsvector" | "tsquery" | "xml" | "vector" | "bit" | "bit varying" | "point" | "int4range" | "int8range"
        | "numrange" | "tsrange" | "tstzrange" | "daterange" => "string".into(),
        _ if base.starts_with("timestamp") || base.starts_with("time") || base.starts_with("character") || base.starts_with("bit") => "string".into(),
        _ => "unknown".into(),
    }
}

/// A TypeScript string literal (also a property name that needs quoting).
fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A property name: bare when it is an identifier, quoted otherwise.
fn prop(s: &str) -> String {
    let ident = s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident { s.to_string() } else { q(s) }
}

/// `{ a: T; b?: U | null }` lines at `indent`; `optional(c)` says which fields may be left out.
fn fields(cols: &[fb_rest::schema::Column], indent: &str, enums: &BTreeMap<(String, String), Vec<String>>, schema: &str, optional: impl Fn(&fb_rest::schema::Column) -> bool) -> String {
    if cols.is_empty() {
        return "{\n".to_string() + indent + "[_ in never]: never\n" + &indent[2..] + "}";
    }
    let mut out = String::from("{\n");
    for c in cols {
        let t = ts_type(&c.ty, enums, schema);
        let t = if c.nullable { format!("{t} | null") } else { t };
        out += &format!("{indent}{}{}: {t}\n", prop(&c.name), if optional(c) { "?" } else { "" });
    }
    out + &indent[2..] + "}"
}

/// The `Database` type for `schemas` of `s`, with the enums' values.
pub fn typescript(s: &fb_rest::schema::Schema, schemas: &[String], enums: &BTreeMap<(String, String), Vec<String>>) -> String {
    use fb_rest::schema::Returns;
    let mut out = String::from(
        "// Generated by Forkbase (`forkbase gen types`). Don't edit: generate it again after a migration.\n\n\
         export type Json = string | number | boolean | null | { [key: string]: Json | undefined } | Json[]\n\n\
         export type Database = {\n",
    );
    for schema in schemas {
        out += &format!("  {}: {{\n", prop(schema));
        // tables and views
        for (kind, views) in [("Tables", false), ("Views", true)] {
            let list: Vec<_> = s.tables.values().filter(|t| &t.schema == schema && t.view == views).collect();
            if list.is_empty() {
                out += &format!("    {kind}: {{\n      [_ in never]: never\n    }}\n");
                continue;
            }
            out += &format!("    {kind}: {{\n");
            for t in list {
                out += &format!("      {}: {{\n", prop(&t.name));
                out += &format!("        Row: {}\n", fields(&t.columns, "          ", enums, schema, |_| false));
                if !views {
                    out += &format!("        Insert: {}\n", fields(&t.columns, "          ", enums, schema, |c| c.nullable || c.has_default));
                    out += &format!("        Update: {}\n", fields(&t.columns, "          ", enums, schema, |_| true));
                }
                let fks: Vec<_> = s.fks.iter().filter(|f| &f.schema == schema && f.table == t.name).collect();
                if fks.is_empty() {
                    out += "        Relationships: []\n";
                } else {
                    out += "        Relationships: [\n";
                    for f in fks {
                        let one = t.pk.len() == 1 && t.pk[0] == f.column;
                        out += &format!(
                            "          {{\n            foreignKeyName: {}\n            columns: [{}]\n            isOneToOne: {one}\n            referencedRelation: {}\n            referencedColumns: [{}]\n          }},\n",
                            q(&f.name),
                            q(&f.column),
                            q(&f.ref_table),
                            q(&f.ref_column)
                        );
                    }
                    out += "        ]\n";
                }
                out += "      }\n";
            }
            out += "    }\n";
        }
        // functions: each overload one member of a union
        let fns: Vec<_> = s.functions.iter().filter(|((sc, _), _)| sc == schema).collect();
        if fns.is_empty() {
            out += "    Functions: {\n      [_ in never]: never\n    }\n";
        } else {
            out += "    Functions: {\n";
            for ((_, name), overloads) in fns {
                let mut members = vec![];
                for f in overloads {
                    let args: Vec<String> = f
                        .args
                        .iter()
                        .filter(|a| !a.name.is_empty())
                        .map(|a| format!("{}{}: {}", prop(&a.name), if a.has_default { "?" } else { "" }, a.ty.as_deref().map(|t| ts_type(t, enums, schema)).unwrap_or_else(|| "unknown".into())))
                        .collect();
                    let args = if args.is_empty() { "Record<PropertyKey, never>".to_string() } else { format!("{{ {} }}", args.join("; ")) };
                    let one = match &f.returns {
                        Returns::Void => "undefined".to_string(),
                        Returns::Scalar(t) => ts_type(t, enums, schema),
                        Returns::Table(ts, tn) if s.table(ts, tn).is_some() => format!("Database[{}][\"Tables\"][{}][\"Row\"]", q(ts), q(tn)),
                        Returns::Table(..) => "Json".to_string(),
                        Returns::Columns(cols) => fields(cols, "            ", enums, schema, |_| false).replace('\n', " ").split_whitespace().collect::<Vec<_>>().join(" "),
                    };
                    let returns = if f.set && !matches!(f.returns, Returns::Void) { format!("{}[]", if one.contains(' ') && !one.starts_with('{') && !one.starts_with("Database") { format!("({one})") } else { one }) } else { one };
                    members.push(format!("{{ Args: {args}; Returns: {returns} }}"));
                }
                out += &format!("      {}:\n", prop(name));
                for m in members {
                    out += &format!("        | {m}\n");
                }
            }
            out += "    }\n";
        }
        // enums
        let es: Vec<_> = enums.iter().filter(|((sc, _), _)| sc == schema).collect();
        if es.is_empty() {
            out += "    Enums: {\n      [_ in never]: never\n    }\n";
        } else {
            out += "    Enums: {\n";
            for ((_, name), values) in es {
                let v: Vec<String> = values.iter().map(|v| q(v)).collect();
                out += &format!("      {}: {}\n", prop(name), if v.is_empty() { "never".into() } else { v.join(" | ") });
            }
            out += "    }\n";
        }
        out += "    CompositeTypes: {\n      [_ in never]: never\n    }\n  }\n";
    }
    out += "}\n";
    let first = schemas.first().map(String::as_str).unwrap_or("public");
    out += &format!(
        "\ntype DefaultSchema = Database[{f}]\n\n\
         export type Tables<T extends keyof (DefaultSchema[\"Tables\"] & DefaultSchema[\"Views\"])> =\n  (DefaultSchema[\"Tables\"] & DefaultSchema[\"Views\"])[T] extends {{ Row: infer R }} ? R : never\n\
         export type TablesInsert<T extends keyof DefaultSchema[\"Tables\"]> = DefaultSchema[\"Tables\"][T] extends {{ Insert: infer I }} ? I : never\n\
         export type TablesUpdate<T extends keyof DefaultSchema[\"Tables\"]> = DefaultSchema[\"Tables\"][T] extends {{ Update: infer U }} ? U : never\n\
         export type Enums<T extends keyof DefaultSchema[\"Enums\"]> = DefaultSchema[\"Enums\"][T]\n",
        f = q(first)
    );
    out
}

/// The enums of `schemas` and their values, in order. None found (or an engine without `pg_enum`) is an empty map.
async fn enums_of(app: &App, schemas: &[String]) -> BTreeMap<(String, String), Vec<String>> {
    let mut out: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let Ok(c) = app.db.conn().await else { return out };
    let rows = c
        .query(
            "select n.nspname::text, t.typname::text, e.enumlabel::text from pg_catalog.pg_enum e \
             join pg_catalog.pg_type t on t.oid = e.enumtypid join pg_catalog.pg_namespace n on n.oid = t.typnamespace \
             where n.nspname = any($1) order by n.nspname, t.typname, e.enumsortorder",
            &[&schemas],
        )
        .await;
    match rows {
        Ok(rows) => {
            for r in rows {
                out.entry((r.get(0), r.get(1))).or_default().push(r.get(2));
            }
        }
        Err(e) => tracing::warn!("reading enums for types: {}", fb_db::sql_words(&e)),
    }
    out
}

async fn types(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(f) = service(&app, &h).await {
        return f.into_response();
    }
    match q.get("lang").map(String::as_str).unwrap_or("typescript") {
        "typescript" | "ts" => {}
        other => return Fail::bad(format!("lang: typescript (not {other})")).into_response(),
    }
    let served = app.rest.schemas().to_vec();
    let schemas: Vec<String> = match q.get("schemas").filter(|s| !s.trim().is_empty()) {
        Some(list) => {
            let asked: Vec<String> = list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if let Some(no) = asked.iter().find(|s| !served.contains(s)) {
                return Fail::bad(format!("schemas: {no} isn't served (the REST API serves {})", served.join(", "))).into_response();
            }
            asked
        }
        None => served,
    };
    if let Err(e) = app.rest.reload().await {
        tracing::warn!("reloading the schema for types: {}", e.message);
    }
    let s = match app.rest.schema().await {
        Ok(s) => s,
        Err(e) => return Fail::new(StatusCode::SERVICE_UNAVAILABLE, "database", e.message).into_response(),
    };
    let enums = enums_of(&app, &schemas).await;
    let text = typescript(&s, &schemas, &enums);
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fb_rest::schema::{Arg, Column, Fk, Function, Returns, Schema, Table};

    fn col(name: &str, ty: &str, nullable: bool, has_default: bool) -> Column {
        Column { name: name.into(), ty: ty.into(), nullable, has_default, generated: false }
    }

    #[test]
    fn versions_and_names() {
        assert!(version_ok("20261205120000") && version_ok("1") && !version_ok("") && !version_ok("12a") && !version_ok(&"1".repeat(33)));
        assert!(name_ok("add_todos") && name_ok("x-1") && !name_ok("a b") && !name_ok(""));
        let mut v = vec!["10", "9", "0002", "20261205120000"];
        v.sort_by(|a, b| by_version(a, b));
        assert_eq!(v, vec!["0002", "9", "10", "20261205120000"]);
        assert_eq!(checksum("select 1").len(), 64);
    }

    #[test]
    fn types_read_like_supabases() {
        let mut s = Schema { tables: Default::default(), fks: vec![], functions: Default::default() };
        s.tables.insert(
            ("public".into(), "todos".into()),
            Table {
                schema: "public".into(),
                name: "todos".into(),
                view: false,
                columns: vec![
                    col("id", "bigint", false, true),
                    col("title", "text", false, false),
                    col("done", "boolean", true, true),
                    col("tags", "text[]", true, false),
                    col("mood", "\"mood\"", false, false),
                    col("meta", "jsonb", true, false),
                    col("owner", "uuid", false, false),
                    col("odd name", "timestamp with time zone", false, true),
                ],
                pk: vec!["id".into()],
            },
        );
        s.tables.insert(
            ("public".into(), "open_todos".into()),
            Table { schema: "public".into(), name: "open_todos".into(), view: true, columns: vec![col("id", "bigint", true, false)], pk: vec![] },
        );
        s.fks.push(Fk {
            name: "todos_owner_fkey".into(),
            schema: "public".into(),
            table: "todos".into(),
            column: "owner".into(),
            ref_schema: "public".into(),
            ref_table: "people".into(),
            ref_column: "id".into(),
        });
        s.functions.insert(
            ("public".into(), "add".into()),
            vec![
                Function {
                    schema: "public".into(),
                    name: "add".into(),
                    args: vec![Arg { name: "a".into(), ty: Some("integer".into()), has_default: false }, Arg { name: "b".into(), ty: Some("integer".into()), has_default: true }],
                    returns: Returns::Scalar("integer".into()),
                    set: false,
                    read_only: true,
                },
            ],
        );
        s.functions.insert(
            ("public".into(), "mine".into()),
            vec![Function { schema: "public".into(), name: "mine".into(), args: vec![], returns: Returns::Table("public".into(), "todos".into()), set: true, read_only: true }],
        );
        let mut enums = BTreeMap::new();
        enums.insert(("public".to_string(), "mood".to_string()), vec!["happy".to_string(), "sad".to_string()]);
        let t = typescript(&s, &["public".into()], &enums);
        for want in [
            "export type Database = {",
            "  public: {",
            "      todos: {",
            "          id: number\n",
            "          title: string\n",
            "          done: boolean | null\n",
            "          tags: string[] | null\n",
            "          mood: Database[\"public\"][\"Enums\"][\"mood\"]\n",
            "          meta: Json | null\n",
            "          \"odd name\": string\n",
            "          id?: number\n",
            "          title?: string\n",
            "        Relationships: [",
            "            foreignKeyName: \"todos_owner_fkey\"",
            "            referencedRelation: \"people\"",
            "    Views: {\n      open_todos: {",
            "      add:\n        | { Args: { a: number; b?: number }; Returns: number }",
            "      mine:\n        | { Args: Record<PropertyKey, never>; Returns: Database[\"public\"][\"Tables\"][\"todos\"][\"Row\"][] }",
            "      mood: \"happy\" | \"sad\"",
            "export type Tables<",
        ] {
            assert!(t.contains(want), "missing {want:?} in:\n{t}");
        }
        // Insert: a column with neither a default nor null is required
        let insert = &t[t.find("Insert: {").unwrap()..t.find("Update: {").unwrap()];
        assert!(insert.contains("          title: string\n") && insert.contains("          id?: number\n"), "{insert}");
        assert_eq!(t.matches('{').count(), t.matches('}').count(), "balanced:\n{t}");
    }
}
