//! The REST API at `/rest/v1`, PostgREST-compatible enough for supabase-js: `GET`, `POST` (insert, upsert),
//! `PATCH` and `DELETE` on `/rest/v1/<table>`, with filters, ordering, paging, counts and one level of embedded
//! tables (see `query`).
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
use cb_auth::{Auth, Caller, Role};
use cb_core::RestConfig;
use cb_db::Db;
use error::{Res, RestError};
use query::Query;
use schema::{Schema, Table};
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

#[derive(Clone)]
pub struct Rest {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    cfg: RestConfig,
    schema: RwLock<(Arc<Schema>, Instant)>,
    reloading: Mutex<Instant>,
}

impl Rest {
    pub fn new(db: Db, auth: Auth, cfg: RestConfig) -> Rest {
        let old = Instant::now() - SCHEMA_LIFE * 2;
        Rest {
            inner: Arc::new(Inner {
                db,
                auth,
                cfg,
                schema: RwLock::new((Arc::new(Schema::default()), old)),
                reloading: Mutex::new(old),
            }),
        }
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

    /// Makes the roles requests run as, if missing, and lets this connection's user act as them; then grants the
    /// served schemas' use to them and every table in them to `service_role`. Run at start.
    pub async fn prepare(&self) -> Result<(), String> {
        let c = self.inner.db.conn().await.map_err(|e| e.to_string())?;
        let words = |e: &cb_db::tokio_postgres::Error| cb_db::sql_words(e);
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

    /// Reads the schema again now.
    pub async fn reload(&self) -> Res<Arc<Schema>> {
        let s = Arc::new(schema::load(&self.inner.db, &self.inner.cfg.schemas).await.map_err(RestError::internal)?);
        *self.inner.schema.write().await = (s.clone(), Instant::now());
        Ok(s)
    }

    /// The schema cache, read again if it is old.
    pub async fn schema(&self) -> Res<Arc<Schema>> {
        let (s, at) = self.inner.schema.read().await.clone();
        if at.elapsed() < SCHEMA_LIFE { Ok(s) } else { self.reload().await }
    }

    /// The table `schema.name`, reading the schema again (at most every `RELOAD_GAP`) if it isn't known.
    pub async fn table(&self, schema_name: &str, name: &str) -> Res<(Arc<Schema>, Table)> {
        let s = self.schema().await?;
        if let Some(t) = s.table(schema_name, name) {
            return Ok((s.clone(), t.clone()));
        }
        // One reload at a time, at most one per RELOAD_GAP; a caller whose ask came before a reload finished uses that
        // one, so a table made a moment ago is always found and a flood of bad names can't hammer the catalog.
        let asked = Instant::now();
        let mut last = self.inner.reloading.lock().await;
        let (cached, at) = self.inner.schema.read().await.clone();
        let s = if at >= asked {
            cached
        } else {
            let wait = RELOAD_GAP.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            *last = Instant::now();
            self.reload().await?
        };
        let t = s.table(schema_name, name).cloned().ok_or_else(|| RestError::no_table(schema_name, name))?;
        Ok((s, t))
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
        let refs: Vec<&(dyn cb_db::tokio_postgres::types::ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn cb_db::tokio_postgres::types::ToSql + Sync)).collect();
        let out = if rows { Ran::Rows(tx.query(sql, &refs).await?) } else { Ran::Count(tx.execute(sql, &refs).await?) };
        check(&out).map_err(RunError::Refused)?; // dropping `tx` rolls it back
        tx.commit().await?;
        Ok(out)
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route(&format!("{PREFIX}/"), get(root))
            .route(&format!("{PREFIX}/{{table}}"), get(read).post(create).patch(change).delete(remove))
            .with_state(self.clone())
            .layer(axum::middleware::from_fn_with_state(self.inner.auth.clone(), cb_auth::cors))
    }
}

/// What `Rest::run` gives back.
pub enum Ran {
    Rows(Vec<cb_db::tokio_postgres::Row>),
    Count(u64),
}

/// Why `Rest::run` failed: the database refused the statement, or there was no connection to run it on.
#[derive(Debug)]
pub enum RunError {
    Sql(cb_db::tokio_postgres::Error),
    Db(cb_db::DbError),
    /// The statement ran but its result was refused, and nothing was kept.
    Refused(RestError),
}

impl From<cb_db::tokio_postgres::Error> for RunError {
    fn from(e: cb_db::tokio_postgres::Error) -> Self {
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
    Ok(Json(json!({ "tables": tables })))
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
}
