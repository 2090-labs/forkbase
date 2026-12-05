//! Multi-factor sign-in with an authenticator app (TOTP, RFC 6238: HMAC-SHA1, 30-second steps, six digits), at the
//! paths GoTrue serves, so supabase-js `auth.mfa.*` works:
//!
//! - `POST /factors {factor_type: "totp", friendly_name?, issuer?}`: enrolls a factor; answers its secret, its
//!   `otpauth://` URI and a QR code of it (SVG, which supabase-js turns into a data URI) for the app to show once.
//! - `POST /factors/{id}/challenge`: a challenge to answer within 5 minutes.
//! - `POST /factors/{id}/verify {challenge_id, code}`: checks a code; the session goes to `aal2` and new tokens come
//!   back. The first code verified makes the factor `verified` and signs out the person's other `aal1` sessions.
//! - `DELETE /factors/{id}`: removes a factor (a verified one only from an `aal2` session).
//!
//! The person's factors are on their user (`factors`); `aal` and `amr` are in their access tokens. Secrets are
//! sealed with the instance's key. A code works once (the step it was for is kept), within one step either way of
//! now; wrong codes are limited per factor. Admins list and remove factors at `/admin/users/{id}/factors`.

use crate::error::{Body, Fail, Res};
use crate::keys::{now, same};
use crate::routes::{event, issue, service, signed_in};
use crate::store::{self, User};
use crate::{Auth, PREFIX};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use fb_db::tokio_postgres::Row;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;

pub const STEP_S: i64 = 30;
pub const DIGITS: u32 = 6;
/// How long a challenge may be answered.
pub const CHALLENGE_TTL_S: i64 = 300;
/// Wrong codes allowed per factor in `store::FAILURE_WINDOW_S`.
pub const MAX_WRONG: i64 = 5;
const SECRET_BYTES: usize = 20;
const MAX_FRIENDLY_NAME: usize = 120;

pub fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/factors"), post(enroll))
        .route(&format!("{PREFIX}/factors/{{id}}"), delete(unenroll))
        .route(&format!("{PREFIX}/factors/{{id}}/challenge"), post(challenge))
        .route(&format!("{PREFIX}/factors/{{id}}/verify"), post(verify))
        .route(&format!("{PREFIX}/admin/users/{{id}}/factors"), get(admin_list))
        .route(&format!("{PREFIX}/admin/users/{{id}}/factors/{{factor}}"), delete(admin_remove))
        .with_state(auth)
}

// ---- TOTP ----

/// RFC 4648 base32, no padding: how authenticator apps take a secret.
pub fn base32(bytes: &[u8]) -> String {
    const A: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in bytes {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(A[((buf >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(A[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// HOTP (RFC 4226) of `counter`, `digits` long.
pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> u32 {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("HMAC takes any key length");
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let bin = (u32::from(h[off]) & 0x7f) << 24 | u32::from(h[off + 1]) << 16 | u32::from(h[off + 2]) << 8 | u32::from(h[off + 3]);
    bin % 10u32.pow(digits)
}

/// The step a six-digit `code` is right for, at `t` give or take one step, and after `after` (a code works once).
pub fn check_code(secret: &[u8], code: &str, t: i64, after: Option<i64>) -> Option<i64> {
    let code = code.trim();
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let now_step = t.div_euclid(STEP_S);
    let mut found = None;
    // every window step is computed, found or not: the time taken doesn't say which matched
    for step in [now_step - 1, now_step, now_step + 1] {
        let want = format!("{:0width$}", hotp(secret, step as u64, DIGITS), width = DIGITS as usize);
        if same(want.as_bytes(), code.as_bytes()) && after.is_none_or(|a| step > a) && found.is_none() {
            found = Some(step);
        }
    }
    found
}

/// The `otpauth://` URI an authenticator app reads.
pub fn otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20");
    format!(
        "otpauth://totp/{}:{}?secret={secret_b32}&issuer={}&algorithm=SHA1&digits={DIGITS}&period={STEP_S}",
        enc(issuer),
        enc(account),
        enc(issuer)
    )
}

/// The URI as a QR code: the SVG itself, as GoTrue answers it. supabase-js makes it a data URI
/// (`data:image/svg+xml;utf-8,<svg...>`); it has no `#` or `%`, so that URI works as it is in `<img src>`.
pub fn qr_svg(uri: &str) -> Res<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::M).map_err(Fail::internal)?;
    let svg = code.render::<svg::Color>().min_dimensions(200, 200).dark_color(svg::Color("black")).light_color(svg::Color("white")).build();
    Ok(svg.split_once("?>").map_or(svg.as_str(), |(_, rest)| rest).to_string())
}

// ---- rows ----

const FACTOR_COLS: &str = "id, friendly_name, factor_type, status, secret, last_step, created, updated";

struct Factor {
    id: String,
    friendly_name: Option<String>,
    factor_type: String,
    status: String,
    secret: String,
    last_step: Option<i64>,
    created: i64,
    updated: i64,
}

impl Factor {
    fn of(r: &Row) -> Factor {
        Factor {
            id: r.get(0),
            friendly_name: r.get(1),
            factor_type: r.get(2),
            status: r.get(3),
            secret: r.get(4),
            last_step: r.get(5),
            created: r.get(6),
            updated: r.get(7),
        }
    }

    fn verified(&self) -> bool {
        self.status == "verified"
    }

    /// As GoTrue shows a factor.
    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "friendly_name": self.friendly_name,
            "factor_type": self.factor_type,
            "status": self.status,
            "created_at": crate::iso(self.created),
            "updated_at": crate::iso(self.updated),
        })
    }
}

async fn factors_of(auth: &Auth, user_id: &str) -> Res<Vec<Factor>> {
    let c = auth.db().conn().await?;
    let rows = c
        .query(&format!("select {FACTOR_COLS} from auth.mfa_factors where user_id = $1 order by created, id"), &[&user_id])
        .await?;
    Ok(rows.iter().map(Factor::of).collect())
}

/// Puts the user's factors on it (`factors` in its JSON).
pub async fn load_factors(auth: &Auth, user: &mut User) -> Res<()> {
    user.factors = Some(factors_of(auth, &user.id).await?.iter().map(Factor::json).collect());
    Ok(())
}

/// The caller's own factor `id`.
async fn own_factor(auth: &Auth, user_id: &str, id: &str) -> Res<Factor> {
    let c = auth.db().conn().await?;
    let r = c
        .query_opt(&format!("select {FACTOR_COLS} from auth.mfa_factors where id = $1 and user_id = $2"), &[&id, &user_id])
        .await?;
    r.as_ref().map(Factor::of).ok_or_else(|| Fail::new(StatusCode::NOT_FOUND, "mfa_factor_not_found", "no such factor"))
}

/// Removes a factor and its challenges; the sessions it raised go back to aal1.
async fn remove_factor(auth: &Auth, f: &Factor) -> Res<()> {
    let mut c = auth.db().conn().await?;
    let tx = c.transaction().await?;
    tx.execute("delete from auth.mfa_challenges where factor_id = $1", &[&f.id]).await?;
    tx.execute("delete from auth.mfa_factors where id = $1", &[&f.id]).await?;
    tx.execute("update auth.sessions set aal = 'aal1', factor_id = null where factor_id = $1", &[&f.id]).await?;
    tx.commit().await?;
    Ok(())
}

fn not_enabled() -> Fail {
    Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "mfa_totp_enroll_not_enabled", "authenticator-app factors are off on this server (auth.mfa.totp)")
}

fn insufficient_aal(what: &str) -> Fail {
    Fail::new(StatusCode::FORBIDDEN, "insufficient_aal", format!("AAL2 required to {what}: verify a code of a factor you have first"))
}

// ---- the endpoints ----

#[derive(Deserialize)]
struct Enroll {
    factor_type: Option<String>,
    friendly_name: Option<String>,
    issuer: Option<String>,
}

/// `POST /factors`.
async fn enroll(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<Enroll>) -> Res<Json<Value>> {
    let (user, caller) = signed_in(&auth, &h).await?;
    let cfg = auth.cfg();
    match b.factor_type.as_deref().unwrap_or("totp") {
        "totp" => {}
        "phone" | "webauthn" => {
            return Err(Fail::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "mfa_factor_type_not_supported",
                "this server enrolls totp factors (authenticator apps) only",
            ));
        }
        _ => return Err(Fail::bad("factor_type is totp")),
    }
    if !cfg.mfa.totp {
        return Err(not_enabled());
    }
    if user.is_anonymous {
        return Err(Fail::forbidden("add an email address to this account before adding a factor"));
    }
    let friendly = b.friendly_name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    if friendly.as_ref().is_some_and(|n| n.chars().count() > MAX_FRIENDLY_NAME) {
        return Err(Fail::bad(format!("friendly_name has at most {MAX_FRIENDLY_NAME} characters")));
    }
    let have = factors_of(&auth, &user.id).await?;
    if have.iter().any(Factor::verified) && caller.claims["aal"] != "aal2" {
        return Err(insufficient_aal("enroll a new factor"));
    }
    if friendly.is_some() && have.iter().any(|f| f.friendly_name == friendly) {
        return Err(Fail::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "mfa_factor_name_conflict",
            "a factor with this friendly name already exists",
        ));
    }
    if have.len() as u64 >= cfg.mfa.max_factors {
        return Err(Fail::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "too_many_enrolled_mfa_factors",
            format!("at most {} factors: remove one first", cfg.mfa.max_factors),
        ));
    }
    let issuer = b
        .issuer
        .as_deref()
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .map(|i| i.chars().take(100).collect::<String>())
        .or_else(|| cfg.site_url.as_deref().and_then(|u| url::Url::parse(u).ok()).and_then(|u| u.host_str().map(String::from)))
        .unwrap_or_else(|| "Forkbase".to_string());
    let raw: [u8; SECRET_BYTES] = rand::random();
    let secret = base32(&raw);
    let account = if user.email.is_empty() { user.id.clone() } else { user.email.clone() };
    let uri = otpauth_uri(&issuer, &account, &secret);
    let qr = qr_svg(&uri)?;
    let id = fb_core::id("fct_");
    let t = now();
    let c = auth.db().conn().await?;
    c.execute(
        "insert into auth.mfa_factors (id, user_id, friendly_name, factor_type, status, secret, last_step, created, updated) \
         values ($1, $2, $3, 'totp', 'unverified', $4, null, $5, $5)",
        &[&id, &user.id, &friendly, &auth.sealer().seal(&raw), &t],
    )
    .await?;
    drop(c);
    event(&auth, "mfa_enrolled", Some(&user.id), Some(&user.email), Some(&h), json!({"factor": id})).await;
    Ok(Json(json!({
        "id": id,
        "type": "totp",
        "friendly_name": friendly,
        "totp": {"qr_code": qr, "secret": secret, "uri": uri},
    })))
}

/// `POST /factors/{id}/challenge`.
async fn challenge(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    let (user, _) = signed_in(&auth, &h).await?;
    if !auth.cfg().mfa.totp {
        return Err(not_enabled());
    }
    let f = own_factor(&auth, &user.id, &id).await?;
    let cid = fb_core::id("chl_");
    let t = now();
    let ip = crate::routes::ip(&h);
    let c = auth.db().conn().await?;
    c.execute(
        "insert into auth.mfa_challenges (id, factor_id, ip, created, expires, verified) values ($1, $2, $3, $4, $5, null)",
        &[&cid, &f.id, &ip, &t, &(t + CHALLENGE_TTL_S)],
    )
    .await?;
    Ok(Json(json!({"id": cid, "type": f.factor_type, "expires_at": t + CHALLENGE_TTL_S})))
}

#[derive(Deserialize)]
struct Verify {
    challenge_id: String,
    code: String,
}

/// `POST /factors/{id}/verify`.
async fn verify(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>, Body(b): Body<Verify>) -> Res<Json<Value>> {
    let (user, caller) = signed_in(&auth, &h).await?;
    if !auth.cfg().mfa.totp {
        return Err(not_enabled());
    }
    let sid = caller.claims["session_id"].as_str().map(String::from).ok_or_else(|| Fail::unauthorized("sign in first"))?;
    let f = own_factor(&auth, &user.id, &id).await?;
    let key = [format!("mfa:{}", f.id)];
    if store::failures(auth.db(), &key).await? >= MAX_WRONG {
        event(&auth, "mfa_locked", Some(&user.id), Some(&user.email), Some(&h), json!({"factor": f.id})).await;
        return Err(Fail::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_attempts",
            "too many wrong codes for this factor: wait 15 minutes and try again",
        ));
    }
    let t = now();
    let c = auth.db().conn().await?;
    let ch = c
        .query_opt("select expires, verified from auth.mfa_challenges where id = $1 and factor_id = $2", &[&b.challenge_id, &f.id])
        .await?;
    let Some(ch) = ch else {
        return Err(Fail::new(StatusCode::NOT_FOUND, "mfa_factor_not_found", "no such challenge for this factor"));
    };
    let (expires, used): (i64, Option<i64>) = (ch.get(0), ch.get(1));
    if used.is_some() || expires <= t {
        return Err(Fail::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "mfa_challenge_expired",
            "this challenge has expired or was answered: ask for a new one",
        ));
    }
    let raw = auth.sealer().open(&f.secret).ok_or_else(|| Fail::internal(format!("MFA factor {} does not open: was secrets.json replaced?", f.id)))?;
    let Some(step) = check_code(&raw, &b.code, t, f.last_step) else {
        drop(c);
        store::failed(auth.db(), &key).await?;
        event(&auth, "mfa_failed", Some(&user.id), Some(&user.email), Some(&h), json!({"factor": f.id})).await;
        return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "mfa_verification_failed", "Invalid TOTP code entered"));
    };
    // the challenge, then the step: each once, even with two requests at once
    let won = c.execute("update auth.mfa_challenges set verified = $2 where id = $1 and verified is null", &[&b.challenge_id, &t]).await?;
    let fresh = c
        .execute(
            "update auth.mfa_factors set last_step = $2, status = 'verified', updated = $3 \
             where id = $1 and (last_step is null or last_step < $2)",
            &[&f.id, &step, &t],
        )
        .await?;
    if won == 0 || fresh == 0 {
        return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "mfa_verification_failed", "that code was used already: wait for the next one"));
    }
    // this session is now aal2, with the factor first in its amr
    let (_, mut amr) = store::session_auth(auth.db(), &sid).await?;
    amr.retain(|m| m["method"] != "totp");
    amr.insert(0, json!({"method": "totp", "timestamp": t}));
    c.execute(
        "update auth.sessions set aal = 'aal2', amr = $2, factor_id = $3 where id = $1 and ended is null",
        &[&sid, &Value::Array(amr).to_string(), &f.id],
    )
    .await?;
    if !f.verified() {
        // a newly verified factor: sessions that never proved it end (GoTrue's rule)
        c.execute(
            "update auth.sessions set ended = $3 where user_id = $1 and id <> $2 and ended is null \
             and (aal is null or aal <> 'aal2')",
            &[&user.id, &sid, &t],
        )
        .await?;
    }
    drop(c);
    event(&auth, "mfa_verified", Some(&user.id), Some(&user.email), Some(&h), json!({"factor": f.id})).await;
    let ends = match store::session_created(auth.db(), &sid).await? {
        Some(created) => store::Lifetimes::of(&auth.cfg()).ends(created),
        None => return Err(Fail::unauthorized("this session has ended: sign in again")),
    };
    Ok(Json(issue(&auth, &user, &sid, ends, "totp").await?))
}

/// `DELETE /factors/{id}`.
async fn unenroll(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    let (user, caller) = signed_in(&auth, &h).await?;
    let f = own_factor(&auth, &user.id, &id).await?;
    if f.verified() && caller.claims["aal"] != "aal2" {
        return Err(insufficient_aal("remove a verified factor"));
    }
    remove_factor(&auth, &f).await?;
    event(&auth, "mfa_unenrolled", Some(&user.id), Some(&user.email), Some(&h), json!({"factor": f.id})).await;
    Ok(Json(json!({"id": f.id})))
}

/// `GET /admin/users/{id}/factors`: the user's factors (an array, as GoTrue answers).
async fn admin_list(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    store::user_by_id(auth.db(), &id).await?.ok_or_else(|| Fail::not_found("no such user"))?;
    Ok(Json(Value::Array(factors_of(&auth, &id).await?.iter().map(Factor::json).collect())))
}

/// `DELETE /admin/users/{id}/factors/{factor}`: removes it; the sessions it raised go back to aal1.
async fn admin_remove(State(auth): State<Auth>, h: HeaderMap, Path((id, factor)): Path<(String, String)>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let user = store::user_by_id(auth.db(), &id).await?.ok_or_else(|| Fail::not_found("no such user"))?;
    let f = own_factor(&auth, &id, &factor).await?;
    remove_factor(&auth, &f).await?;
    event(&auth, "admin_mfa_removed", Some(&id), Some(&user.email), Some(&h), json!({"factor": f.id})).await;
    Ok(Json(f.json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_matches_rfc_4648() {
        for (plain, b32) in [("", ""), ("f", "MY"), ("fo", "MZXQ"), ("foo", "MZXW6"), ("foob", "MZXW6YQ"), ("fooba", "MZXW6YTB"), ("foobar", "MZXW6YTBOI")] {
            assert_eq!(base32(plain.as_bytes()), b32);
        }
        assert_eq!(base32(&[0u8; 20]).len(), 32, "a 20-byte secret is 32 characters");
    }

    #[test]
    fn totp_matches_rfc_6238() {
        // RFC 6238 appendix B, SHA1, eight digits
        let k = b"12345678901234567890";
        for (t, code) in [(59u64, 94_287_082u32), (1_111_111_109, 7_081_804), (1_111_111_111, 14_050_471), (1_234_567_890, 89_005_924), (2_000_000_000, 69_279_037)] {
            assert_eq!(hotp(k, t / 30, 8), code, "T = {t}");
        }
        assert_eq!(hotp(k, 59 / 30, 6), 287_082);
    }

    #[test]
    fn codes_work_within_a_step_and_once() {
        let k = b"12345678901234567890";
        let t = 1_111_111_109;
        let code = format!("{:06}", hotp(k, (t / 30) as u64, 6));
        let step = check_code(k, &code, t, None).unwrap();
        assert_eq!(step, t / 30);
        assert_eq!(check_code(k, &code, t + 30, None), Some(step), "one step late");
        assert_eq!(check_code(k, &code, t - 30, None), Some(step), "one step early");
        assert_eq!(check_code(k, &code, t + 90, None), None, "too late");
        assert_eq!(check_code(k, &code, t, Some(step)), None, "used");
        assert_eq!(check_code(k, "12345", t, None), None);
        assert_eq!(check_code(k, "abcdef", t, None), None);
    }

    #[test]
    fn uri_and_qr() {
        let u = otpauth_uri("My App", "ann@example.com", "JBSWY3DPEHPK3PXP");
        assert_eq!(
            u,
            "otpauth://totp/My%20App:ann%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=My%20App&algorithm=SHA1&digits=6&period=30"
        );
        let qr = qr_svg(&u).unwrap();
        assert!(qr.starts_with("<svg") && qr.ends_with("</svg>"), "{}", &qr[..60]);
        assert!(!qr.contains('#') && !qr.contains('%'), "nothing that breaks the data URI supabase-js makes of it");
    }
}
