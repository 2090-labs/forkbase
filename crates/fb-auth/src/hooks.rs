//! Auth hooks, as Supabase's HTTP hooks: an endpoint of the app's, called at a step of sign-in with a JSON body,
//! signed the Standard Webhooks way (`webhook-id`, `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256
//! of "<id>.<timestamp>.<body>">` with the hook's `v1,whsec_<base64>` secret).
//!
//! - `custom_access_token`: before an access token is signed, `{user_id, claims, authentication_method}`; answers
//!   `{claims}`, the claims to sign.
//! - `send_email`: instead of sending a sign-in email, `{user, email_data}`; answers `{}`.
//! - `send_sms`: instead of texting a code through `auth.phone.provider`, `{user, sms: {otp}}`; answers `{}`.
//! - `before_user_created`: before an account is made, `{metadata, user}`; answers `{}` to let it be made, or
//!   `{"decision": "reject", "message"}` / `{"error": {"http_code", "message"}}` to refuse it.
//!
//! A hook that fails (can't be reached, times out, answers something else than JSON in 2xx) fails the step, with a
//! message that says which hook and why: nothing is signed, sent or made around a hook that didn't answer.

use crate::error::{Fail, Res};
use crate::keys::now;
use crate::Auth;
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use fb_core::config::Hook;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::time::Duration;

/// The Standard Webhooks signature of `body` sent as message `id` at `ts`.
pub fn signature(key: &[u8], id: &str, ts: i64, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    format!("v1,{}", B64.encode(mac.finalize().into_bytes()))
}

fn failed(name: &str, why: impl std::fmt::Display) -> Fail {
    tracing::warn!(hook = name, "auth hook failed: {why}");
    Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "hook_failed", format!("the {name} hook failed: {why}"))
}

/// What a hook said to refuse: `{"error": {"http_code", "message"}}` (Supabase's shape).
fn refusal(name: &str, v: &Value) -> Option<Fail> {
    let e = v.get("error")?;
    if e.is_null() {
        return None;
    }
    let code = e["http_code"].as_u64().and_then(|c| u16::try_from(c).ok()).filter(|c| (400..600).contains(c)).unwrap_or(400);
    let msg = e["message"].as_str().or_else(|| e.as_str()).unwrap_or("refused").to_string();
    tracing::info!(hook = name, code, "auth hook refused");
    Some(Fail::new(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST), "hook_error", msg))
}

/// Calls `hook` (named `name`) with `payload`: its JSON answer, or why not.
pub async fn call(auth: &Auth, name: &str, hook: &Hook, payload: &Value) -> Res<Value> {
    let key = hook.key().map_err(|e| failed(name, format!("its secret {e}")))?;
    let body = payload.to_string();
    let id = fb_core::id("msg_");
    let ts = now();
    let sig = signature(&key, &id, ts, &body);
    let r = auth
        .http()
        .post(hook.url.trim())
        .timeout(Duration::from_millis(hook.timeout_ms.clamp(100, 30_000)))
        .header("content-type", "application/json")
        .header("webhook-id", &id)
        .header("webhook-timestamp", ts.to_string())
        .header("webhook-signature", sig)
        .body(body)
        .send()
        .await;
    let r = match r {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Err(failed(name, format!("no answer within {} ms", hook.timeout_ms))),
        Err(e) => return Err(failed(name, format!("couldn't reach it ({})", e.without_url()))),
    };
    let status = r.status();
    let text = r.text().await.map_err(|e| failed(name, format!("its answer didn't arrive ({})", e.without_url())))?;
    let v: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
    if let Some(f) = refusal(name, &v) {
        return Err(f);
    }
    if !status.is_success() {
        return Err(failed(name, format!("it answered {}", status.as_u16())));
    }
    if !v.is_object() {
        return Err(failed(name, "its answer is not a JSON object"));
    }
    Ok(v)
}

/// The claims that must stay in a token a hook changed (GoTrue's list, less `phone`, which Forkbase has no use for).
const REQUIRED: [&str; 9] = ["iss", "aud", "exp", "iat", "sub", "role", "aal", "session_id", "is_anonymous"];

/// The custom access token hook, if on: the claims it answers, checked. Claims that decide who the token is and
/// how long it lives are kept as signed here: `sub`, `session_id`, `role`, `aal`, `is_anonymous`, `iat`, and an
/// `exp` no later than ours.
pub async fn access_token(auth: &Auth, claims: Value, method: &str) -> Res<Value> {
    let cfg = auth.cfg();
    let hook = &cfg.hooks.custom_access_token;
    if !hook.on() {
        return Ok(claims);
    }
    let name = "custom access token";
    let payload = json!({"user_id": claims["sub"], "claims": claims, "authentication_method": method});
    let answer = call(auth, name, hook, &payload).await?;
    let mut out = match answer.get("claims") {
        Some(Value::Object(m)) => Value::Object(m.clone()),
        _ => return Err(failed(name, "its answer has no claims object")),
    };
    for k in REQUIRED {
        if out.get(k).is_none_or(Value::is_null) {
            return Err(failed(name, format!("its claims lack {k}")));
        }
    }
    for k in ["sub", "session_id", "role", "aal", "is_anonymous", "iat", "iss"] {
        if out[k] != claims[k] {
            return Err(failed(name, format!("it changed {k}, which only Forkbase sets")));
        }
    }
    match (out["exp"].as_i64(), claims["exp"].as_i64()) {
        (Some(e), Some(ours)) if e > out["iat"].as_i64().unwrap_or(0) && e <= ours => {}
        _ => return Err(failed(name, "its exp is not a time after iat and no later than the one it was sent")),
    }
    if out.to_string().len() > 16_384 {
        return Err(failed(name, "its claims are over 16 KB"));
    }
    // (iss is set again when signed)
    out.as_object_mut().expect("object").remove("iss");
    Ok(out)
}

/// The before-user-created hook, if on: Ok to make the account, or the refusal.
pub async fn before_user_created(auth: &Auth, user: Value, ip: Option<&str>) -> Res<()> {
    let cfg = auth.cfg();
    let hook = &cfg.hooks.before_user_created;
    if !hook.on() {
        return Ok(());
    }
    let payload = json!({
        "metadata": {"uuid": fb_core::id("hook_"), "time": crate::iso(now()), "name": "before-user-created", "ip_address": ip},
        "user": user,
    });
    let answer = call(auth, "before user created", hook, &payload).await?;
    if answer["decision"] == "reject" {
        let msg = answer["message"].as_str().unwrap_or("this account can't be made").to_string();
        return Err(Fail::new(StatusCode::FORBIDDEN, "signup_refused", msg));
    }
    Ok(())
}

/// The send-email hook, if on: true when it took the email (then nothing else sends it).
pub async fn send_email(auth: &Auth, user: Value, email_data: Value) -> Res<bool> {
    let cfg = auth.cfg();
    let hook = &cfg.hooks.send_email;
    if !hook.on() {
        return Ok(false);
    }
    call(auth, "send email", hook, &json!({"user": user, "email_data": email_data})).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_webhooks_signature() {
        // the example of the Standard Webhooks specification
        let key = B64.decode("MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw").unwrap();
        let body = r#"{"test": 2432232314}"#;
        assert_eq!(
            signature(&key, "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, body),
            "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE="
        );
    }

    #[test]
    fn refusals_are_read() {
        let f = refusal("x", &json!({"error": {"http_code": 403, "message": "no thanks"}})).unwrap();
        assert_eq!((f.status.as_u16(), f.message.as_str()), (403, "no thanks"));
        assert!(refusal("x", &json!({"claims": {}})).is_none());
        assert!(refusal("x", &json!({"error": null})).is_none());
        assert_eq!(refusal("x", &json!({"error": {"http_code": 200}})).unwrap().status.as_u16(), 400);
    }
}
