//! The keys tokens are signed with, and the tokens themselves.
//!
//! Every token is a JWT signed EdDSA (Ed25519) with the instance's signing key and names it by `kid`, so anyone can
//! check one offline against `/auth/v1/.well-known/jwks.json`. Keys live in `auth.keys`, the private half sealed
//! (AES-256-GCM) with a key derived from the instance's secret, so a copy of the database alone signs nothing.
//!
//! Rotation: `rotate` makes a new signing key; the old one keeps verifying (sessions and API keys it signed still
//! work) until it is retired.

use crate::error::{Fail, Res};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use cb_db::Db;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// How long the API keys (`anon`, `service_role`) are valid from their key's creation: they end when it is retired.
const API_KEY_LIFE_S: i64 = 10 * 365 * 86_400;

/// Seals secrets kept in the database: base64url(nonce || ciphertext).
#[derive(Clone)]
pub struct Sealer {
    cipher: Aes256Gcm,
}

impl Sealer {
    /// From the instance's secret (never the secret itself: a key made from it for this one use).
    pub fn from_secret(secret: &str) -> Sealer {
        let key = Sha256::digest(format!("chronobase-auth-seal:{secret}").as_bytes());
        Sealer { cipher: Aes256Gcm::new_from_slice(key.as_slice()).expect("32 bytes") }
    }

    pub fn seal(&self, plain: &[u8]) -> String {
        let nonce: [u8; 12] = rand::random();
        let ct = self.cipher.encrypt(Nonce::from_slice(&nonce), plain).expect("AES-GCM encryption does not fail");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        B64.encode(out)
    }

    /// None when it was not sealed with this key, or was changed.
    pub fn open(&self, sealed: &str) -> Option<Vec<u8>> {
        let raw = B64.decode(sealed.trim()).ok()?;
        if raw.len() < 12 + 16 {
            return None;
        }
        let (nonce, ct) = raw.split_at(12);
        self.cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
    }
}

/// Constant-time equality (the length is not secret).
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// base64url(SHA-256(verifier)): PKCE S256.
pub fn s256(verifier: &str) -> String {
    B64.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A signing key and when it was made.
#[derive(Clone)]
pub struct Signing {
    pub kid: String,
    pub key: SigningKey,
    pub created: i64,
}

#[derive(Default)]
struct Cache {
    loaded: Option<Instant>,
    signing: Option<Signing>,
    /// kid, key, state
    public: Vec<(String, VerifyingKey, String)>,
}

pub struct Keys {
    db: Db,
    sealer: Sealer,
    issuer: String,
    cache: RwLock<Cache>,
}

/// The API keys an app is given: `anon` for browsers and phones, `service_role` for its servers only.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ApiKeys {
    pub anon: String,
    pub service_role: String,
}

/// How long this instance trusts its copy of the keys table: a key rotated or retired on another instance takes
/// effect here within this time.
const CACHE_LIFE: Duration = Duration::from_secs(10);

impl Keys {
    pub fn new(db: Db, sealer: Sealer, issuer: String) -> Keys {
        Keys { db, sealer, issuer, cache: RwLock::new(Cache::default()) }
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    async fn load(&self) -> Res<()> {
        let c = self.db.conn().await?;
        let rows = c
            .query(
                "select kid, private_key, public_key, state, created from auth.keys where state <> 'retired' \
                 order by created desc, kid desc",
                &[],
            )
            .await?;
        let mut cache = Cache { loaded: Some(Instant::now()), ..Cache::default() };
        for r in rows {
            let (kid, private, public, state, created): (String, String, String, String, i64) =
                (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let Some(vk) = B64.decode(&public).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()).and_then(|b| {
                VerifyingKey::from_bytes(&b).ok()
            }) else {
                tracing::warn!(%kid, "auth key with an unreadable public half: skipped");
                continue;
            };
            if state == "signing" && cache.signing.is_none() {
                let raw = self.sealer.open(&private).ok_or_else(|| {
                    Fail::internal(format!(
                        "auth signing key {kid} does not open: was secrets.json replaced? (its jwt_secret seals it)"
                    ))
                })?;
                let bytes: [u8; 32] = raw.try_into().map_err(|_| Fail::internal("an auth signing key is not 32 bytes"))?;
                cache.signing = Some(Signing { kid: kid.clone(), key: SigningKey::from_bytes(&bytes), created });
            }
            cache.public.push((kid, vk, state));
        }
        *self.cache.write().await = cache;
        Ok(())
    }

    /// Makes a signing key if there is none. Run at start.
    pub async fn prepare(&self) -> Res<Signing> {
        self.load().await?;
        if let Some(s) = self.cache.read().await.signing.clone() {
            return Ok(s);
        }
        self.insert_signing().await?;
        self.load().await?;
        self.cache.read().await.signing.clone().ok_or_else(|| Fail::internal("no auth signing key after making one"))
    }

    async fn insert_signing(&self) -> Res<String> {
        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let kid = cb_core::id("key_");
        let c = self.db.conn().await?;
        c.execute(
            "insert into auth.keys (kid, private_key, public_key, state, created) values ($1, $2, $3, 'signing', $4)",
            &[&kid, &self.sealer.seal(&key.to_bytes()), &B64.encode(key.verifying_key().to_bytes()), &now()],
        )
        .await?;
        Ok(kid)
    }

    /// A new signing key; the one before keeps verifying. Returns the new kid.
    pub async fn rotate(&self) -> Res<String> {
        let c = self.db.conn().await?;
        c.execute("update auth.keys set state = 'verifying' where state = 'signing'", &[]).await?;
        drop(c);
        let kid = self.insert_signing().await?;
        self.load().await?;
        Ok(kid)
    }

    /// Stops accepting what `kid` signed. The signing key can't be retired (rotate first).
    pub async fn retire(&self, kid: &str) -> Res<()> {
        let c = self.db.conn().await?;
        let n = c.execute("update auth.keys set state = 'retired' where kid = $1 and state = 'verifying'", &[&kid]).await?;
        if n == 0 {
            return Err(Fail::bad(format!("{kid} is not a verifying key: only a key rotated out can be retired")));
        }
        drop(c);
        self.load().await
    }

    /// Every key, as the admin sees them (no private halves).
    pub async fn list(&self) -> Res<Vec<Value>> {
        let c = self.db.conn().await?;
        let rows = c.query("select kid, state, created from auth.keys order by created desc, kid desc", &[]).await?;
        Ok(rows
            .iter()
            .map(|r| {
                let created: i64 = r.get(2);
                json!({"kid": r.get::<_, String>(0), "state": r.get::<_, String>(1), "created": crate::iso(created)})
            })
            .collect())
    }

    async fn signing(&self) -> Res<Signing> {
        // another instance may have rotated: sign with the key the database names, at most CACHE_LIFE late
        if let Err(e) = self.refresh_if_old(CACHE_LIFE).await {
            tracing::warn!("auth keys: reloading failed ({}); using the cached ones", e.message);
        }
        if let Some(s) = self.cache.read().await.signing.clone() {
            return Ok(s);
        }
        self.prepare().await
    }

    /// The JWKS: every key not retired.
    pub async fn jwks(&self) -> Res<Value> {
        self.refresh_if_old(Duration::from_secs(60)).await?;
        let keys: Vec<Value> = self
            .cache
            .read()
            .await
            .public
            .iter()
            .map(|(kid, vk, _)| {
                json!({"kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": kid,
                       "x": B64.encode(vk.to_bytes())})
            })
            .collect();
        Ok(json!({ "keys": keys }))
    }

    async fn refresh_if_old(&self, age: Duration) -> Res<()> {
        let stale = self.cache.read().await.loaded.is_none_or(|t| t.elapsed() > age);
        if stale { self.load().await } else { Ok(()) }
    }

    /// Signs `claims` (with `iss` set to this server) with the signing key.
    pub async fn sign(&self, mut claims: Value) -> Res<String> {
        let s = self.signing().await?;
        claims["iss"] = json!(self.issuer);
        Ok(sign_with(&s, &claims))
    }

    /// The API keys signed by the signing key. The same key always gives the same API keys (Ed25519 signatures
    /// are deterministic, and their times come from the key's own).
    pub async fn api_keys(&self) -> Res<ApiKeys> {
        let s = self.signing().await?;
        let key = |role: &str| {
            sign_with(
                &s,
                &json!({"iss": self.issuer, "role": role, "iat": s.created, "exp": s.created + API_KEY_LIFE_S}),
            )
        };
        Ok(ApiKeys { anon: key("anon"), service_role: key("service_role") })
    }

    /// The claims of a token this server signed, if its signature, issuer and expiry check out.
    pub async fn verify(&self, jwt: &str) -> Option<Value> {
        let mut parts = jwt.trim().split('.');
        let (Some(h), Some(b), Some(sig), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        let head: Value = B64.decode(h).ok().and_then(|x| serde_json::from_slice(&x).ok())?;
        if head["alg"] != "EdDSA" {
            return None;
        }
        let kid = head["kid"].as_str()?;
        // a key retired by another instance stops verifying here within CACHE_LIFE
        if self.refresh_if_old(CACHE_LIFE).await.is_err() {
            return None;
        }
        let mut vk = self.find(kid).await;
        if vk.is_none() {
            // a key made by another instance since this one loaded: look again, at most every few seconds
            let _ = self.refresh_if_old(Duration::from_secs(5)).await;
            vk = self.find(kid).await;
        }
        let vk = vk?;
        let sig: [u8; 64] = B64.decode(sig).ok().and_then(|x| x.try_into().ok())?;
        vk.verify(format!("{h}.{b}").as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig)).ok()?;
        let claims: Value = B64.decode(b).ok().and_then(|x| serde_json::from_slice(&x).ok())?;
        if claims["iss"] != self.issuer || claims["exp"].as_i64().is_none_or(|e| e <= now()) {
            return None;
        }
        Some(claims)
    }

    async fn find(&self, kid: &str) -> Option<VerifyingKey> {
        self.cache.read().await.public.iter().find(|(k, _, _)| k == kid).map(|(_, vk, _)| *vk)
    }
}

fn sign_with(s: &Signing, claims: &Value) -> String {
    let head = B64.encode(serde_json::to_vec(&json!({"alg": "EdDSA", "typ": "JWT", "kid": s.kid})).expect("json"));
    let body = B64.encode(serde_json::to_vec(claims).expect("json"));
    let input = format!("{head}.{body}");
    let sig = s.key.sign(input.as_bytes());
    format!("{input}.{}", B64.encode(sig.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_round_trips_and_detects_tampering() {
        let s = Sealer::from_secret("one");
        let sealed = s.seal(b"secret");
        assert_eq!(s.open(&sealed).as_deref(), Some(&b"secret"[..]));
        assert_ne!(s.seal(b"secret"), sealed, "a fresh nonce each time");
        assert_eq!(Sealer::from_secret("two").open(&sealed), None);
        let mut bad = sealed.into_bytes();
        let i = bad.len() - 1;
        bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
        assert_eq!(s.open(std::str::from_utf8(&bad).unwrap()), None);
    }

    #[test]
    fn pkce_s256_matches_rfc_7636() {
        assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn signatures_are_deterministic() {
        let s = Signing { kid: "k".into(), key: SigningKey::from_bytes(&[7; 32]), created: 1 };
        let c = json!({"role": "anon"});
        assert_eq!(sign_with(&s, &c), sign_with(&s, &c), "the API keys stay the same across restarts");
    }
}
