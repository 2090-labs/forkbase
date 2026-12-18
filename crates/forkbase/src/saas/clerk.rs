//! Clerk authentication for the SaaS console: RS256 JWKS verification of `__session` JWTs and Backend API user lookup.

use crate::saas::config::ClerkConfig;
use crate::saas::util;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const JWKS_TTL: Duration = Duration::from_secs(900);

#[derive(Clone, Debug)]
pub struct ClerkClaims {
    pub sub: String,
    pub sid: String,
}

#[derive(Clone, Debug)]
pub struct ClerkUser {
    pub id: String,
    pub email: String,
    pub name: String,
}

#[derive(Clone)]
struct RsaKey {
    n: Vec<u8>,
    e: Vec<u8>,
}

struct JwksCache {
    keys: HashMap<String, RsaKey>,
    fetched_at: Option<Instant>,
}

pub struct ClerkAuth {
    publishable_key: String,
    frontend_api: String,
    issuer: String,
    secret_key: String,
    http: reqwest::Client,
    jwks: RwLock<JwksCache>,
}

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Deserialize)]
struct JwtPayload {
    sub: String,
    iss: String,
    exp: u64,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(default)]
    sid: Option<String>,
}

#[derive(Deserialize)]
struct JwksDoc {
    keys: Vec<JwkEntry>,
}

#[derive(Deserialize)]
struct JwkEntry {
    kid: Option<String>,
    kty: String,
    n: Option<String>,
    e: Option<String>,
}

#[derive(Deserialize)]
struct ApiUser {
    id: String,
    #[serde(default)]
    first_name: Option<String>,
    #[serde(default)]
    last_name: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    primary_email_address_id: Option<String>,
    #[serde(default)]
    email_addresses: Vec<ApiEmail>,
}

#[derive(Deserialize)]
struct ApiEmail {
    id: String,
    email_address: String,
    #[serde(default)]
    verification: Option<ApiVerification>,
}

#[derive(Deserialize)]
struct ApiVerification {
    #[serde(default)]
    status: Option<String>,
}

impl ApiEmail {
    /// Whether Clerk says the person hasn't shown the address is theirs.
    fn unproven(&self) -> bool {
        self.verification
            .as_ref()
            .and_then(|v| v.status.as_deref())
            .is_some_and(|s| s != "verified")
    }
}

/// Decodes a Clerk publishable key (`pk_test_...` or `pk_live_...`) into its Frontend API host.
pub fn decode_frontend_api(publishable_key: &str) -> Result<String> {
    let encoded = publishable_key
        .strip_prefix("pk_test_")
        .or_else(|| publishable_key.strip_prefix("pk_live_"))
        .context("Clerk publishable_key must start with pk_test_ or pk_live_")?;
    let bytes = STANDARD
        .decode(encoded.trim())
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded.trim()))
        .context("decoding Clerk publishable_key")?;
    let host = String::from_utf8(bytes)
        .context("Clerk publishable_key is not UTF-8")?
        .trim_end_matches('$')
        .trim()
        .to_string();
    if host.is_empty() || !host.contains('.') {
        bail!("Clerk publishable_key decoded to invalid host {host:?}");
    }
    Ok(host)
}

impl ClerkAuth {
    pub fn from_config(cfg: &ClerkConfig) -> Result<Self> {
        let frontend_api = decode_frontend_api(&cfg.publishable_key)?;
        let secret_key = std::fs::read_to_string(&cfg.secret_key_file)
            .with_context(|| format!("reading Clerk secret key {}", cfg.secret_key_file.display()))?
            .trim()
            .to_string();
        if secret_key.is_empty() {
            bail!("Clerk secret key file {} is empty", cfg.secret_key_file.display());
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .context("building Clerk HTTP client")?;
        Ok(Self {
            publishable_key: cfg.publishable_key.trim().to_string(),
            issuer: format!("https://{frontend_api}"),
            frontend_api,
            secret_key,
            http,
            jwks: RwLock::new(JwksCache {
                keys: HashMap::new(),
                fetched_at: None,
            }),
        })
    }

    pub fn publishable_key(&self) -> &str {
        &self.publishable_key
    }

    pub fn frontend_api(&self) -> &str {
        &self.frontend_api
    }

    pub fn script_url(&self) -> String {
        format!("https://{}/npm/@clerk/clerk-js@6/dist/clerk.browser.js", self.frontend_api)
    }

    pub fn ui_script_url(&self) -> String {
        format!("https://{}/npm/@clerk/ui@1/dist/ui.browser.js", self.frontend_api)
    }

    pub fn csrf_for(&self, sid: &str) -> String {
        util::sha256_hex(&format!("clerk-csrf:{}:{sid}", self.secret_key))
    }

    pub fn session_hash(&self, sid: &str) -> String {
        util::sha256_hex(&format!("clerk-session:{sid}"))
    }

    async fn jwk(&self, kid: Option<&str>) -> Option<RsaKey> {
        {
            let cache = self.jwks.read().await;
            let fresh = cache.fetched_at.is_some_and(|t| t.elapsed() < JWKS_TTL);
            if fresh {
                if let Some(k) = kid.and_then(|id| cache.keys.get(id)).or_else(|| cache.keys.values().next()) {
                    return Some(k.clone());
                }
            }
        }
        if let Err(e) = self.refresh_jwks().await {
            tracing::warn!(error = %format!("{e:#}"), "clerk jwks refresh failed");
        }
        let cache = self.jwks.read().await;
        kid.and_then(|id| cache.keys.get(id))
            .or_else(|| cache.keys.values().next())
            .cloned()
    }

    async fn refresh_jwks(&self) -> Result<()> {
        let url = format!("{}/.well-known/jwks.json", self.issuer);
        let doc: JwksDoc = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()
            .with_context(|| format!("status from {url}"))?
            .json()
            .await
            .context("parsing Clerk JWKS")?;
        let mut map = HashMap::new();
        for entry in doc.keys {
            if entry.kty != "RSA" {
                continue;
            }
            let (Some(n_b64), Some(e_b64)) = (entry.n, entry.e) else {
                continue;
            };
            if let (Ok(n), Ok(e)) = (URL_SAFE_NO_PAD.decode(&n_b64), URL_SAFE_NO_PAD.decode(&e_b64)) {
                let id = entry.kid.unwrap_or_default();
                map.insert(id, RsaKey { n, e });
            }
        }
        let mut cache = self.jwks.write().await;
        cache.keys = map;
        cache.fetched_at = Some(Instant::now());
        Ok(())
    }

    /// Verifies a Clerk `__session` JWT (RS256) against the instance JWKS and checks issuer + timestamps.
    pub async fn verify_session(&self, token: &str, now: u64) -> Option<ClerkClaims> {
        let mut parts = token.split('.');
        let h_b64 = parts.next()?;
        let p_b64 = parts.next()?;
        let s_b64 = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let header: JwtHeader = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(h_b64).ok()?).ok()?;
        if header.alg != "RS256" {
            tracing::warn!(alg = %header.alg, "clerk jwt unexpected alg");
            return None;
        }
        let payload: JwtPayload = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p_b64).ok()?).ok()?;
        if payload.iss != self.issuer || payload.sub.is_empty() {
            tracing::warn!(iss = %payload.iss, expected = %self.issuer, "clerk jwt issuer mismatch");
            return None;
        }
        // Small 30s clock skew grace for short-lived Clerk tokens.
        if now > payload.exp.saturating_add(30) {
            tracing::warn!(now, exp = payload.exp, "clerk jwt expired");
            return None;
        }
        if let Some(nbf) = payload.nbf
            && now.saturating_add(30) < nbf
        {
            tracing::warn!(now, nbf, "clerk jwt not yet valid");
            return None;
        }
        let sig = URL_SAFE_NO_PAD.decode(s_b64).ok()?;
        let key = self.jwk(header.kid.as_deref()).await?;
        let signing_input = format!("{h_b64}.{p_b64}");
        let rsa = RsaPublicKeyComponents {
            n: &key.n,
            e: &key.e,
        };
        if rsa
            .verify(&RSA_PKCS1_2048_8192_SHA256, signing_input.as_bytes(), &sig)
            .is_err()
        {
            tracing::warn!(kid = ?header.kid, "clerk jwt signature verify failed");
            return None;
        }
        let sid = payload.sid.unwrap_or_else(|| payload.sub.clone());
        Some(ClerkClaims { sub: payload.sub, sid })
    }

    /// Fetches user email and display name from Clerk Backend API for first-time account provisioning.
    pub async fn fetch_user(&self, user_id: &str) -> Result<ClerkUser> {
        let url = format!("https://api.clerk.com/v1/users/{user_id}");
        let u: ApiUser = self
            .http
            .get(&url)
            .bearer_auth(&self.secret_key)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()
            .with_context(|| format!("Clerk user lookup {user_id}"))?
            .json()
            .await
            .context("parsing Clerk user")?;
        let primary = u
            .primary_email_address_id
            .as_deref()
            .and_then(|pid| u.email_addresses.iter().find(|e| e.id == pid))
            .or_else(|| u.email_addresses.first());
        // An account here counts as confirmed, and its address lets it into what was shared with that address.
        if primary.is_some_and(ApiEmail::unproven) {
            bail!("Clerk user {user_id} hasn't confirmed their email address");
        }
        let email = primary
            .map(|e| e.email_address.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .with_context(|| format!("Clerk user {user_id} has no email address"))?;
        let full = [u.first_name.as_deref(), u.last_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let name = if !full.is_empty() {
            full
        } else if let Some(un) = u.username.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            un.to_string()
        } else {
            email.split('@').next().unwrap_or("User").to_string()
        };
        Ok(ClerkUser { id: u.id, email, name })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_clerk_calls_unverified_is_not_taken() {
        let email = |v: serde_json::Value| serde_json::from_value::<super::ApiEmail>(v).unwrap();
        let base = |status: serde_json::Value| {
            serde_json::json!({ "id": "e", "email_address": "a@x.io", "verification": { "status": status } })
        };
        assert!(!email(base("verified".into())).unproven());
        assert!(email(base("unverified".into())).unproven());
        assert!(!email(serde_json::json!({ "id": "e", "email_address": "a@x.io" })).unproven());
        assert!(!email(serde_json::json!({ "id": "e", "email_address": "a@x.io", "verification": null })).unproven());
    }

    #[test]
    fn decodes_publishable_key() {
        let host = super::decode_frontend_api(
            "pk_test_cmVsYXRlZC1wYW5nb2xpbi03NjMxLmNsZXJrLmFjY291bnRzLmRldiQ",
        )
        .unwrap();
        assert_eq!(host, "related-pangolin-7631.clerk.accounts.dev");
    }
}
