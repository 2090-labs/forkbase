//! `/functions/v1/<name>`: a function called over HTTP, like Supabase's Edge Functions (`supabase.functions.invoke`
//! works). A function opts in with `http`: `public` (any API key, the anon key included) or `user` (a signed-in
//! person's access token); the service key may call any function.
//!
//! Each call is a job of the function, tried once, that the request waits for. The function gets the request's body
//! as its payload, and the request and its caller in `ctx`; with a person's token it can read and write as them
//! (`ctx.call`), under their grants and row-level security. It answers with what it returns (JSON) or with
//! `respond(body, {status, headers})`.

use crate::{Fail, Jobs, Res};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use fb_auth::{Caller, Role};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::time::Duration;

pub const PREFIX: &str = "/functions/v1";
/// The longest a call waits for its function, whatever the function's `timeout_s`.
const MAX_WAIT_S: i64 = 150;
/// Request headers a function never sees: the caller's keys and cookies (the caller is in `ctx.caller`).
const HIDDEN: [&str; 4] = ["authorization", "apikey", "cookie", "x-client-info"];
/// The key a function's return value uses to set the status and headers (`respond()` in the SDKs).
const RESPONSE: &str = "$forkbase_response";

pub fn router(j: Jobs) -> Router {
    let auth = j.inner.auth.clone();
    Router::new()
        .route(&format!("{PREFIX}/{{name}}"), any(call))
        .route(&format!("{PREFIX}/{{name}}/{{*rest}}"), any(call))
        .layer(axum::middleware::from_fn_with_state(auth, fb_auth::cors))
        .with_state(j)
}

async fn call(State(j): State<Jobs>, Path(p): Path<HashMap<String, String>>, method: Method, uri: Uri, h: HeaderMap, b: Bytes) -> Response {
    let name = p.get("name").cloned().unwrap_or_default();
    let rest = p.get("rest").cloned().unwrap_or_default();
    match j.call_http(&name, &rest, &method, &uri, &h, &b).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

/// Whether `caller` may call a function whose `http` is `http`; the failure says why not.
fn may_call(http: Option<&str>, caller: &Caller, name: &str) -> Res<()> {
    match (caller.role, http) {
        (Role::Service, _) => Ok(()),
        (_, None) => Err(Fail::not_found(format!("no function {name} is callable over HTTP (deploy it with http: public or user)"))),
        (Role::Anon, Some("user")) => Err(Fail::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            format!("function {name} takes a signed-in person's access token (Authorization: Bearer <token>)"),
        )),
        _ => Ok(()),
    }
}

/// The body as the function's payload: JSON when it says so (or looks like it), else its text; none is null.
fn payload_of(h: &HeaderMap, b: &[u8]) -> Res<Value> {
    if b.is_empty() {
        return Ok(Value::Null);
    }
    let text = std::str::from_utf8(b).map_err(|_| Fail::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "binary_body", "the body must be text or JSON"))?;
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    if ct.contains("json") {
        return serde_json::from_str(text).map_err(|e| Fail::bad(format!("the body isn't valid JSON: {e}")));
    }
    Ok(Value::String(text.to_string()))
}

/// What the function's `ctx.caller` shows: role, and for a person their id, email and claims.
fn caller_view(c: &Caller) -> Value {
    match c.role {
        Role::Service => json!({ "role": "service_role", "user_id": null, "email": null, "claims": null }),
        Role::Anon => json!({ "role": "anon", "user_id": null, "email": null, "claims": null }),
        _ => json!({ "role": "authenticated", "user_id": c.user_id(), "email": c.claims["email"], "claims": c.claims }),
    }
}

/// The request as the function sees it, and the caller's credentials for `ctx.call` (never the service key).
fn request_of(rest: &str, method: &Method, uri: &Uri, h: &HeaderMap, caller: &Caller) -> Value {
    let mut headers = Map::new();
    for (k, v) in h {
        if HIDDEN.contains(&k.as_str()) {
            continue;
        }
        if let Ok(v) = v.to_str() {
            headers.insert(k.as_str().to_string(), Value::String(v.to_string()));
        }
    }
    let query: Map<String, Value> = uri
        .query()
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).map(|(k, v)| (k.into_owned(), Value::String(v.into_owned()))).collect())
        .unwrap_or_default();
    let apikey = h.get("apikey").and_then(|v| v.to_str().ok());
    let bearer = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ").or(v.strip_prefix("bearer ")));
    let (key, token) = match caller.role {
        Role::Service => (None, None),
        Role::Anon => (apikey.or(bearer), None),
        _ => (apikey, bearer),
    };
    json!({
        "method": method.as_str(),
        "path": format!("/{rest}"),
        "query": query,
        "headers": headers,
        "caller": caller_view(caller),
        "apikey": key,
        "token": token,
    })
}

/// The HTTP answer for a job that ended (or not, by the deadline).
fn answer(job: &Value) -> Response {
    let id = job["id"].as_str().unwrap_or_default().to_string();
    let mut r = match job["status"].as_str() {
        Some("succeeded") => respond(&job["result"]),
        Some("failed") => Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "function_failed", job["error"].as_str().unwrap_or("the function failed").to_string())
            .with(json!({ "job": id }))
            .into_response(),
        Some("canceled") => Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "function_canceled", "the call's job was canceled").with(json!({ "job": id })).into_response(),
        _ => Fail::new(StatusCode::GATEWAY_TIMEOUT, "timeout", "the function didn't answer in time; its job goes on")
            .with(json!({ "job": id }))
            .into_response(),
    };
    if let Ok(v) = HeaderValue::from_str(&id) {
        r.headers_mut().insert("x-forkbase-job", v);
    }
    r
}

/// A function's return value as a response: `respond()`'s status, headers and body, else JSON (null: 204).
fn respond(result: &Value) -> Response {
    let Some(spec) = result.get(RESPONSE) else {
        return match result {
            Value::Null => StatusCode::NO_CONTENT.into_response(),
            v => (StatusCode::OK, axum::Json(v.clone())).into_response(),
        };
    };
    let status = spec["status"].as_u64().and_then(|s| StatusCode::from_u16(s as u16).ok()).unwrap_or(StatusCode::OK);
    let mut r = match &spec["body"] {
        Value::Null => status.into_response(),
        Value::String(s) => (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], s.clone()).into_response(),
        v => (status, axum::Json(v.clone())).into_response(),
    };
    if let Some(hs) = spec["headers"].as_object() {
        for (k, v) in hs {
            let lower = k.to_ascii_lowercase();
            // the server's own framing and CORS headers stay the server's
            if matches!(lower.as_str(), "content-length" | "transfer-encoding" | "connection") || lower.starts_with("access-control-") {
                continue;
            }
            if let (Ok(k), Some(Ok(v))) = (HeaderName::from_bytes(lower.as_bytes()), v.as_str().map(HeaderValue::from_str)) {
                r.headers_mut().insert(k, v);
            }
        }
    }
    r
}

impl Jobs {
    pub(crate) async fn call_http(&self, name: &str, rest: &str, method: &Method, uri: &Uri, h: &HeaderMap, b: &Bytes) -> Res<Response> {
        let caller = self.inner.auth.caller(h).await.map_err(|e| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", e.message))?;
        let f = match self.function(name).await {
            Ok(f) => f,
            Err(e) if e.status == StatusCode::NOT_FOUND && caller.role != Role::Service => {
                // the same answer as for a function that isn't callable: names aren't listed to strangers
                return Err(Fail::not_found(format!("no function {name} is callable over HTTP (deploy it with http: public or user)")));
            }
            Err(e) => return Err(e),
        };
        may_call(f.http.as_deref(), &caller, name)?;
        if f.runtime == "agent" {
            return Err(Fail::bad(format!("{name} is a declared agent: call it through chat or its tools")));
        }
        if f.disabled {
            return Err(Fail::new(StatusCode::SERVICE_UNAVAILABLE, "disabled", format!("function {name} is disabled")));
        }
        if b.len() > crate::store::MAX_JSON {
            return Err(Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_big", format!("the body: at most {} KB", crate::store::MAX_JSON / 1024)));
        }
        let payload = payload_of(h, b)?;
        let request = request_of(rest, method, uri, h, &caller);
        let id = self.enqueue_request(&f, &payload, &request).await?;
        let until = tokio::time::Instant::now() + Duration::from_secs((f.timeout_s as i64 + 5).clamp(1, MAX_WAIT_S) as u64);
        let mut wait = Duration::from_millis(25);
        loop {
            let status: String = {
                let c = self.db().conn().await?;
                c.query_one("select status from jobs.jobs where id = $1", &[&id]).await?.get(0)
            };
            if matches!(status.as_str(), "succeeded" | "failed" | "canceled") || tokio::time::Instant::now() >= until {
                return Ok(answer(&self.job(&id).await?));
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(role: Role) -> Caller {
        Caller { role, claims: json!({ "sub": "u1", "email": "ada@example.com", "role": "authenticated" }) }
    }

    #[test]
    fn who_may_call() {
        assert!(may_call(None, &caller(Role::Service), "f").is_ok());
        assert_eq!(may_call(None, &caller(Role::Anon), "f").unwrap_err().status, StatusCode::NOT_FOUND);
        assert_eq!(may_call(None, &caller(Role::Authenticated), "f").unwrap_err().status, StatusCode::NOT_FOUND);
        assert!(may_call(Some("public"), &caller(Role::Anon), "f").is_ok());
        assert!(may_call(Some("public"), &caller(Role::Authenticated), "f").is_ok());
        assert_eq!(may_call(Some("user"), &caller(Role::Anon), "f").unwrap_err().status, StatusCode::UNAUTHORIZED);
        assert!(may_call(Some("user"), &caller(Role::Authenticated), "f").is_ok());
    }

    #[test]
    fn requests_hide_keys() {
        let mut h = HeaderMap::new();
        h.insert("apikey", "anon-key".parse().unwrap());
        h.insert("authorization", "Bearer person-token".parse().unwrap());
        h.insert("cookie", "a=b".parse().unwrap());
        h.insert("x-thing", "1".parse().unwrap());
        let uri: Uri = "/functions/v1/f/a/b?x=1&y=two%20words".parse().unwrap();
        let r = request_of("a/b", &Method::POST, &uri, &h, &caller(Role::Authenticated));
        assert_eq!(r["path"], "/a/b");
        assert_eq!(r["query"], json!({ "x": "1", "y": "two words" }));
        assert_eq!(r["headers"], json!({ "x-thing": "1" }));
        assert_eq!((r["apikey"].as_str(), r["token"].as_str()), (Some("anon-key"), Some("person-token")));
        assert_eq!(r["caller"]["user_id"], "u1");
        let s = request_of("", &Method::GET, &uri, &h, &caller(Role::Service));
        assert!(s["apikey"].is_null() && s["token"].is_null(), "the service key never reaches a function");
        let a = request_of("", &Method::GET, &uri, &h, &caller(Role::Anon));
        assert!(a["token"].is_null() && a["caller"]["role"] == "anon");
    }

    #[test]
    fn payloads_and_answers() {
        let mut h = HeaderMap::new();
        assert_eq!(payload_of(&h, b"").unwrap(), Value::Null);
        assert_eq!(payload_of(&h, b"hi").unwrap(), json!("hi"));
        h.insert("content-type", "application/json".parse().unwrap());
        assert_eq!(payload_of(&h, br#"{"a":1}"#).unwrap(), json!({ "a": 1 }));
        assert_eq!(payload_of(&h, b"{").unwrap_err().status, StatusCode::BAD_REQUEST);
        assert_eq!(payload_of(&h, &[0xff, 0xfe]).unwrap_err().status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(respond(&Value::Null).status(), StatusCode::NO_CONTENT);
        assert_eq!(respond(&json!({ "a": 1 })).status(), StatusCode::OK);
        let r = respond(&json!({ RESPONSE: { "status": 201, "headers": { "X-Made": "yes", "Content-Length": "9" }, "body": "made" } }));
        assert_eq!(r.status(), StatusCode::CREATED);
        assert_eq!(r.headers()["x-made"], "yes");
        assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
        let late = answer(&json!({ "id": "job_1", "status": "running" }));
        assert_eq!((late.status(), late.headers()["x-forkbase-job"].to_str().unwrap()), (StatusCode::GATEWAY_TIMEOUT, "job_1"));
    }
}
