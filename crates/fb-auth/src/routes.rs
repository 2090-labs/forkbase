//! The public endpoints under `/auth/v1`, and what they share: checking addresses and passwords, hashing, sessions,
//! where people may be sent back to, the emailed links.

use crate::captcha::{self, Meta};
use crate::error::{Body, Fail, Res};
use crate::keys::{now, s256, same};
use crate::mail::Kind;
use crate::store::{self, Event, NewOnce, NewUser, Refresh, User};
use crate::{Auth, Caller, PREFIX, Role};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

pub const MIN_PASSWORD: usize = 8;
pub const MAX_PASSWORD: usize = 256;
pub const MAX_NAME: usize = 120;
pub const VERIFY_TTL_S: i64 = 24 * 3600;
pub const RESET_TTL_S: i64 = 3600;
pub const INVITE_TTL_S: i64 = 7 * 86_400;
pub const MAGIC_TTL_S: i64 = 15 * 60;
pub const CODE_TTL_S: i64 = 5 * 60;

pub fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/settings"), get(settings))
        .route(&format!("{PREFIX}/signup"), post(signup))
        .route(&format!("{PREFIX}/token"), post(token))
        .route(&format!("{PREFIX}/logout"), post(logout))
        .route(&format!("{PREFIX}/user"), get(user).put(update_user))
        .route(&format!("{PREFIX}/recover"), post(recover))
        .route(&format!("{PREFIX}/reset"), post(reset))
        .route(&format!("{PREFIX}/resend"), post(resend))
        .route(&format!("{PREFIX}/otp"), post(otp))
        .route(&format!("{PREFIX}/verify"), get(verify_page).post(verify_post))
        .route(&format!("{PREFIX}/.well-known/jwks.json"), get(jwks))
        .with_state(auth)
}

// ---- checks ----

pub fn email(e: &str) -> Res<String> {
    let e = e.trim().to_ascii_lowercase();
    let ok = e.len() <= 254
        && e.split_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.'))
        && !e.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok { Ok(e) } else { Err(Fail::bad("that is not an email address")) }
}

pub fn password(p: &str) -> Res<()> {
    let n = p.chars().count();
    if n < MIN_PASSWORD {
        return Err(Fail::bad(format!("the password needs at least {MIN_PASSWORD} characters")));
    }
    if n > MAX_PASSWORD {
        return Err(Fail::bad(format!("the password can have at most {MAX_PASSWORD} characters")));
    }
    Ok(())
}

pub fn name(n: Option<&str>) -> Res<Option<String>> {
    match n.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if n.chars().count() > MAX_NAME => Err(Fail::bad(format!("a name has at most {MAX_NAME} characters"))),
        n => Ok(n.map(String::from)),
    }
}

pub fn metadata(v: Option<Value>) -> Res<Value> {
    match v {
        None | Some(Value::Null) => Ok(json!({})),
        Some(v @ Value::Object(_)) if v.to_string().len() <= 16_384 => Ok(v),
        Some(Value::Object(_)) => Err(Fail::bad("metadata can be at most 16 KB")),
        Some(_) => Err(Fail::bad("metadata is a JSON object")),
    }
}

/// Argon2id with the crate's defaults (19 MiB, 2 passes), off the async threads.
pub async fn hash_password(p: String) -> Res<String> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).map_err(|e| e.to_string())?;
        Argon2::default().hash_password(p.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
    })
    .await
    .map_err(Fail::internal)?
    .map_err(Fail::internal)
}

pub async fn check_password(p: String, hash: String) -> Res<bool> {
    tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash).is_ok_and(|h| Argon2::default().verify_password(p.as_bytes(), &h).is_ok())
    })
    .await
    .map_err(Fail::internal)
}

/// Checked against when an address has no password, so a wrong address takes as long as a wrong password.
static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
pub async fn dummy_hash() -> Res<String> {
    if let Some(h) = DUMMY.get() {
        return Ok(h.clone());
    }
    let h = hash_password("not a password anyone has".into()).await?;
    Ok(DUMMY.get_or_init(|| h).clone())
}

// ---- who is calling ----

pub fn ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(300).collect::<String>())
        .filter(|v| !v.is_empty())
}

/// Records an event for this request.
pub async fn event(auth: &Auth, kind: &str, user: Option<&str>, email: Option<&str>, h: Option<&HeaderMap>, detail: Value) {
    let ip = h.and_then(ip);
    let ua = h.and_then(user_agent);
    store::event(
        auth.db(),
        Event { kind, user_id: user, email, ip: ip.as_deref(), user_agent: ua.as_deref(), detail },
    )
    .await;
}

/// Any API key (anon or service), or the caller's own token: every public endpoint wants one.
async fn key(auth: &Auth, h: &HeaderMap) -> Res<Caller> {
    auth.caller(h).await
}

/// Refuses when the email or the address has failed too often lately.
pub(crate) async fn throttle(auth: &Auth, keys: &[String], e: &str, h: &HeaderMap) -> Res<()> {
    if store::failures(auth.db(), keys).await? >= store::MAX_FAILURES {
        event(auth, "locked", None, Some(e), Some(h), json!({})).await;
        return Err(Fail::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_attempts",
            "too many failed sign-ins: wait 15 minutes and try again",
        ));
    }
    Ok(())
}

/// By address, and by the caller's IP when a proxy says it (without one, every caller would share one key and
/// ten failures anywhere would lock everyone out).
pub(crate) fn throttle_keys(e: &str, h: &HeaderMap) -> Vec<String> {
    let mut keys = vec![format!("email:{e}")];
    if let Some(ip) = ip(h) {
        keys.push(format!("ip:{ip}"));
    }
    keys
}

// ---- sessions ----

/// A new session for `user`, begun with `method`: an access token and the first refresh token.
pub async fn open_session(auth: &Auth, user: &User, method: &str, h: &HeaderMap) -> Res<Value> {
    let (ip, ua) = (ip(h), user_agent(h));
    let sid = store::open_session(auth.db(), &user.id, method, ip.as_deref(), ua.as_deref()).await?;
    let email = (!user.email.is_empty()).then_some(user.email.as_str());
    event(auth, "signin", Some(&user.id), email, Some(h), json!({"method": method})).await;
    let ends = store::Lifetimes::of(&auth.cfg()).ends(now());
    issue(auth, user, &sid, ends, store::amr_method(method)).await
}

/// An access token and a fresh refresh token for session `sid` (Supabase's shape), signed in by `method` (what the
/// custom access token hook is told: `password`, `token_refresh`, `totp`, ...). The access token lives
/// `access_ttl_s`, but never past `ends`, when the session's lifetime is up. Its `aal` and `amr` are the session's.
pub async fn issue(auth: &Auth, user: &User, sid: &str, ends: Option<i64>, method: &str) -> Res<Value> {
    let t = now();
    let ttl = auth.cfg().access_ttl_s as i64;
    let ttl = ends.map_or(ttl, |e| ttl.min(e - t).max(1));
    let (aal, amr) = store::session_auth(auth.db(), sid).await?;
    let claims = json!({
        "iss": auth.issuer(),
        "aud": "authenticated",
        "sub": user.id,
        "email": user.email,
        "phone": user.phone.clone().unwrap_or_default(),
        "email_verified": user.email_verified.is_some(),
        "role": "authenticated",
        "session_id": sid,
        "app_metadata": user.app_metadata,
        "user_metadata": user.user_metadata,
        "aal": aal,
        "amr": amr,
        "is_anonymous": user.is_anonymous,
        "iat": t,
        "exp": t + ttl,
    });
    let claims = crate::hooks::access_token(auth, claims, method).await?;
    let exp = claims["exp"].as_i64().unwrap_or(t + ttl);
    let access = auth.keys().sign(claims).await?;
    let refresh = store::new_refresh(auth.db(), sid).await?;
    let mut user = user.clone();
    crate::mfa::load_factors(auth, &mut user).await?;
    Ok(json!({
        "access_token": access,
        "token_type": "bearer",
        "expires_in": exp - t,
        "expires_at": exp,
        "refresh_token": refresh,
        "user": user.json(),
    }))
}

/// Makes a user, if the before-user-created hook (when on) lets it: None when the address has an account already.
pub async fn make_user(auth: &Auth, mut n: NewUser<'_>, h: &HeaderMap) -> Res<Option<User>> {
    let id = n.id.clone().unwrap_or_else(store::new_user_id);
    n.id = Some(id.clone());
    let t = now();
    let shown = json!({
        "id": id,
        "aud": "authenticated",
        "role": "authenticated",
        "email": n.email.unwrap_or(""),
        "phone": n.phone.unwrap_or(""),
        "app_metadata": n.app_metadata,
        "user_metadata": n.user_metadata,
        "is_anonymous": n.anonymous,
        "created_at": crate::iso(t),
        "updated_at": crate::iso(t),
    });
    if let Err(e) = crate::hooks::before_user_created(auth, shown, ip(h).as_deref()).await {
        event(auth, "signup_refused", None, n.email, Some(h), json!({"by": "before_user_created", "why": e.message})).await;
        return Err(e);
    }
    store::create_user(auth.db(), n).await
}

/// The person behind an access token, if the token checks out, its session is open and the account is usable.
pub async fn signed_in(auth: &Auth, h: &HeaderMap) -> Res<(User, Caller)> {
    let c = auth.caller(h).await?;
    let uid = c.user_id().ok_or_else(|| Fail::unauthorized("sign in first: send Authorization: Bearer <access token>"))?;
    if let Some(sid) = c.claims["session_id"].as_str()
        && !store::session_open(auth.db(), sid).await?
    {
        return Err(Fail::unauthorized("this session has ended: sign in again"));
    }
    let user = store::user_by_id(auth.db(), uid).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
    if user.disabled {
        return Err(Fail::forbidden("this account is disabled"));
    }
    Ok((user, c))
}

// ---- where people may be sent back to ----

fn under(full: &str, base: &str) -> bool {
    let b = base.trim_end_matches('/');
    full == b
        || full.strip_prefix(b).is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#'))
}

/// `to` if people may be sent there: the site URL or a redirect URL (or a path under one), or an allowed origin.
pub fn allowed_redirect(auth: &Auth, to: &str) -> Res<String> {
    let bad = || Fail::bad(format!("{to} is not a redirect this server allows: add it to auth.redirect_urls"));
    let u = url::Url::parse(to.trim()).map_err(|_| bad())?;
    if !matches!(u.scheme(), "https" | "http") || u.host_str().is_none() || !u.username().is_empty() {
        return Err(bad());
    }
    let full = u.to_string();
    let cfg = auth.cfg();
    let canon = |s: &str| url::Url::parse(s).map(|u| u.to_string()).unwrap_or_else(|_| s.to_string());
    let ok = cfg.site_url.iter().chain(cfg.redirect_urls.iter()).any(|b| under(&full, &canon(b)))
        || auth.origin_allowed(&u.origin().ascii_serialization());
    if ok { Ok(full) } else { Err(bad()) }
}

/// Where to send people back to: `to` if given (and allowed), else the site URL, else the first redirect URL.
pub fn redirect_for(auth: &Auth, to: Option<&str>) -> Res<Option<String>> {
    match to.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => allowed_redirect(auth, t).map(Some),
        None => Ok(auth.cfg().site_url.clone().or_else(|| auth.cfg().redirect_urls.first().cloned())),
    }
}

pub fn with_params(base: &str, params: &[(&str, &str)]) -> String {
    match url::Url::parse(base) {
        Ok(mut u) => {
            {
                let mut q = u.query_pairs_mut();
                for (k, v) in params {
                    q.append_pair(k, v);
                }
            }
            u.to_string()
        }
        Err(_) => base.to_string(),
    }
}

/// The app's `code_challenge`: base64url(SHA-256(code_verifier)).
pub fn challenge(c: Option<&str>) -> Res<String> {
    let c = c.map(str::trim).unwrap_or("");
    if c.len() < 43 || c.len() > 128 || !c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(Fail::bad(
            "code_challenge is required: base64url(SHA-256(code_verifier)), with code_verifier a random string the \
             page keeps and sends with grant_type pkce",
        ));
    }
    Ok(c.to_string())
}

fn email_off() -> Fail {
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "email_off", "email is not set up on this server (auth.email.mode)")
}

/// The answer to every "email me" call, sent or not: it never says which addresses have accounts.
fn sent() -> (StatusCode, Json<Value>) {
    (StatusCode::ACCEPTED, Json(json!({"sent": true, "message": "if that address can use this, an email is on its way"})))
}

/// One email to send: who to, of what kind, its link, code and one-time token, and the app page it leads back to.
struct Mail<'a> {
    to: &'a str,
    user: Option<&'a User>,
    kind: Kind,
    link: &'a str,
    code: Option<&'a str>,
    token: &'a str,
    redirect_to: Option<&'a str>,
}

/// Emails a one-time token's link, through the send-email hook when it is on; if it doesn't go out, the token goes
/// too (nothing was delivered).
async fn send_once(auth: &Auth, m: Mail<'_>) -> Res<()> {
    let user = m.user.map(User::json).unwrap_or_else(|| json!({"id": null, "email": m.to}));
    let action = match m.kind {
        Kind::Verify => "signup",
        Kind::Magic => "magiclink",
        Kind::Reset => "recovery",
        Kind::Invite => "invite",
    };
    let data = json!({
        "token": m.code.unwrap_or(""),
        "token_hash": m.token,
        "redirect_to": m.redirect_to.unwrap_or(""),
        "email_action_type": action,
        "site_url": auth.cfg().site_url.clone().unwrap_or_default(),
        "token_new": "",
        "token_hash_new": "",
        "link": m.link,
    });
    let sent = match crate::hooks::send_email(auth, user, data).await {
        Ok(true) => Ok(()),
        Ok(false) => auth.mailer().send(m.to, m.kind, m.link, m.code).await,
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        store::drop_once(auth.db(), m.token).await;
        return Err(e);
    }
    Ok(())
}

async fn send_verify(auth: &Auth, user: &User, back: Option<&str>, h: &HeaderMap) -> Res<bool> {
    let made = store::new_once_mailed(
        auth.db(),
        NewOnce {
            kind: "verify",
            email: &user.email,
            user_id: Some(&user.id),
            ttl_s: VERIFY_TTL_S,
            code: false,
            detail: json!({"redirect_to": back}),
        },
    )
    .await?;
    let Some((token, _)) = made else { return Ok(false) };
    let link = with_params(&format!("{}/verify", auth.issuer()), &[("token", &token)]);
    send_once(auth, Mail { to: &user.email, user: Some(user), kind: Kind::Verify, link: &link, code: None, token: &token, redirect_to: back })
        .await?;
    event(auth, "verify_sent", Some(&user.id), Some(&user.email), Some(h), json!({})).await;
    Ok(true)
}

/// Emails `user` a link to `back` carrying a reset token (an invitation lives longer). False: the address had its
/// hourly share.
pub async fn send_reset(auth: &Auth, user: &User, back: &str, invite: bool) -> Res<bool> {
    let made = store::new_once_mailed(
        auth.db(),
        NewOnce {
            kind: "reset",
            email: &user.email,
            user_id: Some(&user.id),
            ttl_s: if invite { INVITE_TTL_S } else { RESET_TTL_S },
            code: false,
            detail: json!({}),
        },
    )
    .await?;
    let Some((token, _)) = made else { return Ok(false) };
    let link = with_params(back, &[("type", if invite { "invite" } else { "recovery" }), ("token", &token)]);
    let kind = if invite { Kind::Invite } else { Kind::Reset };
    send_once(auth, Mail { to: &user.email, user: Some(user), kind, link: &link, code: None, token: &token, redirect_to: Some(back) })
        .await?;
    Ok(true)
}

// ---- the endpoints ----

/// `GET /settings`: how people may sign in, for the app's sign-in page.
async fn settings(State(auth): State<Auth>, h: HeaderMap) -> Res<Json<Value>> {
    key(&auth, &h).await?;
    let c = auth.cfg();
    let providers: Vec<&str> = crate::providers::ids().filter(|p| crate::social::on(&c, p)).collect();
    let sso = crate::sso::any(&auth).await?;
    // Supabase's shape too: which ways in are on
    let mut external = serde_json::Map::new();
    external.insert("email".into(), json!(c.passwords || (c.magic_links && auth.mailer().on())));
    external.insert("phone".into(), json!(c.phone.enabled));
    external.insert("saml".into(), json!(sso));
    for p in crate::providers::ids() {
        external.insert(p.into(), json!(crate::social::on(&c, p)));
    }
    let sms_provider = if c.phone.enabled { c.phone.provider.as_str() } else { "" };
    Ok(Json(json!({
        "passwords": c.passwords,
        "magic_links": c.magic_links && auth.emails_on(),
        "signups": c.signups,
        "require_verified": c.require_verified,
        "providers": providers,
        "email": auth.emails_on(),
        "phone": c.phone.enabled,
        "sso": sso,
        "external": external,
        "disable_signup": !c.signups,
        "mailer_autoconfirm": !c.require_verified,
        "phone_autoconfirm": !c.require_verified,
        "sms_provider": sms_provider,
        "anonymous_users": c.signups && c.anonymous_sign_ins,
        "mfa": {"totp": c.mfa.totp},
        "captcha": if c.captcha.on() { json!(c.captcha.provider) } else { Value::Null },
    })))
}

#[derive(Deserialize)]
struct SignUp {
    email: Option<String>,
    password: Option<String>,
    /// a phone number instead of the email (a code is texted to confirm it)
    phone: Option<String>,
    name: Option<String>,
    /// the user's own metadata (`user_metadata`)
    data: Option<Value>,
    redirect_to: Option<String>,
    gotrue_meta_security: Option<Meta>,
}

/// Anonymous sign-ins allowed per IP an hour (when a proxy names the IP), as GoTrue's default.
pub const ANONYMOUS_PER_HOUR: i64 = 30;

/// `POST /signup {email, password, name?, data?, redirect_to?}`: a new user, signed in (unless verification is
/// required), and an email to verify the address. With `phone` instead of `email`: a code texted to confirm it.
/// With neither, nor a password (supabase-js `signInAnonymously`): an anonymous user, signed in, when
/// `auth.anonymous_sign_ins` is on.
async fn signup(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<SignUp>) -> Res<(StatusCode, Json<Value>)> {
    key(&auth, &h).await?;
    let c = auth.cfg();
    if !c.signups {
        return Err(Fail::forbidden("this app does not take new sign-ups"));
    }
    let given = |v: &Option<String>| v.as_deref().is_some_and(|x| !x.trim().is_empty());
    if !given(&b.email) && !given(&b.phone) && !given(&b.password) {
        return anonymous(&auth, &h, b).await;
    }
    if !c.passwords {
        return Err(Fail::forbidden("this app does not use passwords: sign in with an emailed link or code"));
    }
    let given_email = b.email.as_deref().map(str::trim).filter(|x| !x.is_empty());
    if let (None, Some(ph)) = (given_email, b.phone.as_deref()) {
        let nm = name(b.name.as_deref())?;
        let data = metadata(b.data)?;
        captcha::check(&auth, b.gotrue_meta_security.as_ref(), &h).await?;
        let (s, v) = crate::phone::signup(&auth, &h, ph, b.password.unwrap_or_default(), nm, data).await?;
        return Ok((s, Json(v)));
    }
    let e = email(given_email.ok_or_else(|| Fail::bad("send an email (or a phone) and a password"))?)?;
    let pw = b.password.clone().unwrap_or_default();
    password(&pw)?;
    let nm = name(b.name.as_deref())?;
    let data = metadata(b.data)?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?;
    if c.require_verified && !auth.emails_on() {
        return Err(email_off());
    }
    captcha::check(&auth, b.gotrue_meta_security.as_ref(), &h).await?;
    let hash = hash_password(pw).await?;
    let made = make_user(
        &auth,
        NewUser {
            id: None,
            email: Some(&e),
            password_hash: Some(hash),
            name: nm,
            verified: false,
            app_metadata: json!({"provider": "email", "providers": ["email"]}),
            user_metadata: data,
            phone: None,
            phone_verified: false,
            anonymous: false,
        },
        &h,
    )
    .await?;
    let Some(user) = made else {
        return Err(Fail::conflict("that email already has an account: sign in instead"));
    };
    event(&auth, "signup", Some(&user.id), Some(&e), Some(&h), json!({"method": "password"})).await;
    let sent = auth.emails_on() && send_verify(&auth, &user, back.as_deref(), &h).await.unwrap_or(false);
    if c.require_verified && !sent {
        // an account that must verify, with no email to verify by, could never sign in, nor sign up again
        store::delete_user(auth.db(), &user.id).await?;
        return Err(Fail::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "email_unavailable",
            "the verification email couldn't be sent, and this app needs it: nothing was made, try again later",
        ));
    }
    if c.require_verified {
        return Ok((StatusCode::CREATED, Json(json!({"user": user.json(), "verification_sent": true, "session": null}))));
    }
    let mut out = open_session(&auth, &user, "password", &h).await?;
    out["verification_sent"] = json!(sent);
    Ok((StatusCode::CREATED, Json(out)))
}

/// An anonymous user, signed in.
async fn anonymous(auth: &Auth, h: &HeaderMap, b: SignUp) -> Res<(StatusCode, Json<Value>)> {
    if !auth.cfg().anonymous_sign_ins {
        return Err(Fail::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "anonymous_provider_disabled",
            "anonymous sign-ins are off for this app (auth.anonymous_sign_ins): send an email and a password",
        ));
    }
    let data = metadata(b.data)?;
    let rate_key = ip(h).map(|i| format!("anonymous:{i}"));
    if let Some(k) = &rate_key
        && store::count_since(auth.db(), k, now() - 3600).await? >= ANONYMOUS_PER_HOUR
    {
        return Err(Fail::new(
            StatusCode::TOO_MANY_REQUESTS,
            "over_request_rate_limit",
            format!("at most {ANONYMOUS_PER_HOUR} anonymous sign-ins an hour from one address: try again later"),
        ));
    }
    captcha::check(auth, b.gotrue_meta_security.as_ref(), h).await?;
    let user = make_user(
        auth,
        NewUser {
            id: None,
            email: None,
            password_hash: None,
            name: None,
            verified: false,
            app_metadata: json!({}),
            user_metadata: data,
            phone: None,
            phone_verified: false,
            anonymous: true,
        },
        h,
    )
    .await?
    .ok_or_else(|| Fail::internal("an anonymous user's new id was taken"))?;
    if let Some(k) = rate_key {
        store::failed(auth.db(), &[k]).await?;
    }
    event(auth, "signup", Some(&user.id), None, Some(h), json!({"method": "anonymous"})).await;
    let out = open_session(auth, &user, "anonymous", h).await?;
    Ok((StatusCode::OK, Json(out)))
}

#[derive(Deserialize, Default)]
struct Grant {
    grant_type: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    password: Option<String>,
    refresh_token: Option<String>,
    code: Option<String>,
    auth_code: Option<String>,
    code_verifier: Option<String>,
    gotrue_meta_security: Option<Meta>,
}

#[derive(Deserialize)]
struct GrantQuery {
    grant_type: Option<String>,
}

/// `POST /token?grant_type=...` (or `grant_type` in the body):
/// `password {email, password}`; `refresh_token {refresh_token}`; `email_code {email, code}` (the six-digit code of
/// a sign-in email); `pkce {auth_code, code_verifier}` (the `?code=` an emailed link or a social sign-in handed the
/// app's page; `authorization_code` with `code` is the same).
async fn token(State(auth): State<Auth>, h: HeaderMap, Query(q): Query<GrantQuery>, Body(g): Body<Grant>) -> Res<Json<Value>> {
    key(&auth, &h).await?;
    let c = auth.cfg();
    let gt = q.grant_type.or(g.grant_type.clone()).unwrap_or_default();
    match gt.as_str() {
        "password" if g.email.as_deref().is_none_or(|e| e.trim().is_empty()) && g.phone.is_some() => {
            if !c.passwords {
                return Err(Fail::forbidden("this app does not use passwords"));
            }
            crate::phone::on(&auth)?;
            let ph = crate::phone::number(g.phone.as_deref().unwrap_or(""))?;
            let p = g.password.unwrap_or_default();
            let keys = throttle_keys(&format!("phone:{ph}"), &h);
            throttle(&auth, &keys, &ph, &h).await?;
            captcha::check(&auth, g.gotrue_meta_security.as_ref(), &h).await?;
            let wrong = || Fail::new(StatusCode::BAD_REQUEST, "invalid_credentials", "the phone or the password is wrong");
            let user = store::user_by_phone(auth.db(), &ph).await?;
            let Some((user, hash)) = user.and_then(|u| u.password_hash.clone().map(|h| (u, h))) else {
                check_password(p, dummy_hash().await?).await?;
                store::failed(auth.db(), &keys).await?;
                event(&auth, "signin_failed", None, None, Some(&h), json!({"why": "no password", "phone": ph})).await;
                return Err(wrong());
            };
            if !check_password(p, hash).await? {
                store::failed(auth.db(), &keys).await?;
                event(&auth, "signin_failed", Some(&user.id), None, Some(&h), json!({"why": "wrong password"})).await;
                return Err(wrong());
            }
            if user.disabled {
                return Err(Fail::forbidden("this account is disabled"));
            }
            if c.require_verified && user.phone_verified.is_none() {
                return Err(Fail::new(
                    StatusCode::FORBIDDEN,
                    "phone_not_confirmed",
                    "confirm your phone first: enter the code we texted (POST /auth/v1/resend sends another)",
                ));
            }
            Ok(Json(open_session(&auth, &user, "phone_password", &h).await?))
        }
        "password" => {
            if !c.passwords {
                return Err(Fail::forbidden("this app does not use passwords"));
            }
            let e = email(g.email.as_deref().unwrap_or(""))?;
            let p = g.password.unwrap_or_default();
            let keys = throttle_keys(&e, &h);
            throttle(&auth, &keys, &e, &h).await?;
            captcha::check(&auth, g.gotrue_meta_security.as_ref(), &h).await?;
            let user = store::user_by_email(auth.db(), &e).await?;
            let wrong = || Fail::new(StatusCode::BAD_REQUEST, "invalid_credentials", "the email or the password is wrong");
            let Some((user, hash)) = user.and_then(|u| u.password_hash.clone().map(|h| (u, h))) else {
                // no such user, or one without a password: the same answer, the same time
                check_password(p, dummy_hash().await?).await?;
                store::failed(auth.db(), &keys).await?;
                event(&auth, "signin_failed", None, Some(&e), Some(&h), json!({"why": "no password"})).await;
                return Err(wrong());
            };
            if !check_password(p, hash).await? {
                store::failed(auth.db(), &keys).await?;
                event(&auth, "signin_failed", Some(&user.id), Some(&e), Some(&h), json!({"why": "wrong password"})).await;
                return Err(wrong());
            }
            if user.disabled {
                return Err(Fail::forbidden("this account is disabled"));
            }
            if c.require_verified && user.email_verified.is_none() {
                return Err(Fail::new(
                    StatusCode::FORBIDDEN,
                    "email_not_verified",
                    "verify your email first: follow the link we sent (POST /auth/v1/resend sends another)",
                ));
            }
            Ok(Json(open_session(&auth, &user, "password", &h).await?))
        }
        "refresh_token" => {
            let rt = g.refresh_token.unwrap_or_default();
            let bad = || Fail::new(StatusCode::BAD_REQUEST, "invalid_grant", "the refresh token is not valid: sign in again");
            match store::spend_refresh(auth.db(), &rt, store::Lifetimes::of(&auth.cfg())).await? {
                Refresh::Invalid => Err(bad()),
                Refresh::Expired { session, user_id } => {
                    event(&auth, "session_expired", Some(&user_id), None, Some(&h), json!({"session": session})).await;
                    Err(Fail::new(StatusCode::BAD_REQUEST, "session_expired", "the session has expired: sign in again"))
                }
                Refresh::Reused { session, user_id } => {
                    tracing::warn!(%session, "refresh token reused: session ended");
                    event(&auth, "refresh_reused", Some(&user_id), None, Some(&h), json!({"session": session})).await;
                    Err(bad())
                }
                Refresh::Ok { session, user_id, ends } => {
                    let user = store::user_by_id(auth.db(), &user_id).await?.ok_or_else(bad)?;
                    if user.disabled {
                        return Err(Fail::forbidden("this account is disabled"));
                    }
                    Ok(Json(issue(&auth, &user, &session, ends, "token_refresh").await?))
                }
            }
        }
        "email_code" | "otp" => {
            if !c.magic_links {
                return Err(Fail::forbidden("this app does not use emailed codes"));
            }
            let e = email(g.email.as_deref().unwrap_or(""))?;
            let keys = throttle_keys(&e, &h);
            throttle(&auth, &keys, &e, &h).await?;
            let Some(once) = store::take_code(auth.db(), &e, g.code.as_deref().unwrap_or("")).await? else {
                store::failed(auth.db(), &keys).await?;
                event(&auth, "signin_failed", None, Some(&e), Some(&h), json!({"why": "wrong code"})).await;
                return Err(Fail::new(StatusCode::BAD_REQUEST, "invalid_code", "that code is wrong or has expired: ask for a new one"));
            };
            let user = magic_user(&auth, &once, &h).await?;
            Ok(Json(open_session(&auth, &user, "email_code", &h).await?))
        }
        "pkce" | "authorization_code" => {
            let code = g.auth_code.or(g.code).unwrap_or_default();
            let bad = || Fail::new(StatusCode::BAD_REQUEST, "invalid_grant", "that code is not valid (each works once, for 5 minutes): sign in again");
            let Some(once) = store::take_once(auth.db(), &["code"], &code).await? else { return Err(bad()) };
            let ch = once.detail["challenge"].as_str().unwrap_or("");
            let verifier = g.code_verifier.unwrap_or_default();
            if verifier.is_empty() || !same(s256(&verifier).as_bytes(), ch.as_bytes()) {
                return Err(Fail::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "code_verifier doesn't match the code_challenge this sign-in began with: sign in again from this page",
                ));
            }
            let uid = once.user_id.ok_or_else(bad)?;
            let user = store::user_by_id(auth.db(), &uid).await?.ok_or_else(bad)?;
            if user.disabled {
                return Err(Fail::forbidden("this account is disabled"));
            }
            let method = once.detail["method"].as_str().unwrap_or("magic_link").to_string();
            // the way this sign-in began must still be on
            let still_on = match method.as_str() {
                "magic_link" => c.magic_links,
                m if m.starts_with("sso/") => match m.split_once(':') {
                    Some((_, id)) => crate::sso::enabled(&auth, id).await?,
                    None => false,
                },
                m => crate::social::on(&c, m),
            };
            if !still_on {
                return Err(Fail::forbidden("that way of signing in is off for this app"));
            }
            Ok(Json(open_session(&auth, &user, &method, &h).await?))
        }
        _ => Err(Fail::bad("grant_type is password, refresh_token, email_code or pkce")),
    }
}

/// The user an emailed link or code signs in: the one it was sent to, or a new one if sign-ups are open. Either
/// way the address is now verified: the person read the email.
pub async fn magic_user(auth: &Auth, once: &store::Once, h: &HeaderMap) -> Res<User> {
    let existing = match &once.user_id {
        Some(id) => store::user_by_id(auth.db(), id).await?,
        None => store::user_by_email(auth.db(), &once.email).await?,
    };
    let mut user = match existing {
        Some(u) => u,
        None if auth.cfg().signups => {
            let u = make_user(
                auth,
                NewUser {
                    id: None,
                    email: Some(&once.email),
                    password_hash: None,
                    name: None,
                    verified: true,
                    app_metadata: json!({"provider": "email", "providers": ["email"]}),
                    user_metadata: json!({}),
                    phone: None,
                    phone_verified: false,
                    anonymous: false,
                },
                h,
            )
            .await?;
            let u = match u {
                Some(u) => u,
                None => store::user_by_email(auth.db(), &once.email)
                    .await?
                    .ok_or_else(|| Fail::conflict("that email just got an account: sign in again"))?,
            };
            event(auth, "signup", Some(&u.id), Some(&u.email), Some(h), json!({"method": "email_code"})).await;
            u
        }
        None => return Err(Fail::forbidden("this app does not take new sign-ups")),
    };
    if user.disabled {
        return Err(Fail::forbidden("this account is disabled"));
    }
    if user.email_verified.is_none() {
        store::mark_verified(auth.db(), &mut user).await?;
        event(auth, "verified", Some(&user.id), Some(&user.email), Some(h), json!({"by": "email"})).await;
    }
    Ok(user)
}

#[derive(Deserialize, Default)]
struct Logout {
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct LogoutQuery {
    scope: Option<String>,
}

/// `POST /logout?scope=local|global|others` with the access token (or `{refresh_token}`): ends this session, every
/// session of the person, or every other one. An access token already handed out still works until it expires.
async fn logout(
    State(auth): State<Auth>,
    h: HeaderMap,
    Query(q): Query<LogoutQuery>,
    body: axum::body::Bytes,
) -> Res<StatusCode> {
    let c = key(&auth, &h).await?;
    let b: Logout = if body.iter().all(u8::is_ascii_whitespace) {
        Logout::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| Fail::bad(format!("the body: {e}")))?
    };
    let (uid, sid) = match (c.user_id(), b.refresh_token.as_deref()) {
        (Some(u), _) => (u.to_string(), c.claims["session_id"].as_str().map(String::from)),
        (None, Some(rt)) => {
            let Some(sid) = store::session_of_refresh(auth.db(), rt).await? else { return Ok(StatusCode::NO_CONTENT) };
            let Some(uid) = store::end_session(auth.db(), &sid).await? else { return Ok(StatusCode::NO_CONTENT) };
            event(&auth, "signout", Some(&uid), None, Some(&h), json!({"scope": "local"})).await;
            return Ok(StatusCode::NO_CONTENT);
        }
        (None, None) => return Err(Fail::unauthorized("send the access token, or {refresh_token}")),
    };
    let scope = q.scope.as_deref().unwrap_or("local");
    match scope {
        "local" => {
            if let Some(s) = &sid {
                store::end_session(auth.db(), s).await?;
            }
        }
        "global" => {
            store::end_sessions(auth.db(), &uid, None).await?;
        }
        "others" => {
            store::end_sessions(auth.db(), &uid, sid.as_deref()).await?;
        }
        _ => return Err(Fail::bad("scope is local, global or others")),
    }
    event(&auth, "signout", Some(&uid), None, Some(&h), json!({"scope": scope})).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /user` with the access token: who it is.
async fn user(State(auth): State<Auth>, h: HeaderMap) -> Res<Json<Value>> {
    let (mut user, _) = signed_in(&auth, &h).await?;
    crate::mfa::load_factors(&auth, &mut user).await?;
    Ok(Json(user.json()))
}

#[derive(Deserialize)]
struct UserUpdate {
    /// a new phone number: a code is texted to it, and it becomes the account's with `POST /verify {type:
    /// "phone_change"}`
    phone: Option<String>,
    email: Option<String>,
    password: Option<String>,
    name: Option<String>,
    data: Option<Value>,
    redirect_to: Option<String>,
}

/// `PUT /user {email?, password?, name?, data?}` with the access token: changes the person's own password, name or
/// `user_metadata`. A new password ends every other session. An anonymous user adds an email (and a password) this
/// way and becomes a permanent one, with the same id; a verification email goes to the address.
async fn update_user(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<UserUpdate>) -> Res<Json<Value>> {
    let (mut user, c) = signed_in(&auth, &h).await?;
    let t = now();
    let new_email = b.email.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(email).transpose()?;
    let adds_phone = b.phone.as_deref().is_some_and(|p| !p.trim().is_empty());
    if user.is_anonymous && new_email.is_none() && !adds_phone && b.password.is_some() {
        return Err(Fail::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "email_needed",
            "an anonymous user adds an email address (or a phone number) before (or with) a password",
        ));
    }
    // then: a number that can't be texted changes nothing else
    let new_phone = match b.phone.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => crate::phone::change(&auth, &h, &user, p).await?,
        None => None,
    };
    match new_email {
        Some(e) if e == user.email => {}
        Some(_) if !user.is_anonymous => {
            return Err(Fail::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "email_change_not_supported",
                "changing an account's email address is done by an admin here (PUT /auth/v1/admin/users/{id})",
            ));
        }
        Some(e) => {
            if b.password.is_some() && !auth.cfg().passwords {
                return Err(Fail::forbidden("this app does not use passwords"));
            }
            if let Some(p) = &b.password {
                password(p)?;
            }
            let back = redirect_for(&auth, b.redirect_to.as_deref())?;
            let mut app = user.app_metadata.as_object().cloned().unwrap_or_default();
            app.insert("provider".into(), json!("email"));
            app.insert("providers".into(), json!(["email"]));
            let conn = auth.db().conn().await?;
            let r = conn
                .execute(
                    "update auth.users set email = $2, is_anonymous = false, app_metadata = $3, updated = $4 \
                     where id = $1 and coalesce(is_anonymous, false)",
                    &[&user.id, &e, &Value::Object(app).to_string(), &t],
                )
                .await;
            match r {
                Err(x) if crate::error::is_unique(&x) => {
                    return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "email_exists", "that email already has an account"));
                }
                r => {
                    if r? == 0 {
                        return Err(Fail::conflict("this account was made permanent already: try again"));
                    }
                }
            }
            drop(conn);
            event(&auth, "anonymous_linked", Some(&user.id), Some(&e), Some(&h), json!({"method": "email"})).await;
            user = store::user_by_id(auth.db(), &user.id).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
            if auth.emails_on()
                && let Err(x) = send_verify(&auth, &user, back.as_deref(), &h).await
            {
                tracing::warn!("auth verification email not sent: {}", x.message);
            }
        }
        None => {}
    }
    if let Some(p) = b.password {
        if !auth.cfg().passwords {
            return Err(Fail::forbidden("this app does not use passwords"));
        }
        password(&p)?;
        let hash = hash_password(p).await?;
        let conn = auth.db().conn().await?;
        conn.execute("update auth.users set password_hash = $2, updated = $3 where id = $1", &[&user.id, &hash, &t]).await?;
        drop(conn);
        store::end_sessions(auth.db(), &user.id, c.claims["session_id"].as_str()).await?;
        event(&auth, "password_changed", Some(&user.id), Some(&user.email), Some(&h), json!({})).await;
    }
    if b.name.is_some() {
        let n = name(b.name.as_deref())?;
        let conn = auth.db().conn().await?;
        conn.execute("update auth.users set name = $2, updated = $3 where id = $1", &[&user.id, &n, &t]).await?;
    }
    if let Some(d) = b.data {
        let Value::Object(add) = metadata(Some(d))? else { unreachable!() };
        // merged into what is there, as Supabase does; a key set to null is removed
        let mut m = user.user_metadata.as_object().cloned().unwrap_or_default();
        for (k, v) in add {
            if v.is_null() {
                m.remove(&k);
            } else {
                m.insert(k, v);
            }
        }
        let text = Value::Object(m).to_string();
        if text.len() > 16_384 {
            return Err(Fail::bad("metadata can be at most 16 KB"));
        }
        let conn = auth.db().conn().await?;
        conn.execute("update auth.users set user_metadata = $2, updated = $3 where id = $1", &[&user.id, &text, &t]).await?;
    }
    let mut user = store::user_by_id(auth.db(), &user.id).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
    crate::mfa::load_factors(&auth, &mut user).await?;
    let mut out = user.json();
    if let Some(p) = new_phone {
        out["new_phone"] = json!(p);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct EmailOnly {
    email: String,
    redirect_to: Option<String>,
    gotrue_meta_security: Option<Meta>,
}

/// `POST /recover {email, redirect_to?}`: emails a link to the app's page (`?type=recovery&token=`), where the
/// person sets a new password (`POST /reset`).
async fn recover(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<EmailOnly>) -> Res<(StatusCode, Json<Value>)> {
    key(&auth, &h).await?;
    if !auth.cfg().passwords {
        return Err(Fail::forbidden("this app does not use passwords"));
    }
    if !auth.emails_on() {
        return Err(email_off());
    }
    let e = email(&b.email)?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?
        .ok_or_else(|| Fail::bad("there is no page to reset the password on: set auth.site_url, or send redirect_to"))?;
    captcha::check(&auth, b.gotrue_meta_security.as_ref(), &h).await?;
    // the lookup and the send happen after the answer, which is the same, as soon, for any address
    tokio::spawn(async move {
        let Ok(Some(user)) = store::user_by_email(auth.db(), &e).await else { return };
        if user.disabled {
            return;
        }
        match send_reset(&auth, &user, &back, false).await {
            Ok(true) => event(&auth, "reset_sent", Some(&user.id), Some(&e), Some(&h), json!({})).await,
            Ok(false) => {}
            Err(x) => tracing::warn!("auth reset email not sent: {}", x.message),
        }
    });
    Ok(sent())
}

#[derive(Deserialize)]
struct ResetBody {
    token: String,
    password: String,
}

/// `POST /reset {token, password}`: the new password, from the emailed link's token (a reset or an invitation).
/// Every other session ends; the person is signed in, and the address counts as verified.
async fn reset(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<ResetBody>) -> Res<Json<Value>> {
    key(&auth, &h).await?;
    if !auth.cfg().passwords {
        return Err(Fail::forbidden("this app does not use passwords"));
    }
    password(&b.password)?;
    let gone = || Fail::unauthorized("that link has expired or was used already: ask for a new one");
    // a live token first: hashing costs real CPU and memory, so a made-up token gets no hash
    if store::peek_once(auth.db(), &b.token).await?.as_deref() != Some("reset") {
        return Err(gone());
    }
    let hash = hash_password(b.password).await?;
    let once = store::take_once(auth.db(), &["reset"], &b.token).await?.ok_or_else(gone)?;
    let uid = once.user_id.ok_or_else(gone)?;
    let mut user = store::user_by_id(auth.db(), &uid).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
    if user.disabled {
        return Err(Fail::forbidden("this account is disabled"));
    }
    let conn = auth.db().conn().await?;
    conn.execute("update auth.users set password_hash = $2, updated = $3 where id = $1", &[&uid, &hash, &now()]).await?;
    drop(conn);
    store::spend_all(auth.db(), &uid, "reset").await?;
    store::end_sessions(auth.db(), &uid, None).await?;
    user.password_hash = Some(hash);
    store::mark_verified(auth.db(), &mut user).await?;
    event(&auth, "password_reset", Some(&uid), Some(&user.email), Some(&h), json!({})).await;
    Ok(Json(open_session(&auth, &user, "reset", &h).await?))
}

#[derive(Deserialize)]
struct Resend {
    email: Option<String>,
    phone: Option<String>,
    /// `signup` (an email), `sms` or `phone_change` (a phone)
    #[serde(rename = "type")]
    kind: Option<String>,
    redirect_to: Option<String>,
}

/// `POST /resend {email, redirect_to?}`: another verification email, if the address has an unverified account.
/// `{type: "sms" | "phone_change", phone}`: another code to the number.
async fn resend(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<Resend>) -> Res<(StatusCode, Json<Value>)> {
    key(&auth, &h).await?;
    if let (None, Some(ph)) = (b.email.as_deref().filter(|e| !e.trim().is_empty()), b.phone.as_deref()) {
        let v = crate::phone::resend(&auth, &h, b.kind.as_deref().unwrap_or("sms"), ph).await?;
        return Ok((StatusCode::OK, Json(v)));
    }
    if !auth.emails_on() {
        return Err(email_off());
    }
    let e = email(b.email.as_deref().unwrap_or(""))?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?;
    tokio::spawn(async move {
        let Ok(Some(user)) = store::user_by_email(auth.db(), &e).await else { return };
        if user.disabled || user.email_verified.is_some() {
            return;
        }
        if let Err(x) = send_verify(&auth, &user, back.as_deref(), &h).await {
            tracing::warn!("auth verification email not sent: {}", x.message);
        }
    });
    Ok(sent())
}

#[derive(Deserialize)]
struct Otp {
    email: Option<String>,
    /// a phone number: a code by text message
    phone: Option<String>,
    redirect_to: Option<String>,
    code_challenge: Option<String>,
    /// (a phone) false: only numbers with an account get a code
    create_user: Option<bool>,
    /// (a phone) the new account's `user_metadata`
    data: Option<Value>,
    /// (a phone) `sms` or `whatsapp`
    channel: Option<String>,
    gotrue_meta_security: Option<Meta>,
}

/// `POST /otp {email, code_challenge, redirect_to?}`: emails a sign-in link and a six-digit code
/// (`grant_type=email_code`). The link ends on the app's page with a `?code=` that only the `code_verifier` of
/// `code_challenge` redeems (`grant_type=pkce`). An address with no account gets one when it is used, if sign-ups
/// are open.
async fn otp(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<Otp>) -> Res<(StatusCode, Json<Value>)> {
    key(&auth, &h).await?;
    if let (None, Some(ph)) = (b.email.as_deref().filter(|e| !e.trim().is_empty()), b.phone.as_deref()) {
        let data = metadata(b.data)?;
        captcha::check(&auth, b.gotrue_meta_security.as_ref(), &h).await?;
        let v = crate::phone::otp(&auth, &h, ph, b.create_user.unwrap_or(true), data, b.channel.as_deref().unwrap_or("sms")).await?;
        return Ok((StatusCode::OK, Json(v)));
    }
    if !auth.cfg().magic_links {
        return Err(Fail::forbidden("this app does not use emailed sign-in links (auth.magic_links)"));
    }
    if !auth.emails_on() {
        return Err(email_off());
    }
    let e = email(b.email.as_deref().unwrap_or(""))?;
    let ch = challenge(b.code_challenge.as_deref())?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?;
    captcha::check(&auth, b.gotrue_meta_security.as_ref(), &h).await?;
    tokio::spawn(async move {
        if let Err(x) = otp_send(&auth, &e, back, ch, &h).await {
            tracing::warn!("auth sign-in email not sent: {}", x.message);
        }
    });
    Ok(sent())
}

async fn otp_send(auth: &Auth, e: &str, back: Option<String>, ch: String, h: &HeaderMap) -> Res<()> {
    let user = store::user_by_email(auth.db(), e).await?;
    let may = match &user {
        Some(u) => !u.disabled,
        None => auth.cfg().signups,
    };
    if !may {
        return Ok(());
    }
    let uid = user.as_ref().map(|u| u.id.clone());
    let made = store::new_once_mailed(
        auth.db(),
        NewOnce {
            kind: "magic",
            email: e,
            user_id: uid.as_deref(),
            ttl_s: MAGIC_TTL_S,
            code: true,
            detail: json!({"redirect_to": back, "challenge": ch}),
        },
    )
    .await?;
    if let Some((token, code)) = made {
        let link = with_params(&format!("{}/verify", auth.issuer()), &[("token", &token)]);
        let m = Mail {
            to: e,
            user: user.as_ref(),
            kind: Kind::Magic,
            link: &link,
            code: code.as_deref(),
            token: &token,
            redirect_to: back.as_deref(),
        };
        send_once(auth, m).await?;
        event(auth, "magic_sent", uid.as_deref(), Some(e), Some(h), json!({})).await;
    }
    Ok(())
}

#[derive(Deserialize)]
struct LinkQuery {
    token: String,
}

/// `GET /verify?token=`: where emailed links land. A page with one button, and nothing spent: mail scanners and
/// link previews follow links on their own, and must not verify an address or use up a sign-in.
async fn verify_page(State(auth): State<Auth>, Query(q): Query<LinkQuery>) -> Response {
    let kind = store::peek_once(auth.db(), &q.token).await.ok().flatten();
    let (title, body, button) = match kind.as_deref() {
        Some("verify") => ("Verify your email", "Confirm that this address is yours.", "Verify email"),
        Some("magic") => ("Sign in", "Continue to sign in to the app.", "Continue"),
        _ => return page("This link doesn't work", "It has expired or was used already. Ask the app for a new one."),
    };
    let mut r = Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>{t}</title><body style='font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1.5rem;color:#111'>\
         <h1 style='font-size:1.5rem;font-weight:600'>{t}</h1><p style='color:#444'>{b}</p>\
         <form method=post action=verify><input type=hidden name=token value=\"{k}\">\
         <button type=submit style='font:inherit;font-weight:600;padding:12px 20px;border:0;border-radius:6px;background:#111;color:#fff;cursor:pointer'>{c}</button>\
         </form></body>",
        t = esc(title),
        b = esc(body),
        k = esc(&q.token),
        c = esc(button)
    ))
    .into_response();
    let hs = r.headers_mut();
    hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    hs.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    hs.insert("x-frame-options", HeaderValue::from_static("DENY"));
    r
}

#[derive(Deserialize)]
struct VerifyOtp {
    #[serde(rename = "type")]
    kind: String,
    phone: Option<String>,
    email: Option<String>,
    token: String,
}

/// `POST /verify`: the emailed link's page button (a form), or a code (JSON, supabase-js `verifyOtp`): `{type: "sms"
/// | "phone_change", phone, token}`, `{type: "email" | "magiclink", email, token}`; answers a session.
async fn verify_post(State(auth): State<Auth>, h: HeaderMap, body: axum::body::Bytes) -> Response {
    let json_body = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));
    if !json_body {
        let q: LinkQuery = match serde_urlencoded_token(&body) {
            Some(q) => q,
            None => return page("This link doesn't work", "It has expired or was used already. Ask the app for a new one."),
        };
        return verify_link(auth, h, q).await;
    }
    match verify_code(&auth, &h, &body).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => e.into_response(),
    }
}

/// The `token` of a form body.
fn serde_urlencoded_token(body: &[u8]) -> Option<LinkQuery> {
    url::form_urlencoded::parse(body).find(|(k, _)| k == "token").map(|(_, v)| LinkQuery { token: v.into_owned() })
}

async fn verify_code(auth: &Auth, h: &HeaderMap, body: &[u8]) -> Res<Value> {
    key(auth, h).await?;
    let b: VerifyOtp = serde_json::from_slice(body).map_err(|e| Fail::bad(format!("the body: {e}")))?;
    if let Some(ph) = b.phone.as_deref().filter(|p| !p.trim().is_empty()) {
        return crate::phone::verify(auth, h, &b.kind, ph, &b.token).await;
    }
    match b.kind.as_str() {
        "email" | "magiclink" => {
            if !auth.cfg().magic_links {
                return Err(Fail::forbidden("this app does not use emailed codes"));
            }
            let e = email(b.email.as_deref().unwrap_or(""))?;
            let keys = throttle_keys(&e, h);
            throttle(auth, &keys, &e, h).await?;
            let Some(once) = store::take_code(auth.db(), &e, &b.token).await? else {
                store::failed(auth.db(), &keys).await?;
                event(auth, "signin_failed", None, Some(&e), Some(h), json!({"why": "wrong code"})).await;
                return Err(Fail::new(StatusCode::FORBIDDEN, "otp_expired", "token has expired or is invalid: ask for a new code"));
            };
            let user = magic_user(auth, &once, h).await?;
            open_session(auth, &user, "email_code", h).await
        }
        _ => Err(Fail::bad("type is sms or phone_change (with phone), or email (with email); emailed links verify by their page")),
    }
}

/// `POST /verify` `token=` (the page's button): a verification link marks the address verified, then goes on to the
/// app's page (`?verified=true`); a sign-in link goes on with a one-time `?code=` the page trades for tokens.
async fn verify_link(auth: Auth, h: HeaderMap, q: LinkQuery) -> Response {
    match verify_inner(&auth, &h, &q.token).await {
        Ok((Some(to), params)) => {
            let ps: Vec<(&str, &str)> = params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            Redirect::to(&with_params(&to, &ps)).into_response()
        }
        Ok((None, params)) => {
            let done = params.iter().any(|(k, _)| k == "verified");
            page(
                if done { "Email verified" } else { "Signed in" },
                if done { "Your email address is verified. Go back to the app." } else { "Go back to the app." },
            )
        }
        Err(e) => page("This link doesn't work", &format!("{} Ask the app for a new one.", e.message)),
    }
}

async fn verify_inner(auth: &Auth, h: &HeaderMap, token: &str) -> Res<(Option<String>, Vec<(String, String)>)> {
    let Some(once) = store::take_once(auth.db(), &["verify", "magic"], token).await? else {
        return Err(Fail::unauthorized("It has expired or was used already."));
    };
    // the page the link was sent for, if still allowed: one removed since gets no flag and, above all, no code
    let sent_for = once.detail["redirect_to"].as_str();
    let back = sent_for.and_then(|to| allowed_redirect(auth, to).ok());
    if once.kind == "verify" {
        let uid = once.user_id.clone().unwrap_or_default();
        let mut user = store::user_by_id(auth.db(), &uid).await?.ok_or_else(|| Fail::unauthorized("The account no longer exists."))?;
        store::mark_verified(auth.db(), &mut user).await?;
        event(auth, "verified", Some(&user.id), Some(&user.email), Some(h), json!({"by": "link"})).await;
        return Ok((back, vec![("verified".into(), "true".into())]));
    }
    if !auth.cfg().magic_links {
        return Err(Fail::forbidden("Sign-in by email link is off for this app."));
    }
    if sent_for.is_some() && back.is_none() {
        return Err(Fail::forbidden("The page it goes to is no longer one this app allows."));
    }
    let user = magic_user(auth, &once, h).await?;
    let (code, _) = store::new_once(
        auth.db(),
        NewOnce {
            kind: "code",
            email: &user.email,
            user_id: Some(&user.id),
            ttl_s: CODE_TTL_S,
            code: false,
            detail: json!({"method": "magic_link", "challenge": once.detail["challenge"]}),
        },
    )
    .await?;
    Ok((back, vec![("code".into(), code), ("type".into(), "magic_link".into())]))
}

/// `GET /.well-known/jwks.json`: the public keys tokens are signed with.
async fn jwks(State(auth): State<Auth>) -> Res<Response> {
    let mut r = Json(auth.keys().jwks().await?).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
    Ok(r)
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// A plain page, for links opened with no app page to go on to.
pub fn page(title: &str, body: &str) -> Response {
    let mut r = Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>{t}</title><body style='font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1.5rem;color:#111'>\
         <h1 style='font-size:1.5rem;font-weight:600'>{t}</h1><p style='color:#444'>{b}</p></body>",
        t = esc(title),
        b = esc(body)
    ))
    .into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// Only the service key may do this.
pub async fn service(auth: &Auth, h: &HeaderMap) -> Res<()> {
    match auth.caller(h).await?.role {
        Role::Service => Ok(()),
        _ => Err(Fail::forbidden("this needs the service_role key (keep it on your servers, never in a browser)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_and_passwords() {
        assert_eq!(email("  Ann@Example.COM ").unwrap(), "ann@example.com");
        for bad in ["", "ann", "ann@", "@x.com", "ann@x", "ann@.com", "a nn@x.com"] {
            assert!(email(bad).is_err(), "{bad}");
        }
        assert!(password("short").is_err());
        assert!(password("long enough").is_ok());
        assert!(name(Some(&"x".repeat(200))).is_err());
        assert_eq!(name(Some("  ")).unwrap(), None);
        assert!(metadata(Some(json!([1]))).is_err());
    }

    #[test]
    fn redirect_prefixes() {
        assert!(under("http://a.test/app/x", "http://a.test/app"));
        assert!(under("http://a.test/app?x=1", "http://a.test/app/"));
        assert!(!under("http://a.test/apple", "http://a.test/app"));
        assert!(!under("http://a.test.evil/app", "http://a.test"));
    }

    #[test]
    fn challenges() {
        assert!(challenge(Some("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")).is_ok());
        assert!(challenge(None).is_err());
        assert!(challenge(Some("short")).is_err());
    }

    #[tokio::test]
    async fn passwords_hash_and_check() {
        let h = hash_password("correct horse".into()).await.unwrap();
        assert!(check_password("correct horse".into(), h.clone()).await.unwrap());
        assert!(!check_password("wrong horse".into(), h).await.unwrap());
    }
}
