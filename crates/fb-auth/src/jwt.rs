//! Other parties' JWTs: OpenID Connect ID tokens checked against the issuer's published keys (JWKS: RS256, RS384,
//! RS512, PS256, PS384, PS512, ES256, ES384), and the ES256 client secret Apple asks for, made from a `.p8` key.
//!
//! Discovery documents and key sets are cached for ten minutes per URL; a token signed with a key not in the cached
//! set fetches the set once more (the issuer rotated).

use crate::error::{Fail, Res};
use crate::keys::now;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64U;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CACHE_LIFE: Duration = Duration::from_secs(600);
/// Clocks may differ by this much, in seconds.
pub const SKEW_S: i64 = 120;

static CACHE: Mutex<Option<HashMap<String, (Instant, Value)>>> = Mutex::new(None);

/// A JSON document at `url` (an issuer's discovery document or key set), from the cache when fresh.
pub async fn fetch(http: &reqwest::Client, url: &str, fresh: bool) -> Res<Value> {
    if !fresh {
        let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, v)) = c.as_ref().and_then(|m| m.get(url))
            && at.elapsed() < CACHE_LIFE
        {
            return Ok(v.clone());
        }
    }
    let bad = |why: &str| Fail::upstream(format!("couldn't read {url} ({why})"));
    let res = http.get(url).header("accept", "application/json").send().await.map_err(|_| bad("no answer"))?;
    if !res.status().is_success() {
        return Err(bad(&format!("it answered {}", res.status().as_u16())));
    }
    let bytes = res.bytes().await.map_err(|_| bad("the answer broke off"))?;
    if bytes.len() > 1 << 20 {
        return Err(bad("too large"));
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad("not JSON"))?;
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let m = c.get_or_insert_with(HashMap::new);
    if m.len() > 500 {
        m.clear();
    }
    m.insert(url.to_string(), (Instant::now(), v.clone()));
    Ok(v)
}

/// An issuer's OpenID configuration (`<issuer>/.well-known/openid-configuration`), checked to be that issuer's.
pub async fn discover(http: &reqwest::Client, issuer: &str) -> Res<Value> {
    let issuer = issuer.trim_end_matches('/');
    let d = fetch(http, &format!("{issuer}/.well-known/openid-configuration"), false).await?;
    let said = d["issuer"].as_str().unwrap_or("").trim_end_matches('/');
    if said != issuer {
        return Err(Fail::upstream(format!("{issuer}'s OpenID configuration names another issuer ({said})")));
    }
    for k in ["authorization_endpoint", "token_endpoint", "jwks_uri"] {
        if !d[k].as_str().is_some_and(|u| u.starts_with("https://") || u.starts_with("http://")) {
            return Err(Fail::upstream(format!("{issuer}'s OpenID configuration has no {k}")));
        }
    }
    Ok(d)
}

fn part(s: &str) -> Result<Value, String> {
    let b = B64U.decode(s.trim_end_matches('=')).map_err(|_| "the token is not base64url")?;
    serde_json::from_slice(&b).map_err(|_| "the token is not JSON".to_string())
}

fn b64u(v: &Value) -> Option<Vec<u8>> {
    B64U.decode(v.as_str()?.trim_end_matches('=')).ok()
}

/// Whether `sig` over `msg` checks out with the JWK `k` for `alg`.
fn check(alg: &str, k: &Value, msg: &[u8], sig: &[u8]) -> bool {
    use ring::signature as s;
    match (alg, k["kty"].as_str()) {
        ("RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512", Some("RSA")) => {
            let (Some(n), Some(e)) = (b64u(&k["n"]), b64u(&k["e"])) else { return false };
            let p: &s::RsaParameters = match alg {
                "RS256" => &s::RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &s::RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &s::RSA_PKCS1_2048_8192_SHA512,
                "PS256" => &s::RSA_PSS_2048_8192_SHA256,
                "PS384" => &s::RSA_PSS_2048_8192_SHA384,
                _ => &s::RSA_PSS_2048_8192_SHA512,
            };
            s::RsaPublicKeyComponents { n: &n, e: &e }.verify(p, msg, sig).is_ok()
        }
        ("ES256" | "ES384", Some("EC")) => {
            let (Some(x), Some(y)) = (b64u(&k["x"]), b64u(&k["y"])) else { return false };
            let (want, a): (usize, &'static s::EcdsaVerificationAlgorithm) = match (alg, k["crv"].as_str()) {
                ("ES256", Some("P-256")) => (32, &s::ECDSA_P256_SHA256_FIXED),
                ("ES384", Some("P-384")) => (48, &s::ECDSA_P384_SHA384_FIXED),
                _ => return false,
            };
            if x.len() != want || y.len() != want {
                return false;
            }
            let mut point = vec![4u8];
            point.extend(x);
            point.extend(y);
            s::UnparsedPublicKey::new(a, point).verify(msg, sig).is_ok()
        }
        _ => false,
    }
}

/// The claims of `token` if one of the keys in `jwks` signed it (`none` and shared-secret algorithms are refused).
pub fn verify_with(jwks: &Value, token: &str) -> Result<Value, String> {
    let mut parts = token.trim().split('.');
    let (Some(h), Some(c), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("the ID token is not a JWT".into());
    };
    let head = part(h)?;
    let alg = head["alg"].as_str().unwrap_or("");
    if !matches!(alg, "RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" | "ES256" | "ES384") {
        return Err(format!("the ID token's algorithm {alg:?} is not accepted"));
    }
    let sig = B64U.decode(s.trim_end_matches('=')).map_err(|_| "the token's signature is not base64url")?;
    let msg = format!("{h}.{c}");
    let kid = head["kid"].as_str();
    let keys = jwks["keys"].as_array().ok_or("the key set has no keys")?;
    let ok = keys
        .iter()
        .filter(|k| kid.is_none() || k["kid"].as_str() == kid)
        .filter(|k| k["use"].as_str().is_none_or(|u| u == "sig"))
        .any(|k| check(alg, k, msg.as_bytes(), &sig));
    if !ok {
        return Err("the ID token's signature doesn't check out with the issuer's keys".into());
    }
    part(c)
}

/// Checks `token` against the key set at `jwks_url` (fetched again once when its key isn't in the cached set).
pub async fn verify(http: &reqwest::Client, jwks_url: &str, token: &str) -> Res<Value> {
    let set = fetch(http, jwks_url, false).await?;
    match verify_with(&set, token) {
        Ok(c) => Ok(c),
        Err(_) => {
            let set = fetch(http, jwks_url, true).await?;
            verify_with(&set, token).map_err(Fail::unauthorized)
        }
    }
}

/// Checks an ID token's claims: issued by `iss` (when given), for `aud`, not expired, with `nonce` (when given).
pub fn check_claims(c: &Value, iss: Option<&str>, aud: &str, nonce: Option<&str>) -> Result<(), String> {
    let t = now();
    if let Some(iss) = iss
        && c["iss"].as_str().map(|s| s.trim_end_matches('/')) != Some(iss.trim_end_matches('/'))
    {
        return Err("the ID token comes from another issuer".into());
    }
    let for_us = match &c["aud"] {
        Value::String(a) => a == aud,
        Value::Array(a) => a.iter().any(|x| x.as_str() == Some(aud)),
        _ => false,
    };
    if !for_us {
        return Err("the ID token is for another app (aud)".into());
    }
    if let Value::Array(a) = &c["aud"]
        && a.len() > 1
        && c["azp"].as_str().is_some_and(|z| z != aud)
    {
        return Err("the ID token is for another app (azp)".into());
    }
    match c["exp"].as_i64() {
        Some(e) if e + SKEW_S > t => {}
        _ => return Err("the ID token has expired".into()),
    }
    if c["iat"].as_i64().is_some_and(|i| i - SKEW_S > t) {
        return Err("the ID token was issued in the future (check the clocks)".into());
    }
    if let Some(n) = nonce
        && c["nonce"].as_str() != Some(n)
    {
        return Err("the ID token's nonce doesn't match this sign-in".into());
    }
    Ok(())
}

/// The DER inside a PEM text (`-----BEGIN ...-----`), or the text itself read as base64.
pub fn pem_der(text: &str) -> Option<Vec<u8>> {
    let body: String = text.lines().filter(|l| !l.trim_start().starts_with("-----")).collect::<Vec<_>>().join("");
    let clean: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(clean).ok().filter(|b| !b.is_empty())
}

/// Whether `pem` is a P-256 private key in PKCS#8 (an Apple `.p8`).
pub fn p8_ok(pem: &str) -> bool {
    let rng = ring::rand::SystemRandom::new();
    pem_der(pem).is_some_and(|d| ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &d, &rng).is_ok())
}

/// A JWT signed ES256 with the PKCS#8 P-256 key in `pem`.
pub fn es256(pem: &str, kid: &str, claims: &Value) -> Result<String, String> {
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
    let der = pem_der(pem).ok_or("the private key is not PEM")?;
    let rng = ring::rand::SystemRandom::new();
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
        .map_err(|_| "the private key is not a P-256 key in PKCS#8 (a .p8 file)")?;
    let head = B64U.encode(json!({"alg": "ES256", "kid": kid, "typ": "JWT"}).to_string());
    let body = B64U.encode(claims.to_string());
    let msg = format!("{head}.{body}");
    let sig = key.sign(&rng, msg.as_bytes()).map_err(|_| "signing failed")?;
    Ok(format!("{msg}.{}", B64U.encode(sig.as_ref())))
}

/// Apple's client secret: a JWT from the team (`iss`) for the app (`sub`), signed with the `.p8` key, valid for a day.
pub fn apple_secret(team_id: &str, key_id: &str, client_id: &str, pem: &str) -> Result<String, String> {
    let t = now();
    es256(pem, key_id, &json!({"iss": team_id, "iat": t, "exp": t + 86_400, "aud": "https://appleid.apple.com", "sub": client_id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A P-256 key made here, as a `.p8` file holds it, and its public half as a JWK.
    fn key() -> (String, Value) {
        use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(doc.as_ref())
        );
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, doc.as_ref(), &rng).unwrap();
        let p = kp.public_key().as_ref();
        let jwk = json!({"kty": "EC", "crv": "P-256", "kid": "k1", "x": B64U.encode(&p[1..33]), "y": B64U.encode(&p[33..65])});
        (pem, jwk)
    }

    #[test]
    fn apple_client_secret_checks_out() {
        let (pem, jwk) = key();
        assert!(p8_ok(&pem));
        assert!(!p8_ok("-----BEGIN PRIVATE KEY-----\nbm9wZQ==\n-----END PRIVATE KEY-----"));
        let s = apple_secret("TEAM123", "k1", "com.example.app", &pem).unwrap();
        let head = part(s.split('.').next().unwrap()).unwrap();
        assert_eq!((head["alg"].as_str(), head["kid"].as_str()), (Some("ES256"), Some("k1")));
        let c = verify_with(&json!({"keys": [jwk]}), &s).unwrap();
        assert_eq!(c["iss"], "TEAM123");
        assert_eq!(c["sub"], "com.example.app");
        assert_eq!(c["aud"], "https://appleid.apple.com");
        check_claims(&c, None, "https://appleid.apple.com", None).unwrap();
    }

    #[test]
    fn id_tokens() {
        let (pem, jwk) = key();
        let set = json!({"keys": [jwk]});
        let t = now();
        let tok = es256(&pem, "k1", &json!({"iss": "https://idp.test", "aud": "app", "exp": t + 60, "nonce": "n1", "sub": "u1"})).unwrap();
        let c = verify_with(&set, &tok).unwrap();
        assert!(check_claims(&c, Some("https://idp.test/"), "app", Some("n1")).is_ok());
        assert!(check_claims(&c, Some("https://other.test"), "app", Some("n1")).is_err());
        assert!(check_claims(&c, Some("https://idp.test"), "other", Some("n1")).is_err());
        assert!(check_claims(&c, Some("https://idp.test"), "app", Some("n2")).is_err());
        let old = es256(&pem, "k1", &json!({"iss": "https://idp.test", "aud": "app", "exp": t - 600})).unwrap();
        assert!(check_claims(&verify_with(&set, &old).unwrap(), None, "app", None).is_err());
        // another key, a changed body, an unsigned token
        let (pem2, _) = key();
        let theirs = es256(&pem2, "k1", &json!({"aud": "app"})).unwrap();
        assert!(verify_with(&set, &theirs).is_err());
        let mut p: Vec<&str> = tok.split('.').collect();
        let forged = B64U.encode(json!({"iss": "https://idp.test", "aud": "app", "exp": t + 60, "sub": "admin"}).to_string());
        p[1] = &forged;
        assert!(verify_with(&set, &p.join(".")).is_err());
        let none = format!("{}.{}.", B64U.encode(r#"{"alg":"none"}"#), B64U.encode(r#"{"aud":"app"}"#));
        assert!(verify_with(&set, &none).is_err());
    }
}
