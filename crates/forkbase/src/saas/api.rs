//! The admin API, on loopback, for the console and the CLI. Every call needs `Authorization: Bearer <admin token>`.
//!
//!   POST   /v1/projects                  {name, owner_email, owner_password} → 201 the project, with its keys
//!   GET    /v1/projects[?owner_email=]   the projects (not deleted)
//!   GET    /v1/projects/{ref}
//!   POST   /v1/projects/{ref}/restore    a paused project back
//!   POST   /v1/projects/{ref}/sleep      asleep now (no request in flight)
//!   POST   /v1/projects/{ref}/pause      paused now (archived, off the server)
//!   DELETE /v1/projects/{ref}
//!   GET    /v1/health

use crate::saas::router::{Out, full, message};
use crate::saas::service::{Cloud, Invalid};
use crate::saas::store::State;
use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

pub async fn serve(listener: TcpListener, cloud: Arc<Cloud>, token: String) {
    let token: Arc<str> = token.into();
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "admin accept");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (cloud, token) = (cloud.clone(), token.clone());
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let (cloud, token) = (cloud.clone(), token.clone());
                async move { Ok::<_, Infallible>(handle(&cloud, &token, req).await) }
            });
            let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        });
    }
}

fn ok(status: StatusCode, v: Value) -> Response<Out> {
    full(status, "application/json", v.to_string())
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query?
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| crate::saas::util::decode(v))
}

#[derive(Deserialize)]
struct NewProject {
    name: String,
    owner_email: String,
    owner_password: String,
}

fn failed(e: anyhow::Error) -> Response<Out> {
    if let Some(Invalid(m)) = e.downcast_ref::<Invalid>() {
        return message(StatusCode::UNPROCESSABLE_ENTITY, "invalid", m);
    }
    tracing::warn!(error = %format!("{e:#}"), "admin API");
    message(StatusCode::INTERNAL_SERVER_ERROR, "failed", &format!("{e:#}"))
}

async fn handle(cloud: &Cloud, token: &str, req: Request<Incoming>) -> Response<Out> {
    let auth = req
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !crate::saas::util::same(auth.as_bytes(), format!("Bearer {token}").as_bytes()) {
        return message(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Send Authorization: Bearer <admin token>.",
        );
    }
    let method = req.method().clone();
    let path = req.uri().path().trim_matches('/').to_string();
    let query = req.uri().query().map(String::from);
    let parts: Vec<&str> = path.split('/').collect();
    // a project named in the path must exist (and not be deleted)
    let found = |r: &str| match cloud.get(r) {
        Ok(Some(p)) if p.state != State::Deleted => Ok(p),
        Ok(_) => Err(message(StatusCode::NOT_FOUND, "project_not_found", "No such project.")),
        Err(e) => Err(failed(e)),
    };
    match (&method, parts.as_slice()) {
        (&Method::GET, ["v1", "health"]) => ok(StatusCode::OK, json!({ "ok": true })),
        // Trusted local operator only. Resolve the verified owner on the server, never by supplied email.
        (&Method::POST, ["v1", "local", "organizations", id, action @ ("mcp-token" | "projects")])
            if cloud.config.local_development =>
        {
            let Ok(org) = id.parse::<i64>() else {
                return message(StatusCode::BAD_REQUEST, "invalid", "Invalid organization");
            };
            let owner = cloud.store().verified_org_owner(org);
            let Ok(Some((account, email))) = owner else {
                return message(StatusCode::NOT_FOUND, "missing", "No verified owner");
            };
            if *action == "mcp-token" {
                return match cloud.store().issue_mcp(account, org, "Codex Local", false, cloud.now()) {
                    Ok(Some(token)) => ok(StatusCode::CREATED, json!({"token":token})),
                    _ => message(StatusCode::FORBIDDEN, "denied", "Could not create token"),
                };
            }
            let Ok(body) = Limited::new(req.into_body(), 4096).collect().await else {
                return message(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "Request too large");
            };
            let body = serde_json::from_slice::<Value>(&body.to_bytes()).unwrap_or_default();
            let name = body["name"].as_str().unwrap_or_default();
            match cloud
                .create(name, &email, &crate::saas::util::token(), Some((account, org)))
                .await
            {
                Ok(c) => ok(StatusCode::CREATED, json!({"ref":c.project.reference,"name":c.project.name})),
                Err(e) => failed(e),
            }
        }
        (&Method::POST, ["v1", "projects"]) => {
            let body = match Limited::new(req.into_body(), 64 * 1024).collect().await {
                Ok(b) => b.to_bytes(),
                Err(_) => return message(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The body is too large."),
            };
            let n: NewProject = match serde_json::from_slice(&body) {
                Ok(n) => n,
                Err(e) => return message(StatusCode::BAD_REQUEST, "bad_request", &format!("{e}")),
            };
            match cloud.create(&n.name, &n.owner_email, &n.owner_password, None).await {
                Ok(c) => {
                    let mut v = cloud.describe(&c.project);
                    v["keys"] = c.keys;
                    ok(StatusCode::CREATED, v)
                }
                Err(e) => failed(e),
            }
        }
        (&Method::GET, ["v1", "projects"]) => {
            let owner = query_param(query.as_deref(), "owner_email").map(|o| o.to_ascii_lowercase());
            match cloud.list(owner.as_deref()) {
                Ok(ps) => ok(
                    StatusCode::OK,
                    json!({ "projects": ps.iter().map(|p| cloud.describe(p)).collect::<Vec<_>>() }),
                ),
                Err(e) => failed(e),
            }
        }
        (&Method::GET, ["v1", "projects", r]) => match found(*r) {
            Ok(p) => ok(StatusCode::OK, cloud.describe(&p)),
            Err(resp) => resp,
        },
        (&Method::POST, ["v1", "projects", r, action @ ("restore" | "sleep" | "pause")]) => {
            if let Err(resp) = found(*r) {
                return resp;
            }
            let done = match *action {
                "restore" => cloud.restore(r).await.map(|()| true),
                "sleep" => cloud.sleep(r, true).await,
                _ => cloud.pause(r).await,
            };
            match done.and_then(|changed| Ok((changed, cloud.get(r)?))) {
                Ok((changed, Some(p))) => {
                    let mut v = cloud.describe(&p);
                    v["changed"] = json!(changed);
                    ok(StatusCode::OK, v)
                }
                Ok((_, None)) => message(StatusCode::NOT_FOUND, "project_not_found", "No such project."),
                Err(e) => failed(e),
            }
        }
        (&Method::DELETE, ["v1", "projects", r]) => {
            if let Err(resp) = found(*r) {
                return resp;
            }
            match cloud.delete(r).await {
                Ok(()) => ok(StatusCode::OK, json!({ "ref": r, "deleted": true })),
                Err(e) => failed(e),
            }
        }
        _ => message(StatusCode::NOT_FOUND, "not_found", "No such endpoint."),
    }
}

/// The admin API, as the CLI calls it: `method path` with an optional JSON body; the JSON answer, or its message.
pub async fn call(addr: &str, token: &str, method: Method, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
    use http_body_util::Full;
    let client: hyper_util::client::legacy::Client<_, Full<Bytes>> =
        hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build_http();
    let req = Request::builder()
        .method(method)
        .uri(format!("http://{addr}{path}"))
        .header(hyper::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.map(|b| b.to_string()).unwrap_or_default())))?;
    let resp = client
        .request(req)
        .await
        .map_err(|e| anyhow::anyhow!("reaching fbcloud at {addr}: {e}"))?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if !status.is_success() {
        anyhow::bail!("{status}: {}", v["message"].as_str().unwrap_or("(no message)"));
    }
    Ok(v)
}
