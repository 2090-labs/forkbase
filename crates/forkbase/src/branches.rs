//! Dev and preview branches of this project (`/platform/v1/branches`, `forkbase branch ...`).
//!
//! A branch is a Forkbase server of its own, run like another project (`projects`, `Kind::Branch`): in
//! `<data>/branches/<name>/`, with its own secrets, so its own API keys (a main key is refused there, and a branch's
//! key is refused on main), reached at `/b/<name>/...`. Its database starts as either:
//!
//! - `copy` (the default): main's data as it is now. postgres mode: `pg_dump` of main restored into a new database
//!   `fb_br_<name>` on the same server (the Postgres client tools are needed); chronos mode: the engine's `backup` of
//!   main, which the branch's own engine opens.
//! - `migrations`: an empty database, then main's app migrations (`forkbase.app_migrations`, the ones pushed since 0.7
//!   keep their SQL) applied in order.
//!
//! A copy is made safe to run beside main before the branch first starts (`scrub`, through a `branch-fresh` file):
//! main's signing keys, sessions, refresh tokens and MCP tokens go (the branch makes its own), log drains and agents'
//! webhooks go, job schedules are paused, and it gets an instance id of its own.
//!
//! `POST /branches/<name>/reset` makes the database again the same way; `POST /branches/<name>/merge` applies the
//! branch's migrations that main doesn't have to main, in order (a version on both with other SQL stops it). Each one
//! merged keeps the branch's name in `merged_from` and who merged it in `applied_by`.
//!
//! Main remembers its branches in `forkbase.branch_log`: when each was made, last merged and deleted. A deleted branch
//! is still listed (`deleted` in `GET /branches`), so the version graph can show it.

use crate::App;
use crate::projects::{self, Prepare, Projects};
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get, post};
use fb_auth::{Fail, Res};
use fb_core::DbMode;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const PREFIX: &str = crate::studio::PREFIX;
/// Where a branch's API is reached on this server.
pub const MOUNT: &str = "/b";
/// In a branch's data folder until its first start has made its copy safe (`scrub`).
pub const FRESH: &str = "branch-fresh";
pub const FROM: [&str; 2] = ["copy", "migrations"];

/// What a copy of main must not keep, run once by the branch's own server before it serves: credentials main issued
/// (and sealed with main's secret, which the branch hasn't), and what would act on the world from two places.
const SCRUB: &[&str] = &[
    "delete from auth.refresh_tokens",
    "delete from auth.sessions",
    "delete from auth.one_time",
    "delete from auth.oauth_states",
    "delete from auth.keys",
    "delete from forkbase.member_sessions",
    "delete from mcp.tokens",
    "delete from mcp.codes",
    "delete from forkbase.log_drains",
    "delete from agents.deliveries",
    "delete from agents.webhooks",
    "update jobs.schedules set enabled = false",
    "delete from forkbase.instance",
];

/// In a branch's server at its first start: makes a copy of main safe to run (see `SCRUB`).
pub async fn scrub(db: &fb_db::Db) -> Result<(), String> {
    let c = db.conn().await.map_err(|e| e.to_string())?;
    for sql in SCRUB {
        c.batch_execute(sql).await.map_err(|e| format!("{sql}: {}", fb_db::sql_words(&e)))?;
    }
    Ok(())
}

/// The copy of main a new (or reset) branch starts from, made in its folder and database before it starts.
fn copy_of_main(app: &App, set: &Arc<Projects>, name: &str) -> Prepare {
    let app = app.clone();
    let dir = set.dir(name);
    let url = set.database_url_of(name);
    Box::pin(async move {
        std::fs::create_dir_all(&dir).map_err(|e| Fail::internal(format!("{}: {e}", dir.display())))?;
        match app.mode {
            DbMode::Postgres => {
                let url = url.ok_or_else(|| Fail::internal("postgres mode without database.url"))?;
                let tmp = dir.join(".copy.dump");
                let made = async {
                    crate::backups::pg_dump(&app, &tmp).await?;
                    crate::backups::pg_restore_into(&app, &url, &tmp).await
                }
                .await;
                let _ = std::fs::remove_file(&tmp);
                made?;
            }
            DbMode::Chronos => {
                let e = app.engine.as_ref().ok_or_else(|| Fail::internal("chronos mode without its engine"))?;
                let state = dir.join("chronos");
                std::fs::create_dir_all(&state).map_err(|err| Fail::internal(format!("{}: {err}", state.display())))?;
                let to = std::fs::canonicalize(&state).map_err(|err| Fail::internal(format!("{}: {err}", state.display())))?.join("db");
                e.op("backup", json!({ "to": to }), None).await.map_err(|err| Fail::upstream(format!("copying main: {}", err.message)))?;
                // the copied folder is opened with the engine tokens it was made with; the branch's JWT secret is its own
                let path = fb_core::Secrets::path(&dir);
                if !path.exists() {
                    let main = fb_core::Secrets::load_or_create(&app.data).map_err(Fail::internal)?;
                    let own = fb_core::Secrets { jwt_secret: fb_core::token(""), ..main };
                    let text = serde_json::to_vec_pretty(&own).map_err(Fail::internal)?;
                    fb_core::write_private(&path, &text).map_err(|err| Fail::internal(format!("{}: {err}", path.display())))?;
                }
            }
        }
        let mark = dir.join(FRESH);
        fb_core::write_private(&mark, b"made from main: scrubbed at its first start\n").map_err(|e| Fail::internal(format!("{}: {e}", mark.display())))?;
        Ok(())
    })
}

/// Main's app migrations, oldest first: (version, name, checksum, SQL when kept).
async fn main_migrations(app: &App) -> Res<Vec<(String, String, String, Option<String>)>> {
    let c = app.db.conn().await?;
    let rows = c
        .query("select version, name, checksum, sql from forkbase.app_migrations", &[])
        .await
        .map_err(|e| Fail::internal(fb_db::sql_words(&e)))?;
    let mut out: Vec<_> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))).collect();
    out.sort_by(|a: &(String, String, String, Option<String>), b| crate::migrations::by_version(&a.0, &b.0));
    Ok(out)
}

/// Applies main's app migrations to a branch, in order: what each did.
async fn seed(app: &App, name: &str) -> Res<Vec<Value>> {
    let set = &app.branches;
    set.wait_running(name, Duration::from_secs(200)).await?;
    let mut out = vec![];
    for (version, mname, _, sql) in main_migrations(app).await? {
        let Some(sql) = sql else {
            out.push(json!({ "version": version, "name": mname, "status": "skipped", "reason": "applied before 0.7: its SQL wasn't kept" }));
            continue;
        };
        let r = set.call(name, reqwest::Method::POST, &format!("{PREFIX}/migrations"), Some(&json!({ "version": version, "name": mname, "sql": sql }))).await?;
        out.push(json!({ "version": version, "name": mname, "status": r["status"] }));
    }
    Ok(out)
}

/// Applies the branch's migrations main doesn't have to main, oldest first, through main's own migrations API.
async fn merge(app: &App, name: &str, dry_run: bool, who: &str) -> Res<Value> {
    let theirs = app.branches.call(name, reqwest::Method::GET, &format!("{PREFIX}/migrations?sql=true"), None).await?;
    let ours = main_migrations(app).await?;
    let mut merged = vec![];
    let mut same = vec![];
    for m in theirs["migrations"].as_array().into_iter().flatten() {
        let (Some(version), Some(mname)) = (m["version"].as_str(), m["name"].as_str()) else { continue };
        if let Some(o) = ours.iter().find(|o| o.0 == version) {
            if Some(o.2.as_str()) != m["checksum"].as_str() {
                return Err(Fail::conflict(format!(
                    "migration {version} is on main with other SQL than on the branch: nothing after it was merged (merged so far: {})",
                    merged.len()
                )));
            }
            same.push(version.to_string());
            continue;
        }
        let Some(sql) = m["sql"].as_str() else {
            return Err(Fail::conflict(format!("the branch's migration {version} has no SQL kept (applied before 0.7): push it to main yourself")));
        };
        let r = self_call(app, reqwest::Method::POST, "/migrations", &json!({ "version": version, "name": mname, "sql": sql, "dry_run": dry_run })).await?;
        if !dry_run && r["status"] == "applied" {
            // applied through the service key: the row says where it came from and who merged it
            let c = app.db.conn().await?;
            c.execute("update forkbase.app_migrations set merged_from = $2, applied_by = $3 where version = $1", &[&version, &name, &who])
                .await
                .map_err(|e| Fail::internal(fb_db::sql_words(&e)))?;
        }
        merged.push(json!({ "version": version, "name": mname, "status": r["status"], "ms": r["ms"] }));
    }
    let theirs_versions: Vec<&str> = theirs["migrations"].as_array().into_iter().flatten().filter_map(|m| m["version"].as_str()).collect();
    let behind: Vec<&String> = ours.iter().map(|o| &o.0).filter(|v| !theirs_versions.contains(&v.as_str())).collect();
    Ok(json!({ "branch": name, "dry_run": dry_run, "merged": merged, "already_on_main": same, "main_only": behind }))
}

/// This server's own `/platform/v1` with its service key.
async fn self_call(app: &App, method: reqwest::Method, path: &str, body: &Value) -> Res<Value> {
    let res = reqwest::Client::new()
        .request(method, format!("{}{PREFIX}{path}", app.self_url))
        .header("apikey", &app.service_key)
        .bearer_auth(&app.service_key)
        .timeout(Duration::from_secs(660))
        .json(body)
        .send()
        .await
        .map_err(|e| Fail::internal(format!("main's API: {e}")))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = v["message"].as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        return Err(Fail::new(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY), "merge", format!("on main: {msg}")));
    }
    Ok(v)
}

// ---- main's record of its branches ----

/// The row of `name`'s branch as it is now in `forkbase.branch_log`, made from its entry if it has none (a branch made
/// before the log was kept).
async fn logged(app: &App, e: &projects::Entry) -> Res<String> {
    let c = app.db.conn().await?;
    let sql = |e: fb_db::tokio_postgres::Error| Fail::internal(fb_db::sql_words(&e));
    let rows = c.query("select id from forkbase.branch_log where name = $1 and deleted_at is null", &[&e.name]).await.map_err(sql)?;
    if let Some(r) = rows.first() {
        return Ok(r.get(0));
    }
    let id = fb_core::id("brl_");
    c.execute(
        "insert into forkbase.branch_log (id, name, origin, created_at, created_by) values ($1, $2, $3, $4, $5)",
        &[&id, &e.name, &e.from, &e.created_at, &e.created_by],
    )
    .await
    .map_err(sql)?;
    Ok(id)
}

/// A change to a branch's row, after the branch itself changed: a failure is logged, not returned (the branch did change).
async fn note(app: &App, e: &projects::Entry, set: &str, args: &[&(dyn fb_db::tokio_postgres::types::ToSql + Sync)]) {
    let done = async {
        let id = logged(app, e).await?;
        let c = app.db.conn().await?;
        let mut all: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = vec![&id];
        all.extend_from_slice(args);
        c.execute(&format!("update forkbase.branch_log set {set} where id = $1"), &all).await.map_err(|e| Fail::internal(fb_db::sql_words(&e)))?;
        Ok::<_, Fail>(())
    };
    if let Err(f) = done.await {
        tracing::warn!("keeping branch {}'s history: {}", e.name, f.message);
    }
}

/// A branch in the log: (name, origin, created_at, created_by, merged_at, merges, deleted_at, deleted_by).
type Logged = (String, Option<String>, i64, Option<String>, Option<i64>, i32, Option<i64>, Option<String>);

async fn log_rows(app: &App) -> Res<Vec<Logged>> {
    let c = app.db.conn().await?;
    let rows = c
        .query("select name, origin, created_at, created_by, merged_at, merges, deleted_at, deleted_by from forkbase.branch_log", &[])
        .await
        .map_err(|e| Fail::internal(fb_db::sql_words(&e)))?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6), r.get(7))).collect())
}

/// Who did it, as the log keeps it: a member's email, or `service key`.
fn by(h: &HeaderMap) -> String {
    crate::team::me(h)["email"].as_str().unwrap_or("service key").to_string()
}

// ---- routes ----

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/branches"), get(list).post(create))
        .route(&format!("{PREFIX}/branches/{{name}}"), get(one).delete(delete))
        .route(&format!("{PREFIX}/branches/{{name}}/reset"), post(reset))
        .route(&format!("{PREFIX}/branches/{{name}}/merge"), post(merge_route))
        .route(&format!("{PREFIX}/branches/{{name}}/keys"), get(keys))
        .route(&format!("{MOUNT}/{{name}}"), any(proxy_root))
        .route(&format!("{MOUNT}/{{name}}/{{*rest}}"), any(proxy))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

/// A branch as the API shows it (Supabase's branch fields where they mean the same).
fn shape(p: Value) -> Value {
    let mut p = p;
    p["id"] = p["name"].clone();
    p["parent"] = "main".into();
    p["is_default"] = false.into();
    p
}

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    let entries = app.branches.list().map_err(Fail::internal)?;
    let from: std::collections::HashMap<String, Option<String>> = app
        .branches
        .list_entries()
        .map_err(Fail::internal)?
        .into_iter()
        .map(|e| (e.name, e.from))
        .collect();
    let log = log_rows(&app).await?;
    let branches: Vec<Value> = entries
        .into_iter()
        .map(|p| {
            let f = from.get(p["name"].as_str().unwrap_or_default()).cloned().flatten();
            let row = log.iter().find(|l| l.6.is_none() && p["name"] == l.0.as_str());
            let mut p = shape(p);
            p["from"] = json!(f);
            p["merged_at"] = json!(row.and_then(|l| l.4));
            p["merges"] = json!(row.map_or(0, |l| l.5));
            p
        })
        .collect();
    let mut gone: Vec<&Logged> = log.iter().filter(|l| l.6.is_some()).collect();
    gone.sort_by_key(|l| std::cmp::Reverse(l.6));
    let deleted: Vec<Value> = gone
        .into_iter()
        .map(|l| {
            json!({
                "id": l.0, "name": l.0, "status": "deleted", "from": l.1, "created_at": l.2, "created_by": l.3,
                "merged_at": l.4, "merges": l.5, "deleted_at": l.6, "deleted_by": l.7,
            })
        })
        .collect();
    Ok(Json(json!({
        "enabled": app.branches.enabled(),
        "main": { "id": "main", "name": "main", "is_default": true, "database": app.mode.as_str(), "url": app.external, "status": "running" },
        "branches": branches,
        "deleted": deleted,
    })))
}

async fn one(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    let p = app.branches.list().map_err(Fail::internal)?.into_iter().find(|p| p["name"] == name.as_str());
    let mut p = shape(p.ok_or_else(|| Fail::not_found(format!("there is no branch {name:?}")))?);
    let log = log_rows(&app).await?;
    let row = log.iter().find(|l| l.6.is_none() && l.0 == name);
    p["merged_at"] = json!(row.and_then(|l| l.4));
    p["merges"] = json!(row.map_or(0, |l| l.5));
    Ok(Json(p))
}

fn body(b: &[u8]) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("send JSON: {e}")))
}

async fn create(State(app): State<App>, h: HeaderMap, b: axum::body::Bytes) -> Res<Response> {
    crate::studio::service(&app, &h).await?;
    let req = body(&b)?;
    let name = req["name"].as_str().or(req["branch_name"].as_str()).map(str::trim).unwrap_or_default().to_string();
    projects::check_name(&name).map_err(|e| Fail::bad(e.replace("a project's name", "a branch's name")))?;
    let from = req["from"].as_str().unwrap_or("copy");
    if !FROM.contains(&from) {
        return Err(Fail::bad(format!("from {from:?}: copy (main's data) or migrations (an empty database and main's migrations)")));
    }
    let me = crate::team::me(&h);
    let by = me["email"].as_str().map(str::to_string).or_else(|| Some("service key".into()));
    let prepare = (from == "copy").then(|| copy_of_main(&app, &app.branches, &name));
    let p = app.branches.create_with(&name, Some(app.mode.as_str()), by, Some(from.to_string()), prepare).await?;
    if let Some(e) = app.branches.entry(&name).map_err(Fail::internal)? {
        if let Err(f) = logged(&app, &e).await {
            tracing::warn!("keeping branch {name}'s history: {}", f.message);
        }
    }
    let mut out = shape(p);
    out["from"] = from.into();
    if from == "migrations" {
        out["migrations"] = json!(seed(&app, &name).await?);
    }
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

async fn delete(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    crate::studio::service(&app, &h).await?;
    let e = app.branches.entry(&name).map_err(Fail::internal)?;
    app.branches.delete(&name).await?;
    if let Some(e) = e {
        note(&app, &e, "deleted_at = $2, deleted_by = $3", &[&crate::oauth::now_ms(), &by(&h)]).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn reset(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    let req = body(&b)?;
    if req["confirm"] != true {
        return Err(Fail::bad("send confirm: true. The branch's data and its users are replaced, and its API keys change"));
    }
    let Some(e) = app.branches.entry(&name).map_err(Fail::internal)? else {
        return Err(Fail::not_found(format!("there is no branch {name:?}")));
    };
    let from = e.from.clone().unwrap_or_else(|| "copy".into());
    let prepare = (from == "copy").then(|| copy_of_main(&app, &app.branches, &name));
    app.branches.reset(&name, prepare).await?;
    let mut out = json!({ "name": name, "from": from, "reset": true });
    if from == "migrations" {
        out["migrations"] = json!(seed(&app, &name).await?);
    }
    Ok(Json(out))
}

async fn merge_route(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    let req = body(&b)?;
    let dry_run = req["dry_run"].as_bool().unwrap_or(false);
    let out = merge(&app, &name, dry_run, &crate::migrations::applied_by(&h)).await?;
    let applied = out["merged"].as_array().is_some_and(|m| m.iter().any(|x| x["status"] == "applied"));
    if !dry_run && applied && let Some(e) = app.branches.entry(&name).map_err(Fail::internal)? {
        note(&app, &e, "merged_at = $2, merges = merges + 1", &[&crate::oauth::now_ms()]).await;
    }
    Ok(Json(out))
}

/// A branch's own API keys and URL (admins only).
async fn keys(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    if app.branches.entry(&name).map_err(Fail::internal)?.is_none() {
        return Err(Fail::not_found(format!("there is no branch {name:?}")));
    }
    let path = crate::api_keys_path(&app.branches.dir(&name));
    let text = std::fs::read(&path).map_err(|_| Fail::new(StatusCode::SERVICE_UNAVAILABLE, "branch", format!("the branch {name} has not started yet: try again in a moment")))?;
    let k: Value = serde_json::from_slice(&text).map_err(|e| Fail::internal(format!("{}: {e}", path.display())))?;
    Ok(Json(json!({ "name": name, "url": app.branches.url_of(&name), "anon": k["anon"], "service_role": k["service_role"] })))
}

async fn proxy_root(State(app): State<App>, Path(name): Path<String>, req: Request) -> Response {
    let set = app.branches.clone();
    projects::forward(app, set, name, req).await.unwrap_or_else(|f| f.into_response())
}

async fn proxy(State(app): State<App>, Path((name, _rest)): Path<(String, String)>, req: Request) -> Response {
    let set = app.branches.clone();
    projects::forward(app, set, name, req).await.unwrap_or_else(|f| f.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_names_real_tables() {
        let all = fb_db::migrate::MIGRATIONS.iter().map(|m| m.sql).collect::<Vec<_>>().join("\n");
        for sql in SCRUB {
            let table = sql.split_whitespace().find(|w| w.contains('.')).unwrap();
            assert!(all.contains(&format!("create table {table}")), "{table} is made by a migration");
        }
    }

    #[test]
    fn shapes() {
        let p = shape(json!({ "name": "dev", "status": "running" }));
        assert_eq!((p["id"].as_str(), p["parent"].as_str(), p["is_default"].as_bool()), (Some("dev"), Some("main"), Some(false)));
    }
}
