//! Projects' auth emails (sign-up confirmations, magic links, password resets, invites): each project's
//! `send_email` hook points here (`POST /v1/hooks/send-email/<ref>`), signed the Standard Webhooks way with the
//! project's own secret. fbcloud checks the signature, holds each project and each address to an hourly limit, and
//! sends through the cloud's mailer (SES): its credentials never enter a container.
//!
//! The listener is on the Docker host's bridge address (`hooks_listen`): containers reach it, the internet doesn't.

use crate::saas::router::{Out, full, message};
use crate::saas::service::Cloud;
use crate::saas::store::State;
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::{Value, json};
use sha2::Sha256;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

/// A signed request older (or newer) than this is refused: it may be a replay.
const TOLERANCE_S: u64 = 300;

pub async fn serve(listener: TcpListener, cloud: Arc<Cloud>) {
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "hooks accept");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let cloud = cloud.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let cloud = cloud.clone();
                async move { Ok::<_, Infallible>(handle(&cloud, req).await) }
            });
            let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        });
    }
}

/// `{"error": {"http_code", "message"}}`: Forkbase passes that status and message on to the app.
fn refuse(status: StatusCode, text: &str) -> Response<Out> {
    full(
        status,
        "application/json",
        json!({ "error": { "http_code": status.as_u16(), "message": text } }).to_string(),
    )
}

/// Whether `header` (`v1,<base64> v1,<base64> ...`) holds the signature of `<id>.<timestamp>.<body>` with `secret`
/// (`v1,whsec_<base64>`, or `whsec_<base64>`).
pub fn signed(secret: &str, id: &str, timestamp: &str, body: &[u8], header: &str) -> bool {
    let Some(want) = signature(secret, id, timestamp, body) else {
        return false;
    };
    header
        .split_whitespace()
        .filter_map(|s| s.strip_prefix("v1,"))
        .any(|got| crate::saas::util::same(got.as_bytes(), want.as_bytes()))
}

/// The signature (base64, without its `v1,`) of `<id>.<timestamp>.<body>` with `secret`; None for a secret that
/// isn't `[v1,]whsec_<base64>`.
pub fn signature(secret: &str, id: &str, timestamp: &str, body: &[u8]) -> Option<String> {
    let key = crate::saas::util::b64_decode(secret.trim_start_matches("v1,").strip_prefix("whsec_")?)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).ok()?;
    mac.update(id.as_bytes());
    mac.update(b".");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    Some(crate::saas::util::b64_encode(&mac.finalize().into_bytes()))
}

/// The subject and text of one auth email, from Forkbase's `email_data`.
pub fn compose(project: &str, data: &Value) -> (String, String) {
    let link = data["link"].as_str().unwrap_or_default();
    let code = data["token"].as_str().filter(|t| !t.is_empty());
    let (subject, lead) = match data["email_action_type"].as_str().unwrap_or_default() {
        "signup" => ("Confirm your email", "Confirm your email address by opening this link:"),
        "magiclink" => ("Your sign-in link", "Sign in by opening this link:"),
        "recovery" => ("Reset your password", "Set a new password by opening this link:"),
        "invite" => ("You've been invited", "You've been invited. Accept by opening this link:"),
        "email_change" => (
            "Confirm your new email",
            "Confirm your new email address by opening this link:",
        ),
        _ => ("Your link", "Open this link:"),
    };
    let mut body = format!("{lead}\n\n{link}\n");
    if let Some(c) = code {
        body.push_str(&format!("\nOr enter this code: {c}\n"));
    }
    body.push_str("\nIf you didn't ask for this, you can ignore this email.\n");
    // (a project's name in a subject: no line breaks, kept short)
    let name: String = project.chars().filter(|c| !c.is_control()).take(60).collect();
    (format!("[{name}] {subject}"), body)
}

async fn handle(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    let path = req.uri().path().to_string();
    let reference = match (req.method(), path.strip_prefix("/v1/hooks/send-email/")) {
        (&Method::POST, Some(r)) if !r.contains('/') => r.to_string(),
        _ => return message(StatusCode::NOT_FOUND, "not_found", "No such hook."),
    };
    let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (id, ts, sig) = (header("webhook-id"), header("webhook-timestamp"), header("webhook-signature"));
    let body = match Limited::new(req.into_body(), 256 * 1024).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "The hook's body is too large."),
    };
    let project = match cloud.get(&reference) {
        Ok(Some(p)) if p.state != State::Deleted => p,
        _ => return refuse(StatusCode::NOT_FOUND, "No such project."),
    };
    let fresh = ts.parse::<u64>().is_ok_and(|t| cloud.now().abs_diff(t) <= TOLERANCE_S);
    let ok = project
        .hook_secret
        .as_deref()
        .is_some_and(|s| signed(s, &id, &ts, &body, &sig));
    if !fresh || !ok {
        tracing::warn!(reference, fresh, "a send-email hook with a bad signature");
        return refuse(StatusCode::UNAUTHORIZED, "The hook's signature doesn't match.");
    }
    send(cloud, &project.reference, &project.name, &body).await
}

async fn send(cloud: &Cloud, reference: &str, name: &str, body: &Bytes) -> Response<Out> {
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return refuse(StatusCode::BAD_REQUEST, "The hook's body isn't JSON."),
    };
    let Some(to) = v["user"]["email"].as_str().and_then(crate::saas::accounts::email) else {
        return refuse(StatusCode::BAD_REQUEST, "The email has no address to go to.");
    };
    let (c, now) = (&cloud.config, cloud.now());
    if !cloud
        .limits
        .allow(&format!("mail:{reference}"), c.project_emails_per_hour, 3600, now)
        || !cloud
            .limits
            .allow(&format!("mail:{reference}:{to}"), c.emails_per_recipient_per_hour, 3600, now)
    {
        tracing::warn!(reference, "a project's auth emails are over their hourly limit");
        return refuse(StatusCode::TOO_MANY_REQUESTS, "Too many emails were sent: try again later.");
    }
    let (subject, text) = compose(name, &v["email_data"]);
    match cloud.mailer().send(&to, &subject, &text).await {
        Ok(()) => full(StatusCode::OK, "application/json", "{}"),
        Err(e) => {
            tracing::warn!(reference, error = %format!("{e:#}"), "a project's auth email wasn't sent");
            refuse(StatusCode::BAD_GATEWAY, "The email couldn't be sent: try again shortly.")
        }
    }
}
