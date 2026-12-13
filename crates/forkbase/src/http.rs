//! The HTTP API's routes. M0 serves what an operator needs: `/` (what this is), `/health` (200 when the database,
//! and in chronos mode the engine, answer; 503 otherwise) and `/metrics` (Prometheus text). Each later service mounts
//! under its own prefix (`/auth/v1`, `/rest/v1`, `/graphql/v1`, `/storage/v1`, `/realtime/v1`, `/agents/v1`, `/jobs/v1`, `/gateway/v1`, `/llm/v1`, `/mcp`), and the
//! dashboard at `/dashboard` with its API at `/platform/v1`.

use crate::App;
use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json};
use axum::routing::get;
use serde_json::{Value, json};

pub fn router(app: App) -> Router {
    let routes = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .with_state(app.clone())
        .merge(app.auth.router())
        .merge(app.rest.router())
        .merge(app.graphql.router())
        .merge(app.realtime.router())
        .merge(app.storage.router())
        .merge(app.agents.as_ref().map(|a| a.router()).unwrap_or_default())
        .merge(app.jobs.router())
        .merge(app.gateway.router())
        .merge(crate::oauth::router(app.clone()))
        .merge(crate::mcp::router(app.clone()))
        .merge(crate::skills::router(app.clone()))
        .merge(crate::studio::router(app.clone()))
        .merge(crate::team::router(app.clone()))
        .merge(crate::ops::router(app.clone()))
        .merge(crate::eval_runs::router(app.clone()))
        .merge(crate::projects::router(app.clone()))
        .merge(crate::branches::router(app.clone()))
        .merge(crate::log_drains::router(app.clone()))
        .merge(crate::vectors::router(app.clone()))
        .merge(crate::memory::router(app.clone()))
        .merge(crate::migrations::router(app.clone()))
        .merge(crate::vault::router(app.clone()))
        .merge(crate::advisors::router(app.clone()))
        .layer(axum::middleware::from_fn_with_state(app.clone(), crate::team::gate))
        .layer(axum::middleware::from_fn_with_state(app.clone(), crate::studio::record));
    #[cfg(unix)]
    let routes = crate::saas::mcp::tenant_routes(routes, &app);
    // a project's own domain is turned into `/p/<name>` before the routes are matched
    Router::new().fallback_service(routes).layer(axum::middleware::from_fn_with_state(app, crate::projects::by_domain))
}

async fn root(State(app): State<App>) -> Json<Value> {
    Json(json!({
        "name": "forkbase",
        "version": fb_core::VERSION,
        "mode": app.mode.as_str(),
        "health": "/health",
        "auth": fb_auth::PREFIX,
        "rest": fb_rest::PREFIX,
        "graphql": fb_graphql::PREFIX,
        "realtime": fb_realtime::PREFIX,
        "storage": fb_storage::PREFIX,
        "agents": app.agents.as_ref().map(|_| fb_agents::PREFIX),
        "jobs": fb_jobs::PREFIX,
        "functions": fb_jobs::http::PREFIX,
        "gateway": fb_gateway::PREFIX,
        "llm": fb_gateway::LLM_PREFIX,
        "dashboard": crate::studio::PAGES,
    }))
}

/// The database's state: whether it answered, what it is.
async fn database(app: &App) -> Value {
    let (size, available) = app.db.pool_status();
    let ping = app.db.ping().await;
    let mut v = json!({
        "ok": ping.is_ok(),
        "kind": app.db.kind().as_str(),
        "version": app.db.version(),
        "pool": { "size": size, "available": available },
    });
    if let Err(e) = ping {
        v["error"] = e.to_string().into();
    }
    v
}

async fn engine(app: &App) -> Value {
    match &app.engine {
        None => Value::Null,
        Some(e) => json!({ "ok": e.healthy().await, "version": e.version().await }),
    }
}

async fn health(State(app): State<App>) -> impl IntoResponse {
    let (db, engine) = tokio::join!(database(&app), engine(&app));
    let ok = db["ok"] == true && (engine.is_null() || engine["ok"] == true);
    let body = json!({
        "status": if ok { "ok" } else { "degraded" },
        "version": fb_core::VERSION,
        "mode": app.mode.as_str(),
        "instance": app.instance,
        "uptime_s": app.started.elapsed().as_secs(),
        "database": db,
        "engine": engine,
    });
    (if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }, Json(body))
}

async fn metrics(State(app): State<App>) -> impl IntoResponse {
    let db_up = app.db.ping().await.is_ok() as u8;
    let (size, available) = app.db.pool_status();
    let mut out = String::new();
    let mut gauge = |name: &str, help: &str, value: String| {
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"));
    };
    gauge("forkbase_up", "1 while Forkbase serves.", "1".into());
    gauge("forkbase_database_up", "1 when the database answers.", db_up.to_string());
    gauge("forkbase_pool_connections", "Connections in the database pool.", size.to_string());
    gauge("forkbase_pool_available", "Free connections in the database pool.", available.to_string());
    gauge("forkbase_uptime_seconds", "Seconds since Forkbase started.", app.started.elapsed().as_secs().to_string());
    if let Some(e) = &app.engine {
        gauge("forkbase_engine_up", "1 when the bundled engine answers.", (e.healthy().await as u8).to_string());
    }
    out.push_str(&app.observe.prometheus());
    out.push_str(&crate::memory::prometheus());
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], out)
}
