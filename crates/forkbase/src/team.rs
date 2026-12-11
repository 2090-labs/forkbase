//! Team access to the dashboard: named people instead of one shared service key, each with a role, and an audit log
//! of who changed what.
//!
//! A member signs in with a personal key (`fbtm_...`, shown once, kept as its SHA-256). `gate` (a middleware around
//! every route) checks the member's role against the method and path, then lets the request through as the service
//! key, with the member named in the `x-forkbase-member` header for the routes that record who decided (an approved
//! run's `decided_by`). That header is always removed from what a client sends, so only `gate` can set it.
//!
//! - `viewer` reads everything the dashboard shows, and can try a merge policy against a run;
//! - `operator` also approves, rejects, undoes and discards agents' runs, cancels, retries or runs jobs, and runs eval
//!   suites;
//! - `admin` does everything the service key does, members included.
//!
//! The SQL editor, member management, a database dump and the signing keys are for admins. A viewer's or operator's
//! `/platform/v1/project` leaves out the service key.
//!
//! The audit log keeps every change a member makes (allowed or refused), and the service key's changes to members,
//! backups, policies, auth settings and agents' runs. Members are looked up at most every `CACHE` per key on each
//! server, so taking a key back reaches every server within that.

use crate::App;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role as AuthRole};
use fb_core::MEMBER_HEADER;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PREFIX: &str = crate::studio::PREFIX;
/// How long a member looked up stays trusted on this server.
const CACHE: Duration = Duration::from_secs(5);
/// A member's `last_seen_at` is written at most this often.
const SEEN_EVERY: i64 = 60_000;
pub const KEY_PREFIX: &str = "fbtm_";
/// A dashboard sign-in with an email and a password: a session token.
pub const SESSION_PREFIX: &str = "fbts_";
/// How long a password sign-in lasts: a browser tab's, or a remembered device's.
const SESSION_MS: i64 = 12 * 3_600_000;
const REMEMBER_MS: i64 = 30 * 86_400_000;
/// Wrong passwords for one address before it is locked for `LOCK`.
const MAX_FAILS: u32 = 10;
const LOCK: Duration = Duration::from_secs(15 * 60);
const MIN_PASSWORD: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "viewer" => Some(Role::Viewer),
            "operator" => Some(Role::Operator),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Operator => "operator",
            Role::Admin => "admin",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Member {
    pub id: String,
    pub email: String,
    pub role: Role,
    seen: i64,
}

/// What this server remembers between requests.
#[derive(Default)]
pub struct Team {
    /// key hash -> the member (None: no such key), and when it was looked up
    members: Mutex<HashMap<String, (Option<Member>, Instant)>>,
    /// email -> wrong passwords in a row, and when the first of them was
    fails: Mutex<HashMap<String, (u32, Instant)>>,
    /// (member, project) -> the member's role in that project, when one is set, and when it was looked up
    in_projects: Mutex<HashMap<(String, String), (Option<String>, Instant)>>,
}

impl Team {
    fn forget_all(&self) {
        self.members.lock().unwrap().clear();
        self.in_projects.lock().unwrap().clear();
    }
}

/// A role a member can have in one project: a role, or `none`.
const PROJECT_ROLES: [&str; 4] = ["viewer", "operator", "admin", "none"];

/// The project a path is in (`/p/<name>/...`).
fn project_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/p/")?;
    let name = rest.split('/').next()?;
    (!name.is_empty()).then_some(name)
}

/// A member's role in one project when one is set (`none`: no access), looked up at most every `CACHE`.
async fn project_role(app: &App, member: &str, project: &str) -> Res<Option<String>> {
    let k = (member.to_string(), project.to_string());
    if let Some((r, at)) = app.team.in_projects.lock().unwrap().get(&k).cloned()
        && at.elapsed() < CACHE
    {
        return Ok(r);
    }
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let r = c
        .query_opt("select role from forkbase.member_projects where member_id = $1 and project = $2", &[&member, &project])
        .await
        .map_err(|e| Fail::internal(e.to_string()))?
        .map(|r| r.get::<_, String>(0));
    let mut cache = app.team.in_projects.lock().unwrap();
    if cache.len() > 10_000 {
        cache.clear();
    }
    cache.insert(k, (r.clone(), Instant::now()));
    Ok(r)
}

/// A member's roles in the projects where one is set.
pub async fn project_roles(app: &App, member: &str) -> Res<HashMap<String, String>> {
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let rows = c
        .query("select project, role from forkbase.member_projects where member_id = $1", &[&member])
        .await
        .map_err(|e| Fail::internal(e.to_string()))?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// A deleted project's roles go with it.
pub async fn forget_project(app: &App, project: &str) {
    if let Ok(c) = app.db.conn().await {
        let _ = c.execute("delete from forkbase.member_projects where project = $1", &[&project]).await;
    }
    app.team.forget_all();
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Paths only an admin reaches, whatever the method.
fn admin_only(path: &str) -> bool {
    path.starts_with(&format!("{PREFIX}/members"))
        || path == format!("{PREFIX}/sql")
        || path.starts_with(&format!("{PREFIX}/sql/"))
        || path == format!("{PREFIX}/backups/dump")
        // replacing this install's programs and restarting it
        || path == format!("{PREFIX}/upgrade")
        || path.starts_with(&format!("{PREFIX}/upgrade/"))
        || path.starts_with(&format!("{PREFIX}/backups/")) && path.ends_with("/download")
        || path.starts_with(&format!("{PREFIX}/branches/")) && path.ends_with("/keys")
        // a vault secret's value
        || path.starts_with(&format!("{PREFIX}/vault/")) && path.ends_with("/reveal")
        // the vault's keys and their rotation
        || path == format!("{PREFIX}/vault/keys")
        || path.starts_with(&format!("{PREFIX}/vault/keys/"))
        // an export holds a project's keys and secrets; an import makes one from such a file
        || path.starts_with(&format!("{PREFIX}/projects/")) && path.ends_with("/export")
        || path == format!("{PREFIX}/projects/import")
        || path.starts_with("/auth/v1/admin/keys")
        || path.starts_with("/storage/v1/s3-credentials")
        || path.starts_with("/mcp")
        || path.starts_with("/gateway/v1/connections")
        || path.starts_with("/gateway/v1/slack") && path != "/gateway/v1/slack/link"
}

/// The last segment of `/agents/v1/runs/<id>/<what>` or `/jobs/v1/jobs/<id>/<what>`, when the path is one.
fn action_on(path: &str, base: &str) -> Option<String> {
    let rest = path.strip_prefix(base)?;
    let mut parts = rest.split('/');
    let (id, what) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && !id.is_empty()).then(|| what.to_string())
}

/// Whether `role` may make this request; the reason when not.
pub fn allowed(role: Role, method: &Method, path: &str) -> Result<(), String> {
    if role == Role::Admin {
        return Ok(());
    }
    if admin_only(path) {
        return Err(format!("{} is for admins; you are a {}", path, role.as_str()));
    }
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }
    if *method == Method::POST && matches!(path, "/agents/v1/policies/check" | "/agents/v1/guardrails/test") {
        return Ok(());
    }
    // any member may connect an app as themself; `oauth::consent` keeps agent grants for admins
    if *method == Method::POST && path == "/oauth/consent" {
        return Ok(());
    }
    // a vector search reads, and so does a memory search
    if *method == Method::POST && path.starts_with("/vectors/v1/collections/") && path.ends_with("/query") {
        return Ok(());
    }
    if *method == Method::POST && path == "/memory/v1/search" {
        return Ok(());
    }
    // and link their own Slack account (a viewer's link decides nothing)
    if *method == Method::POST && path == "/gateway/v1/slack/link" {
        return Ok(());
    }
    if role == Role::Operator && *method == Method::POST {
        let run = action_on(path, "/agents/v1/runs/");
        if matches!(run.as_deref(), Some("approve" | "reject" | "undo" | "discard")) {
            return Ok(());
        }
        let job = action_on(path, "/jobs/v1/jobs/");
        if matches!(job.as_deref(), Some("cancel" | "retry")) {
            return Ok(());
        }
        if action_on(path, "/jobs/v1/schedules/").as_deref() == Some("run") {
            return Ok(());
        }
        if matches!(action_on(path, "/gateway/v1/actions/").as_deref(), Some("retry" | "dismiss")) {
            return Ok(());
        }
        // operators forget a wrong memory and bring one back
        if matches!(action_on(path, "/memory/v1/memories/").as_deref(), Some("forget" | "restore")) {
            return Ok(());
        }
        // operators run eval suites (trials: nothing merges or is sent) and stop them; admins save them
        if action_on(path, "/evals/v1/suites/").as_deref() == Some("runs") || action_on(path, "/evals/v1/runs/").as_deref() == Some("stop") {
            return Ok(());
        }
    }
    Err(match role {
        Role::Viewer => "viewers only read: ask an admin to make you an operator or admin".to_string(),
        _ => "operators decide agents' runs and jobs; this change is for admins".to_string(),
    })
}

/// The service key's changes that go in the audit log (a member's always do).
fn audited(path: &str) -> bool {
    path.starts_with(&format!("{PREFIX}/members"))
        || path.starts_with(&format!("{PREFIX}/projects"))
        || path.starts_with(&format!("{PREFIX}/backups"))
        || path.starts_with(&format!("{PREFIX}/migrations"))
        || path.starts_with(&format!("{PREFIX}/log-drains"))
        || path.starts_with(&format!("{PREFIX}/branches"))
        || path.starts_with(&format!("{PREFIX}/vault/"))
        || path.starts_with("/vectors/v1/collections") && path.matches('/').count() <= 4
        || path.starts_with("/agents/v1/policies/") && path != "/agents/v1/policies/check"
        || path.starts_with("/agents/v1/guardrails/") && path != "/agents/v1/guardrails/test"
        || path.starts_with("/agents/v1/approvals/")
        || path.starts_with("/auth/v1/admin/settings")
        || path.starts_with("/storage/v1/s3-credentials")
        || path.starts_with("/auth/v1/admin/sso/")
        || matches!(action_on(path, "/agents/v1/runs/").as_deref(), Some("approve" | "reject" | "undo" | "discard"))
        || path.starts_with("/gateway/v1/")
        || path.starts_with("/evals/v1/suites/")
        || path.starts_with("/memory/v1/users/")
        || path == "/memory/v1/settings"
}

/// What a path is about, for the audit log: the id or name after the collection.
fn target_of(path: &str) -> Option<String> {
    for base in [
        "/agents/v1/runs/",
        "/jobs/v1/jobs/",
        "/agents/v1/policies/",
        "/agents/v1/guardrails/",
        &format!("{PREFIX}/members/"),
        &format!("{PREFIX}/vault/secrets/"),
        "/rest/v1/",
        "/gateway/v1/connections/",
        "/gateway/v1/actions/",
        "/gateway/v1/prices/",
    ] {
        if let Some(rest) = path.strip_prefix(base) {
            let t = rest.split('/').next().unwrap_or("");
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn member_key(h: &HeaderMap) -> Option<String> {
    let bearer = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim);
    let apikey = h.get("apikey").and_then(|v| v.to_str().ok()).map(str::trim);
    [apikey, bearer].into_iter().flatten().find(|k| k.starts_with(KEY_PREFIX) || k.starts_with(SESSION_PREFIX)).map(String::from)
}

async fn find(app: &App, key: &str) -> Res<Option<Member>> {
    let hash = fb_core::sha256_hex(key);
    if let Some((m, at)) = app.team.members.lock().unwrap().get(&hash).cloned()
        && at.elapsed() < CACHE
    {
        return Ok(m);
    }
    let c = app.db.conn().await.map_err(|e| Fail::internal(e.to_string()))?;
    let row = if key.starts_with(SESSION_PREFIX) {
        let s = c
            .query_opt("select member_id from forkbase.member_sessions where token_hash = $1 and expires_at > $2", &[&hash, &now_ms()])
            .await
            .map_err(|e| Fail::internal(e.to_string()))?;
        match s {
            Some(s) => c
                .query_opt("select id, email, role, last_seen_at from forkbase.members where id = $1 and not disabled", &[&s.get::<_, String>(0)])
                .await
                .map_err(|e| Fail::internal(e.to_string()))?,
            None => None,
        }
    } else {
        c.query_opt("select id, email, role, last_seen_at from forkbase.members where key_hash = $1 and not disabled", &[&hash])
            .await
            .map_err(|e| Fail::internal(e.to_string()))?
    };
    let m = row.and_then(|r| {
        Some(Member { id: r.get(0), email: r.get(1), role: Role::parse(r.get::<_, &str>(2))?, seen: r.get::<_, Option<i64>>(3).unwrap_or(0) })
    });
    if let Some(m) = &m
        && now_ms() - m.seen > SEEN_EVERY
    {
        let _ = c.execute("update forkbase.members set last_seen_at = $2 where id = $1", &[&m.id, &now_ms()]).await;
    }
    let keep = m.clone().map(|mut m| {
        m.seen = now_ms();
        m
    });
    let mut cache = app.team.members.lock().unwrap();
    if cache.len() > 10_000 {
        cache.clear();
    }
    cache.insert(hash, (keep, Instant::now()));
    Ok(m)
}

async fn audit(app: &App, actor: &str, role: &str, method: &Method, path: &str, status: u16) {
    let Ok(c) = app.db.conn().await else { return };
    let r = c
        .execute(
            "insert into forkbase.audit (id, at, actor, role, method, path, status, target) values ($1, $2, $3, $4, $5, $6, $7, $8)",
            &[&fb_core::id("aud_"), &now_ms(), &actor, &role, &method.as_str(), &path, &(status as i32), &target_of(path)],
        )
        .await;
    if let Err(e) = r {
        tracing::warn!("audit log: {e}");
    }
}

/// Around every route: members' keys checked and swapped for the service key; changes written to the audit log.
pub async fn gate(State(app): State<App>, mut req: Request, next: Next) -> Response {
    req.headers_mut().remove(MEMBER_HEADER);
    let method = req.method().clone();
    // the full path goes in the audit log; what a role may do is judged by the path inside a project (`/p/<name>/...`)
    let full = req.uri().path().to_string();
    let path = crate::projects::inner(&full).to_string();
    // signing in and out carry their own credentials, never swapped for the service key
    if path == format!("{PREFIX}/login") || path == format!("{PREFIX}/logout") {
        return next.run(req).await;
    }
    let writes = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);
    let Some(key) = member_key(req.headers()) else {
        if !(writes && audited(&path)) {
            return next.run(req).await;
        }
        let approval_link = path.starts_with("/agents/v1/approvals/");
        let res = next.run(req).await;
        // these routes take the service key (or an approval link's token): a success means it was that
        if res.status().is_success() {
            let actor = if approval_link { "approval link" } else { "service key" };
            audit(&app, actor, "owner", &method, &full, res.status().as_u16()).await;
        }
        return res;
    };
    let mut m = match find(&app, &key).await {
        Ok(Some(m)) => m,
        Ok(None) if key.starts_with(SESSION_PREFIX) => return Fail::unauthorized("your sign-in has ended: sign in again").into_response(),
        Ok(None) => return Fail::unauthorized("that member key is not valid, or was taken back").into_response(),
        Err(e) => return e.into_response(),
    };
    // inside a project, the member's role there when one is set
    if let Some(project) = project_of(&full) {
        match project_role(&app, &m.id, project).await {
            Ok(Some(r)) if r == "none" => {
                return Fail::new(StatusCode::FORBIDDEN, "role", format!("you have no access to the project {project}: ask an admin")).into_response();
            }
            Ok(Some(r)) => m.role = Role::parse(&r).unwrap_or(Role::Viewer),
            Ok(None) => {}
            Err(e) => return e.into_response(),
        }
    }
    if let Err(why) = allowed(m.role, &method, &path) {
        if writes || admin_only(&path) {
            audit(&app, &m.email, m.role.as_str(), &method, &full, 403).await;
        }
        return Fail::new(StatusCode::FORBIDDEN, "role", why).into_response();
    }
    let service = match app.auth.keys().api_keys().await {
        Ok(k) => k.service_role,
        Err(e) => return e.into_response(),
    };
    let h = req.headers_mut();
    let as_service = HeaderValue::from_str(&service).expect("a JWT is a header value");
    h.insert("apikey", as_service);
    h.insert(header::AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {service}")).expect("a JWT is a header value"));
    let who = json!({ "id": m.id, "email": m.email, "role": m.role.as_str() }).to_string();
    if let Ok(v) = HeaderValue::from_str(&who) {
        h.insert(MEMBER_HEADER, v);
    }
    let res = next.run(req).await;
    if writes && res.status().as_u16() < 500 {
        audit(&app, &m.email, m.role.as_str(), &method, &full, res.status().as_u16()).await;
    }
    if m.role != Role::Admin && path == format!("{PREFIX}/project") && res.status().is_success() {
        return without_service_key(res).await;
    }
    res
}

/// `/platform/v1/project` with the service key left out, for members below admin.
async fn without_service_key(res: Response) -> Response {
    let (mut parts, body) = res.into_parts();
    let Ok(b) = axum::body::to_bytes(body, 1 << 20).await else {
        return Fail::internal("the project answer was too big").into_response();
    };
    let mut v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
    if v["keys"].is_object() {
        v["keys"]["service_role"] = Value::Null;
    }
    let out = serde_json::to_vec(&v).unwrap_or_default();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(out))
}

/// Who is calling, as the dashboard shows it: a member, or the service key itself (the owner).
pub fn me(h: &HeaderMap) -> Value {
    h.get(MEMBER_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .map(|mut m| {
            m["kind"] = "member".into();
            m
        })
        .unwrap_or_else(|| json!({ "kind": "service", "role": "owner" }))
}

// ---- /platform/v1/members, /platform/v1/audit, /platform/v1/me ----

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/me"), get(whoami))
        .route(&format!("{PREFIX}/members"), get(list).post(add))
        .route(&format!("{PREFIX}/members/{{id}}"), axum::routing::patch(change).delete(remove))
        .route(&format!("{PREFIX}/members/{{id}}/key"), post(new_key))
        .route(&format!("{PREFIX}/members/{{id}}/password"), axum::routing::put(set_password))
        .route(&format!("{PREFIX}/members/{{id}}/projects"), get(member_projects).put(set_member_projects))
        .route(&format!("{PREFIX}/login"), get(login_kind).post(login))
        .route(&format!("{PREFIX}/logout"), post(logout))
        .route(&format!("{PREFIX}/audit"), get(log))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    match app.auth.caller(h).await?.role {
        AuthRole::Service => Ok(()),
        _ => Err(Fail::forbidden("the dashboard's API needs the service_role key or a member key")),
    }
}

fn body(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body is not JSON: {e}")))
}

fn db_err(e: impl std::fmt::Display) -> Fail {
    Fail::internal(e.to_string())
}

async fn whoami(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let mut v = me(&h);
    if let Some(id) = v["id"].as_str().map(str::to_string) {
        v["projects"] = json!(project_roles(&app, &id).await?);
    }
    Ok(Json(v))
}

async fn member_projects(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(json!({ "projects": project_roles(&app, &id).await? })))
}

/// `{"projects": {"shop": "viewer", "blog": "none"}}`: the member's roles in those projects, replacing all others
/// (a project left out uses their role everywhere).
async fn set_member_projects(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    if me(&h)["id"].as_str() == Some(id.as_str()) {
        return Err(Fail::bad("you can't change your own access: ask another admin, or use the service key"));
    }
    let v = body(&b)?;
    let Some(map) = v["projects"].as_object() else {
        return Err(Fail::bad("send {\"projects\": {\"<project>\": \"viewer\" | \"operator\" | \"admin\" | \"none\"}}"));
    };
    let mut roles = vec![];
    for (p, r) in map {
        if r.is_null() {
            continue;
        }
        let r = r.as_str().filter(|r| PROJECT_ROLES.contains(r)).ok_or_else(|| Fail::bad(format!("{p}: viewer, operator, admin or none")))?;
        if p == "main" {
            return Err(Fail::bad("main: a member's role in the main project is their role (change it on the member)"));
        }
        crate::projects::check_name(p).map_err(Fail::bad)?;
        roles.push((p.clone(), r.to_string()));
    }
    let mut c = app.db.conn().await.map_err(db_err)?;
    if c.query_opt("select 1 from forkbase.members where id = $1", &[&id]).await.map_err(db_err)?.is_none() {
        return Err(Fail::not_found(format!("no member {id}")));
    }
    let tx = c.transaction().await.map_err(db_err)?;
    tx.execute("delete from forkbase.member_projects where member_id = $1", &[&id]).await.map_err(db_err)?;
    for (p, r) in &roles {
        tx.execute("insert into forkbase.member_projects (member_id, project, role) values ($1, $2, $3)", &[&id, p, r]).await.map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    app.team.forget_all();
    Ok(Json(json!({ "projects": project_roles(&app, &id).await? })))
}

fn show(r: &fb_db::tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "email": r.get::<_, String>(1), "name": r.get::<_, Option<String>>(2),
        "role": r.get::<_, String>(3), "disabled": r.get::<_, bool>(4), "created_by": r.get::<_, String>(5),
        "created_at": r.get::<_, i64>(6), "last_seen_at": r.get::<_, Option<i64>>(7),
    })
}
const COLS: &str = "id, email, name, role, disabled, created_by, created_at, last_seen_at";

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c.query(&format!("select {COLS} from forkbase.members order by created_at"), &[]).await.map_err(db_err)?;
    let pw = with_password(&c).await?;
    let members: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut v = show(r);
            v["password"] = pw.contains(&r.get::<_, String>(0)).into();
            v
        })
        .collect();
    Ok(Json(json!({ "members": members, "roles": ["viewer", "operator", "admin"] })))
}

fn actor(h: &HeaderMap) -> String {
    me(h)["email"].as_str().map(String::from).unwrap_or_else(|| "service key".into())
}

fn plain_email(e: &str) -> bool {
    let e = e.trim();
    e.len() <= 254 && e.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.')) && !e.contains(char::is_whitespace)
}

async fn add(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    let req = body(&b)?;
    let email = req["email"].as_str().map(|e| e.trim().to_lowercase()).filter(|e| plain_email(e)).ok_or_else(|| Fail::bad("email: the person's email address"))?;
    let role = req["role"].as_str().and_then(Role::parse).ok_or_else(|| Fail::bad("role: viewer, operator or admin"))?;
    let name = req["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(|n| n.chars().take(120).collect::<String>());
    let password = match &req["password"] {
        Value::Null => None,
        v => Some(good_password(v)?),
    };
    let key = fb_core::token(KEY_PREFIX);
    let id = fb_core::id("mem_");
    let c = app.db.conn().await.map_err(db_err)?;
    let r = c
        .execute(
            "insert into forkbase.members (id, email, name, role, key_hash, created_by, created_at) values ($1, $2, $3, $4, $5, $6, $7)",
            &[&id, &email, &name, &role.as_str(), &fb_core::sha256_hex(&key), &actor(&h), &now_ms()],
        )
        .await;
    if let Err(e) = r {
        if e.code().is_some_and(|c| c.code() == "23505") {
            return Err(Fail::new(StatusCode::CONFLICT, "exists", format!("{email} is a member already")));
        }
        return Err(db_err(e));
    }
    if let Some(p) = password {
        store_password(&c, &id, p).await?;
    }
    let row = c.query_one(&format!("select {COLS} from forkbase.members where id = $1"), &[&id]).await.map_err(db_err)?;
    let mut v = show(&row);
    v["key"] = key.into();
    v["password"] = with_password(&c).await?.contains(&id).into();
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn change(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let req = body(&b)?;
    let role = match &req["role"] {
        Value::Null => None,
        v => Some(v.as_str().and_then(Role::parse).ok_or_else(|| Fail::bad("role: viewer, operator or admin"))?),
    };
    let disabled = match &req["disabled"] {
        Value::Null => None,
        v => Some(v.as_bool().ok_or_else(|| Fail::bad("disabled: true or false"))?),
    };
    if role.is_none() && disabled.is_none() {
        return Err(Fail::bad("send role or disabled"));
    }
    let me = me(&h);
    if me["id"].as_str() == Some(id.as_str()) && (role.is_some_and(|r| r != Role::Admin) || disabled == Some(true)) {
        return Err(Fail::bad("you can't lower or turn off your own access: ask another admin, or use the service key"));
    }
    let c = app.db.conn().await.map_err(db_err)?;
    // one statement per field: the engine can't type a parameter that is only ever null
    let mut n = 0;
    if let Some(r) = role {
        n = c.execute("update forkbase.members set role = $2 where id = $1", &[&id, &r.as_str()]).await.map_err(db_err)?;
    }
    if let Some(d) = disabled {
        n = c.execute("update forkbase.members set disabled = $2 where id = $1", &[&id, &d]).await.map_err(db_err)?;
        if d {
            c.execute("delete from forkbase.member_sessions where member_id = $1", &[&id]).await.map_err(db_err)?;
        }
    }
    if n == 0 {
        return Err(Fail::not_found(format!("no member {id}")));
    }
    app.team.forget_all();
    let row = c.query_one(&format!("select {COLS} from forkbase.members where id = $1"), &[&id]).await.map_err(db_err)?;
    Ok(Json(show(&row)))
}

async fn new_key(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let key = fb_core::token(KEY_PREFIX);
    let c = app.db.conn().await.map_err(db_err)?;
    let n = c.execute("update forkbase.members set key_hash = $2 where id = $1", &[&id, &fb_core::sha256_hex(&key)]).await.map_err(db_err)?;
    if n == 0 {
        return Err(Fail::not_found(format!("no member {id}")));
    }
    app.team.forget_all();
    let row = c.query_one(&format!("select {COLS} from forkbase.members where id = $1"), &[&id]).await.map_err(db_err)?;
    let mut v = show(&row);
    v["key"] = key.into();
    Ok(Json(v))
}

async fn remove(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    if me(&h)["id"].as_str() == Some(id.as_str()) {
        return Err(Fail::bad("you can't remove yourself: ask another admin, or use the service key"));
    }
    let c = app.db.conn().await.map_err(db_err)?;
    let n = c.execute("delete from forkbase.members where id = $1", &[&id]).await.map_err(db_err)?;
    if n == 0 {
        return Err(Fail::not_found(format!("no member {id}")));
    }
    c.execute("delete from forkbase.member_sessions where member_id = $1", &[&id]).await.map_err(db_err)?;
    c.execute("delete from forkbase.member_passwords where member_id = $1", &[&id]).await.map_err(db_err)?;
    c.execute("delete from forkbase.member_projects where member_id = $1", &[&id]).await.map_err(db_err)?;
    app.team.forget_all();
    Ok(StatusCode::NO_CONTENT)
}

// ---- signing in with an email and a password ----

fn good_password(v: &Value) -> Res<String> {
    let p = v.as_str().ok_or_else(|| Fail::bad("password: a string"))?;
    if p.chars().count() < MIN_PASSWORD {
        return Err(Fail::bad(format!("password: at least {MIN_PASSWORD} characters")));
    }
    if p.len() > 1024 {
        return Err(Fail::bad("password: at most 1024 bytes"));
    }
    Ok(p.to_string())
}

/// The ids of members who have a password.
async fn with_password(c: &fb_db::Conn) -> Res<std::collections::HashSet<String>> {
    let rows = c.query("select member_id from forkbase.member_passwords", &[]).await.map_err(db_err)?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

async fn store_password(c: &fb_db::Conn, id: &str, p: String) -> Res<()> {
    let hash = fb_auth::hash_password(p).await?;
    // delete then insert: the same on Postgres and on the engine
    c.execute("delete from forkbase.member_passwords where member_id = $1", &[&id]).await.map_err(db_err)?;
    c.execute("insert into forkbase.member_passwords (member_id, hash, updated_at) values ($1, $2, $3)", &[&id, &hash, &now_ms()])
        .await
        .map_err(db_err)?;
    Ok(())
}

/// `PUT /members/{id}/password {password}`: set or change a member's password; their other sign-ins end.
async fn set_password(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<StatusCode> {
    service(&app, &h).await?;
    let p = good_password(&body(&b)?["password"])?;
    let c = app.db.conn().await.map_err(db_err)?;
    if c.query_opt("select id from forkbase.members where id = $1", &[&id]).await.map_err(db_err)?.is_none() {
        return Err(Fail::not_found(format!("no member {id}")));
    }
    store_password(&c, &id, p).await?;
    c.execute("delete from forkbase.member_sessions where member_id = $1", &[&id]).await.map_err(db_err)?;
    app.team.forget_all();
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /login`: whether anyone can sign in with a password here (else the dashboard asks for a key).
async fn login_kind(State(app): State<App>) -> Res<Json<Value>> {
    let c = app.db.conn().await.map_err(db_err)?;
    let n = c
        .query("select p.member_id from forkbase.member_passwords p join forkbase.members m on m.id = p.member_id where not m.disabled limit 1", &[])
        .await
        .map_err(db_err)?
        .len();
    Ok(Json(json!({ "password": n > 0 })))
}

/// `POST /login {email, password, remember}`: a session token for the dashboard, used like a member key.
async fn login(State(app): State<App>, b: Bytes) -> Res<Response> {
    let req = body(&b)?;
    let email = req["email"].as_str().map(|e| e.trim().to_lowercase()).unwrap_or_default();
    let password = req["password"].as_str().unwrap_or_default().to_string();
    if email.is_empty() || password.is_empty() {
        return Err(Fail::bad("send email and password"));
    }
    let remember = req["remember"].as_bool().unwrap_or(false);
    {
        let mut f = app.team.fails.lock().unwrap();
        f.retain(|_, (_, at)| at.elapsed() < LOCK);
        if f.get(&email).is_some_and(|(n, _)| *n >= MAX_FAILS) {
            return Err(Fail::new(StatusCode::TOO_MANY_REQUESTS, "locked", "too many wrong passwords: try again in 15 minutes"));
        }
    }
    let c = app.db.conn().await.map_err(db_err)?;
    let row = c
        .query_opt(
            "select m.id, m.email, m.role, p.hash, m.disabled from forkbase.members m join forkbase.member_passwords p on p.member_id = m.id where m.email = $1",
            &[&email],
        )
        .await
        .map_err(db_err)?;
    let ok = match &row {
        Some(r) => fb_auth::check_password(password, r.get(3)).await? && !r.get::<_, bool>(4),
        None => {
            fb_auth::check_password(password, fb_auth::dummy_hash().await?).await?;
            false
        }
    };
    let Some(r) = row.filter(|_| ok) else {
        let mut f = app.team.fails.lock().unwrap();
        let e = f.entry(email).or_insert((0, Instant::now()));
        e.0 += 1;
        return Err(Fail::new(StatusCode::BAD_REQUEST, "invalid_credentials", "wrong email or password"));
    };
    app.team.fails.lock().unwrap().remove(&email);
    let id: String = r.get(0);
    let token = fb_core::token(SESSION_PREFIX);
    let expires = now_ms() + if remember { REMEMBER_MS } else { SESSION_MS };
    c.execute("delete from forkbase.member_sessions where expires_at < $1", &[&now_ms()]).await.map_err(db_err)?;
    c.execute(
        "insert into forkbase.member_sessions (id, token_hash, member_id, created_at, expires_at) values ($1, $2, $3, $4, $5)",
        &[&fb_core::id("ses_"), &fb_core::sha256_hex(&token), &id, &now_ms(), &expires],
    )
    .await
    .map_err(db_err)?;
    let role: String = r.get(2);
    audit(&app, r.get::<_, &str>(1), &role, &Method::POST, &format!("{PREFIX}/login"), 200).await;
    let member = json!({ "id": id, "email": r.get::<_, String>(1), "role": role });
    Ok(Json(json!({ "token": token, "expires_at": expires, "member": member })).into_response())
}

/// `POST /logout`: end the sign-in this request carries.
async fn logout(State(app): State<App>, h: HeaderMap) -> Res<StatusCode> {
    let token = [h.get("apikey").and_then(|v| v.to_str().ok()), h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|k| k.starts_with(SESSION_PREFIX));
    if let Some(t) = token {
        let c = app.db.conn().await.map_err(db_err)?;
        c.execute("delete from forkbase.member_sessions where token_hash = $1", &[&fb_core::sha256_hex(t)]).await.map_err(db_err)?;
        app.team.forget_all();
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /audit?limit=&before=&actor=`: newest first; `before` (an entry's `at`) pages back.
async fn log(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let limit: i64 = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100).clamp(1, 1000);
    let before: i64 = q.get("before").and_then(|l| l.parse().ok()).unwrap_or(i64::MAX);
    let actor = q.get("actor").map(String::as_str).filter(|a| !a.is_empty());
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c
        .query(
            "select id, at, actor, role, method, path, status, target from forkbase.audit \
             where at < $1 and ($2::text is null or actor = $2) order by at desc, id desc limit $3",
            &[&before, &actor, &limit],
        )
        .await
        .map_err(db_err)?;
    let entries: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({ "id": r.get::<_, String>(0), "at": r.get::<_, i64>(1), "actor": r.get::<_, String>(2), "role": r.get::<_, String>(3),
                    "method": r.get::<_, String>(4), "path": r.get::<_, String>(5), "status": r.get::<_, i32>(6),
                    "target": r.get::<_, Option<String>>(7) })
        })
        .collect();
    Ok(Json(json!({ "entries": entries })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_reach_what_they_should() {
        let (g, p, d) = (Method::GET, Method::POST, Method::DELETE);
        // viewers read, and try policies
        assert!(allowed(Role::Viewer, &g, "/agents/v1/runs").is_ok());
        assert!(allowed(Role::Viewer, &g, "/rest/v1/orders").is_ok());
        assert!(allowed(Role::Viewer, &p, "/agents/v1/policies/check").is_ok());
        assert!(allowed(Role::Viewer, &p, "/agents/v1/guardrails/test").is_ok());
        assert!(allowed(Role::Operator, &Method::PUT, "/agents/v1/guardrails/careful").is_err());
        assert!(allowed(Role::Viewer, &p, "/agents/v1/runs/run_1/approve").is_err());
        assert!(allowed(Role::Operator, &p, "/evals/v1/suites/triage/runs").is_ok());
        assert!(allowed(Role::Operator, &p, "/evals/v1/runs/ev_1/stop").is_ok());
        assert!(allowed(Role::Viewer, &p, "/evals/v1/suites/triage/runs").is_err());
        assert!(allowed(Role::Operator, &Method::PUT, "/evals/v1/suites/triage").is_err());
        assert!(allowed(Role::Operator, &Method::DELETE, "/evals/v1/suites/runs").is_err());
        assert!(allowed(Role::Viewer, &p, "/rest/v1/orders").is_err());
        // operators decide runs and jobs, nothing else
        for ok in ["/agents/v1/runs/run_1/approve", "/agents/v1/runs/run_1/undo", "/jobs/v1/jobs/job_1/retry", "/jobs/v1/schedules/s_1/run"] {
            assert!(allowed(Role::Operator, &p, ok).is_ok(), "{ok}");
        }
        for no in ["/agents/v1/runs", "/agents/v1/runs/run_1/sql", "/agents/v1/agents", "/rest/v1/orders", "/jobs/v1/functions"] {
            assert!(allowed(Role::Operator, &p, no).is_err(), "{no}");
        }
        assert!(allowed(Role::Operator, &d, "/agents/v1/policies/careful").is_err());
        assert!(allowed(Role::Operator, &p, "/agents/v1/runs/run_1/approve/x").is_err(), "only the action itself");
        // admin-only, even to read
        for no in [
            "/platform/v1/members",
            "/platform/v1/sql",
            "/platform/v1/sql/assist",
            "/platform/v1/backups/dump",
            "/auth/v1/admin/keys",
            "/mcp",
            "/platform/v1/vault/keys",
            "/platform/v1/vault/keys/rotate",
        ] {
            assert!(allowed(Role::Operator, &g, no).is_err(), "{no}");
            assert!(allowed(Role::Admin, &g, no).is_ok(), "{no}");
        }
        assert!(allowed(Role::Admin, &d, "/rest/v1/orders").is_ok());
        assert!(allowed(Role::Operator, &p, "/platform/v1/vault/keys/rotate").is_err());
        assert!(allowed(Role::Viewer, &g, "/platform/v1/vault/secrets").is_ok(), "the list stays open to the team");
        // memory: viewers search, operators forget and restore, admins change and erase
        assert!(allowed(Role::Viewer, &p, "/memory/v1/search").is_ok());
        assert!(allowed(Role::Viewer, &p, "/memory/v1/memories/m_1/forget").is_err());
        assert!(allowed(Role::Operator, &p, "/memory/v1/memories/m_1/forget").is_ok());
        assert!(allowed(Role::Operator, &p, "/memory/v1/memories/m_1/restore").is_ok());
        assert!(allowed(Role::Operator, &p, "/memory/v1/memories").is_err());
        assert!(allowed(Role::Operator, &d, "/memory/v1/users/alice").is_err());
        assert!(audited("/memory/v1/users/alice") && audited("/memory/v1/settings"));
    }

    #[test]
    fn the_log_names_what_changed() {
        assert_eq!(target_of("/agents/v1/runs/run_1/approve").as_deref(), Some("run_1"));
        assert_eq!(target_of("/platform/v1/members/mem_1/key").as_deref(), Some("mem_1"));
        assert_eq!(target_of("/platform/v1/backups"), None);
        assert!(audited("/agents/v1/runs/run_1/approve"));
        assert!(!audited("/agents/v1/runs/run_1/sql"));
        assert!(!audited("/agents/v1/policies/check"));
        assert!(audited("/agents/v1/policies/careful"));
        assert!(audited("/gateway/v1/connections/slack"));
        assert!(admin_only("/gateway/v1/connections"));
        assert!(allowed(Role::Operator, &Method::POST, "/gateway/v1/actions/eff_1/retry").is_ok());
        assert!(allowed(Role::Operator, &Method::POST, "/gateway/v1/actions/eff_1/dismiss").is_ok());
        assert!(allowed(Role::Operator, &Method::GET, "/gateway/v1/connections").is_err());
        assert!(allowed(Role::Operator, &Method::GET, "/gateway/v1/actions").is_ok());
        assert!(allowed(Role::Viewer, &Method::GET, "/gateway/v1/prices").is_ok());
        assert!(allowed(Role::Viewer, &Method::POST, "/gateway/v1/slack/link").is_ok());
        assert!(allowed(Role::Operator, &Method::GET, "/gateway/v1/slack").is_err());
        assert!(allowed(Role::Operator, &Method::DELETE, "/gateway/v1/slack/users/U1").is_err());
        assert!(allowed(Role::Operator, &Method::PUT, "/gateway/v1/prices/gpt-5").is_err());
        assert_eq!(target_of("/gateway/v1/prices/claude-haiku-5-5").as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn member_keys_come_from_either_header() {
        let mut h = HeaderMap::new();
        h.insert("apikey", HeaderValue::from_static("fbtm_abc"));
        assert_eq!(member_key(&h).as_deref(), Some("fbtm_abc"));
        let mut h = HeaderMap::new();
        h.insert("apikey", HeaderValue::from_static("eyJ.anon"));
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer fbtm_xyz"));
        assert_eq!(member_key(&h).as_deref(), Some("fbtm_xyz"));
        h.remove(header::AUTHORIZATION);
        assert_eq!(member_key(&h), None);
    }
}

/// What `forkbase init` leaves for the first start when it asked for the dashboard's sign-in: `{email, hash}`, the
/// password already an Argon2 hash. The start makes the member and deletes the file.
pub const PENDING_OWNER: &str = "owner.pending.json";

/// The dashboard's first admin, at start: from `forkbase init`'s file, then from `FORKBASE_OWNER_EMAIL` and
/// `FORKBASE_OWNER_PASSWORD`. Only made when no member has that email, so a restart never resets a password changed
/// since.
pub async fn first_owner(app: &App, owner: Option<&fb_core::Owner>) -> Result<(), String> {
    let file = app.data.join(PENDING_OWNER);
    if let Ok(text) = std::fs::read_to_string(&file) {
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let (Some(email), Some(hash)) = (v["email"].as_str(), v["hash"].as_str()) else {
            return Err(format!("{}: needs email and hash", file.display()));
        };
        make_owner(app, email, None, Some(hash)).await?;
        std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    if let Some(o) = owner {
        make_owner(app, &o.email, Some(o.password.as_str()), None).await?;
    }
    Ok(())
}

async fn make_owner(app: &App, email: &str, password: Option<&str>, hash: Option<&str>) -> Result<(), String> {
    let email = email.trim().to_lowercase();
    if !plain_email(&email) {
        return Err(format!("the dashboard sign-in {email:?} is not an email address"));
    }
    let c = app.db.conn().await.map_err(|e| e.to_string())?;
    if !c.query("select id from forkbase.members where email = $1", &[&email]).await.map_err(|e| e.to_string())?.is_empty() {
        tracing::debug!(%email, "the dashboard sign-in exists already");
        return Ok(());
    }
    let id = fb_core::id("mem_");
    c.execute(
        "insert into forkbase.members (id, email, name, role, key_hash, created_by, created_at) values ($1, $2, $3, $4, $5, $6, $7)",
        &[&id, &email, &None::<String>, &Role::Admin.as_str(), &fb_core::sha256_hex(&fb_core::token(KEY_PREFIX)), &"forkbase start", &now_ms()],
    )
    .await
    .map_err(|e| e.to_string())?;
    match (password, hash) {
        (Some(p), _) => store_password(&c, &id, p.to_string()).await.map_err(|e| e.message)?,
        (None, Some(h)) => {
            c.execute("insert into forkbase.member_passwords (member_id, hash, updated_at) values ($1, $2, $3)", &[&id, &h, &now_ms()])
                .await
                .map_err(|e| e.to_string())?;
        }
        (None, None) => {}
    }
    tracing::info!(%email, "the dashboard can be signed in to with this email and its password (an admin)");
    Ok(())
}
