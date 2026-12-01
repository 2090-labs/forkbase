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
//! - `GET /logs`: the last requests this server answered (method, path, status, time), from memory.

use crate::App;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use cb_auth::{Fail, Res, Role};
use cb_db::tokio_postgres::SimpleQueryMessage;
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
const LOG_SIZE: usize = 1000;

mod files {
    include!(concat!(env!("OUT_DIR"), "/dashboard.rs"));
}

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/project"), get(project))
        .route(&format!("{PREFIX}/tables"), get(tables))
        .route(&format!("{PREFIX}/sql"), post(sql))
        .route(&format!("{PREFIX}/logs"), get(logs))
        .route(PAGES, get(|| async { Redirect::permanent("/dashboard/") }))
        .route(&format!("{PAGES}/"), get(page))
        .route(&format!("{PAGES}/{{*path}}"), get(page))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(
            app.auth.clone(),
            cb_auth::cors,
        ))
}

async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    match app.auth.caller(h).await?.role {
        Role::Service => Ok(()),
        _ => Err(Fail::forbidden(
            "the dashboard's API needs the service_role key",
        )),
    }
}

fn words(e: &cb_db::DbError) -> Fail {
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
        "name": "chronobase",
        "keys": { "anon": keys.anon, "service_role": keys.service_role },
        "version": cb_core::VERSION,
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

async fn stream(c: &cb_db::tokio_postgres::Client, q: &str) -> Result<Vec<Value>, cb_db::tokio_postgres::Error> {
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
        tracing::debug!("statement_timeout: {}", cb_db::sql_words(&e));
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
            let mut v = json!({ "error": "sql", "message": cb_db::sql_words(&e), "ms": ms });
            if let Some(d) = e.as_db_error() {
                v["code"] = d.code().code().into();
                v["detail"] = d.detail().into();
                v["hint"] = d.hint().into();
                if let Some(cb_db::tokio_postgres::error::ErrorPosition::Original(p)) = d.position()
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

/// The last requests this server answered.
#[derive(Default)]
pub struct Requests {
    seq: AtomicU64,
    list: Mutex<VecDeque<Value>>,
}

impl Requests {
    pub fn add(&self, method: &str, path: &str, status: u16, ms: u64) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut l = self.list.lock().unwrap();
        if l.len() == LOG_SIZE {
            l.pop_front();
        }
        l.push_back(json!({ "seq": seq, "at": at, "method": method, "path": path, "status": status, "ms": ms }));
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
    let quiet = path.starts_with(PAGES) || path == format!("{PREFIX}/logs") || method == "OPTIONS";
    let started = Instant::now();
    let res = next.run(req).await;
    if !quiet {
        app.requests.add(
            &method,
            &path,
            res.status().as_u16(),
            started.elapsed().as_millis() as u64,
        );
    }
    res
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

const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>Chronobase</title>\
<body style='font:14px/1.5 system-ui,sans-serif;max-width:40rem;margin:4rem auto;padding:0 1rem'>\
<h1 style='font-size:20px'>The dashboard is not built into this binary</h1>\
<p>Build it, then build Chronobase again: <code>cd dashboard &amp;&amp; npm ci &amp;&amp; npm run build</code>.</p>\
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
    fn types_follow_the_extension() {
        assert_eq!(mime("_next/static/a.js"), "text/javascript; charset=utf-8");
        assert_eq!(mime("media/inter.woff2"), "font/woff2");
        assert_eq!(mime("noext"), "application/octet-stream");
    }
}
