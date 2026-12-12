//! The REST API at `/rest/v1`, PostgREST-compatible enough for supabase-js: `GET`, `POST` (insert, upsert),
//! `PATCH` and `DELETE` on `/rest/v1/<table>`, with filters, ordering, paging, counts and embedded tables
//! at any depth (see `query`); and `GET`/`POST` on `/rest/v1/rpc/<function>`, which calls a function of a served schema
//! with named arguments (see `rpc`).
//!
//! Every request runs in a transaction as the caller's database role (`set local role`): `anon` for the anon key
//! alone, `authenticated` for a signed-in person, `service_role` for the service key (which bypasses row-level
//! security). The caller's token claims are in `request.jwt.claims`, read by `auth.uid()`, `auth.role()` and
//! `auth.jwt()` in policies. So what a caller may do is what the database's grants and policies say, nothing else:
//! a new table is closed to anon and authenticated until it is granted to them.

pub mod error;
pub mod query;
pub mod schema;
pub mod sql;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use fb_auth::{Auth, Caller, Role};
use fb_core::RestConfig;
use fb_db::Db;
use error::{Res, RestError};
use query::Query;
use schema::{Function, Schema, Table};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};

pub const PREFIX: &str = "/rest/v1";

/// The database roles requests run as.
pub const ROLES: [&str; 3] = ["anon", "authenticated", "service_role"];

/// How long the schema cache is trusted before it is read again; a name it doesn't know reloads it sooner.
const SCHEMA_LIFE: Duration = Duration::from_secs(30);
/// At most one reload this often, however many unknown names arrive.
const RELOAD_GAP: Duration = Duration::from_millis(500);
/// After a read of the catalog fails, the next isn't tried before this (the cached schema is used meanwhile).
const RETRY_AFTER: Duration = Duration::from_secs(5);

/// The schema cache.
///
/// - Fresh (read less than `SCHEMA_LIFE` ago): used as it is.
/// - Stale: still used at once, while one read in the background replaces it (stale-while-revalidate), so a cache
///   expiring under load costs one catalog read, not one per request in flight.
/// - Never read (a cold start): callers wait for one read, shared by all of them.
/// - After a change (`reload`, DDL, migrations, a restore) or for a name it doesn't know (`find`): a read that began
///   after the ask, so what was just made is seen; asks that one read began after share it.
///
/// One read of the catalog runs at a time (`reading`). A failed read keeps the last schema and holds off the next
/// try for `RETRY_AFTER`, unless a caller needs one now (a change, or a cold start).
#[derive(Clone)]
pub struct Rest {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    cfg: RestConfig,
    schema: RwLock<Cached>,
    /// Held while the catalog is read; holds when the last read began (for `RELOAD_GAP`).
    reading: Mutex<Instant>,
    /// A background read is under way.
    refreshing: std::sync::atomic::AtomicBool,
    /// The last read that failed: when to try again, and why.
    failed: std::sync::Mutex<Option<(Instant, String)>>,
    /// Reads of the catalog started so far.
    loads: std::sync::atomic::AtomicU64,
    /// This cache's own name, for the test points around its reads (`fb_core::fault`).
    id: String,
}

#[derive(Clone)]
struct Cached {
    schema: Arc<Schema>,
    /// When the read that made it began: it saw every change made before then.
    at: Instant,
    /// False until a read has succeeded.
    loaded: bool,
}

/// What a read of the catalog must give.
#[derive(Clone, Copy)]
enum Need {
    /// Any schema at all (a cold start).
    Any,
    /// One read that began at or after this.
    Since(Instant),
}

impl Rest {
    pub fn new(db: Db, auth: Auth, cfg: RestConfig) -> Rest {
        let old = Instant::now() - SCHEMA_LIFE * 2;
        Rest {
            inner: Arc::new(Inner {
                db,
                auth,
                cfg,
                schema: RwLock::new(Cached { schema: Arc::new(Schema::default()), at: old, loaded: false }),
                reading: Mutex::new(old),
                refreshing: std::sync::atomic::AtomicBool::new(false),
                failed: std::sync::Mutex::new(None),
                loads: std::sync::atomic::AtomicU64::new(0),
                id: fb_core::id("rest"),
            }),
        }
    }

    /// Reads of the catalog started so far (tests and metrics).
    pub fn schema_loads(&self) -> u64 {
        self.inner.loads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a background read of the catalog is under way.
    pub fn schema_refreshing(&self) -> bool {
        self.inner.refreshing.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The `fb_core::fault` point each read of this cache's catalog passes (`pause` holds it, `fail` fails it).
    #[doc(hidden)]
    pub fn schema_load_point(&self) -> String {
        format!("rest.schema_load:{}", self.inner.id)
    }

    /// Makes the cache `by` older (stale sooner), for tests.
    #[doc(hidden)]
    pub async fn age_schema_for_test(&self, by: Duration) {
        let mut c = self.inner.schema.write().await;
        c.at = c.at.checked_sub(by).unwrap_or(c.at);
    }

    /// Forgets the cache as if never read (a cold start), for tests.
    #[doc(hidden)]
    pub async fn forget_schema_for_test(&self) {
        let mut c = self.inner.schema.write().await;
        *c = Cached { schema: Arc::new(Schema::default()), at: Instant::now() - SCHEMA_LIFE * 2, loaded: false };
        *self.inner.failed.lock().unwrap() = None;
    }

    pub fn db(&self) -> &Db {
        &self.inner.db
    }

    pub fn auth(&self) -> &Auth {
        &self.inner.auth
    }

    pub fn schemas(&self) -> &[String] {
        &self.inner.cfg.schemas
    }

    /// The most rows one read gives back (`rest.max_rows`).
    pub fn max_rows(&self) -> u64 {
        self.inner.cfg.max_rows
    }

    /// Makes the roles requests run as, if missing, and lets this connection's user act as them; then grants the
    /// served schemas' use to them and every table in them to `service_role`. Run at start.
    pub async fn prepare(&self) -> Result<(), String> {
        let c = self.inner.db.conn().await.map_err(|e| e.to_string())?;
        let words = |e: &fb_db::tokio_postgres::Error| fb_db::sql_words(e);
        for r in ROLES {
            let have = c
                .query_opt("select 1 from pg_roles where rolname = $1", &[&r])
                .await
                .map_err(|e| words(&e))?
                .is_some();
            if have {
                continue;
            }
            let bypass = if r == "service_role" { " bypassrls" } else { "" };
            let made = c.batch_execute(&format!("create role {r} nologin{bypass}")).await;
            let made = match made {
                Err(e) if r == "service_role" && e.code().is_some_and(|c| c.code() == "42501") => {
                    tracing::warn!(
                        "this database user can't give service_role bypassrls: it is made without, so policies apply \
                         to the service key too (a superuser can run: alter role service_role bypassrls)"
                    );
                    c.batch_execute("create role service_role nologin").await
                }
                m => m,
            };
            if let Err(e) = made {
                // made by another process just now
                if !e.code().is_some_and(|c| c.code() == "42710" || c.code() == "23505") {
                    return Err(format!(
                        "making database role {r}: {} (give this user CREATEROLE, or run as a superuser: \
                         create role anon nologin; create role authenticated nologin; \
                         create role service_role nologin bypassrls; grant anon, authenticated, service_role to <user>)",
                        words(&e)
                    ));
                }
            }
        }
        let grant = "grant anon, authenticated, service_role to current_user";
        if let Err(e) = c.batch_execute(grant).await {
            tracing::warn!("{grant}: {} (requests may fail to take their role)", words(&e));
        }
        let mut sql = vec![
            "grant usage on schema auth to anon, authenticated, service_role".to_string(),
            "grant execute on function auth.uid(), auth.role(), auth.jwt() to anon, authenticated, service_role".to_string(),
        ];
        for s in &self.inner.cfg.schemas {
            let s = schema::ident(s);
            sql.push(format!("create schema if not exists {s}"));
            sql.push(format!("grant usage on schema {s} to anon, authenticated, service_role"));
            sql.push(format!("grant all on all tables in schema {s} to service_role"));
            sql.push(format!("alter default privileges in schema {s} grant all on tables to service_role"));
            // a serial or identity column's default needs its sequence
            sql.push(format!("grant usage, select on all sequences in schema {s} to service_role"));
            sql.push(format!("alter default privileges in schema {s} grant usage, select on sequences to service_role"));
        }
        for q in sql {
            if let Err(e) = c.batch_execute(&q).await {
                tracing::warn!("{q}: {}", words(&e));
            }
        }
        drop(c);
        self.reload().await.map_err(|e| e.message)?;
        Ok(())
    }

    /// Reads the schema again: what it gives saw every change made before this was called (after DDL, migrations or
    /// a restore). Calls at once share one read.
    pub async fn reload(&self) -> Res<Arc<Schema>> {
        self.load(Need::Since(Instant::now()), false).await
    }

    /// The schema cache: as it is while fresh; while stale, as it is too, with one read in the background replacing
    /// it; on a cold start, after one read shared by every caller.
    pub async fn schema(&self) -> Res<Arc<Schema>> {
        let c = self.inner.schema.read().await.clone();
        if !c.loaded {
            return self.load(Need::Any, false).await;
        }
        if c.at.elapsed() >= SCHEMA_LIFE {
            self.refresh_in_background();
        }
        Ok(c.schema)
    }

    /// Starts one background read of the catalog, unless one is under way or the last failed a moment ago.
    fn refresh_in_background(&self) {
        use std::sync::atomic::Ordering;
        if self.retry_wait().is_some() {
            return;
        }
        if self.inner.refreshing.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let since = Instant::now();
            if let Err(e) = me.load(Need::Since(since), false).await {
                tracing::warn!("reading the schema again: {} (the cached schema is used meanwhile)", e.message);
            }
            me.inner.refreshing.store(false, Ordering::SeqCst);
        });
    }

    /// How long until a failed read may be tried again, if one failed lately.
    fn retry_wait(&self) -> Option<Duration> {
        let f = self.inner.failed.lock().unwrap();
        f.as_ref().and_then(|(at, _)| at.checked_duration_since(Instant::now())).filter(|d| !d.is_zero())
    }

    /// One read of the catalog at a time. A caller whose need a read already met (made while it waited) takes that
    /// one; else it reads, `RELOAD_GAP` after the last read began when `gap` (asks for names nobody knows).
    async fn load(&self, need: Need, gap: bool) -> Res<Arc<Schema>> {
        use std::sync::atomic::Ordering;
        let mut last = self.inner.reading.lock().await;
        let c = self.inner.schema.read().await.clone();
        let met = match need {
            Need::Any => c.loaded,
            Need::Since(t) => c.loaded && c.at >= t,
        };
        if met {
            return Ok(c.schema);
        }
        // a cold start while the catalog keeps failing: the last error, not a read per caller
        if matches!(need, Need::Any)
            && self.retry_wait().is_some()
            && let Some((_, why)) = self.inner.failed.lock().unwrap().clone()
        {
            return Err(RestError::internal(why));
        }
        if gap {
            let wait = RELOAD_GAP.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        let began = Instant::now();
        *last = began;
        self.inner.loads.fetch_add(1, Ordering::SeqCst);
        let point = self.schema_load_point();
        fb_core::fault::paused(&point).await;
        let read = if fb_core::fault::failed(&point) {
            Err("the schema read failed (a test made it fail)".to_string())
        } else {
            schema::load(&self.inner.db, &self.inner.cfg.schemas).await.map_err(|e| e.to_string())
        };
        match read {
            Ok(s) => {
                let s = Arc::new(s);
                *self.inner.schema.write().await = Cached { schema: s.clone(), at: began, loaded: true };
                *self.inner.failed.lock().unwrap() = None;
                Ok(s)
            }
            Err(e) => {
                *self.inner.failed.lock().unwrap() = Some((Instant::now() + RETRY_AFTER, e.clone()));
                Err(RestError::internal(e))
            }
        }
    }

    /// The table `schema.name`, reading the schema again (at most every `RELOAD_GAP`) if it isn't known.
    pub async fn table(&self, schema_name: &str, name: &str) -> Res<(Arc<Schema>, Table)> {
        let (s, t) = self.find(|s| s.table(schema_name, name).cloned()).await?;
        let t = t.ok_or_else(|| RestError::no_table(schema_name, name))?;
        Ok((s, t))
    }

    /// The functions named `schema.name` (more than one if overloaded), read again like `table` if there are none.
    pub async fn functions(&self, schema_name: &str, name: &str) -> Res<(Arc<Schema>, Vec<Function>)> {
        let (s, f) = self.find(|s| Some(s.functions(schema_name, name).to_vec()).filter(|f| !f.is_empty())).await?;
        let f = f.ok_or_else(|| {
            RestError::new(StatusCode::NOT_FOUND, "PGRST202", format!("there is no function {schema_name}.{name}"))
                .hint("functions are found in the served schemas; one made a moment ago is found on the next call")
        })?;
        Ok((s, f))
    }

    /// What `look` finds in the schema cache, reading it again (at most every `RELOAD_GAP`) if it finds nothing.
    async fn find<T>(&self, look: impl Fn(&Schema) -> Option<T>) -> Res<(Arc<Schema>, Option<T>)> {
        let s = self.schema().await?;
        if let Some(x) = look(&s) {
            return Ok((s, Some(x)));
        }
        // A read that began after the ask, so a table made a moment ago is always found; at most one per RELOAD_GAP,
        // shared by every ask it began after, so a flood of bad names can't hammer the catalog.
        let s = self.load(Need::Since(Instant::now()), true).await?;
        let x = look(&s);
        Ok((s, x))
    }

    /// Runs `sql` in a transaction as `caller` (their role, their claims): its rows, or the number it changed.
    pub async fn run(&self, caller: &Caller, sql: &str, params: &[String], rows: bool) -> Result<Ran, RunError> {
        self.run_checked(caller, sql, params, rows, |_| Ok(())).await
    }

    /// `run`, committing only if `check` passes on the result (else the transaction is rolled back).
    pub async fn run_checked(
        &self,
        caller: &Caller,
        sql: &str,
        params: &[String],
        rows: bool,
        check: impl FnOnce(&Ran) -> Result<(), RestError>,
    ) -> Result<Ran, RunError> {
        let mut c = self.inner.db.conn().await.map_err(RunError::Db)?;
        let tx = c.transaction().await?;
        let (role, claims) = role_and_claims(caller);
        tx.batch_execute(&format!("set local role {role}")).await?;
        tx.execute("select set_config('request.jwt.claims', $1, true)", &[&claims]).await?;
        let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn fb_db::tokio_postgres::types::ToSql + Sync)).collect();
        let out = if rows { Ran::Rows(tx.query(sql, &refs).await?) } else { Ran::Count(tx.execute(sql, &refs).await?) };
        check(&out).map_err(RunError::Refused)?; // dropping `tx` rolls it back
        tx.commit().await?;
        Ok(out)
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route(&format!("{PREFIX}/"), get(root))
            .route(&format!("{PREFIX}/{{table}}"), get(read).post(create).patch(change).delete(remove))
            .route(&format!("{PREFIX}/rpc/{{function}}"), get(rpc_get).post(rpc_post))
            .with_state(self.clone())
            .layer(axum::middleware::from_fn_with_state(self.inner.auth.clone(), fb_auth::cors))
    }
}

/// What `Rest::run` gives back.
pub enum Ran {
    Rows(Vec<fb_db::tokio_postgres::Row>),
    Count(u64),
}

/// Why `Rest::run` failed: the database refused the statement, or there was no connection to run it on.
#[derive(Debug)]
pub enum RunError {
    Sql(fb_db::tokio_postgres::Error),
    Db(fb_db::DbError),
    /// The statement ran but its result was refused, and nothing was kept.
    Refused(RestError),
}

impl From<fb_db::tokio_postgres::Error> for RunError {
    fn from(e: fb_db::tokio_postgres::Error) -> Self {
        RunError::Sql(e)
    }
}

impl RunError {
    /// The answer to the caller.
    pub fn rest(&self, role: Role) -> RestError {
        match self {
            RunError::Sql(e) => RestError::from_sql(e, role),
            RunError::Db(e) => RestError::internal(e),
            RunError::Refused(e) => e.clone(),
        }
    }
}

/// The role a caller's requests run as, and the claims `request.jwt.claims` holds.
pub fn role_and_claims(caller: &Caller) -> (&'static str, String) {
    match caller.role {
        Role::Anon => ("anon", json!({"role": "anon"}).to_string()),
        Role::Authenticated => ("authenticated", caller.claims.to_string()),
        Role::Service => ("service_role", json!({"role": "service_role"}).to_string()),
    }
}

/// The schema a request is for: `Accept-Profile` (reads) or `Content-Profile` (writes), else the first served.
fn profile(rest: &Rest, h: &HeaderMap, write: bool) -> Res<String> {
    let name = if write { "content-profile" } else { "accept-profile" };
    match h.get(name).and_then(|v| v.to_str().ok()).map(str::trim) {
        None | Some("") => Ok(rest.inner.cfg.schemas[0].clone()),
        Some(s) if rest.inner.cfg.schemas.iter().any(|x| x == s) => Ok(s.to_string()),
        Some(s) => Err(RestError::new(
            StatusCode::NOT_ACCEPTABLE,
            "PGRST106",
            format!("schema {s} is not served: use one of {}", rest.inner.cfg.schemas.join(", ")),
        )),
    }
}

/// `Prefer`'s settings, e.g. `return=representation, count=exact`.
struct Prefer {
    rows: bool,
    count: bool,
    conflict: sql::Conflict,
}

fn prefer(h: &HeaderMap) -> Prefer {
    let mut p = Prefer { rows: false, count: false, conflict: sql::Conflict::Error };
    for v in h.get_all("prefer").iter().filter_map(|v| v.to_str().ok()) {
        for part in v.split(',').map(str::trim) {
            match part {
                "return=representation" => p.rows = true,
                "return=minimal" | "return=headers-only" => p.rows = false,
                "count=exact" | "count=planned" | "count=estimated" => p.count = true,
                "resolution=merge-duplicates" => p.conflict = sql::Conflict::Merge,
                "resolution=ignore-duplicates" => p.conflict = sql::Conflict::Ignore,
                _ => {}
            }
        }
    }
    p
}

/// Whether the caller asked for one object, not an array (`Accept: application/vnd.pgrst.object+json`).
fn single(h: &HeaderMap) -> bool {
    h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("vnd.pgrst.object"))
}

/// `Range: 0-9` (or `items=0-9`): (offset, limit).
fn range(h: &HeaderMap) -> Res<Option<(u64, Option<u64>)>> {
    let Some(r) = h.get(header::RANGE).and_then(|v| v.to_str().ok()) else { return Ok(None) };
    let r = r.trim().trim_start_matches("items=");
    let (a, b) = r.split_once('-').ok_or_else(|| RestError::parse(format!("Range {r:?}: write 0-9")))?;
    let from: u64 = a.trim().parse().map_err(|_| RestError::parse(format!("Range {r:?}: write 0-9")))?;
    let to = match b.trim() {
        "" => None,
        b => Some(b.parse::<u64>().map_err(|_| RestError::parse(format!("Range {r:?}: write 0-9")))?),
    };
    if to.is_some_and(|t| t < from) {
        return Err(RestError::new(StatusCode::RANGE_NOT_SATISFIABLE, "PGRST103", "the range ends before it starts"));
    }
    Ok(Some((from, to.map(|t| t - from + 1))))
}

async fn who(rest: &Rest, h: &HeaderMap) -> Res<Caller> {
    rest.inner.auth.caller(h).await.map_err(RestError::from_auth)
}

/// The JSON array text in the first column of the first row.
fn json_text(ran: Ran) -> String {
    match ran {
        Ran::Rows(r) => r.first().map(|r| r.get::<_, String>(0)).unwrap_or_else(|| "[]".into()),
        Ran::Count(_) => "[]".into(),
    }
}

fn one_row_error(n: usize) -> RestError {
    RestError::new(StatusCode::NOT_ACCEPTABLE, "PGRST116", format!("one row was asked for and {n} matched"))
}

fn respond(status: StatusCode, body: String, single_obj: bool, range: Option<String>) -> Res<Response> {
    let body = if single_obj {
        let v: Value = serde_json::from_str(&body).map_err(RestError::internal)?;
        match v {
            Value::Array(mut a) if a.len() == 1 => a.remove(0).to_string(),
            Value::Array(a) => return Err(one_row_error(a.len())),
            other => other.to_string(),
        }
    } else {
        body
    };
    let mut r = (status, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], body).into_response();
    if let Some(cr) = range.and_then(|x| HeaderValue::from_str(&x).ok()) {
        r.headers_mut().insert(header::CONTENT_RANGE, cr);
    }
    Ok(r)
}

/// `GET /rest/v1/`: the served tables and views, their columns and keys.
async fn root(State(rest): State<Rest>, h: HeaderMap) -> Res<Json<Value>> {
    who(&rest, &h).await?;
    // read afresh: this is where a client looks for the table it just made
    let s = rest.reload().await?;
    let tables: Vec<Value> = s
        .tables
        .values()
        .map(|t| {
            json!({
                "schema": t.schema, "name": t.name, "view": t.view, "primary_key": t.pk,
                "columns": t.columns.iter().map(|c| json!({"name": c.name, "type": c.ty, "nullable": c.nullable, "default": c.has_default})).collect::<Vec<_>>(),
            })
        })
        .collect();
    let functions: Vec<Value> = s
        .functions
        .values()
        .flatten()
        .map(|f| {
            let returns = match &f.returns {
                schema::Returns::Void => json!("void"),
                schema::Returns::Scalar(t) => json!(t),
                schema::Returns::Table(ts, tn) => json!({ "table": format!("{ts}.{tn}") }),
                schema::Returns::Columns(c) => json!({ "columns": c.iter().map(|c| json!({"name": c.name, "type": c.ty})).collect::<Vec<_>>() }),
            };
            json!({
                "schema": f.schema, "name": f.name, "set": f.set, "read_only": f.read_only, "returns": returns,
                "args": f.args.iter().map(|a| json!({"name": a.name, "type": a.ty, "default": a.has_default})).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({ "tables": tables, "functions": functions })))
}

async fn read(State(rest): State<Rest>, Path(table): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let q = Query::parse(raw.as_deref()).map_err(RestError::parse)?;
    let s = profile(&rest, &h, false)?;
    let (schema, t) = rest.table(&s, &table).await?;
    let max = rest.inner.cfg.max_rows;
    let (mut offset, mut limit) = (q.offset.unwrap_or(0), q.limit);
    if let Some((from, n)) = range(&h)? {
        offset = from;
        limit = match (limit, n) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let limit = limit.unwrap_or(max).min(max);
    let p = prefer(&h);
    let (st, count) = sql::read(&schema, &t, &q, limit, offset, p.count)?;
    let body = json_text(rest.run(&caller, &st.sql, &st.params, true).await.map_err(|e| e.rest(caller.role))?);
    let total = match count {
        Some(c) => match rest.run(&caller, &c.sql, &c.params, true).await.map_err(|e| e.rest(caller.role))? {
            Ran::Rows(r) => r.first().map(|r| r.get::<_, i64>(0).to_string()),
            Ran::Count(_) => None,
        },
        None => None,
    };
    let n = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.as_array().map(|a| a.len() as u64)).unwrap_or(0);
    let total = total.unwrap_or_else(|| "*".into());
    let cr = if n == 0 { format!("*/{total}") } else { format!("{offset}-{}/{total}", offset + n - 1) };
    respond(StatusCode::OK, body, single(&h), Some(cr))
}

fn body_json(body: &Bytes) -> Res<Value> {
    if body.is_empty() {
        return Err(RestError::parse("the body is empty: send JSON"));
    }
    serde_json::from_slice(body).map_err(|e| RestError::parse(format!("the body is not JSON: {e}")))
}

/// A write's answer: its rows if asked for (`Prefer: return=representation`), else none.
async fn wrote(rest: &Rest, caller: &Caller, st: sql::Stmt, rows: bool, status: StatusCode, h: &HeaderMap) -> Res<Response> {
    // a write asked to give one object keeps nothing unless it changed exactly one row
    let one = single(h);
    let ran = rest
        .run_checked(caller, &st.sql, &st.params, rows, |ran| {
            if !one {
                return Ok(());
            }
            let n = match ran {
                Ran::Count(n) => *n as usize,
                Ran::Rows(r) => {
                    let body = r.first().map(|r| r.get::<_, String>(0)).unwrap_or_else(|| "[]".into());
                    serde_json::from_str::<Value>(&body).ok().and_then(|v| v.as_array().map(|a| a.len())).unwrap_or(0)
                }
            };
            if n == 1 { Ok(()) } else { Err(one_row_error(n)) }
        })
        .await
        .map_err(|e| e.rest(caller.role))?;
    if rows {
        let body = json_text(ran);
        let n = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.as_array().map(|a| a.len())).unwrap_or(0);
        let cr = if n == 0 { "*/*".to_string() } else { format!("0-{}/*", n - 1) };
        respond(status, body, single(h), Some(cr))
    } else {
        let n = match ran {
            Ran::Count(n) => n,
            Ran::Rows(r) => r.len() as u64,
        };
        let cr = if n == 0 { "*/*".to_string() } else { format!("0-{}/*", n - 1) };
        let mut r = StatusCode::from_u16(if status == StatusCode::CREATED { 201 } else { 204 })
            .unwrap_or(StatusCode::NO_CONTENT)
            .into_response();
        if let Ok(v) = HeaderValue::from_str(&cr) {
            r.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        Ok(r)
    }
}

async fn create(State(rest): State<Rest>, Path(table): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap, body: Bytes) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let q = Query::parse(raw.as_deref()).map_err(RestError::parse)?;
    let s = profile(&rest, &h, true)?;
    let (schema, t) = rest.table(&s, &table).await?;
    let v = body_json(&body)?;
    let p = prefer(&h);
    let Some(st) = sql::insert(&schema, &t, &q, &v, p.conflict, p.rows)? else {
        return respond(StatusCode::CREATED, "[]".into(), false, Some("*/*".into()));
    };
    wrote(&rest, &caller, st, p.rows, StatusCode::CREATED, &h).await
}

async fn change(State(rest): State<Rest>, Path(table): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap, body: Bytes) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let q = Query::parse(raw.as_deref()).map_err(RestError::parse)?;
    let s = profile(&rest, &h, true)?;
    let (schema, t) = rest.table(&s, &table).await?;
    let v = body_json(&body)?;
    let p = prefer(&h);
    no_limit(&q)?;
    let st = sql::update(&schema, &t, &q, &v, p.rows)?;
    wrote(&rest, &caller, st, p.rows, StatusCode::OK, &h).await
}

/// Updates and deletes change every row their filters match: a `limit` or `offset` is refused, never ignored.
fn no_limit(q: &Query) -> Res<()> {
    if q.limit.is_some() || q.offset.is_some() {
        return Err(RestError::parse("limit and offset don't apply to updates and deletes: narrow the filters instead"));
    }
    Ok(())
}

async fn remove(State(rest): State<Rest>, Path(table): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let q = Query::parse(raw.as_deref()).map_err(RestError::parse)?;
    let s = profile(&rest, &h, true)?;
    let (schema, t) = rest.table(&s, &table).await?;
    let p = prefer(&h);
    no_limit(&q)?;
    let st = sql::delete(&schema, &t, &q, p.rows)?;
    wrote(&rest, &caller, st, p.rows, StatusCode::OK, &h).await
}

// ---- rpc ----

/// The one of `fs` that `given` (argument names) calls: every name is one of its arguments and every argument without
/// a default is given. More than one fits: 300, as PostgREST answers; none: 404, naming what each takes.
fn pick<'a>(fs: &'a [Function], given: &[&str]) -> Res<&'a Function> {
    let fits: Vec<&Function> = fs
        .iter()
        .filter(|f| {
            given.iter().all(|g| f.args.iter().any(|a| a.name == *g)) && f.args.iter().all(|a| a.has_default || given.contains(&a.name.as_str()))
        })
        .collect();
    match fits.as_slice() {
        [f] => Ok(f),
        [] => {
            let takes: Vec<String> = fs
                .iter()
                .map(|f| {
                    let a: Vec<String> = f
                        .args
                        .iter()
                        .map(|a| {
                            let n = if a.name.is_empty() { "(unnamed)" } else { &a.name };
                            if a.has_default { format!("{n}?") } else { n.to_string() }
                        })
                        .collect();
                    format!("{}({})", f.name, a.join(", "))
                })
                .collect();
            Err(RestError::new(
                StatusCode::NOT_FOUND,
                "PGRST202",
                format!("no function {}.{} takes the arguments ({})", fs[0].schema, fs[0].name, given.join(", ")),
            )
            .hint(format!("it takes {} (? marks one that has a default)", takes.join(" or "))))
        }
        _ => Err(RestError::new(
            StatusCode::MULTIPLE_CHOICES,
            "PGRST203",
            format!("more than one {} takes the arguments ({})", fs[0].name, given.join(", ")),
        )
        .hint("give the arguments that tell them apart, or rename one")),
    }
}

/// Calls `f` with `args` and answers: its rows (an array, paged like a table's), its one value, or 204 if void.
async fn rpc(rest: &Rest, caller: &Caller, schema: &Schema, f: &Function, args: Vec<(String, Value)>, q: &Query, h: &HeaderMap) -> Res<Response> {
    let texts: Vec<(String, Option<String>)> = args
        .into_iter()
        .map(|(n, v)| {
            let ty = f.args.iter().find(|a| a.name == n).and_then(|a| a.ty.clone());
            let t = sql::arg_text(&v, ty.as_deref());
            (n, t)
        })
        .collect();
    let max = rest.inner.cfg.max_rows;
    let (mut offset, mut limit) = (q.offset.unwrap_or(0), q.limit);
    if let Some((from, n)) = range(h)? {
        offset = from;
        limit = match (limit, n) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let limit = limit.unwrap_or(max).min(max);
    let p = prefer(h);
    let (st, count) = sql::call(schema, f, &texts, q, limit, offset, p.count && f.set)?;
    let body = json_text(rest.run(caller, &st.sql, &st.params, true).await.map_err(|e| e.rest(caller.role))?);
    if f.returns == schema::Returns::Void {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if !f.set {
        let v: Value = serde_json::from_str(&body).map_err(RestError::internal)?;
        let one = v.as_array().and_then(|a| a.first().cloned()).unwrap_or(Value::Null);
        return respond(StatusCode::OK, one.to_string(), false, None);
    }
    let total = match count {
        Some(c) => match rest.run(caller, &c.sql, &c.params, true).await.map_err(|e| e.rest(caller.role))? {
            Ran::Rows(r) => r.first().map(|r| r.get::<_, i64>(0).to_string()),
            Ran::Count(_) => None,
        },
        None => None,
    };
    let n = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.as_array().map(|a| a.len() as u64)).unwrap_or(0);
    let total = total.unwrap_or_else(|| "*".into());
    let cr = if n == 0 { format!("*/{total}") } else { format!("{offset}-{}/{total}", offset + n - 1) };
    respond(StatusCode::OK, body, single(h), Some(cr))
}

/// `GET /rest/v1/rpc/<function>?arg=value&...`: a `stable` or `immutable` function, its arguments in the query (the
/// rest of the query filters, orders and pages what it returns).
async fn rpc_get(State(rest): State<Rest>, Path(name): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let s = profile(&rest, &h, false)?;
    let (schema, fs) = rest.functions(&s, &name).await?;
    let names: Vec<&str> = fs.iter().flat_map(|f| f.args.iter().map(|a| a.name.as_str())).filter(|n| !n.is_empty()).collect();
    // (a block: the serializer isn't Send, so it can't live across an await)
    let (args, others) = {
        let mut args: Vec<(String, Value)> = vec![];
        let mut others = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in url::form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes()) {
            if names.contains(&k.as_ref()) {
                args.push((k.to_string(), Value::String(v.to_string())));
            } else {
                others.append_pair(&k, &v);
            }
        }
        (args, others.finish())
    };
    let q = Query::parse(Some(&others)).map_err(RestError::parse)?;
    let given: Vec<&str> = args.iter().map(|(n, _)| n.as_str()).collect();
    let f = pick(&fs, &given)?;
    if !f.read_only {
        return Err(RestError::new(StatusCode::METHOD_NOT_ALLOWED, "PGRST101", format!("{name} may change data: call it with POST"))
            .hint("only stable and immutable functions are called with GET"));
    }
    rpc(&rest, &caller, &schema, f, args, &q, &h).await
}

/// `POST /rest/v1/rpc/<function>`: its arguments are the body's keys (none: an empty body or `{}`). With
/// `Prefer: params=single-object`, the whole body is its one argument.
async fn rpc_post(State(rest): State<Rest>, Path(name): Path<String>, RawQuery(raw): RawQuery, h: HeaderMap, body: Bytes) -> Res<Response> {
    let caller = who(&rest, &h).await?;
    let q = Query::parse(raw.as_deref()).map_err(RestError::parse)?;
    let s = profile(&rest, &h, true)?;
    let (schema, fs) = rest.functions(&s, &name).await?;
    let v = if body.iter().all(u8::is_ascii_whitespace) { json!({}) } else { body_json(&body)? };
    let single_object = h
        .get_all("prefer")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.split(',').any(|p| p.trim() == "params=single-object"));
    let (f, args) = if single_object {
        let f = match fs.iter().filter(|f| f.args.len() == 1).collect::<Vec<_>>().as_slice() {
            [f] => *f,
            _ => return Err(RestError::parse(format!("params=single-object: {name} has to take exactly one argument"))),
        };
        (f, vec![(f.args[0].name.clone(), v)])
    } else {
        let Value::Object(o) = v else {
            return Err(RestError::parse("the body is one JSON object of the function's arguments by name"));
        };
        let given: Vec<&str> = o.keys().map(String::as_str).collect();
        let f = pick(&fs, &given)?;
        (f, o.into_iter().collect())
    };
    if single_object && f.args[0].name.is_empty() {
        return Err(RestError::parse(format!("{name}'s argument has no name, so it can't be passed: name it")));
    }
    rpc(&rest, &caller, &schema, f, args, &q, &h).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_preferences() {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_static("items=10-19"));
        assert_eq!(range(&h).unwrap(), Some((10, Some(10))));
        h.insert(header::RANGE, HeaderValue::from_static("5-"));
        assert_eq!(range(&h).unwrap(), Some((5, None)));
        h.insert(header::RANGE, HeaderValue::from_static("9-1"));
        assert!(range(&h).is_err());
        h.insert("prefer", HeaderValue::from_static("return=representation, count=exact,resolution=merge-duplicates"));
        let p = prefer(&h);
        assert!(p.rows && p.count && p.conflict == sql::Conflict::Merge);
    }

    #[test]
    fn calls_pick_by_argument_names() {
        let arg = |n: &str, d: bool| schema::Arg { name: n.into(), ty: Some("integer".into()), has_default: d };
        let f = |args: Vec<schema::Arg>| Function {
            schema: "public".into(),
            name: "f".into(),
            args,
            returns: schema::Returns::Void,
            set: false,
            read_only: false,
        };
        let fs = vec![f(vec![arg("a", false), arg("b", true)]), f(vec![arg("x", false)])];
        assert_eq!(pick(&fs, &["a"]).unwrap().args.len(), 2);
        assert_eq!(pick(&fs, &["a", "b"]).unwrap().args.len(), 2);
        assert_eq!(pick(&fs, &["x"]).unwrap().args[0].name, "x");
        let e = pick(&fs, &["b"]).unwrap_err();
        assert_eq!(e.status, StatusCode::NOT_FOUND);
        assert!(e.hint.as_deref().unwrap_or("").contains("f(a, b?) or f(x)"), "{e:?}");
        let both = vec![f(vec![arg("a", true)]), f(vec![arg("b", true)])];
        assert_eq!(pick(&both, &[]).unwrap_err().status, StatusCode::MULTIPLE_CHOICES);
        assert_eq!(sql::arg_text(&json!([1, 2]), Some("integer[]")).as_deref(), Some("{1,2}"));
        assert_eq!(sql::arg_text(&json!([["a\"b", null]]), Some("text[]")).as_deref(), Some("{{\"a\\\"b\",NULL}}"));
        assert_eq!(sql::arg_text(&json!([0.5, 1]), Some("vector")).as_deref(), Some("[0.5,1]"));
        assert_eq!(sql::arg_text(&json!({"k": 1}), Some("jsonb")).as_deref(), Some("{\"k\":1}"));
        assert_eq!(sql::arg_text(&json!("hi"), Some("text")).as_deref(), Some("hi"));
        assert_eq!(sql::arg_text(&Value::Null, Some("text")), None);
    }
}
