//! OAuth 2.1 for MCP clients, as the MCP authorization spec (2025-06-18) asks: protected-resource metadata
//! (RFC 9728), authorization-server metadata (RFC 8414), dynamic client registration (RFC 7591), the
//! authorization-code grant with PKCE S256 required, refresh tokens rotated on use, and revocation (RFC 7009).
//! Forkbase is both the resource (`/mcp`) and its authorization server.
//!
//! **Who consents, and to what.** A client registers itself, so anyone can make one: it never gets a token without a
//! person's consent, given in the dashboard. Any team member may connect a client **as themself** (`"as": "member"`):
//! it then works with their role, or a lower one, or read-only (see `mcp.rs`). Only an admin (or the service key)
//! connects one as an agent; the consent then picks the
//! **agent** the client will work as: every change it makes goes through that agent's runs, so into a world of its
//! own and out only by the agent's merge policy or a person's approval. A grant never approves, rejects or undoes;
//! scopes add to what the agent can do (`jobs`: list and start functions), never to what merges.
//!
//! **The flow.** `/oauth/authorize` checks the client and its redirect, seals the request and sends the browser to
//! the dashboard's `/dashboard/oauth/` page, which shows who asks and where it returns. The operator's decision goes
//! to `POST /oauth/consent` with the service key, which no other site can send; the answer is the client's redirect,
//! with a one-time code or `access_denied`. The code (10 minutes, once) and the PKCE verifier buy an access token
//! (`fbm_`, an hour) and, with `offline_access`, a refresh token (`fbmr_`, 30 days, a new one each use). A refresh token
//! presented after it was used means a copy is out: the whole grant ends. The operator lists and revokes grants
//! (`/oauth/grants`).

use crate::App;
use axum::Router;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{delete, get, post};
use base64::Engine as _;
use fb_auth::keys::Sealer;
use fb_auth::{Fail, Res, Role};
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::HashMap;

const ACCESS_TTL_MS: i64 = 3_600_000;
const REFRESH_TTL_MS: i64 = 30 * 86_400_000;
const CODE_TTL_MS: i64 = 600_000;
/// How long the consent page may take.
const PENDING_TTL_MS: i64 = 900_000;
/// A refresh token presented again this soon after its use is a client retrying (two refreshes at once), not a copy.
const REUSE_GRACE_MS: i64 = 10_000;

/// What a grant may hold. `agent` is always granted; `jobs` lets the client list and start functions;
/// `offline_access` gets a refresh token.
pub const SCOPES: [&str; 3] = ["agent", "jobs", "offline_access"];

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The server's own address, as clients reach it: the issuer, and the base of the resource `/mcp`.
pub fn issuer(app: &App) -> &str {
    &app.external
}

fn sealer(app: &App) -> Sealer {
    Sealer::from_secret(&format!("{}:oauth", app.oauth_secret))
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(protected_resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(protected_resource))
        .route("/.well-known/oauth-authorization-server", get(authorization_server))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .route("/oauth/request", get(pending))
        .route("/oauth/consent", post(consent))
        .route("/oauth/grants", get(list_grants))
        .route("/oauth/grants/{id}", delete(revoke_grant))
        .layer(axum::middleware::from_fn(open_cors))
        .with_state(app)
}

/// CORS for clients that run in a browser (the MCP Inspector, web agents): every origin, since these endpoints take
/// bearer tokens and forms, never cookies.
pub async fn open_cors(req: Request, next: Next) -> Response {
    let preflight = req.method() == Method::OPTIONS;
    let mut res = if preflight { StatusCode::NO_CONTENT.into_response() } else { next.run(req).await };
    let h = res.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, DELETE, OPTIONS"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, mcp-protocol-version, mcp-session-id, apikey"),
    );
    h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("www-authenticate, mcp-session-id"));
    h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("86400"));
    res
}

async fn protected_resource(State(app): State<App>) -> Json<Value> {
    let base = issuer(&app);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "Forkbase",
        "resource_documentation": format!("{base}/skill/SKILL.md"),
    }))
}

async fn authorization_server(State(app): State<App>) -> Json<Value> {
    let base = issuer(&app);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
    }))
}

/// An OAuth error: `{"error": ..., "error_description": ...}` (RFC 6749 section 5.2).
fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let mut r = (status, Json(json!({ "error": error, "error_description": description }))).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// Whether `uri` may be a redirect: https, http on a loopback host (native apps, RFC 8252), or an app's own scheme;
/// never a fragment, and never a scheme a browser runs.
pub fn redirect_ok(uri: &str) -> bool {
    let Ok(u) = url::Url::parse(uri) else { return false };
    if u.fragment().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.host_str().is_some(),
        "http" => matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1")),
        "javascript" | "data" | "file" | "about" | "blob" | "vbscript" | "ftp" | "ws" | "wss" => false,
        s => s.contains('.') || s.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-'),
    }
}

/// A loopback redirect matches whatever port it comes back on (RFC 8252 section 7.3): native apps take a free port.
fn same_redirect(registered: &str, given: &str) -> bool {
    if registered == given {
        return true;
    }
    let (Ok(mut a), Ok(mut b)) = (url::Url::parse(registered), url::Url::parse(given)) else { return false };
    let loopback = |u: &url::Url| u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(loopback(&a) && loopback(&b)) {
        return false;
    }
    let _ = a.set_port(None);
    let _ = b.set_port(None);
    a == b
}

async fn register(State(app): State<App>, b: axum::body::Bytes) -> Response {
    let req: Value = match serde_json::from_slice(&b) {
        Ok(v) => v,
        Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", &format!("the body isn't JSON: {e}")),
    };
    let uris: Vec<String> = req["redirect_uris"].as_array().map(|a| a.iter().filter_map(|u| u.as_str().map(String::from)).collect()).unwrap_or_default();
    if uris.is_empty() || uris.len() > 10 {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "redirect_uris: one to ten URIs");
    }
    if let Some(bad) = uris.iter().find(|u| !redirect_ok(u) || u.len() > 2000) {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", &format!("{bad}: https, http on localhost, or an app's own scheme; no fragment"));
    }
    if let Some(m) = req["token_endpoint_auth_method"].as_str()
        && m != "none"
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "token_endpoint_auth_method: none (public clients, with PKCE)");
    }
    let name: String = req["client_name"].as_str().unwrap_or("An MCP client").chars().filter(|c| !c.is_control()).take(100).collect();
    let id = fb_core::id("fbc_");
    let now = now_ms();
    let saved = async {
        let c = app.db.conn().await?;
        c.execute(
            "insert into mcp.clients (id, name, redirect_uris, created_at) values ($1, $2, $3, $4)",
            &[&id, &name, &json!(uris).to_string(), &now],
        )
        .await?;
        Ok::<_, Fail>(())
    };
    if let Err(e) = saved.await {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.message);
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": id,
            "client_id_issued_at": now / 1000,
            "client_name": name,
            "redirect_uris": uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response()
}

struct Client {
    name: String,
    redirect_uris: Vec<String>,
}

async fn client(app: &App, id: &str) -> Res<Option<Client>> {
    let c = app.db.conn().await?;
    let rows = c.query("select name, redirect_uris from mcp.clients where id = $1", &[&id]).await?;
    Ok(rows.first().map(|r| Client {
        name: r.get(0),
        redirect_uris: serde_json::from_str(r.get::<_, &str>(1)).unwrap_or_default(),
    }))
}

/// A page for an authorize request that can't be sent back to its client (an unknown client, a redirect it didn't
/// register): sending the browser there would make this server an open redirector.
fn stop_page(message: &str) -> Response {
    let esc = message.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut r = (
        StatusCode::BAD_REQUEST,
        Html(format!(
            "<!doctype html><meta charset=utf-8><title>Can't connect · Forkbase</title>\
             <body style=\"font:15px system-ui;max-width:32rem;margin:4rem auto;padding:0 1rem\">\
             <h1 style=\"font-size:20px\">This app can't connect</h1><p>{esc}</p></body>"
        )),
    )
        .into_response();
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"));
    r
}

/// Where the browser goes back to the client: `redirect_uri` with `params` and the client's `state`.
fn back_to(redirect: &str, params: &[(&str, &str)], state: Option<&str>) -> String {
    let Ok(mut u) = url::Url::parse(redirect) else { return redirect.to_string() };
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
        if let Some(s) = state {
            q.append_pair("state", s);
        }
    }
    u.to_string()
}

async fn authorize(State(app): State<App>, Query(q): Query<HashMap<String, String>>) -> Response {
    let client_id = q.get("client_id").map(String::as_str).unwrap_or_default();
    let redirect = q.get("redirect_uri").map(String::as_str).unwrap_or_default();
    let cl = match client(&app, client_id).await {
        Ok(Some(c)) => c,
        Ok(None) => return stop_page("It isn't registered with this Forkbase (unknown client_id)."),
        Err(e) => return stop_page(&e.message),
    };
    let Some(registered) = cl.redirect_uris.iter().find(|r| same_redirect(r, redirect)) else {
        return stop_page("It asked to return to an address it didn't register (redirect_uri).");
    };
    let _ = registered;
    let state = q.get("state").map(String::as_str);
    let fail = |error: &str, description: &str| {
        Redirect::to(&back_to(redirect, &[("error", error), ("error_description", description)], state)).into_response()
    };
    if q.get("response_type").map(String::as_str) != Some("code") {
        return fail("unsupported_response_type", "response_type: code");
    }
    let challenge = q.get("code_challenge").map(String::as_str).unwrap_or_default();
    if q.get("code_challenge_method").map(String::as_str) != Some("S256") || challenge.len() < 43 || challenge.len() > 128 {
        return fail("invalid_request", "PKCE is required: code_challenge with code_challenge_method=S256");
    }
    let asked: Vec<&str> = q.get("scope").map(|s| s.split_whitespace().collect()).unwrap_or_default();
    if let Some(bad) = asked.iter().find(|s| !SCOPES.contains(s)) {
        return fail("invalid_scope", &format!("{bad}: one of agent, jobs, offline_access"));
    }
    if let Some(r) = q.get("resource")
        && r.trim_end_matches('/') != format!("{}/mcp", issuer(&app))
    {
        return fail("invalid_target", "resource: this server's /mcp");
    }
    let mut scopes: Vec<&str> = vec!["agent"];
    scopes.extend(asked.iter().filter(|s| **s != "agent"));
    let pending = json!({
        "client_id": client_id,
        "redirect_uri": redirect,
        "state": state,
        "challenge": challenge,
        "scopes": scopes,
        "exp": now_ms() + PENDING_TTL_MS,
    });
    let sealed = sealer(&app).seal(pending.to_string().as_bytes());
    let mut page = url::Url::parse(&format!("{}/dashboard/oauth/", issuer(&app))).expect("the issuer is a URL");
    page.query_pairs_mut().append_pair("request", &sealed);
    Redirect::to(page.as_str()).into_response()
}

async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    let caller = app.auth.caller(h).await?;
    if caller.role != Role::Service {
        return Err(Fail::forbidden("this needs the service_role key"));
    }
    Ok(())
}

/// The sealed request the consent page was given, if it is this server's and not expired.
fn open_pending(app: &App, sealed: &str) -> Res<Value> {
    let v: Value = sealer(app)
        .open(sealed)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| Fail::bad("the request isn't one this server made"))?;
    if v["exp"].as_i64().unwrap_or(0) < now_ms() {
        return Err(Fail::bad("the request expired: start connecting again from the app"));
    }
    Ok(v)
}

/// `GET /oauth/request?request=...` (service key): what the consent page shows.
async fn pending(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let p = open_pending(&app, q.get("request").map(String::as_str).unwrap_or_default())?;
    let cl = client(&app, p["client_id"].as_str().unwrap_or_default()).await?.ok_or_else(|| Fail::not_found("the client was deleted"))?;
    let agents: Vec<Value> = match &app.agents {
        Some(a) => a
            .agent_names()
            .await
            .map_err(|e| Fail::new(e.status, "agents", e.message))?
            .into_iter()
            .map(|(name, policy)| json!({ "name": name, "policy": policy }))
            .collect(),
        None => vec![],
    };
    let redirect = p["redirect_uri"].as_str().unwrap_or_default();
    let host = url::Url::parse(redirect).ok().map(|u| match u.host_str() {
        Some(h) => format!("{}://{h}", u.scheme()),
        None => format!("{}:", u.scheme()),
    });
    Ok(Json(json!({
        "client": { "id": p["client_id"], "name": cl.name },
        "redirect_uri": redirect,
        "returns_to": host,
        "scopes": p["scopes"],
        "agents": agents,
        "agents_on": app.agents.is_some(),
        "me": crate::team::me(&h),
    })))
}

/// `POST /oauth/consent` `{request, approve, agent, scopes}` (service key): the operator's decision; answers
/// `{redirect}`, the client's redirect with a code or `access_denied`.
async fn consent(State(app): State<App>, h: HeaderMap, b: axum::body::Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let req: Value = serde_json::from_slice(&b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))?;
    let p = open_pending(&app, req["request"].as_str().unwrap_or_default())?;
    let redirect = p["redirect_uri"].as_str().unwrap_or_default().to_string();
    let state = p["state"].as_str();
    if req["approve"] != json!(true) {
        return Ok(Json(json!({
            "redirect": back_to(&redirect, &[("error", "access_denied"), ("error_description", "the operator declined")], state)
        })));
    }
    let me = crate::team::me(&h);
    let my_role = if me["kind"] == "member" { crate::team::Role::parse(me["role"].as_str().unwrap_or_default()) } else { Some(crate::team::Role::Admin) }
        .ok_or_else(|| Fail::forbidden("your role isn't known"))?;
    if req["as"] == "member" {
        // the client works as the person consenting, with their role (or a lower one they pick)
        let cap = match req["role"].as_str() {
            Some(r) => crate::team::Role::parse(r).ok_or_else(|| Fail::bad("role: viewer, operator or admin"))?,
            None => my_role,
        };
        if cap > my_role {
            return Err(Fail::forbidden(format!("you are a {}: an app can't get more than your role", my_role.as_str())));
        }
        let read_only = req["read_only"] == json!(true);
        let member_id = if me["kind"] == "member" { me["id"].as_str().unwrap_or_default().to_string() } else { String::new() };
        let asked: Vec<String> = p["scopes"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        let mut scopes = vec!["member".to_string()];
        let offline = asked.iter().any(|s| s == "offline_access")
            && req["scopes"].as_array().is_none_or(|g| g.iter().any(|s| s == "offline_access"));
        if offline {
            scopes.push("offline_access".into());
        }
        let grant = fb_core::id("grt_");
        let code = fb_core::token("fbo_");
        let now = now_ms();
        let c = app.db.conn().await?;
        c.execute(
            "insert into mcp.grants (id, client_id, agent, scopes, created_at) values ($1, $2, '', $3, $4)",
            &[&grant, &p["client_id"].as_str(), &scopes.join(" "), &now],
        )
        .await?;
        c.execute(
            "insert into mcp.grant_members (grant_id, member_id, role, read_only) values ($1, $2, $3, $4)",
            &[&grant, &member_id, &cap.as_str(), &read_only],
        )
        .await?;
        c.execute(
            "insert into mcp.codes (hash, grant_id, redirect_uri, challenge, expires_at) values ($1, $2, $3, $4, $5)",
            &[&fb_core::sha256_hex(&code), &grant, &redirect, &p["challenge"].as_str(), &(now + CODE_TTL_MS)],
        )
        .await?;
        return Ok(Json(json!({ "redirect": back_to(&redirect, &[("code", &code)], state), "grant": grant })));
    }
    // connecting an app as an agent hands it the agent's write path: admins (and the owner) only
    if my_role != crate::team::Role::Admin {
        return Err(Fail::forbidden("connecting an app as an agent is for admins: connect it as yourself"));
    }
    let agents = app.agents.as_ref().ok_or_else(|| Fail::conflict("agents are off on this server: MCP clients work as an agent"))?;
    let agent = req["agent"].as_str().ok_or_else(|| Fail::bad("agent: the agent this client works as"))?;
    agents.as_agent(agent).await.map_err(|e| Fail::new(e.status, "agent", e.message))?;
    // the operator may grant fewer scopes than asked, never more
    let asked: Vec<String> = p["scopes"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut scopes = vec!["agent".to_string()];
    if let Some(given) = req["scopes"].as_array() {
        for s in given.iter().filter_map(|s| s.as_str()) {
            if s != "agent" && asked.iter().any(|a| a == s) && !scopes.iter().any(|x| x == s) {
                scopes.push(s.to_string());
            }
        }
    } else {
        scopes = asked.clone();
    }
    let grant = fb_core::id("grt_");
    let code = fb_core::token("fbo_");
    let now = now_ms();
    let c = app.db.conn().await?;
    c.execute(
        "insert into mcp.grants (id, client_id, agent, scopes, created_at) values ($1, $2, $3, $4, $5)",
        &[&grant, &p["client_id"].as_str(), &agent, &scopes.join(" "), &now],
    )
    .await?;
    c.execute(
        "insert into mcp.codes (hash, grant_id, redirect_uri, challenge, expires_at) values ($1, $2, $3, $4, $5)",
        &[&fb_core::sha256_hex(&code), &grant, &redirect, &p["challenge"].as_str(), &(now + CODE_TTL_MS)],
    )
    .await?;
    Ok(Json(json!({ "redirect": back_to(&redirect, &[("code", &code)], state), "grant": grant })))
}

/// Whether `verifier` hashes to `challenge` (PKCE S256: base64url of SHA-256, unpadded).
pub fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    let hash = sha2::Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash) == challenge
}

async fn issue(app: &App, grant: &str, scopes: &str) -> Res<Value> {
    let access = fb_core::token("fbm_");
    let now = now_ms();
    let c = app.db.conn().await?;
    c.execute(
        "insert into mcp.tokens (hash, grant_id, kind, expires_at) values ($1, $2, 'access', $3)",
        &[&fb_core::sha256_hex(&access), &grant, &(now + ACCESS_TTL_MS)],
    )
    .await?;
    let mut out = json!({
        "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_TTL_MS / 1000, "scope": scopes,
    });
    if scopes.split(' ').any(|s| s == "offline_access") {
        let refresh = fb_core::token("fbmr_");
        c.execute(
            "insert into mcp.tokens (hash, grant_id, kind, expires_at) values ($1, $2, 'refresh', $3)",
            &[&fb_core::sha256_hex(&refresh), &grant, &(now + REFRESH_TTL_MS)],
        )
        .await?;
        out["refresh_token"] = json!(refresh);
    }
    // old access tokens of this grant past their time go
    c.execute("delete from mcp.tokens where grant_id = $1 and kind = 'access' and expires_at < $2", &[&grant, &now]).await?;
    Ok(out)
}

/// Ends a grant: every token of it stops working.
async fn end_grant(app: &App, grant: &str) -> Res<()> {
    let c = app.db.conn().await?;
    c.execute("update mcp.grants set revoked_at = $2 where id = $1 and revoked_at is null", &[&grant, &now_ms()]).await?;
    c.execute("delete from mcp.tokens where grant_id = $1", &[&grant]).await?;
    Ok(())
}

async fn token(State(app): State<App>, b: axum::body::Bytes) -> Response {
    let f: HashMap<String, String> = url::form_urlencoded::parse(&b).into_owned().collect();
    let get = |k: &str| f.get(k).map(String::as_str).unwrap_or_default();
    let result = match get("grant_type") {
        "authorization_code" => by_code(&app, get("code"), get("redirect_uri"), get("client_id"), get("code_verifier")).await,
        "refresh_token" => by_refresh(&app, get("refresh_token"), get("client_id")).await,
        _ => Err(("unsupported_grant_type", "grant_type: authorization_code or refresh_token".to_string())),
    };
    match result {
        Ok(v) => {
            let mut r = Json(v).into_response();
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err((error, description)) => {
            let status = if error == "server_error" { StatusCode::INTERNAL_SERVER_ERROR } else { StatusCode::BAD_REQUEST };
            oauth_error(status, error, &description)
        }
    }
}

type Grant = Result<Value, (&'static str, String)>;

fn server_error(e: Fail) -> (&'static str, String) {
    ("server_error", e.message)
}

async fn by_code(app: &App, code: &str, redirect: &str, client_id: &str, verifier: &str) -> Grant {
    let bad = || ("invalid_grant", "the code is not valid, expired or was used".to_string());
    let c = app.db.conn().await.map_err(|e| server_error(e.into()))?;
    let rows = c
        .query(
            "select k.grant_id, k.redirect_uri, k.challenge, k.expires_at, k.used_at, g.client_id, g.scopes, g.revoked_at \
             from mcp.codes k join mcp.grants g on g.id = k.grant_id where k.hash = $1",
            &[&fb_core::sha256_hex(code)],
        )
        .await
        .map_err(|e| server_error(e.into()))?;
    let r = rows.first().ok_or_else(bad)?;
    let (grant, want_redirect, challenge, expires, used): (String, String, String, i64, Option<i64>) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
    let (owner, scopes, revoked): (String, String, Option<i64>) = (r.get(5), r.get(6), r.get(7));
    if used.is_some() {
        // a code used twice: whoever has the tokens from the first may not be the client
        drop(c);
        let _ = end_grant(app, &grant).await;
        return Err(bad());
    }
    if expires < now_ms() || revoked.is_some() || owner != client_id || want_redirect != redirect {
        return Err(bad());
    }
    if !pkce_ok(verifier, &challenge) {
        return Err(("invalid_grant", "code_verifier doesn't match the code_challenge".to_string()));
    }
    let n = c
        .execute("update mcp.codes set used_at = $2 where hash = $1 and used_at is null", &[&fb_core::sha256_hex(code), &now_ms()])
        .await
        .map_err(|e| server_error(e.into()))?;
    if n == 0 {
        return Err(bad());
    }
    // `issue` takes a connection of its own: give this one back first (a pool of one would wait on itself)
    drop(c);
    issue(app, &grant, &scopes).await.map_err(server_error)
}

async fn by_refresh(app: &App, refresh: &str, client_id: &str) -> Grant {
    let bad = || ("invalid_grant", "the refresh token is not valid or expired".to_string());
    let hash = fb_core::sha256_hex(refresh);
    let c = app.db.conn().await.map_err(|e| server_error(e.into()))?;
    let rows = c
        .query(
            "select t.grant_id, t.expires_at, t.used_at, g.client_id, g.scopes, g.revoked_at \
             from mcp.tokens t join mcp.grants g on g.id = t.grant_id where t.hash = $1 and t.kind = 'refresh'",
            &[&hash],
        )
        .await
        .map_err(|e| server_error(e.into()))?;
    let r = rows.first().ok_or_else(bad)?;
    let (grant, expires, used, owner, scopes, revoked): (String, i64, Option<i64>, String, String, Option<i64>) =
        (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
    let now = now_ms();
    if revoked.is_some() || expires < now || owner != client_id {
        return Err(bad());
    }
    if let Some(at) = used {
        if now - at > REUSE_GRACE_MS {
            drop(c);
            let _ = end_grant(app, &grant).await;
            return Err(("invalid_grant", "the refresh token was already used: the grant is revoked".to_string()));
        }
    } else {
        let n = c
            .execute("update mcp.tokens set used_at = $2 where hash = $1 and used_at is null", &[&hash, &now])
            .await
            .map_err(|e| server_error(e.into()))?;
        if n == 0 {
            return Err(bad());
        }
    }
    drop(c);
    issue(app, &grant, &scopes).await.map_err(server_error)
}

/// `POST /oauth/revoke` `token=...` (RFC 7009): ends the token's grant. Always 200, as the RFC asks.
async fn revoke(State(app): State<App>, b: axum::body::Bytes) -> Response {
    let f: HashMap<String, String> = url::form_urlencoded::parse(&b).into_owned().collect();
    let mut grant: Option<String> = None;
    if let Some(t) = f.get("token")
        && let Ok(c) = app.db.conn().await
        && let Ok(rows) = c.query("select grant_id from mcp.tokens where hash = $1", &[&fb_core::sha256_hex(t)]).await
    {
        grant = rows.first().map(|r| r.get(0));
    }
    // the lookup's connection is back in the pool here: `end_grant` takes its own
    if let Some(g) = grant {
        let _ = end_grant(&app, &g).await;
    }
    StatusCode::OK.into_response()
}

/// What an MCP request's bearer token grants: the agent it works as, and the scopes.
#[derive(Debug, Clone)]
pub struct Granted {
    pub agent: String,
    pub scopes: Vec<String>,
    /// The grant, for an OAuth token; None for an agent's own `fba_` token.
    pub grant: Option<String>,
    /// A grant a person made for themself: the client works with their team role, not as an agent.
    pub member: Option<MemberGrant>,
    /// A run's own `fbr_` token: the client works in that run only (its agent's name in `agent`, or empty).
    pub run: Option<String>,
}

/// Who a member grant works as: the member ('' for the owner), the highest role it may use, and whether it only reads.
#[derive(Debug, Clone)]
pub struct MemberGrant {
    pub member_id: String,
    pub cap: crate::team::Role,
    pub read_only: bool,
}

impl Granted {
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// The grant behind an access token (`fbm_`), or None when it isn't valid.
pub async fn granted(app: &App, token: &str) -> Res<Option<Granted>> {
    let c = app.db.conn().await?;
    let rows = c
        .query(
            "select g.id, g.agent, g.scopes, m.member_id, m.role, m.read_only from mcp.tokens t join mcp.grants g on g.id = t.grant_id \
             left join mcp.grant_members m on m.grant_id = g.id where t.hash = $1 and t.kind = 'access' and t.expires_at > $2 and g.revoked_at is null",
            &[&fb_core::sha256_hex(token), &now_ms()],
        )
        .await?;
    let Some(r) = rows.first() else { return Ok(None) };
    let (id, agent, scopes): (String, String, String) = (r.get(0), r.get(1), r.get(2));
    let member = r.get::<_, Option<String>>(3).map(|member_id| MemberGrant {
        member_id,
        cap: crate::team::Role::parse(r.get::<_, &str>(4)).unwrap_or(crate::team::Role::Viewer),
        read_only: r.get(5),
    });
    let now = now_ms();
    // last use, at most once a minute
    c.execute("update mcp.grants set last_used_at = $2 where id = $1 and (last_used_at is null or last_used_at < $3)", &[&id, &now, &(now - 60_000)])
        .await?;
    Ok(Some(Granted { agent, scopes: scopes.split(' ').map(String::from).collect(), grant: Some(id), member, run: None }))
}

/// `GET /oauth/grants` (service key): the connected clients, newest first.
async fn list_grants(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    let rows = c
        .query(
            "select g.id, g.client_id, c.name, g.agent, g.scopes, g.created_at, g.last_used_at, \
             case when m.grant_id is null then null else coalesce(mb.email, 'owner') end, m.role, m.read_only from mcp.grants g \
             join mcp.clients c on c.id = g.client_id left join mcp.grant_members m on m.grant_id = g.id \
             left join forkbase.members mb on mb.id = m.member_id where g.revoked_at is null order by g.created_at desc limit 200",
            &[],
        )
        .await?;
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, String>(0), "client_id": r.get::<_, String>(1), "client": r.get::<_, String>(2),
                "agent": r.get::<_, String>(3), "scopes": r.get::<_, String>(4).split(' ').collect::<Vec<_>>(),
                "created_at": r.get::<_, i64>(5), "last_used_at": r.get::<_, Option<i64>>(6),
                "member": r.get::<_, Option<String>>(7), "role": r.get::<_, Option<String>>(8), "read_only": r.get::<_, Option<bool>>(9),
            })
        })
        .collect();
    Ok(Json(json!({ "grants": list })))
}

/// `DELETE /oauth/grants/:id` (service key): disconnects a client.
async fn revoke_grant(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    let n = c.execute("update mcp.grants set revoked_at = $2 where id = $1 and revoked_at is null", &[&id, &now_ms()]).await?;
    if n == 0 {
        return Err(Fail::not_found(format!("no grant {id}")));
    }
    c.execute("delete from mcp.tokens where grant_id = $1", &[&id]).await?;
    Ok(Json(json!({ "id": id, "revoked": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects() {
        assert!(redirect_ok("https://claude.ai/api/mcp/auth_callback"));
        assert!(redirect_ok("http://127.0.0.1:33418/callback"));
        assert!(redirect_ok("http://localhost/cb"));
        assert!(redirect_ok("cursor://anysphere.cursor-retrieval/oauth/callback"));
        assert!(!redirect_ok("http://example.com/cb"));
        assert!(!redirect_ok("https://x.com/cb#frag"));
        assert!(!redirect_ok("javascript:alert(1)"));
        assert!(!redirect_ok("not a url"));
        assert!(same_redirect("http://127.0.0.1/cb", "http://127.0.0.1:5555/cb"));
        assert!(!same_redirect("http://127.0.0.1/cb", "http://127.0.0.1:5555/other"));
        assert!(!same_redirect("https://a.com/cb", "https://a.com/cb2"));
    }

    #[test]
    fn pkce() {
        // challenge computed apart, with Python's hashlib and base64
        assert!(pkce_ok("forkbase-pkce-test-verifier-0123456789-abcdefgh", "655Ued6O4seI_BE1LIp5H3EvHBMP-jEjWOJseMy2PJE"));
        assert!(!pkce_ok("forkbase-pkce-test-verifier-0123456789-abcdefgX", "655Ued6O4seI_BE1LIp5H3EvHBMP-jEjWOJseMy2PJE"));
        assert!(!pkce_ok("short", "x"));
    }

    #[test]
    fn back_to_keeps_the_query() {
        let u = back_to("https://a.com/cb?x=1", &[("code", "c1")], Some("s1"));
        assert!(u.starts_with("https://a.com/cb?x=1&code=c1&state=s1"), "{u}");
    }
}
