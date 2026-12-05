//! A captcha on the calls bots abuse: sign-up (anonymous too), password sign-in, emailed sign-in links and codes,
//! password recovery. As GoTrue: the app sends the widget's token as `gotrue_meta_security.captcha_token` (supabase-js
//! `options.captchaToken`), and it is checked with hCaptcha or Cloudflare Turnstile before anything else happens.

use crate::error::{Fail, Res};
use crate::Auth;
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use std::time::Duration;

/// `gotrue_meta_security` in a request body.
#[derive(Deserialize, Default, Clone)]
pub struct Meta {
    pub captcha_token: Option<String>,
}

fn refused() -> Fail {
    Fail::new(StatusCode::BAD_REQUEST, "captcha_failed", "captcha verification process failed")
}

/// Checks the captcha token, when a captcha is on.
pub async fn check(auth: &Auth, meta: Option<&Meta>, h: &HeaderMap) -> Res<()> {
    let cfg = auth.cfg();
    let c = &cfg.captcha;
    if !c.on() {
        return Ok(());
    }
    let Some(token) = meta.and_then(|m| m.captcha_token.as_deref()).map(str::trim).filter(|t| !t.is_empty()) else {
        return Err(refused());
    };
    if token.len() > 4096 {
        return Err(refused());
    }
    let mut form = vec![("secret", c.secret.as_str().to_string()), ("response", token.to_string())];
    if let Some(ip) = crate::routes::ip(h) {
        form.push(("remoteip", ip));
    }
    let r = auth
        .http()
        .post(c.endpoint())
        .timeout(Duration::from_secs(10))
        .form(&form)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(provider = %c.provider, "captcha check failed: {}", e.without_url());
            Fail::upstream("the captcha service couldn't be reached: try again")
        })?;
    if !r.status().is_success() {
        tracing::warn!(provider = %c.provider, status = r.status().as_u16(), "captcha check failed");
        return Err(Fail::upstream("the captcha service couldn't check the token: try again"));
    }
    let v: serde_json::Value = r.json().await.map_err(|_| Fail::upstream("the captcha service's answer was not JSON"))?;
    if v["success"] == true {
        Ok(())
    } else {
        tracing::info!(provider = %c.provider, codes = %v["error-codes"], "captcha refused");
        Err(refused())
    }
}
