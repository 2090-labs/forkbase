//! The dashboard's schema and operations pages, at `/platform/v1` (service key, or a member's key: see `team`):
//!
//! - `GET /database?schema=public`: the schema's indexes, views, functions, triggers and enums, and the database's
//!   roles, read from `pg_catalog` (the same in both modes). The tables and their keys are `GET /tables`.
//! - `GET /connection`: where apps reach the database and this server, with no secrets (where to find them instead).
//! - `GET /backups`: the backups (data folder or S3), the schedule and its last run; chronos mode: main's checkpoints
//!   too; postgres mode: the `pg_dump`/`pg_restore` found.
//! - `POST /backups`: a backup now (see `backups`): `pg_dump` in postgres mode, the engine's folder in chronos mode.
//!   `{"kind": "pre-upgrade"}` names it as made before an upgrade.
//! - `GET /upgrade`: this install's version, the newest release, the settings and the last upgrade (`?refresh=1`
//!   asks for the newest now). `POST /upgrade {version?, backup?}`: upgrade in the background and restart on it
//!   (`GET` follows it). `POST /upgrade/restart`: restart on the `forkbase` installed now. Admins only.
//! - `DELETE /backups/<name>`: deletes a backup. `GET /backups/<name>/download`: its bytes (admins only).
//! - `POST /backups/restore {backup, confirm: true}`: postgres mode: the database back as a backup holds it, after a
//!   `pre-restore` backup.
//! - `POST /backups/checkpoints {name}`: chronos mode: marks main as it is now, to restore later.
//! - `POST /backups/restore {checkpoint | at, confirm: true}`: chronos mode: puts main back as it was at a checkpoint or
//!   a time (`"2026-12-02 09:00:00"`, `"10 minutes ago"`). The rows are written back as an ordinary write, so history
//!   keeps what they replaced, and it can itself be undone the same way. Forkbase's own tables go back too.
//! - `GET /backups/dump`: postgres mode: `pg_dump --format=custom` of the database, streamed (admins only).

use crate::App;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role};
use fb_core::{Config, DbMode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::Path;

const PREFIX: &str = crate::studio::PREFIX;

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/database"), get(database))
        .route(&format!("{PREFIX}/connection"), get(connection_info))
        .route(&format!("{PREFIX}/backups"), get(backups).post(backup_now))
        .route(&format!("{PREFIX}/backups/checkpoints"), post(checkpoint))
        .route(&format!("{PREFIX}/backups/restore"), post(restore))
        .route(&format!("{PREFIX}/backups/dump"), get(dump))
        .route(&format!("{PREFIX}/backups/{{name}}"), axum::routing::delete(delete_backup))
        .route(&format!("{PREFIX}/backups/{{name}}/download"), get(download_backup))
        .route(&format!("{PREFIX}/upgrade"), get(upgrade_status).post(upgrade_now))
        .route(&format!("{PREFIX}/upgrade/restart"), post(upgrade_restart))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    match app.auth.caller(h).await?.role {
        Role::Service => Ok(()),
        _ => Err(Fail::forbidden("the dashboard's API needs the service_role key or a member key")),
    }
}

fn body(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body is not JSON: {e}")))
}

fn engine_err(e: fb_engine::EngineError) -> Fail {
    match e.status {
        400 | 404 | 409 | 422 => Fail::new(StatusCode::BAD_REQUEST, "engine", e.message),
        _ => Fail::upstream(format!("the engine: {}", e.message)),
    }
}

fn chronos_only<'a>(app: &'a App, what: &str) -> Res<&'a fb_engine::Engine> {
    app.engine.as_ref().ok_or_else(|| {
        Fail::new(StatusCode::CONFLICT, "mode", format!("{what} is for chronos mode; in postgres mode back up your Postgres (GET /platform/v1/backups/dump)"))
    })
}

// ---- the database's objects ----

fn plain_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One section of `/database`: its rows, or the database's error (a catalog the engine lacks leaves it null).
async fn section(c: &fb_db::Conn, sql: &str, schema: &str, row: impl Fn(&fb_db::tokio_postgres::Row) -> Value) -> Value {
    match c.query(sql, &[&schema]).await {
        Ok(rows) => Value::Array(rows.iter().map(row).collect()),
        Err(e) => json!({ "error": e.to_string() }),
    }
}

async fn database(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let schema = q.get("schema").map(String::as_str).unwrap_or("public");
    if !plain_name(schema) {
        return Err(Fail::bad("schema: a schema's name"));
    }
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let schemas = c
        .query(
            "select nspname::text from pg_namespace where nspname not like 'pg\\_%' and nspname <> 'information_schema' order by 1",
            &[],
        )
        .await
        .map(|r| r.iter().map(|r| r.get::<_, String>(0)).collect::<Vec<_>>())
        .unwrap_or_default();
    let indexes = section(
        &c,
        "select t.relname::text, i.relname::text, pg_get_indexdef(i.oid)::text, x.indisunique, x.indisprimary, \
                pg_relation_size(i.oid)::bigint \
         from pg_index x join pg_class i on i.oid = x.indexrelid join pg_class t on t.oid = x.indrelid \
         join pg_namespace n on n.oid = t.relnamespace where n.nspname = $1 order by 1, 2",
        schema,
        |r| {
            json!({ "table": r.get::<_, String>(0), "name": r.get::<_, String>(1), "definition": r.get::<_, String>(2),
                    "unique": r.get::<_, bool>(3), "primary": r.get::<_, bool>(4), "bytes": r.get::<_, Option<i64>>(5) })
        },
    )
    .await;
    let views = section(
        &c,
        "select c.relname::text, c.relkind = 'm', pg_get_viewdef(c.oid)::text from pg_class c \
         join pg_namespace n on n.oid = c.relnamespace where n.nspname = $1 and c.relkind in ('v', 'm') order by 1",
        schema,
        |r| json!({ "name": r.get::<_, String>(0), "materialized": r.get::<_, bool>(1), "definition": r.get::<_, Option<String>>(2) }),
    )
    .await;
    let functions = section(
        &c,
        "select p.proname::text, pg_get_function_identity_arguments(p.oid)::text, pg_get_function_result(p.oid)::text, \
                l.lanname::text, p.prokind::text, p.prosecdef, \
                case when p.prokind in ('f', 'p') then pg_get_functiondef(p.oid)::text end \
         from pg_proc p join pg_namespace n on n.oid = p.pronamespace join pg_language l on l.oid = p.prolang \
         where n.nspname = $1 order by 1, 2",
        schema,
        |r| {
            let kind = match r.get::<_, String>(4).as_str() {
                "p" => "procedure",
                "a" => "aggregate",
                "w" => "window",
                _ => "function",
            };
            json!({ "name": r.get::<_, String>(0), "arguments": r.get::<_, Option<String>>(1), "returns": r.get::<_, Option<String>>(2),
                    "language": r.get::<_, String>(3), "kind": kind, "security_definer": r.get::<_, bool>(5),
                    "definition": r.get::<_, Option<String>>(6) })
        },
    )
    .await;
    let triggers = section(
        &c,
        "select t.tgname::text, c.relname::text, pg_get_triggerdef(t.oid)::text, t.tgenabled::text <> 'D' \
         from pg_trigger t join pg_class c on c.oid = t.tgrelid join pg_namespace n on n.oid = c.relnamespace \
         where not t.tgisinternal and n.nspname = $1 order by 2, 1",
        schema,
        |r| {
            json!({ "name": r.get::<_, String>(0), "table": r.get::<_, String>(1), "definition": r.get::<_, String>(2),
                    "enabled": r.get::<_, bool>(3) })
        },
    )
    .await;
    let labels = section(
        &c,
        "select t.typname::text, e.enumlabel::text from pg_type t join pg_enum e on e.enumtypid = t.oid \
         join pg_namespace n on n.oid = t.typnamespace where n.nspname = $1 order by 1, e.enumsortorder",
        schema,
        |r| json!([r.get::<_, String>(0), r.get::<_, String>(1)]),
    )
    .await;
    let enums = match labels.as_array() {
        Some(rows) => {
            let mut by: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for r in rows {
                by.entry(r[0].as_str().unwrap_or_default().to_string()).or_default().push(r[1].clone());
            }
            Value::Array(by.into_iter().map(|(n, l)| json!({ "name": n, "values": l })).collect())
        }
        None => labels,
    };
    let roles = match c
        .query(
            "select rolname::text, rolsuper, rolcanlogin, rolbypassrls, rolcreaterole, rolcreatedb from pg_roles order by 1",
            &[],
        )
        .await
    {
        Ok(rows) => Value::Array(
            rows.iter()
                .map(|r| {
                    let name: String = r.get(0);
                    let ours = ["anon", "authenticated", "service_role"].contains(&name.as_str());
                    let system = name.starts_with("pg_");
                    json!({ "name": name, "superuser": r.get::<_, bool>(1), "login": r.get::<_, bool>(2),
                            "bypass_rls": r.get::<_, bool>(3), "create_role": r.get::<_, bool>(4), "create_db": r.get::<_, bool>(5),
                            "system": system, "forkbase": ours })
                })
                .collect(),
        ),
        Err(e) => json!({ "error": e.to_string() }),
    };
    Ok(Json(json!({
        "schema": schema, "schemas": schemas, "indexes": indexes, "views": views, "functions": functions,
        "triggers": triggers, "enums": enums, "roles": roles,
    })))
}

// ---- connection info ----

/// Where apps reach the database and this server, worked out once at start. Never a password or token.
pub fn connection(cfg: &Config, url: &str, addr: SocketAddr) -> Value {
    let api = cfg.auth.external_url.clone().unwrap_or_else(|| format!("http://{addr}")).trim_end_matches('/').to_string();
    let database = match cfg.mode {
        DbMode::Postgres => {
            let (shown, host, port, name, user, pooler) = match url::Url::parse(url) {
                Ok(mut u) => {
                    if u.password().is_some() {
                        let _ = u.set_password(Some("PASSWORD"));
                    }
                    let host = u.host_str().unwrap_or_default().to_string();
                    let port = u.port().unwrap_or(5432);
                    let pooler = host.contains("pooler") || port == 6543 || u.query_pairs().any(|(k, _)| k == "pgbouncer");
                    (u.to_string(), host, port, u.path().trim_start_matches('/').to_string(), u.username().to_string(), pooler)
                }
                Err(_) => ("(not a URL)".into(), String::new(), 0, String::new(), String::new(), false),
            };
            json!({
                "url": shown, "host": host, "port": port, "database": name, "user": user,
                "pooler": pooler, "pool_size": cfg.pool_size,
                "password": "the one in database.url (FORKBASE_DATABASE_URL)",
            })
        }
        DbMode::Chronos => {
            let l = cfg.chronos_pg_listen;
            json!({
                "url": format!("postgres://app:ENGINE_TOKEN@{}:{}/main?sslmode=require", l.ip(), l.port()),
                "host": l.ip().to_string(), "port": l.port(), "database": "main", "user": "app (any name but forkbase)",
                "pooler": false, "pool_size": cfg.pool_size, "sslmode": "require",
                "password": "engine_token in the data folder's secrets.json (jq -r .engine_token secrets.json)",
                "worlds": "an agent's run gets its own URL, to its world, from POST /agents/v1/runs",
            })
        }
    };
    json!({
        "mode": cfg.mode.as_str(),
        "api": api,
        "rest": format!("{api}{}", fb_rest::PREFIX),
        "realtime": format!("{}{}/websocket", api.replacen("http", "ws", 1), fb_realtime::PREFIX),
        "mcp": format!("{api}/mcp"),
        "database": database,
    })
}

async fn connection_info(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(app.connection.clone()))
}

// ---- backups (see `backups`) ----

/// Files and bytes under `p` (at most 100,000 files counted).
pub(crate) fn size_of(p: &Path) -> (u64, u64) {
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                files += 1;
                bytes += m.len();
                if files >= 100_000 {
                    return (files, bytes);
                }
            }
        }
    }
    (files, bytes)
}

async fn backups(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let folder = app.backups.folder();
    let list: Vec<Value> = app.backups.list().await.map_err(Fail::upstream)?.iter().map(crate::backups::Item::json).collect();
    let schedule = app.backups.about();
    Ok(Json(match &app.engine {
        Some(e) => {
            let main = e.op("world", json!({ "branch": "main" }), None).await.map_err(engine_err)?;
            let restore_from = format!(
                "stop forkbase; mv {data}/chronos/db {data}/chronos/db.before-restore; cp -R {folder}/<name> {data}/chronos/db; start forkbase \
                 (a backup kept on S3 or downloaded is a .tar.gz of that folder: extract it there instead)",
                data = app.data.display(),
                folder = folder.display()
            );
            json!({
                "mode": "chronos",
                "checkpoints": main["checkpoints"].clone(),
                "backups": list,
                "folder": folder,
                "schedule": schedule,
                "restore_from_backup": restore_from,
            })
        }
        None => {
            let tool = |name: &'static str| {
                let app = app.clone();
                async move {
                    match crate::backups::tool(name, app.db.version()).await {
                        Ok((path, version)) => json!({ "path": path, "version": version }),
                        Err(e) => json!({ "error": e.message }),
                    }
                }
            };
            json!({
                "mode": "postgres",
                "backups": list,
                "folder": folder,
                "schedule": schedule,
                "pg_dump": tool("pg_dump").await,
                "pg_restore": tool("pg_restore").await,
                "server_version": app.db.version(),
            })
        }
    }))
}

/// `YYYYMMDD-HHMMSS` in UTC.
pub(crate) fn stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn busy() -> Fail {
    Fail::new(StatusCode::CONFLICT, "busy", "a backup or a restore is running: wait for it")
}

async fn backup_now(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    // `forkbase upgrade` marks the one it makes before swapping binaries
    let kind = match body(&b)?["kind"].as_str() {
        None | Some("manual") => "manual",
        Some("pre-upgrade") => "pre-upgrade",
        Some(k) => return Err(Fail::bad(format!("kind {k:?}: manual or pre-upgrade"))),
    };
    let Ok(_one) = app.backups.busy.try_lock() else { return Err(busy()) };
    let b = app.backups.make(&app, kind).await?;
    Ok((StatusCode::CREATED, Json(b.json())).into_response())
}

/// Deletes a backup the list shows, by its name (never a path).
async fn delete_backup(State(app): State<App>, h: HeaderMap, axum::extract::Path(name): axum::extract::Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    let b = app.backups.find(&name).await?;
    app.backups.delete(&b).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A backup's bytes (admins only): the `.dump`, or a `.tar.gz` of an engine folder.
async fn download_backup(State(app): State<App>, h: HeaderMap, axum::extract::Path(name): axum::extract::Path<String>) -> Res<Response> {
    service(&app, &h).await?;
    let b = app.backups.find(&name).await?;
    app.backups.download(&b).await
}

async fn checkpoint(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    let e = chronos_only(&app, "a checkpoint")?;
    let req = body(&b)?;
    let name = req["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.len() <= 80 && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.: ".contains(c)))
        .ok_or_else(|| Fail::bad("name: up to 80 letters, digits, spaces and - _ . :"))?;
    let v = e.op("checkpoint", json!({ "branch": "main", "name": name }), None).await.map_err(engine_err)?;
    Ok((StatusCode::CREATED, Json(json!({ "name": name, "at": v["at"] }))).into_response())
}

async fn restore(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let req = body(&b)?;
    if let Some(name) = req["backup"].as_str() {
        if req["confirm"] != true {
            return Err(Fail::bad(
                "send confirm: true. The whole database goes back as the backup holds it, Forkbase's own tables (users, keys, jobs) included; a pre-restore backup is made first",
            ));
        }
        let item = app.backups.find(name).await?;
        let Ok(_one) = app.backups.busy.try_lock() else { return Err(busy()) };
        let safety = app.backups.restore(&app, &item).await?;
        return Ok(Json(json!({ "restored": item.name, "safety_backup": safety.name })));
    }
    let e = chronos_only(&app, "restoring to a checkpoint or a time (postgres mode restores a backup: send backup)")?;
    if req["confirm"] != true {
        return Err(Fail::bad(
            "send confirm: true. main goes back as it was then, Forkbase's own tables (users, runs, jobs) included; history keeps what it replaces",
        ));
    }
    let args = match (req["checkpoint"].as_str(), req["at"].as_str()) {
        (Some(c), _) => json!({ "branch": "main", "checkpoint": c }),
        (None, Some(at)) if !at.trim().is_empty() && at.len() <= 64 => json!({ "branch": "main", "at": at.trim() }),
        _ => return Err(Fail::bad("checkpoint (a checkpoint's name) or at (\"2026-12-02 09:00:00\", \"10 minutes ago\")")),
    };
    let v = e.op("restore", args, None).await.map_err(engine_err)?;
    // the REST schema and anything cached from main may be stale now
    let _ = app.rest.reload().await;
    Ok(Json(json!({ "restored": v["restored"], "to": req["checkpoint"].as_str().or(req["at"].as_str()) })))
}

static DUMPING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn dump(State(app): State<App>, h: HeaderMap) -> Res<Response> {
    service(&app, &h).await?;
    let Some(url) = app.database_url.clone() else {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "mode",
            "chronos mode: make a backup (POST /platform/v1/backups) instead; it is a folder the engine opens as it is",
        ));
    };
    let (bin, _) = crate::backups::tool("pg_dump", app.db.version()).await?;
    let Ok(guard) = DUMPING.try_lock() else {
        return Err(Fail::new(StatusCode::CONFLICT, "busy", "a dump is already being made: wait for it"));
    };
    let mut u = url::Url::parse(&url).map_err(|e| Fail::internal(format!("database.url: {e}")))?;
    let password = u.password().map(|p| url_decode(p));
    let _ = u.set_password(None);
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["--format=custom", "--no-owner", "--no-privileges", "--dbname"])
        .arg(u.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(p) = password {
        cmd.env("PGPASSWORD", p);
    }
    let mut child = cmd.spawn().map_err(|e| Fail::internal(format!("pg_dump: {e}")))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    use tokio::io::AsyncReadExt;
    let mut first = vec![0u8; 64 * 1024];
    let n = out.read(&mut first).await.map_err(|e| Fail::internal(format!("pg_dump: {e}")))?;
    if n == 0 {
        let mut msg = String::new();
        let _ = err.read_to_string(&mut msg).await;
        let _ = child.wait().await;
        return Err(Fail::upstream(format!("pg_dump: {}", msg.trim().lines().last().unwrap_or("it wrote nothing"))));
    }
    first.truncate(n);
    let stream = futures_util::stream::unfold((Some(first), out, child, guard), |(first, mut out, mut child, guard)| async move {
        if let Some(f) = first {
            return Some((Ok::<_, std::io::Error>(Bytes::from(f)), (None, out, child, guard)));
        }
        let mut buf = vec![0u8; 64 * 1024];
        match out.read(&mut buf).await {
            Ok(0) => {
                let _ = child.wait().await;
                drop(guard);
                None
            }
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), (None, out, child, guard)))
            }
            Err(e) => Some((Err(e), (None, out, child, guard))),
        }
    });
    let name = format!("forkbase-{}.dump", stamp(now_ms()));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

// ---- upgrades (see `upgrade`) ----

async fn upgrade_status(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let mut checked = None;
    if q.get("refresh").is_some_and(|v| v == "1" || v == "true") {
        checked = app.upgrades.check().await.err();
    }
    let mut v = app.upgrades.status().await;
    if let Some(e) = checked {
        v["check_error"] = e.into();
    }
    Ok(Json(v))
}

/// Starts an upgrade in the background (it ends by restarting this server); `GET /upgrade` follows it.
async fn upgrade_now(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    if !app.projects.enabled() {
        return Err(Fail::forbidden("Only the host operator can upgrade or restart Forkbase."));
    }
    let req = body(&b)?;
    let version = match &req["version"] {
        Value::Null => None,
        Value::String(v) if crate::upgrade::Version::parse(v).is_some() => Some(v.clone()),
        _ => return Err(Fail::bad("version: a release version, like 1.2.0 (default: the newest)")),
    };
    let backup = match &req["backup"] {
        Value::Null => app.upgrades.cfg.backup,
        Value::Bool(b) => *b,
        _ => return Err(Fail::bad("backup: true or false")),
    };
    if let Some(why) = crate::upgrade::not_here() {
        return Err(Fail::new(StatusCode::CONFLICT, "upgrade", why));
    }
    if app.upgrades.status().await["phase"].is_string() {
        return Err(Fail::new(StatusCode::CONFLICT, "busy", "an upgrade is running already"));
    }
    let a = app.clone();
    tokio::spawn(async move {
        if let Err(e) = a.upgrades.run(&a, version.as_deref(), backup, "dashboard").await {
            tracing::error!("the upgrade failed: {e}");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "started": true, "backup": backup }))).into_response())
}

/// Restarts this server on the `forkbase` installed now (`forkbase upgrade` asks for it after swapping binaries).
async fn upgrade_restart(State(app): State<App>, h: HeaderMap) -> Res<Response> {
    service(&app, &h).await?;
    if !app.projects.enabled() {
        return Err(Fail::forbidden("Only the host operator can upgrade or restart Forkbase."));
    }
    if !crate::upgrade::restarts() {
        return Err(Fail::new(StatusCode::CONFLICT, "restart", "this server isn't run by `forkbase start`, so it can't restart itself: restart it the way it was started"));
    }
    tokio::spawn(async {
        // the answer goes out first
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::upgrade::request_restart();
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "restarting": true, "version": fb_core::VERSION }))).into_response())
}

pub(crate) fn url_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", s.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_764_667_200_000), "20251202-092000");
        assert_eq!(stamp(951_782_400_000), "20000229-000000");
    }

    #[test]
    fn passwords_are_decoded() {
        assert_eq!(url_decode("p%40ss%2Bw"), "p@ss+w");
        assert_eq!(url_decode("plain"), "plain");
    }
}
