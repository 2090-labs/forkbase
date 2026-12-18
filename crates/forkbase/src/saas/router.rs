//! The router: every project's traffic, from Caddy. `<ref>.<base_domain>` goes to that project's container, woken
//! first if it's asleep (the request waits for it); a paused project gets a page saying how to restore it.
//! WebSockets (realtime) are passed through and keep their project awake while open.

use crate::saas::service::{Cloud, Entry, Guard};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

pub type Out = axum::body::Body;
type Upstream = Client<HttpConnector, Incoming>;

pub fn full(status: StatusCode, content_type: &str, body: impl Into<Bytes>) -> Response<Out> {
    let mut r = Response::new(Out::from(body.into()));
    *r.status_mut() = status;
    if let Ok(v) = HeaderValue::from_str(content_type) {
        r.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    r
}

/// `{"message": ...}`, as Forkbase's own errors are.
pub fn message(status: StatusCode, code: &str, text: &str) -> Response<Out> {
    full(
        status,
        "application/json",
        serde_json::json!({ "code": code, "message": text }).to_string(),
    )
}

fn empty() -> Out {
    Out::empty()
}

/// Serves the router on `listener` until the process ends.
pub async fn serve(listener: TcpListener, cloud: Arc<Cloud>) {
    let client: Upstream = Client::builder(TokioExecutor::new())
        .pool_idle_timeout(Duration::from_secs(30))
        .build_http();
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "router accept");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (cloud, client) = (cloud.clone(), client.clone());
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| handle(cloud.clone(), client.clone(), req));
            let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(TokioIo::new(stream), svc)
                .await;
        });
    }
}

async fn handle(cloud: Arc<Cloud>, client: Upstream, mut req: Request<Incoming>) -> Result<Response<Out>, Infallible> {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(String::from)
        .or_else(|| req.uri().host().map(String::from))
        .unwrap_or_default();
    // the console, at its own name
    let bare = host.rsplit_once(':').map_or(host.as_str(), |(h, p)| {
        if p.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            host.as_str()
        }
    });
    if bare.eq_ignore_ascii_case(&cloud.config.console_fqdn()) {
        let path = req.uri().path().to_string();
        if path == "/mcp" {
            return Ok(super::mcp::handle(&cloud, req).await);
        }
        if matches!(
            path.as_str(),
            "/.well-known/oauth-protected-resource"
                | "/.well-known/oauth-protected-resource/mcp"
                | "/.well-known/oauth-authorization-server"
                | "/oauth/register"
                | "/oauth/token"
                | "/oauth/revoke"
        ) {
            return Ok(super::oauth::handle_public(&cloud, req)
                .await
                .unwrap_or_else(|| full(StatusCode::NOT_FOUND, "text/plain", "Not found")));
        }
        if path == "/_cloud/switch.js" {
            return Ok(full(
                StatusCode::OK,
                "text/javascript; charset=utf-8",
                include_str!("../../assets/saas/switch.js"),
            ));
        }
        if path == "/_cloud/signin" {
            let to = if cloud.clerk.is_some() { "/signout" } else { "/signin" };
            let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
            r.headers_mut().insert(header::LOCATION, HeaderValue::from_static(to));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return Ok(r);
        }
        if matches!(
            path.trim_end_matches('/'),
            "/_cloud/projects" | "/_cloud/team" | "/dashboard/settings/projects"
        ) && matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD)
        {
            let to = console_page(&path);
            let dest = match project_of_referer(&req).or_else(|| crate::saas::console::project_cookie_value(&req)) {
                Some(r) => format!("{to}?from={r}"),
                None => to.to_string(),
            };
            let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
            if let Ok(loc) = dest.parse() {
                r.headers_mut().insert(header::LOCATION, loc);
            }
            return Ok(r);
        }
        if path == "/_cloud/logout" && req.method() == hyper::Method::POST {
            if let Some(h) = crate::saas::console::session_token_hash(&req) {
                let _ = cloud.store().delete_session(&h);
            }
            let mut r = full(StatusCode::NO_CONTENT, "text/plain", "");
            if let Ok(c1) = crate::saas::console::clear_session_cookie(&cloud).parse() {
                r.headers_mut().append(header::SET_COOKIE, c1);
            }
            if let Ok(c2) = crate::saas::console::clear_project_cookie(&cloud).parse() {
                r.headers_mut().append(header::SET_COOKIE, c2);
            }
            return Ok(r);
        }
        if path == "/dashboard" && matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD) {
            let to = match req.uri().query() {
                Some(q) if !q.is_empty() => format!("/dashboard/?{q}"),
                _ => "/dashboard/".to_string(),
            };
            let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
            if let Ok(loc) = to.parse() {
                r.headers_mut().insert(header::LOCATION, loc);
            }
            return Ok(r);
        }
        if path.starts_with("/dashboard/") {
            return Ok(handle_unified_dashboard(&cloud, client, req).await);
        }
        if path.starts_with("/_p/") {
            return Ok(handle_unified_api(&cloud, client, req).await);
        }
        return Ok(crate::saas::console::handle(&cloud, req).await);
    }
    let html = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|a| a.to_str().ok())
        .is_some_and(|a| a.contains("text/html"));
    let missing = || {
        if html {
            crate::saas::console::error_page(
                &cloud,
                StatusCode::NOT_FOUND,
                "Project not found",
                "<p>Check the project address or open a project from Cloud.</p>",
            )
        } else {
            message(StatusCode::NOT_FOUND, "project_not_found", "No project here.")
        }
    };
    let Some(reference) = cloud.reference_of(&host) else {
        return Ok(missing());
    };
    // Tenant execution is strictly a control-plane operation.
    if req.uri().path().starts_with(super::mcp::TENANT_PATH) {
        return Ok(missing());
    }
    // Project subdomains (<ref>.<base_domain>) serve APIs, Auth, Storage, Realtime, Skills, and MCP only.
    // All browser dashboard routes redirect into the unified UI on the console host (app.<base_domain>).
    if (req.uri().path() == "/dashboard" || req.uri().path().starts_with("/dashboard/"))
        && matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD)
    {
        let base = cloud.config.console_url.trim_end_matches('/');
        let pq = req.uri().path_and_query().map_or("/dashboard/", |x| x.as_str());
        let url = format!(
            "{base}/projects/{reference}/enter?next={}",
            crate::saas::util::encode(pq)
        );
        let mut response = full(StatusCode::SEE_OTHER, "text/plain", "");
        if let Ok(loc) = url.parse() {
            response.headers_mut().insert(header::LOCATION, loc);
        }
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(response);
    }
    if req.uri().path() == "/_cloud/signin" {
        let query = crate::saas::util::form(req.uri().query().unwrap_or(""));
        let base = cloud.config.console_url.trim_end_matches('/');
        let url = match query.get("next").map(String::as_str) {
            Some(n) if n.starts_with("/dashboard/") && !n.starts_with("//") => {
                format!("{base}/projects/{reference}/enter?next={}", crate::saas::util::encode(n))
            }
            _ => format!("{base}/signin"),
        };
        let mut response = full(StatusCode::SEE_OTHER, "text/plain", "");
        if let Ok(loc) = url.parse() {
            response.headers_mut().insert(header::LOCATION, loc);
        }
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(response);
    }
    if req.uri().path() == "/_cloud/open" {
        return Ok(crate::saas::console::exchange(&cloud, &reference, req).await);
    }
    if req.uri().path() == "/_cloud/switch.js" {
        return Ok(full(
            StatusCode::OK,
            "text/javascript; charset=utf-8",
            include_str!("../../assets/saas/switch.js"),
        ));
    }
    if matches!(
        req.uri().path().trim_end_matches('/'),
        "/_cloud/projects" | "/_cloud/team" | "/dashboard/settings/projects"
    ) && matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD)
    {
        let url = format!(
            "{}{}?from={reference}",
            cloud.config.console_url.trim_end_matches('/'),
            console_page(req.uri().path())
        );
        let mut response = full(StatusCode::SEE_OTHER, "text/plain", "");
        response.headers_mut().insert(header::LOCATION, url.parse().unwrap());
        return Ok(response);
    }
    // Only translate explicit Cloud credentials. Project cookies never grant access.
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if req.uri().path() == "/_cloud/logout" {
        let Some(token) = bearer.filter(|k| k.starts_with("fbts_cloud_") && req.method() == hyper::Method::POST) else {
            return Ok(message(StatusCode::UNAUTHORIZED, "unauthorized", "Missing dashboard session."));
        };
        let digest = super::util::sha256_hex(token);
        return Ok(match cloud.store().sign_out_dashboard(&digest, &reference, cloud.now()) {
            Ok(()) => full(StatusCode::NO_CONTENT, "text/plain", ""),
            Err(_) => message(StatusCode::INTERNAL_SERVER_ERROR,"logout_failed","Try signing out again."),
        });
    }
    let api = req.headers().get("apikey").and_then(|v| v.to_str().ok());
    let cloud_token = [bearer, api].into_iter().flatten().find(|k| k.starts_with("fbts_cloud_"));
    if let Some(token) = cloud_token {
        let digest = crate::saas::util::sha256_hex(token);
        let Some(key) = crate::saas::console::dashboard_key(&cloud, &reference, &digest) else {
            return Ok(message(
                StatusCode::UNAUTHORIZED,
                "session_expired",
                "Open the project from Forkbase Cloud.",
            ));
        };
        if req.method() == hyper::Method::POST && req.uri().path() == "/platform/v1/logout" {
            return Ok(match cloud.store().end_dashboard(&digest) {
                Ok(()) => full(StatusCode::NO_CONTENT, "text/plain", ""),
                Err(_) => message(StatusCode::INTERNAL_SERVER_ERROR, "logout_failed", "Try signing out again."),
            });
        }
        let (replace_auth, replace_api) = (bearer == Some(token), api == Some(token));
        if replace_auth {
            req.headers_mut()
                .insert(header::AUTHORIZATION, format!("Bearer {key}").parse().unwrap());
        }
        if replace_api {
            req.headers_mut().insert("apikey", key.parse().unwrap());
        }
    }
    // (a health check doesn't keep a project awake: uptime monitors would keep every project up)
    let counts = req.uri().path() != "/health";

    let track = counts && !req.uri().path().starts_with("/dashboard/");
    let response = match cloud.enter(&reference, counts).await {
        Entry::Go(port, guard) => {
            let response = dispatch(cloud.routes(&reference), client, req, port, guard, None).await;
            if html && response.status() == StatusCode::BAD_GATEWAY {
                crate::saas::console::error_page(
                    &cloud,
                    StatusCode::BAD_GATEWAY,
                    "Project unreachable",
                    "<p>Cloud couldn't reach the project. Try again in a moment.</p>",
                )
            } else {
                response
            }
        }
        Entry::Unknown => return Ok(missing()),
        Entry::Paused => paused(&cloud, html),
        Entry::Unavailable(why) => {
            let mut r = if html {
                crate::saas::console::error_page(
                    &cloud,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Project unavailable",
                    "<p>The project is temporarily unavailable. Try again in a few seconds.</p>",
                )
            } else {
                message(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "project_unavailable",
                    &format!("This project can't be reached right now ({why}). Try again in a few seconds."),
                )
            };
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            r
        }
    };
    if track {
        cloud.record_response(
            &reference,
            response.status().is_server_error() || response.status().is_client_error(),
        );
    }
    Ok(response)
}

fn paused(cloud: &Cloud, html: bool) -> Response<Out> {
    let console = &cloud.config.console_url;
    let quiet = crate::saas::service::span(cloud.config.pause_after_s);
    if html {
        return crate::saas::console::error_page(
            cloud,
            StatusCode::SERVICE_UNAVAILABLE,
            "This project is paused",
            &format!(
                "<p>After {quiet} without requests, Cloud paused this project. An owner or administrator can restore it from Projects.</p>"
            ),
        );
    }
    message(
        StatusCode::SERVICE_UNAVAILABLE,
        "project_paused",
        &format!("This project is paused after {quiet} without requests. Its owner can restore it at {console}."),
    )
}

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Takes out the headers that are for one connection only, and those `Connection` names. With `upgrade`, keeps the
/// upgrade asked for (a WebSocket's).
fn strip_hop_by_hop(h: &mut HeaderMap, upgrade: Option<&HeaderValue>) {
    let named: Vec<String> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    for n in named {
        h.remove(n.as_str());
    }
    for n in HOP_BY_HOP {
        h.remove(n);
    }
    if let Some(u) = upgrade {
        h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        h.insert(header::UPGRADE, u.clone());
    }
}

async fn handle_unified_dashboard(cloud: &Cloud, client: Upstream, req: Request<Incoming>) -> Response<Out> {
    let (auth, minted_cookie) = crate::saas::console::authenticate(cloud, &req).await;
    let Some((account, _, _)) = auth else {
        let pq = req.uri().path_and_query().map_or("/dashboard/", |x| x.as_str());
        let to = format!("/signin?next={}", crate::saas::util::encode(pq));
        let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
        if let Ok(loc) = to.parse() {
            r.headers_mut().insert(header::LOCATION, loc);
        }
        return r;
    };
    let query = crate::saas::util::form(req.uri().query().unwrap_or(""));
    let from_query = query.get("project").cloned();
    // A page's own files and links don't carry `?project=`, but the page they come from does.
    let from_page = project_of_referer(&req);
    let from_cookie = crate::saas::console::project_cookie_value(&req);
    let is_super = cloud.config.is_admin(&account.email);
    let resolve_project = |r: &str| {
        cloud
            .store()
            .accessible_project(account.id, r, true)
            .ok()
            .flatten()
            .or_else(|| {
                if is_super {
                    cloud.get(r).ok().flatten().filter(|p| p.state != crate::saas::store::State::Deleted)
                } else {
                    None
                }
            })
    };
    let project = if let Some(ref r) = from_query {
        resolve_project(r)
    } else if let Some(project) = from_page.as_deref().and_then(resolve_project) {
        Some(project)
    } else if let Some(ref r) = from_cookie {
        resolve_project(r)
            .or_else(|| cloud.store().first_admin_project(account.id).ok().flatten())
    } else {
        cloud.store().first_admin_project(account.id).ok().flatten()
    };
    let Some(project) = project else {
        let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
        r.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/projects"));
        if let Some(c) = minted_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
            r.headers_mut().append(header::SET_COOKIE, c);
        }
        return r;
    };
    let reference = project.reference.clone();
    let page = req.uri().path().ends_with('/') || req.uri().path().ends_with(".html");
    let script = format!(
        r#"<script src="/_cloud/switch.js" data-ref="{}" data-name="{}" data-pub="{}" data-email="{}"></script>"#,
        crate::saas::util::html(&reference),
        crate::saas::util::html(&project.name),
        crate::saas::util::html(&cloud.config.project_url(&reference)),
        crate::saas::util::html(&account.email),
    );
    let mut res = match cloud.enter(&reference, true).await {
        Entry::Go(port, guard) => {
            let r = dispatch(cloud.routes(&reference), client, req, port, guard, Some(&script)).await;
            if r.status() == StatusCode::BAD_GATEWAY {
                crate::saas::console::error_page(
                    cloud,
                    StatusCode::BAD_GATEWAY,
                    "Project unreachable",
                    "<p>Cloud couldn't reach the project. Try again in a moment.</p>",
                )
            } else {
                r
            }
        }
        Entry::Paused => {
            let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
            if let Ok(loc) = format!("/projects/{reference}").parse() {
                r.headers_mut().insert(header::LOCATION, loc);
            }
            r
        }
        Entry::Unknown => {
            let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
            r.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/projects"));
            r
        }
        Entry::Unavailable(_) => {
            let mut r = crate::saas::console::error_page(
                cloud,
                StatusCode::SERVICE_UNAVAILABLE,
                "Project starting",
                "<p>This project is waking up. Refresh in a few seconds.</p>",
            );
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("3"));
            r
        }
    };
    if let Some(c) = minted_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        res.headers_mut().append(header::SET_COOKIE, c);
    }
    // (only a page changes the project opened last: a background tab's files must not)
    if page
        && from_cookie.as_deref() != Some(reference.as_str())
        && let Ok(pc) = crate::saas::console::set_project_cookie(cloud, &reference).parse()
    {
        res.headers_mut().append(header::SET_COOKIE, pc);
    }
    res
}

/// The console page a dashboard link to the project's surroundings opens: its organization's team, or the projects.
fn console_page(path: &str) -> &'static str {
    if path.trim_end_matches('/') == "/_cloud/team" {
        "/organizations"
    } else {
        "/projects"
    }
}

/// The project named by the dashboard page a request came from.
fn project_of_referer(req: &Request<Incoming>) -> Option<String> {
    let from: hyper::Uri = req.headers().get(header::REFERER)?.to_str().ok()?.parse().ok()?;
    let host = req.headers().get(header::HOST)?.to_str().ok()?;
    if !from.authority()?.as_str().eq_ignore_ascii_case(host) || !from.path().starts_with("/dashboard/") {
        return None;
    }
    crate::saas::util::form(from.query()?)
        .remove("project")
        .filter(|r| !r.is_empty() && r.len() <= 64 && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

async fn handle_unified_api(cloud: &Cloud, client: Upstream, mut req: Request<Incoming>) -> Response<Out> {
    let raw_path = req.uri().path().to_string();
    let Some(after) = raw_path.strip_prefix("/_p/") else {
        return message(StatusCode::NOT_FOUND, "not_found", "Not found.");
    };
    let (reference, rest) = match after.split_once('/') {
        Some((r, tail)) => (r.to_string(), format!("/{tail}")),
        None => (after.to_string(), "/".to_string()),
    };
    if rest.starts_with(super::mcp::TENANT_PATH) {
        return message(StatusCode::NOT_FOUND, "not_found", "Not found.");
    }
    let (auth, minted_cookie) = crate::saas::console::authenticate(cloud, &req).await;
    let Some((account, _, token_hash)) = auth else {
        return message(
            StatusCode::UNAUTHORIZED,
            "session_expired",
            "Sign in to Forkbase Cloud.",
        );
    };
    let project = cloud
        .store()
        .accessible_project(account.id, &reference, true)
        .ok()
        .flatten()
        .or_else(|| {
            if cloud.config.is_admin(&account.email) {
                cloud.get(&reference).ok().flatten().filter(|p| p.state != crate::saas::store::State::Deleted)
            } else {
                None
            }
        });
    let Some(project) = project else {
        return message(
            StatusCode::FORBIDDEN,
            "forbidden",
            "You do not have administrator access to this project.",
        );
    };
    if req.method() == hyper::Method::POST && (rest == "/_cloud/logout" || rest == "/platform/v1/logout") {
        let _ = cloud.store().delete_session(&token_hash);
        let mut r = full(StatusCode::NO_CONTENT, "text/plain", "");
        if let Ok(c1) = crate::saas::console::clear_session_cookie(cloud).parse() {
            r.headers_mut().append(header::SET_COOKIE, c1);
        }
        if let Ok(c2) = crate::saas::console::clear_project_cookie(cloud).parse() {
            r.headers_mut().append(header::SET_COOKIE, c2);
        }
        return r;
    }
    let new_pq = match req.uri().query() {
        Some(q) if !q.is_empty() => format!("{rest}?{q}"),
        _ => rest.clone(),
    };
    let Ok(new_uri) = new_pq.parse() else {
        return message(StatusCode::BAD_REQUEST, "bad_request", "Invalid request path.");
    };
    *req.uri_mut() = new_uri;
    // The projects page glances at what waits for a person. Being listed isn't being used, so it wakes
    // nothing and keeps nothing awake.
    let glance = req.method() == hyper::Method::GET
        && rest == "/platform/v1/project"
        && req.headers().contains_key("x-forkbase-glance");
    if glance && project.state != crate::saas::store::State::Awake {
        return full(StatusCode::NO_CONTENT, "text/plain", "");
    }
    let mut res = match cloud.enter(&reference, rest != "/health" && !glance).await {
        Entry::Go(port, guard) => {
            let Some(service_key) = crate::saas::console::project_service_key(cloud, &project) else {
                return message(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "keys_unavailable",
                    "Project credentials are still initializing.",
                );
            };
            if let Ok(bv) = format!("Bearer {service_key}").parse() {
                req.headers_mut().insert(header::AUTHORIZATION, bv);
            }
            if let Ok(kv) = service_key.parse() {
                req.headers_mut().insert("apikey", kv);
            }
            dispatch(cloud.routes(&reference), client, req, port, guard, None).await
        }
        Entry::Paused => paused(cloud, false),
        Entry::Unknown => message(StatusCode::NOT_FOUND, "project_not_found", "No project here."),
        Entry::Unavailable(why) => message(
            StatusCode::SERVICE_UNAVAILABLE,
            "project_unavailable",
            &format!("Project unavailable ({why})."),
        ),
    };
    if let Some(c) = minted_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        res.headers_mut().append(header::SET_COOKIE, c);
    }
    res
}

async fn dispatch(
    routes: Option<axum::Router>,
    client: Upstream,
    mut req: Request<Incoming>,
    port: u16,
    guard: Guard,
    inject_script: Option<&str>,
) -> Response<Out> {
    let dashboard = inject_script.is_some()
        && req.method() == hyper::Method::GET
        && req.uri().path().starts_with("/dashboard/")
        && (req.uri().path().ends_with('/') || req.uri().path().ends_with(".html"));
    if dashboard {
        req.headers_mut().remove(header::ACCEPT_ENCODING);
        req.headers_mut().remove(header::IF_NONE_MATCH);
        req.headers_mut().remove(header::IF_MODIFIED_SINCE);
    }
    let upgrade = req.headers().get(header::UPGRADE).cloned();
    // Native traffic goes directly through the project's own middleware. An upgraded
    // socket uses the loopback transport so the lifecycle guard lasts until disconnect.
    if upgrade.is_none()
        && let Some(routes) = routes
    {
        strip_hop_by_hop(req.headers_mut(), None);
        let response = routes.oneshot(req.map(Out::new)).await.unwrap();
        return finish(response, guard, dashboard.then_some(inject_script).flatten()).await;
    }
    let from_client = upgrade.is_some().then(|| hyper::upgrade::on(&mut req));
    let pq = req.uri().path_and_query().map_or("/", |x| x.as_str()).to_string();
    let Ok(uri) = format!("http://127.0.0.1:{port}{pq}").parse() else {
        return message(StatusCode::BAD_REQUEST, "bad_request", "That path can't be read.");
    };
    *req.uri_mut() = uri;
    *req.version_mut() = hyper::Version::HTTP_11;
    strip_hop_by_hop(req.headers_mut(), upgrade.as_ref());
    let mut resp = match client.request(req).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(port, error = %e, "the project didn't answer");
            return message(StatusCode::BAD_GATEWAY, "project_unreachable", "The project didn't answer.");
        }
    };
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS
        && let Some(from_client) = from_client
    {
        let from_project = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            let _guard = guard; // the project stays awake while the socket is open
            if let (Ok(c), Ok(p)) = (from_client.await, from_project.await) {
                let (mut c, mut p) = (TokioIo::new(c), TokioIo::new(p));
                let _ = tokio::io::copy_bidirectional(&mut c, &mut p).await;
            }
        });
        let (parts, _) = resp.into_parts();
        return Response::from_parts(parts, empty());
    }
    finish(resp.map(Out::new), guard, dashboard.then_some(inject_script).flatten()).await
}

async fn finish(mut resp: Response<Out>, guard: Guard, inject_script: Option<&str>) -> Response<Out> {
    strip_hop_by_hop(resp.headers_mut(), None);
    // Project images ship independent static dashboards. Add Cloud navigation + unified proxy to HTML only.
    if let Some(script) = inject_script
        && resp.status() == StatusCode::OK
        && !resp.headers().contains_key(header::CONTENT_ENCODING)
        && resp
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
    {
        let (mut parts, body) = resp.into_parts();
        let Ok(body) = http_body_util::Limited::new(body, 8 * 1024 * 1024).collect().await else {
            return message(StatusCode::BAD_GATEWAY, "dashboard_error", "Could not load dashboard.");
        };
        let bytes = body.to_bytes();
        let src = String::from_utf8_lossy(&bytes);
        let html = if src.contains("<head>") {
            src.replacen("<head>", &format!("<head>{script}"), 1)
        } else {
            src.replacen("</head>", &format!("{script}</head>"), 1)
        };
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::ETAG);
        parts
            .headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        // The page's files and links say which project they belong to through their referrer. Other sites get none.
        parts
            .headers
            .insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
        return Response::from_parts(parts, full(StatusCode::OK, "text/html", html).into_body());
    }
    let (parts, body) = resp.into_parts();
    Response::from_parts(
        parts,
        Out::new(Guarded {
            inner: Box::pin(body),
            _guard: guard,
        }),
    )
}

/// A project's response body, holding its request's guard until the body has been sent.
struct Guarded {
    inner: Pin<Box<Out>>,
    _guard: Guard,
}

impl Body for Guarded {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        self.inner.as_mut().poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
