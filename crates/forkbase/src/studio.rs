//! The dashboard: its own API at `/platform/v1` (service key only) and its pages at `/dashboard`.
//!
//! The pages are a Next.js static export (`dashboard/`), built into the binary by `build.rs`. Everything else the
//! dashboard shows comes from the public APIs (`/auth/v1/admin`, `/rest/v1`, `/storage/v1`, `/agents/v1`) called
//! with the service key the operator signs in with. `/platform/v1` adds what those don't have:
//!
//! - `GET /project`: the mode, versions, API keys, and counts for the home page;
//! - `GET /tables`: the served tables, their columns, primary keys and foreign keys;
//! - `POST /sql`: the SQL editor, run as the database's own user on a connection of its own (so `begin` or
//!   `set role` never reaches a pooled connection), at most `SQL_ROWS` rows a statement;
//! - `GET /logs`: the last requests this server answered (method, path, status, time, size, user agent), from memory;
//! - `GET /settings`: every setting the server runs with (`forkbase.toml`, `FORKBASE_*` variables, defaults), each
//!   with its source; secrets only say whether they are set;
//! - `GET /stats?range=1h|24h|7d`: requests, errors and latency by time (kept a minute at a time for a week, in
//!   memory), the database's and storage's size, and agent runs by outcome, for the overview's charts.

use crate::App;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role};
use fb_db::tokio_postgres::SimpleQueryMessage;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const PREFIX: &str = "/platform/v1";
pub const PAGES: &str = "/dashboard";

/// At most this many rows of one statement are sent back; the rest are counted.
pub const SQL_ROWS: usize = 1000;
/// The SQL editor's time limit.
const SQL_TIME: Duration = Duration::from_secs(60);
/// How many requests the log keeps.
const LOG_SIZE: usize = 5000;
/// How many minutes of request counts `/stats` keeps: a week.
const MINUTES: usize = 7 * 24 * 60;
/// Latency buckets' upper bounds, in ms; a request slower than the last is counted past it.
const LATENCY: [u64; 12] = [5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000];

mod files {
    include!(concat!(env!("OUT_DIR"), "/dashboard.rs"));
}

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/project"), get(project))
        .route(&format!("{PREFIX}/tables"), get(tables))
        .route(&format!("{PREFIX}/sql"), post(sql))
        .route(&format!("{PREFIX}/logs"), get(logs))
        .route(&format!("{PREFIX}/stats"), get(stats))
        .route(&format!("{PREFIX}/settings"), get(settings))
        .route(PAGES, get(|| async { Redirect::permanent("/dashboard/") }))
        .route(&format!("{PAGES}/"), get(page))
        .route(&format!("{PAGES}/{{*path}}"), get(page))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(
            app.auth.clone(),
            fb_auth::cors,
        ))
}

pub(crate) async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    match app.auth.caller(h).await?.role {
        Role::Service => Ok(()),
        _ => Err(Fail::forbidden(
            "the dashboard's API needs the service_role key",
        )),
    }
}

fn words(e: &fb_db::DbError) -> Fail {
    tracing::error!("dashboard: {e}");
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "database", e.to_string())
}

/// One number from the database, or null when the query fails (a schema not there).
async fn count(app: &App, sql: &str) -> Value {
    let Ok(c) = app.db.conn().await else {
        return Value::Null;
    };
    match c.query_one(sql, &[]).await {
        Ok(r) => json!(r.get::<_, i64>(0)),
        Err(_) => Value::Null,
    }
}

async fn project(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let schema = app
        .rest
        .schema()
        .await
        .map_err(|e| Fail::new(e.status, "schema", e.message))?;
    let engine = match &app.engine {
        Some(e) => json!({ "version": e.version().await, "ok": e.healthy().await }),
        None => Value::Null,
    };
    let held = if app.agents.is_some() {
        count(
            &app,
            "select count(*) from agents.runs where status = 'held'",
        )
        .await
    } else {
        Value::Null
    };
    let keys = app.auth.keys().api_keys().await?;
    Ok(Json(json!({
        "name": "forkbase",
        "me": crate::team::me(&h),
        "keys": { "anon": keys.anon, "service_role": keys.service_role },
        "version": fb_core::VERSION,
        "mode": app.mode.as_str(),
        "instance": app.instance,
        "uptime_s": app.started.elapsed().as_secs(),
        "database": { "kind": app.db.kind().as_str(), "version": app.db.version(), "ok": app.db.ping().await.is_ok() },
        "engine": engine,
        "agents": app.agents.is_some(),
        "schemas": app.rest.schemas(),
        "counts": {
            "tables": schema.tables.len(),
            "users": count(&app, "select count(*) from auth.users").await,
            "buckets": count(&app, "select count(*) from storage.buckets").await,
            "agents": if app.agents.is_some() { count(&app, "select count(*) from agents.agents").await } else { Value::Null },
            "held": held,
            "functions": app.jobs.function_count().await,
        },
    })))
}

async fn settings(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let mut items = serde_json::to_value(&app.settings.items).unwrap_or_default();
    // an unset external URL is filled in once the server listens: show the address it uses
    if let Value::Array(a) = &mut items {
        for it in a.iter_mut() {
            if it["section"] == "auth" && it["key"] == "external_url" && it["value"].is_null() {
                it["value"] = json!(app.external);
            }
        }
    }
    Ok(Json(json!({
        "file": app.settings.file.as_ref().map(|p| p.display().to_string()),
        "mode": app.mode.as_str(),
        "settings": items,
    })))
}

async fn tables(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(tables_json(&app).await?))
}

/// The served tables (`rest.schemas`), their columns, primary keys and foreign keys: `{"tables": [...]}`.
pub(crate) async fn tables_json(app: &App) -> Res<Value> {
    let s = app
        .rest
        .reload()
        .await
        .map_err(|e| Fail::new(e.status, "schema", e.message))?;
    let list: Vec<Value> = s
        .tables
        .values()
        .map(|t| {
            let fks: Vec<Value> = s
                .fks
                .iter()
                .filter(|f| f.schema == t.schema && f.table == t.name)
                .map(|f| json!({ "column": f.column, "schema": f.ref_schema, "table": f.ref_table, "ref_column": f.ref_column }))
                .collect();
            json!({
                "schema": t.schema, "name": t.name, "view": t.view, "pk": t.pk, "fks": fks,
                "columns": t.columns.iter().map(|c| json!({
                    "name": c.name, "type": c.ty, "nullable": c.nullable, "has_default": c.has_default,
                    "pk": t.pk.contains(&c.name),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(json!({ "tables": list }))
}

/// What one statement gave back.
#[derive(Default)]
struct Out {
    columns: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
    total: u64,
}

impl Out {
    fn json(self, count: Option<u64>) -> Value {
        json!({
            "columns": self.columns,
            "rows": self.rows,
            "row_count": self.total,
            "truncated": self.total as usize > self.rows.len(),
            "count": count,
        })
    }
}

/// The statements' results, in order, built as the simple query protocol's messages stream in: rows past
/// `SQL_ROWS` are counted, never kept, so a large `select *` costs no more memory than 1,000 rows.
#[derive(Default)]
struct Results {
    list: Vec<Value>,
    cur: Option<Out>,
}

impl Results {
    fn add(&mut self, m: SimpleQueryMessage) {
        match m {
            SimpleQueryMessage::RowDescription(cols) => {
                self.cur = Some(Out {
                    columns: cols.iter().map(|c| c.name().to_string()).collect(),
                    ..Out::default()
                });
            }
            SimpleQueryMessage::Row(r) => {
                let o = self.cur.get_or_insert_with(|| Out {
                    columns: r.columns().iter().map(|c| c.name().to_string()).collect(),
                    ..Out::default()
                });
                o.total += 1;
                if o.rows.len() < SQL_ROWS {
                    o.rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect());
                }
            }
            SimpleQueryMessage::CommandComplete(n) => {
                let o = self.cur.take().unwrap_or_default();
                self.list.push(o.json(Some(n)))
            }
            _ => {}
        }
    }

    fn done(mut self) -> Vec<Value> {
        if let Some(o) = self.cur.take() {
            self.list.push(o.json(None));
        }
        self.list
    }
}

async fn stream(c: &fb_db::tokio_postgres::Client, q: &str) -> Result<Vec<Value>, fb_db::tokio_postgres::Error> {
    use futures_util::StreamExt;
    let s = c.simple_query_raw(q).await?;
    futures_util::pin_mut!(s);
    let mut r = Results::default();
    while let Some(m) = s.next().await {
        r.add(m?);
    }
    Ok(r.done())
}

/// `POST /sql {"query"}`: `{"results": [{columns, rows, row_count, truncated, count}], "ms"}`, one result a
/// statement; a failure is 400 `{"error": "sql", "message", "code", "position", "detail", "hint"}`.
async fn sql(State(app): State<App>, h: HeaderMap, b: Bytes) -> Response {
    match run_sql(&app, &h, &b).await {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

async fn run_sql(app: &App, h: &HeaderMap, b: &[u8]) -> Result<Value, Response> {
    let fail = |f: Fail| f.into_response();
    service(app, h).await.map_err(fail)?;
    let body: Value = serde_json::from_slice(b)
        .map_err(|e| fail(Fail::bad(format!("send JSON {{\"query\": \"...\"}}: {e}"))))?;
    let q = body["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or_else(|| fail(Fail::bad("query is empty")))?;
    let c = app.db.own().await.map_err(|e| fail(words(&e)))?;
    // the database stops a statement at SQL_TIME itself (and rolls it back); past that plus a margin, the query is
    // cancelled here too, before saying so, so nothing keeps running or commits after the answer
    if let Err(e) = c.batch_execute(&format!("set statement_timeout = '{}s'", SQL_TIME.as_secs())).await {
        tracing::debug!("statement_timeout: {}", fb_db::sql_words(&e));
    }
    // unqualified names mean the served schemas, as in the REST API: the default "$user", public would put
    // `create table items` in Forkbase's own `forkbase` schema in chronos mode (the role is named forkbase), where
    // REST never serves it
    if let Err(e) = c.batch_execute(&search_path(app.rest.schemas())).await {
        tracing::warn!("search_path for the SQL editor: {}", fb_db::sql_words(&e));
    }
    let token = c.cancel_token();
    let started = Instant::now();
    let ran = tokio::time::timeout(SQL_TIME + Duration::from_secs(5), stream(&c, q)).await;
    let ms = started.elapsed().as_millis() as u64;
    if ran.is_err()
        && let Err(e) = app.db.cancel(&token).await
    {
        tracing::warn!("cancelling a timed-out dashboard query: {e}");
    }
    match ran {
        Err(_) => Err(fail(Fail::new(
            StatusCode::REQUEST_TIMEOUT,
            "timeout",
            format!(
                "the query ran longer than {} s and was stopped",
                SQL_TIME.as_secs()
            ),
        ))),
        Ok(Err(e)) => {
            let mut v = json!({ "error": "sql", "message": fb_db::sql_words(&e), "ms": ms });
            if let Some(d) = e.as_db_error() {
                v["code"] = d.code().code().into();
                v["detail"] = d.detail().into();
                v["hint"] = d.hint().into();
                if let Some(fb_db::tokio_postgres::error::ErrorPosition::Original(p)) = d.position()
                {
                    v["position"] = (*p).into();
                }
            }
            Err((StatusCode::BAD_REQUEST, Json(v)).into_response())
        }
        Ok(Ok(results)) => {
            // a table made or changed is served at once
            if let Err(e) = app.rest.reload().await {
                tracing::warn!("reloading the schema after SQL: {}", e.message);
            }
            Ok(json!({ "results": results, "ms": ms }))
        }
    }
}

/// `set search_path to "a", "b"`: the schemas quoted as identifiers; `public` when none are served.
pub(crate) fn search_path(schemas: &[String]) -> String {
    let list: Vec<String> = schemas.iter().map(|s| format!("\"{}\"", s.replace('"', "\"\""))).collect();
    if list.is_empty() {
        return "set search_path to public".into();
    }
    format!("set search_path to {}", list.join(", "))
}

async fn logs(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let after: u64 = q.get("after").and_then(|x| x.parse().ok()).unwrap_or(0);
    let limit: usize = q
        .get("limit")
        .and_then(|x| x.parse().ok())
        .unwrap_or(200)
        .clamp(1, LOG_SIZE);
    Ok(Json(
        json!({ "requests": app.requests.since(after, limit) }),
    ))
}

/// `GET /stats?range=1h|24h|7d`: what the overview charts.
async fn stats(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let range = q.get("range").map(String::as_str).unwrap_or("24h");
    // (minutes a bucket, buckets)
    let (step, n) = match range {
        "1h" => (1, 60),
        "24h" => (15, 96),
        "7d" => (60, 168),
        _ => return Err(Fail::bad("range: 1h, 24h or 7d")),
    };
    let now = now_ms() / 60_000;
    let b = app.requests.buckets(now, step, n);
    let mut total = Minute::default();
    for x in &b {
        total.add(x);
    }
    let series: Vec<Value> = b
        .iter()
        .map(|x| {
            json!({ "at": x.at * 60_000, "requests": x.requests, "errors": x.errors, "refused": x.refused,
                    "p50": x.quantile(0.5), "p95": x.quantile(0.95) })
        })
        .collect();
    let from = (b.first().map(|x| x.at).unwrap_or(now) * 60_000) as i64;
    let step_ms = (step * 60_000) as i64;
    // agent runs decided in the range, by their outcome now
    let mut runs = vec![json!({ "merged": 0, "held": 0, "rejected": 0, "undone": 0 }); n as usize];
    if app.agents.is_some() {
        if let Ok(c) = app.db.conn().await {
            if let Ok(rows) = c
                .query(
                    "select status, updated_at from agents.runs where updated_at >= $1 and status in ('merged', 'held', 'rejected', 'undone')",
                    &[&from],
                )
                .await
            {
                for r in rows {
                    let (st, at): (String, i64) = (r.get(0), r.get(1));
                    if let Some(slot) = runs.get_mut(((at - from) / step_ms) as usize) {
                        slot[st.as_str()] = (slot[st.as_str()].as_u64().unwrap_or(0) + 1).into();
                    }
                }
            }
        }
    }
    // what runs decided in the range spent on models, by their outcome now (`run.held` included: not decided yet)
    let mut cost = json!({ "merged": 0.0, "held": 0.0, "rejected": 0.0, "undone": 0.0, "other": 0.0, "calls": 0 });
    if app.agents.is_some()
        && let Ok(c) = app.db.conn().await
        && let Ok(rows) = c
            .query(
                "select r.status, u.cost_micros, u.calls from gateway.usage u join agents.runs r on r.id = u.run_id \
                 where r.updated_at >= $1",
                &[&from],
            )
            .await
    {
        for r in rows {
            let (st, micros, calls): (String, i64, i64) = (r.get(0), r.get(1), r.get(2));
            let k = if matches!(st.as_str(), "merged" | "held" | "rejected" | "undone") { st.as_str() } else { "other" };
            cost[k] = json!(cost[k].as_f64().unwrap_or(0.0) + micros as f64 / 1e6);
            cost["calls"] = json!(cost["calls"].as_i64().unwrap_or(0) + calls);
        }
        let merged = runs.iter().map(|x| x["merged"].as_u64().unwrap_or(0)).sum::<u64>();
        if merged > 0 {
            cost["per_merged"] = json!(cost["merged"].as_f64().unwrap_or(0.0) / merged as f64);
        }
    }
    let db_bytes = count(&app, "select pg_database_size(current_database())::bigint").await;
    let (objects, storage_bytes) = match app.db.conn().await {
        Ok(c) => match c.query_one("select count(*)::bigint, coalesce(sum(size), 0)::bigint from storage.objects", &[]).await {
            Ok(r) => (json!(r.get::<_, i64>(0)), json!(r.get::<_, i64>(1))),
            Err(_) => (Value::Null, Value::Null),
        },
        Err(_) => (Value::Null, Value::Null),
    };
    Ok(Json(json!({
        "range": range,
        "step_ms": step_ms,
        "series": series,
        "runs": runs,
        "model_cost_usd": cost,
        "total": { "requests": total.requests, "errors": total.errors, "refused": total.refused,
                   "p50": total.quantile(0.5), "p95": total.quantile(0.95) },
        "db_bytes": db_bytes,
        "storage": { "objects": objects, "bytes": storage_bytes },
    })))
}

/// The last requests this server answered, and a week of counts a minute at a time.
#[derive(Default)]
pub struct Requests {
    seq: AtomicU64,
    list: Mutex<VecDeque<Value>>,
    minutes: Mutex<VecDeque<Minute>>,
}

/// One minute's requests.
#[derive(Clone, Default)]
struct Minute {
    /// Minutes since 1970.
    at: u64,
    requests: u64,
    /// Answered 5xx.
    errors: u64,
    /// Answered 4xx.
    refused: u64,
    /// Counts per `LATENCY` bucket, the last for slower ones.
    latency: [u64; LATENCY.len() + 1],
}

impl Minute {
    fn add(&mut self, o: &Minute) {
        self.requests += o.requests;
        self.errors += o.errors;
        self.refused += o.refused;
        for (a, b) in self.latency.iter_mut().zip(o.latency.iter()) {
            *a += b;
        }
    }

    /// The latency under which `q` (0..1) of the requests answered: a bucket's upper bound.
    fn quantile(&self, q: f64) -> Option<u64> {
        if self.requests == 0 {
            return None;
        }
        let want = (self.requests as f64 * q).ceil() as u64;
        let mut seen = 0;
        for (i, n) in self.latency.iter().enumerate() {
            seen += n;
            if seen >= want {
                return Some(*LATENCY.get(i).unwrap_or(&(LATENCY[LATENCY.len() - 1] * 2)));
            }
        }
        None
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Requests {
    pub fn add(&self, method: &str, path: &str, status: u16, ms: u64) {
        self.add_full(method, path, status, ms, None, None);
    }

    /// A request: `ua` its user agent, `bytes` the answer's length when known.
    pub fn add_full(&self, method: &str, path: &str, status: u16, ms: u64, ua: Option<&str>, bytes: Option<u64>) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let at = now_ms();
        {
            let mut l = self.list.lock().unwrap();
            if l.len() == LOG_SIZE {
                l.pop_front();
            }
            let ua: Option<String> = ua.map(|u| u.chars().take(200).collect());
            l.push_back(json!({ "seq": seq, "at": at, "method": method, "path": path, "status": status, "ms": ms, "ua": ua, "bytes": bytes }));
        }
        self.count(at, status, ms);
    }

    fn count(&self, at_ms: u64, status: u16, ms: u64) {
        let at = at_ms / 60_000;
        let mut m = self.minutes.lock().unwrap();
        if m.back().is_none_or(|x| x.at < at) {
            m.push_back(Minute { at, ..Default::default() });
            while m.front().is_some_and(|x| x.at + MINUTES as u64 <= at) {
                m.pop_front();
            }
        }
        // a clock that stepped back counts in the newest minute
        let cur = m.back_mut().unwrap();
        cur.requests += 1;
        if status >= 500 {
            cur.errors += 1;
        } else if status >= 400 {
            cur.refused += 1;
        }
        let i = LATENCY.iter().position(|b| ms <= *b).unwrap_or(LATENCY.len());
        cur.latency[i] += 1;
    }

    /// `n` buckets of `step` minutes each, the last ending with the minute `now` (minutes since 1970), oldest first.
    fn buckets(&self, now: u64, step: u64, n: u64) -> Vec<Minute> {
        let start = (now / step + 1) * step - step * n;
        let mut out: Vec<Minute> = (0..n).map(|i| Minute { at: start + i * step, ..Default::default() }).collect();
        for x in self.minutes.lock().unwrap().iter().filter(|x| x.at >= start) {
            if let Some(b) = out.get_mut(((x.at - start) / step) as usize) {
                b.add(x);
            }
        }
        out
    }

    /// Newest first: those after `after`, at most `limit`.
    pub fn since(&self, after: u64, limit: usize) -> Vec<Value> {
        let l = self.list.lock().unwrap();
        l.iter()
            .rev()
            .take_while(|v| v["seq"].as_u64().unwrap_or(0) > after)
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Logs a request, unless it is the dashboard's own pages or the log itself (which it polls).
pub async fn record(
    State(app): State<App>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let method = req.method().to_string();
    // the path only: a query string can hold a token
    let path = req.uri().path().to_string();
    let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(String::from);
    let quiet = path.starts_with(PAGES) || path == format!("{PREFIX}/logs") || method == "OPTIONS";
    let started = Instant::now();
    let mut res = next.run(req).await;
    if !quiet {
        res = drain(&app, &method, &path, started.elapsed().as_millis() as u64, ua.as_deref(), res).await;
    }
    if !quiet {
        let bytes = res
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        app.requests.add_full(
            &method,
            &path,
            res.status().as_u16(),
            started.elapsed().as_millis() as u64,
            ua.as_deref(),
            bytes,
        );
    }
    res
}

/// Sends a request's log to the drains that take its source; a refused statement's error body (REST, the SQL
/// editor) also goes to those that take `database`. The answer goes on unchanged.
async fn drain(app: &App, method: &str, path: &str, ms: u64, ua: Option<&str>, res: Response) -> Response {
    let status = res.status().as_u16();
    let source = crate::log_drains::source_of(path);
    let level = if status >= 500 { "error" } else if status >= 400 { "warn" } else { "info" };
    app.observe.log(
        source,
        level,
        format!("{method} {path} {status} {ms}ms"),
        serde_json::json!({ "method": method, "path": path, "status": status, "ms": ms, "user_agent": ua }),
    );
    let sql_path = path.starts_with(fb_rest::PREFIX) || path == format!("{PREFIX}/sql") || path == format!("{PREFIX}/migrations");
    // (only a small body of known length is read: an error's JSON)
    let small = res.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok()).is_some_and(|n| n <= 256 * 1024);
    if status < 400 || !sql_path || !small || !app.observe.drains().wants("database") {
        return res;
    }
    let (parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 256 * 1024).await else {
        return Response::from_parts(parts, axum::body::Body::empty());
    };
    if let Some((code, message)) = crate::log_drains::database_error(&bytes) {
        app.observe.log(
            "database",
            if status >= 500 { "error" } else { "warn" },
            format!("{code}: {message}"),
            serde_json::json!({ "code": code, "message": message, "method": method, "path": path, "status": status }),
        );
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, e)| e).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

fn find(path: &str) -> Option<(&'static str, &'static [u8])> {
    files::FILES
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(p, b)| (*p, *b))
}

/// Whether the pages are built into this binary (else a page that says how).
pub fn built() -> bool {
    find("index.html").is_some()
}

const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>Forkbase</title>\
<body style='font:14px/1.5 system-ui,sans-serif;max-width:40rem;margin:4rem auto;padding:0 1rem'>\
<h1 style='font-size:20px'>The dashboard is not built into this binary</h1>\
<p>Build it, then build Forkbase again: <code>cd dashboard &amp;&amp; npm ci &amp;&amp; npm run build</code>.</p>\
<p>The APIs work without it: <a href=/>/</a>.</p></body>";

/// `/dashboard/<path>`: the file, or `<path>/index.html`, or the 404 page.
async fn page(uri: Uri) -> Response {
    let rel = uri
        .path()
        .strip_prefix(PAGES)
        .unwrap_or("")
        .trim_start_matches('/');
    let mut r = if !built() {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            NOT_BUILT,
        )
            .into_response()
    } else {
        let dir = if rel.is_empty() || rel.ends_with('/') {
            format!("{rel}index.html")
        } else {
            format!("{rel}/index.html")
        };
        let hit = find(rel)
            .filter(|_| !rel.is_empty())
            .or_else(|| find(&dir))
            .or_else(|| find(&format!("{rel}.html")));
        match hit {
            Some((p, b)) => {
                let cache = if p.starts_with("_next/static/") {
                    "public, max-age=31536000, immutable"
                } else {
                    "no-cache"
                };
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime(p)),
                        (header::CACHE_CONTROL, cache),
                    ],
                    b,
                )
                    .into_response()
            }
            None => {
                let b = find("404.html").map(|(_, b)| b).unwrap_or(b"not found");
                (
                    StatusCode::NOT_FOUND,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    b,
                )
                    .into_response()
            }
        }
    };
    let h = r.headers_mut();
    // Next's export inlines its bootstrapping scripts; everything else is this origin's
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; \
             base-uri 'none'; form-action 'self'",
        ),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_resolves_names_in_the_served_schemas() {
        assert_eq!(search_path(&["public".into()]), r#"set search_path to "public""#);
        assert_eq!(search_path(&["public".into(), r#"we"ird"#.into()]), r#"set search_path to "public", "we""ird""#);
        assert_eq!(search_path(&[]), "set search_path to public");
    }

    #[test]
    fn the_log_keeps_the_newest() {
        let r = Requests::default();
        for i in 0..(LOG_SIZE + 5) {
            r.add("GET", &format!("/p{i}"), 200, 1);
        }
        let all = r.since(0, LOG_SIZE);
        assert_eq!(all.len(), LOG_SIZE);
        assert_eq!(all[0]["path"], format!("/p{}", LOG_SIZE + 4));
        let new = r.since((LOG_SIZE + 3) as u64, 10);
        assert_eq!(new.len(), 2);
    }

    #[test]
    fn minutes_roll_up() {
        let r = Requests::default();
        let t = 1_000_000 * 60_000;
        r.count(t, 200, 3);
        r.count(t + 1000, 500, 40);
        r.count(t + 60_000, 404, 2000);
        r.count(t + 60_000, 200, 7);
        let b = r.buckets(1_000_001, 1, 3);
        assert_eq!(b.len(), 3);
        assert_eq!((b[1].requests, b[1].errors, b[1].refused), (2, 1, 0));
        assert_eq!((b[2].requests, b[2].errors, b[2].refused), (2, 0, 1));
        assert_eq!(b[1].quantile(0.5), Some(5));
        assert_eq!(b[1].quantile(0.95), Some(50));
        assert_eq!(b[0].quantile(0.5), None);
        // fifteen-minute buckets add their minutes
        let b = r.buckets(1_000_001, 15, 2);
        assert_eq!(b.iter().map(|x| x.requests).sum::<u64>(), 4);
        // a minute older than a week is dropped
        r.count(t + (MINUTES as u64 + 5) * 60_000, 200, 1);
        assert!(r.minutes.lock().unwrap().front().unwrap().at > 1_000_001);
    }

    #[test]
    fn types_follow_the_extension() {
        assert_eq!(mime("_next/static/a.js"), "text/javascript; charset=utf-8");
        assert_eq!(mime("media/inter.woff2"), "font/woff2");
        assert_eq!(mime("noext"), "application/octet-stream");
    }
}
