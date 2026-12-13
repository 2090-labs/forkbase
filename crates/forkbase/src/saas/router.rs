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
        if req.uri().path() == "/mcp" {
            return Ok(super::mcp::handle(&cloud, req).await);
        }
        if matches!(
            req.uri().path(),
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
    if req.uri().path() == "/_cloud/signin" {
        let url = format!("{}/signin", cloud.config.console_url.trim_end_matches('/'));
        let mut response = full(StatusCode::SEE_OTHER, "text/plain", "");
        response.headers_mut().insert(header::LOCATION, url.parse().unwrap());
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
        "/_cloud/projects" | "/dashboard/settings/projects"
    ) && matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD)
    {
        let url = format!("{}/projects?from={reference}", cloud.config.console_url.trim_end_matches('/'));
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
            let response = dispatch(cloud.routes(&reference), client, req, port, guard).await;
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

async fn dispatch(
    routes: Option<axum::Router>,
    client: Upstream,
    mut req: Request<Incoming>,
    port: u16,
    guard: Guard,
) -> Response<Out> {
    let dashboard = req.method() == hyper::Method::GET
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
        return finish(response, guard, dashboard).await;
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
    finish(resp.map(Out::new), guard, dashboard).await
}

async fn finish(mut resp: Response<Out>, guard: Guard, dashboard: bool) -> Response<Out> {
    strip_hop_by_hop(resp.headers_mut(), None);
    // Project images ship independent static dashboards. Add Cloud navigation to HTML only.
    if dashboard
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
        let html = String::from_utf8_lossy(&bytes).replacen(
            "</head>",
            r#"<script defer src="/_cloud/switch.js"></script></head>"#,
            1,
        );
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::ETAG);
        parts
            .headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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
