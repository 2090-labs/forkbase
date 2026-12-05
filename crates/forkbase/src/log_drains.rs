//! Log drains at `/platform/v1/log-drains` (the service key, or an admin; anyone on the team reads): where the
//! server's logs go as they happen (see `fb_observe::drains` for what is sent and how).
//!
//! - `GET /log-drains`: the drains, each with its delivery status since this server started (sent, failed, dropped,
//!   queued, the last error); never a secret (headers are listed by name).
//! - `POST /log-drains {name, kind, url | site, api_key, headers, username, password, sources, tls, gzip,
//!   batch_size}`: adds one. `kind`: `http` (a JSON webhook), `datadog` (`site`, default `datadoghq.com`, and
//!   `api_key`), `loki` (`url` of the server; `username` and `password` for basic auth, or `headers`), `syslog`
//!   (`url` is `host:port`, `tls` for TLS). Headers, the API key and the password are sealed in the database.
//! - `PATCH /log-drains/{id}`: changes any of those, or `paused`.
//! - `DELETE /log-drains/{id}`.
//! - `POST /log-drains/{id}/test`: sends one test event now and says how it went.
//!
//! The drains are read from `forkbase.log_drains` at start and after each change.

use crate::App;
use crate::studio::service;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};
use base64::Engine as _;
use fb_auth::keys::Sealer;
use fb_auth::{Fail, Res};
use fb_observe::drains::{Kind, MAX_BATCH, SOURCES, Spec};
use serde_json::{Map, Value, json};

const PREFIX: &str = crate::studio::PREFIX;
/// At most this many drains.
const MAX: i64 = 20;

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/log-drains"), get(list).post(create))
        .route(&format!("{PREFIX}/log-drains/{{id}}"), axum::routing::patch(change).delete(remove))
        .route(&format!("{PREFIX}/log-drains/{{id}}/test"), post(test))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

fn sealer(app: &App) -> Sealer {
    Sealer::from_secret(&format!("{}:log-drains", app.oauth_secret))
}

/// A drain as kept: its row, with the secret part opened.
struct Row {
    id: String,
    name: String,
    kind: Kind,
    config: Map<String, Value>,
    secret: Map<String, Value>,
    sources: Vec<String>,
    paused: bool,
    created_at: i64,
    updated_at: i64,
    created_by: Option<String>,
}

impl Row {
    fn spec(&self) -> Spec {
        let s = |k: &str| self.config.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let mut headers: Vec<(String, String)> = self
            .secret
            .get("headers")
            .and_then(Value::as_object)
            .map(|h| h.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
            .unwrap_or_default();
        let url = match self.kind {
            Kind::Datadog => format!("https://http-intake.logs.{}/api/v2/logs", self.config.get("site").and_then(Value::as_str).unwrap_or("datadoghq.com")),
            _ => s("url"),
        };
        if let Some(k) = self.secret.get("api_key").and_then(Value::as_str) {
            headers.push(("DD-API-KEY".into(), k.to_string()));
        }
        if let (Some(u), Some(p)) = (self.config.get("username").and_then(Value::as_str), self.secret.get("password").and_then(Value::as_str)) {
            let basic = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"));
            headers.push(("Authorization".into(), format!("Basic {basic}")));
        }
        Spec {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            url,
            tls: self.config.get("tls").and_then(Value::as_bool).unwrap_or(false),
            gzip: self.config.get("gzip").and_then(Value::as_bool).unwrap_or(false),
            batch_size: self.config.get("batch_size").and_then(Value::as_u64).unwrap_or(100) as usize,
            headers,
            sources: self.sources.clone(),
            paused: self.paused,
        }
    }

    /// As the API shows it: no secret, the headers by name.
    fn show(&self, app: &App) -> Value {
        let st = app.observe.drains().status(&self.id);
        let headers: Vec<&String> = self.secret.get("headers").and_then(Value::as_object).map(|h| h.keys().collect()).unwrap_or_default();
        json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind.as_str(),
            "url": self.config.get("url"),
            "site": self.config.get("site"),
            "username": self.config.get("username"),
            "tls": self.config.get("tls").and_then(Value::as_bool).unwrap_or(false),
            "gzip": self.config.get("gzip").and_then(Value::as_bool).unwrap_or(false),
            "batch_size": self.config.get("batch_size").and_then(Value::as_u64).unwrap_or(100),
            "headers": headers,
            "api_key_set": self.secret.contains_key("api_key"),
            "password_set": self.secret.contains_key("password"),
            "sources": self.sources,
            "paused": self.paused,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "created_by": self.created_by,
            "status": {
                "sent": st.sent, "failed": st.failed, "dropped": st.dropped, "queued": app.observe.drains().queued(&self.id),
                "last_sent_at": st.last_sent_at, "last_error": st.last_error, "last_error_at": st.last_error_at,
                "state": if self.paused { "paused" } else if st.last_error_at.is_some_and(|e| st.last_sent_at.is_none_or(|s| e > s)) { "failing" } else if st.sent > 0 { "delivering" } else { "waiting" },
            },
        })
    }
}

async fn rows(app: &App) -> Result<Vec<Row>, String> {
    let c = app.db.conn().await.map_err(|e| e.to_string())?;
    let rs = c
        .query(
            "select id, name, kind, config, secret, sources, paused, created_at, updated_at, created_by from forkbase.log_drains order by created_at, id",
            &[],
        )
        .await
        .map_err(|e| fb_db::sql_words(&e))?;
    let sealer = sealer(app);
    let mut out = vec![];
    for r in rs {
        let id: String = r.get(0);
        let kind = Kind::parse(r.get::<_, &str>(2))?;
        let config: Map<String, Value> = serde_json::from_str(r.get::<_, &str>(3)).unwrap_or_default();
        let secret = match r.get::<_, Option<String>>(4) {
            None => Map::new(),
            Some(sealed) => match sealer.open(&sealed) {
                Some(b) => serde_json::from_slice(&b).unwrap_or_default(),
                None => {
                    tracing::warn!(drain = %id, "a log drain's secrets can't be opened with this server's key: they are left out");
                    Map::new()
                }
            },
        };
        let sources: Vec<String> = serde_json::from_str(r.get::<_, &str>(5)).unwrap_or_default();
        out.push(Row {
            id,
            name: r.get(1),
            kind,
            config,
            secret,
            sources,
            paused: r.get(6),
            created_at: r.get(7),
            updated_at: r.get(8),
            created_by: r.get(9),
        });
    }
    Ok(out)
}

/// Reads the drains and runs them. At start, and after each change.
pub async fn load(app: &App) -> Result<(), String> {
    let list = rows(app).await?;
    app.observe.drains().set(list.iter().map(Row::spec).collect());
    Ok(())
}

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let list = rows(&app).await.map_err(Fail::internal)?;
    Ok(Json(json!({
        "drains": list.iter().map(|r| r.show(&app)).collect::<Vec<_>>(),
        "sources": SOURCES,
        "kinds": ["http", "datadog", "loki", "syslog"],
    })))
}

fn body(b: &Bytes) -> Res<Map<String, Value>> {
    match serde_json::from_slice::<Value>(b) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(Fail::bad("the body is a JSON object")),
        Err(e) => Err(Fail::bad(format!("the body is not JSON: {e}"))),
    }
}

/// Applies the fields of `req` to a row (new or kept), checking each.
fn apply(row: &mut Row, req: &Map<String, Value>) -> Res<()> {
    let text = |k: &str| -> Res<Option<String>> {
        match req.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
            Some(_) => Err(Fail::bad(format!("{k}: a string"))),
        }
    };
    if let Some(n) = text("name")? {
        if n.is_empty() || n.len() > 64 {
            return Err(Fail::bad("name: 1 to 64 characters"));
        }
        row.name = n;
    }
    for k in ["url", "site", "username"] {
        if let Some(v) = text(k)? {
            if v.len() > 2048 {
                return Err(Fail::bad(format!("{k}: too long")));
            }
            row.config.insert(k.into(), v.into());
        }
    }
    for k in ["tls", "gzip"] {
        match req.get(k) {
            None => {}
            Some(Value::Bool(b)) => {
                row.config.insert(k.into(), (*b).into());
            }
            Some(_) => return Err(Fail::bad(format!("{k}: true or false"))),
        }
    }
    if let Some(v) = req.get("batch_size") {
        let n = v.as_u64().filter(|n| (1..=MAX_BATCH as u64).contains(n)).ok_or_else(|| Fail::bad(format!("batch_size: 1 to {MAX_BATCH}")))?;
        row.config.insert("batch_size".into(), n.into());
    }
    if let Some(v) = req.get("paused") {
        row.paused = v.as_bool().ok_or_else(|| Fail::bad("paused: true or false"))?;
    }
    if let Some(v) = req.get("sources") {
        let list: Vec<String> = v
            .as_array()
            .ok_or_else(|| Fail::bad("sources: a list"))?
            .iter()
            .map(|s| s.as_str().map(str::to_string).ok_or_else(|| Fail::bad("sources: names")))
            .collect::<Res<_>>()?;
        row.sources = list;
    }
    match req.get("headers") {
        None => {}
        Some(Value::Null) => {
            row.secret.remove("headers");
        }
        Some(Value::Object(h)) => {
            if h.len() > 20 || h.values().any(|v| !v.is_string()) {
                return Err(Fail::bad("headers: at most 20, each a string"));
            }
            row.secret.insert("headers".into(), Value::Object(h.clone()));
        }
        Some(_) => return Err(Fail::bad("headers: an object of names and values")),
    }
    for k in ["api_key", "password"] {
        match req.get(k) {
            None => {}
            Some(Value::Null) => {
                row.secret.remove(k);
            }
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 1024 => {
                row.secret.insert(k.into(), s.clone().into());
            }
            Some(_) => return Err(Fail::bad(format!("{k}: a string"))),
        }
    }
    if row.kind == Kind::Datadog && !row.secret.contains_key("api_key") {
        return Err(Fail::bad("a datadog drain needs api_key"));
    }
    if row.kind != Kind::Datadog && !row.config.get("url").and_then(Value::as_str).is_some_and(|u| !u.is_empty()) {
        return Err(Fail::bad(if row.kind == Kind::Syslog { "url: the syslog server's host:port" } else { "url: where to send the logs" }));
    }
    if row.sources.is_empty() {
        return Err(Fail::bad(format!("sources: one or more of {}", SOURCES.join(", "))));
    }
    row.spec().check().map_err(Fail::bad)
}

async fn save(app: &App, row: &Row, new: bool) -> Res<()> {
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let secret = if row.secret.is_empty() { None } else { Some(sealer(app).seal(Value::Object(row.secret.clone()).to_string().as_bytes())) };
    let config = Value::Object(row.config.clone()).to_string();
    let sources = json!(row.sources).to_string();
    let r = if new {
        c.execute(
            "insert into forkbase.log_drains (id, name, kind, config, secret, sources, paused, created_at, updated_at, created_by) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9)",
            &[&row.id, &row.name, &row.kind.as_str(), &config, &secret, &sources, &row.paused, &row.created_at, &row.created_by],
        )
        .await
    } else {
        c.execute(
            "update forkbase.log_drains set name = $2, config = $3, secret = $4, sources = $5, paused = $6, updated_at = $7 where id = $1",
            &[&row.id, &row.name, &config, &secret, &sources, &row.paused, &row.updated_at],
        )
        .await
    };
    match r {
        Ok(_) => Ok(()),
        Err(e) if e.code().is_some_and(|c| c.code() == "23505") => Err(Fail::conflict(format!("there is a drain named {:?} already", row.name))),
        Err(e) => Err(Fail::internal(fb_db::sql_words(&e))),
    }
}

async fn create(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<impl IntoResponse> {
    service(&app, &h).await?;
    let req = body(&b)?;
    let kind = Kind::parse(req.get("kind").and_then(Value::as_str).unwrap_or("http")).map_err(Fail::bad)?;
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let n: i64 = c.query_one("select count(*) from forkbase.log_drains", &[]).await.map_err(|e| Fail::internal(fb_db::sql_words(&e)))?.get(0);
    drop(c);
    if n >= MAX {
        return Err(Fail::bad(format!("at most {MAX} log drains")));
    }
    let now = crate::oauth::now_ms();
    let me = crate::team::me(&h);
    let mut row = Row {
        id: fb_core::id("drn_"),
        name: String::new(),
        kind,
        config: Map::new(),
        secret: Map::new(),
        sources: SOURCES.iter().map(|s| s.to_string()).collect(),
        paused: false,
        created_at: now,
        updated_at: now,
        created_by: me["email"].as_str().map(str::to_string).or_else(|| Some("service key".into())),
    };
    if kind == Kind::Datadog {
        row.config.insert("site".into(), "datadoghq.com".into());
    }
    apply(&mut row, &req)?;
    if row.name.is_empty() {
        return Err(Fail::bad("name: what to call it"));
    }
    save(&app, &row, true).await?;
    load(&app).await.map_err(Fail::internal)?;
    Ok((StatusCode::CREATED, Json(row.show(&app))))
}

async fn find(app: &App, id: &str) -> Res<Row> {
    rows(app)
        .await
        .map_err(Fail::internal)?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| Fail::not_found(format!("there is no log drain {id:?}")))
}

async fn change(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let req = body(&b)?;
    if req.contains_key("kind") {
        return Err(Fail::bad("a drain's kind can't change: add a new drain"));
    }
    let mut row = find(&app, &id).await?;
    apply(&mut row, &req)?;
    row.updated_at = crate::oauth::now_ms();
    save(&app, &row, false).await?;
    load(&app).await.map_err(Fail::internal)?;
    Ok(Json(row.show(&app)))
}

async fn remove(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    let row = find(&app, &id).await?;
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    c.execute("delete from forkbase.log_drains where id = $1", &[&row.id]).await.map_err(|e| Fail::internal(fb_db::sql_words(&e)))?;
    drop(c);
    load(&app).await.map_err(Fail::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn test(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let row = find(&app, &id).await?;
    match app.observe.drains().test(&row.spec()).await {
        Ok(ms) => Ok(Json(json!({ "ok": true, "ms": ms }))),
        Err(e) => Err(Fail::new(StatusCode::BAD_GATEWAY, "drain", format!("the test event didn't arrive: {e}"))),
    }
}

/// Where a request's log goes: its source by path, and its level by status.
pub fn source_of(path: &str) -> &'static str {
    if path.starts_with("/auth/v1") {
        "auth"
    } else if path.starts_with(fb_jobs::http::PREFIX) || path.starts_with(fb_jobs::PREFIX) {
        "functions"
    } else if path.starts_with(fb_agents::PREFIX) {
        "agents"
    } else {
        "api"
    }
}

/// A database error in an error body (`{"code": "23505", "message": ...}`): a SQLSTATE, not one of PostgREST's own.
pub fn database_error(body: &[u8]) -> Option<(String, String)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let code = v["code"].as_str()?;
    let sqlstate = code.len() == 5 && code.chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()) && !code.starts_with("PG");
    sqlstate.then(|| (code.to_string(), v["message"].as_str().unwrap_or_default().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_sorted_by_source() {
        assert_eq!(source_of("/auth/v1/token"), "auth");
        assert_eq!(source_of("/functions/v1/hello"), "functions");
        assert_eq!(source_of("/jobs/v1/jobs"), "functions");
        assert_eq!(source_of("/agents/v1/runs"), "agents");
        assert_eq!(source_of("/rest/v1/notes"), "api");
        assert_eq!(database_error(br#"{"code":"23505","message":"duplicate key"}"#), Some(("23505".into(), "duplicate key".into())));
        assert_eq!(database_error(br#"{"code":"PGRST116","message":"x"}"#), None);
        assert_eq!(database_error(b"nope"), None);
    }
}
