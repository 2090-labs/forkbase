//! The executors: a Slack message, an email, an HTTP request. Each says whether it was done, may be tried again (a
//! server error, a timeout, a rate limit), or failed for good (the far end refused it).

use crate::connections::{Conn, Connections, net_words};
use crate::net;
use fb_agents::actions::Action;
use lettre::message::{Mailbox, MultiPart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::{Value, json};
use std::time::Duration;

/// How one try went.
#[derive(Debug)]
pub enum Sent {
    Done(Value),
    /// Try again later; `after` when the far end said when (Retry-After).
    Again { error: String, after: Option<Duration> },
    Failed(String),
}

/// The longest one try takes.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// The most of a response's body an `http.request` keeps.
const BODY_MAX: usize = 4096;

fn retry_after(h: &reqwest::header::HeaderMap) -> Option<Duration> {
    let s = h.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    s.trim().parse::<u64>().ok().map(|n| Duration::from_secs(n.min(3600)))
}

/// What an HTTP status means for a try.
pub(crate) fn by_status(s: reqwest::StatusCode, h: &reqwest::header::HeaderMap) -> Option<Sent> {
    if s.is_success() {
        return None;
    }
    let error = format!("HTTP {}", s.as_u16());
    Some(if s.as_u16() == 429 || s.as_u16() == 408 || s.is_server_error() {
        Sent::Again { error, after: retry_after(h) }
    } else {
        Sent::Failed(error)
    })
}

fn request_error(e: &reqwest::Error) -> Sent {
    Sent::Again { error: net_words(e), after: None }
}

/// Performs `action` (whose effect id is `id`) once.
pub async fn send(conns: &Connections, id: &str, action: &Action) -> Sent {
    if let Action::Tool { .. } | Action::Account { .. } | Action::Typed(_) = action {
        return Sent::Failed("a tool is called by the tool gateway, an account's request by the accounts".into());
    }
    let conn = match conns.pick(action.connection(), action.kind()).await {
        Ok(Ok(c)) => c,
        Ok(Err(why)) => return Sent::Failed(why),
        Err(e) => return Sent::Again { error: e.message, after: None },
    };
    conns.touch(&conn.name).await;
    let allow_private = conns.allow_private(&conn);
    match action {
        Action::Slack { channel, text, blocks, thread_ts, .. } => {
            let Ok(u) = url::Url::parse(&format!("{}/chat.postMessage", conn.base().unwrap_or_default())) else {
                return Sent::Failed("the connection's base_url isn't a URL".into());
            };
            let client = match net::client_for(&u, allow_private, TIMEOUT).await {
                Ok(c) => c,
                Err(e) => return Sent::Failed(e),
            };
            let mut body = json!({ "channel": channel, "text": text });
            if let Some(b) = blocks {
                body["blocks"] = b.clone();
            }
            if let Some(t) = thread_ts {
                body["thread_ts"] = json!(t);
            }
            let res = match client.post(u).bearer_auth(conn.secret_str("bot_token").unwrap_or_default()).json(&body).send().await {
                Ok(r) => r,
                Err(e) => return request_error(&e),
            };
            if let Some(s) = by_status(res.status(), res.headers()) {
                return s;
            }
            let v: Value = match res.json().await {
                Ok(v) => v,
                Err(_) => return Sent::Again { error: "Slack's answer isn't JSON".into(), after: None },
            };
            if v["ok"] == true {
                Sent::Done(json!({ "ts": v["ts"], "channel": v["channel"] }))
            } else {
                let error = v["error"].as_str().unwrap_or("not ok").to_string();
                match error.as_str() {
                    "ratelimited" | "internal_error" | "fatal_error" | "service_unavailable" | "request_timeout" => {
                        Sent::Again { error: format!("Slack says {error}"), after: None }
                    }
                    _ => Sent::Failed(format!("Slack says {error}")),
                }
            }
        }
        Action::Email { to, subject, text, html, .. } => {
            let t = match smtp_transport(&conn, conns.managed).await {
                Ok(t) => t,
                Err(e) => return Sent::Failed(e),
            };
            let Some(from) = conn.meta_str("from").and_then(|f| f.parse::<Mailbox>().ok()) else {
                return Sent::Failed("the connection's from isn't an address".into());
            };
            let message_id = format!("<{id}@forkbase>");
            let mut b = Message::builder().from(from).subject(subject.clone()).message_id(Some(message_id.clone()));
            for a in to {
                match a.parse::<Mailbox>() {
                    Ok(m) => b = b.to(m),
                    Err(_) => return Sent::Failed(format!("{a} isn't an address")),
                }
            }
            let msg = match html {
                Some(h) => b.multipart(MultiPart::alternative_plain_html(text.clone(), h.clone())),
                None => b.header(ContentType::TEXT_PLAIN).body(text.clone()),
            };
            let msg = match msg {
                Ok(m) => m,
                Err(e) => return Sent::Failed(format!("the email can't be made: {e}")),
            };
            match tokio::time::timeout(TIMEOUT, t.send(msg)).await {
                Err(_) => Sent::Again { error: "the SMTP server took too long".into(), after: None },
                Ok(Ok(_)) => Sent::Done(json!({ "message_id": message_id })),
                Ok(Err(e)) if e.is_permanent() => Sent::Failed(format!("SMTP: {}", smtp_words(&e))),
                Ok(Err(e)) => Sent::Again { error: format!("SMTP: {}", smtp_words(&e)), after: None },
            }
        }
        Action::Http { method, path, body, headers, .. } => {
            let base = conn.base().unwrap_or_default();
            let (Ok(b), Ok(u)) = (url::Url::parse(&base), url::Url::parse(&format!("{base}{path}"))) else {
                return Sent::Failed("the request's URL isn't valid".into());
            };
            // the path can't leave the connection's host
            if u.host_str() != b.host_str() || u.port_or_known_default() != b.port_or_known_default() || u.scheme() != b.scheme() {
                return Sent::Failed("the path leaves the connection's host".into());
            }
            let header = conn.meta_str("header_name").unwrap_or("Authorization").to_string();
            if headers.keys().any(|k| k.eq_ignore_ascii_case(&header)) {
                return Sent::Failed(format!("header {header} is the connection's, not the payload's"));
            }
            let client = match net::client_for(&u, allow_private, TIMEOUT).await {
                Ok(c) => c,
                Err(e) => return Sent::Failed(e),
            };
            let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
            let mut req = client
                .request(m, u)
                .header(header.as_str(), conn.secret_str("header_value").unwrap_or_default())
                .header("idempotency-key", id);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            if let Some(b) = body {
                req = req.json(b);
            }
            let res = match req.send().await {
                Ok(r) => r,
                Err(e) => return request_error(&e),
            };
            let status = res.status();
            if let Some(s) = by_status(status, res.headers()) {
                return s;
            }
            // A receiver can reflect an Authorization header. Never copy its response into a hosted ledger.
            if conns.managed {
                return Sent::Done(json!({ "status": status.as_u16() }));
            }
            let bytes = res.bytes().await.unwrap_or_default();
            let cut = &bytes[..bytes.len().min(BODY_MAX)];
            let text = String::from_utf8_lossy(cut).to_string();
            let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            Sent::Done(json!({ "status": status.as_u16(), "body": body, "truncated": bytes.len() > BODY_MAX }))
        }
        Action::Tool { .. } => Sent::Failed("a tool is called by the tool gateway".into()),
        Action::Account { .. } | Action::Typed(_) => Sent::Failed("a request with a person's account is sent by the accounts".into()),
    }
}

/// An SMTP transport for an `smtp` connection.
pub async fn smtp_transport(conn: &Conn, managed: bool) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
    let host = conn.meta_str("host").ok_or("the connection has no host")?;
    let port = conn.meta["port"].as_u64().unwrap_or(587) as u16;
    let mut builder = if managed {
        use lettre::transport::smtp::client::{Tls, TlsParameters};
        let addr = net::checked_address(host, port, false).await?;
        let params = TlsParameters::new(host.to_owned()).map_err(|e| smtp_words(&e))?;
        let tls = match conn.meta_str("tls") {
            Some("tls") => Tls::Wrapper(params),
            Some("none") => return Err("hosted SMTP requires TLS".into()),
            _ => Tls::Required(params),
        };
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(addr.ip().to_string()).tls(tls)
    } else {
        match conn.meta_str("tls").unwrap_or("starttls") {
            "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
            "none" => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)),
            _ => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
        }
        .map_err(|e| format!("SMTP host {host:?}: {}", smtp_words(&e)))?
    };
    builder = builder.port(port).timeout(Some(TIMEOUT));
    if let Some(user) = conn.meta_str("username") {
        builder = builder.credentials(Credentials::new(user.to_string(), conn.secret_str("password").unwrap_or_default().to_string()));
    }
    Ok(builder.build())
}

/// An SMTP error in words, without what the server echoed back (it can repeat what was sent).
pub fn smtp_words(e: &lettre::transport::smtp::Error) -> String {
    match e.status() {
        Some(code) => format!("the server answered {code}"),
        None if e.is_timeout() => "it took too long".into(),
        None if e.is_permanent() => "the server refused it".into(),
        None => "couldn't reach the server".into(),
    }
}
