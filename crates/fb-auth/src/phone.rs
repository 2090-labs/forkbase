//! Sign-in by phone: six-digit codes by text message (`POST /otp {phone}`, then `POST /verify {type: "sms", phone,
//! token}`), phone and password (`POST /signup {phone, password}`, `POST /token?grant_type=password {phone,
//! password}`), and changing one's number (`PUT /user {phone}`, then `POST /verify {type: "phone_change"}`), as
//! Supabase Auth does them.
//!
//! Numbers are kept as digits, without the "+". Codes are kept hashed, five tries each, for `auth.phone.otp_ttl_s`;
//! one text per number per `max_frequency_s`, five an hour. Numbers in `auth.phone.test_otp` get their fixed code and
//! no text.

use crate::error::{Fail, Res};
use crate::keys::now;
use crate::routes::{event, open_session, throttle, throttle_keys};
use crate::store::{self, NewUser, User};
use crate::{Auth, sms};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Texts to one number in an hour, at most.
pub const MAX_TEXTS_PER_HOUR: i64 = 5;
/// Wrong codes allowed per text.
const TRIES: i32 = 5;

/// A phone number as digits (E.164 without the "+"): spaces, dashes, dots and brackets are dropped.
pub fn number(p: &str) -> Res<String> {
    let d: String = p.trim().chars().filter(|c| !matches!(c, ' ' | '-' | '(' | ')' | '.')).collect();
    let d = d.strip_prefix('+').unwrap_or(&d);
    if (8..=15).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()) && !d.starts_with('0') {
        Ok(d.to_string())
    } else {
        Err(Fail::new(StatusCode::BAD_REQUEST, "validation_failed", "that is not a phone number: use the international form, +15555550100"))
    }
}

/// `auth.phone.test_otp`: `number=code` pairs (or `number:code`), separated by commas.
pub fn test_codes(s: &str) -> Result<BTreeMap<String, String>, String> {
    let mut m = BTreeMap::new();
    for pair in s.split([',', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        let (n, c) = pair.split_once(['=', ':']).ok_or_else(|| format!("{pair:?}: write number=code"))?;
        let n = number(n).map_err(|_| format!("{n:?} is not a phone number"))?;
        let c = c.trim();
        if !(4..=10).contains(&c.len()) || !c.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("{c:?}: a test code is 4 to 10 digits"));
        }
        m.insert(n, c.to_string());
    }
    Ok(m)
}

/// Refuses when phone sign-in is off.
pub fn on(auth: &Auth) -> Res<()> {
    if auth.cfg().phone.enabled {
        Ok(())
    } else {
        Err(Fail::new(StatusCode::BAD_REQUEST, "phone_provider_disabled", "phone sign-in is off for this app (auth.phone.enabled)"))
    }
}

fn hash(phone: &str, code: &str) -> String {
    store::hash(&format!("sms:{phone}:{}", code.trim()))
}

/// Makes a code of `kind` for `phone` and texts it. Refused when the number had a text too recently, or its hourly
/// share. The provider's message id, when it gives one.
pub async fn send_code(auth: &Auth, phone: &str, kind: &str, user_id: Option<&str>, detail: Value, channel: &str) -> Res<Option<String>> {
    let cfg = auth.cfg();
    let p = &cfg.phone;
    let tests = test_codes(&p.test_otp).unwrap_or_default();
    let test = tests.get(phone).cloned();
    // the send-SMS hook, when on, texts the code instead of the provider (and the code is kept here)
    let hooked = cfg.hooks.send_sms.on();
    if test.is_none() && !hooked {
        sms::check(p).map_err(|e| Fail::new(StatusCode::SERVICE_UNAVAILABLE, "sms_off", format!("texting is not set up on this server: {e}")))?;
    }
    let keeps = test.is_none() && !hooked && sms::keeps_codes(p);
    let code = test.clone().unwrap_or_else(|| format!("{:06}", rand::random::<u32>() % 1_000_000));
    let id = fb_core::id("sms_");
    {
        // the counts and the new row as one step, in this process (another instance can still race it by one)
        static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _g = ONE_AT_A_TIME.lock().await;
        let t = now();
        let c = auth.db().conn().await?;
        let r = c
            .query_one("select count(*), max(created) from auth.sms_codes where phone = $1 and created > $2", &[&phone, &(t - 3600)])
            .await?;
        let (n, last): (i64, Option<i64>) = (r.get(0), r.get(1));
        let gap = p.max_frequency_s as i64;
        if let Some(l) = last
            && test.is_none()
            && t - l < gap
        {
            return Err(Fail::new(
                StatusCode::TOO_MANY_REQUESTS,
                "over_sms_send_rate_limit",
                format!("a code was just sent: ask again in {} seconds", gap - (t - l)),
            ));
        }
        if n >= MAX_TEXTS_PER_HOUR && test.is_none() {
            return Err(Fail::new(StatusCode::TOO_MANY_REQUESTS, "over_sms_send_rate_limit", "that number had enough codes this hour"));
        }
        let code_hash: Option<String> = (!keeps).then(|| hash(phone, &code));
        c.execute(
            "insert into auth.sms_codes (id, phone, kind, user_id, code_hash, tries, detail, created, expires) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            &[&id, &phone, &kind, &user_id, &code_hash, &TRIES, &detail.to_string(), &t, &(t + p.otp_ttl_s as i64)],
        )
        .await?;
    }
    if test.is_some() {
        return Ok(None);
    }
    let channel = if channel == "whatsapp" { "whatsapp" } else { "sms" };
    let sent = if hooked {
        hook_send(auth, phone, user_id, &code, channel).await.map(|_| None)
    } else {
        sms::send(auth.http(), p, phone, &code, channel).await
    };
    match sent {
        Ok(m) => Ok(m),
        Err(e) => {
            // nothing was delivered: the code goes, and doesn't count against the number
            if let Ok(c) = auth.db().conn().await {
                let _ = c.execute("delete from auth.sms_codes where id = $1", &[&id]).await;
            }
            Err(e)
        }
    }
}

/// Hands a code to the send-SMS hook: `{user, sms: {otp}}`, GoTrue's payload (the user as far as there is one: a
/// number with no account yet is just its `phone`).
async fn hook_send(auth: &Auth, phone: &str, user_id: Option<&str>, code: &str, channel: &str) -> Res<()> {
    let user = match user_id {
        Some(id) => store::user_by_id(auth.db(), id).await?.map(|u| u.json()),
        None => store::user_by_phone(auth.db(), phone).await?.map(|u| u.json()),
    };
    let user = user.unwrap_or_else(|| json!({"phone": phone}));
    let cfg = auth.cfg();
    crate::hooks::call(auth, "send SMS", &cfg.hooks.send_sms, &json!({"user": user, "sms": {"otp": code, "channel": channel}})).await?;
    Ok(())
}

/// A code spent: what it was for.
pub struct Spent {
    pub kind: String,
    pub user_id: Option<String>,
    pub detail: Value,
}

/// Spends the newest live code of one of `kinds` for `phone`. A wrong code uses up one of its tries.
pub async fn take_code(auth: &Auth, phone: &str, kinds: &[&str], code: &str) -> Res<Option<Spent>> {
    let t = now();
    let k1 = kinds.first().copied().unwrap_or("");
    let k2 = kinds.get(1).copied().unwrap_or(k1);
    let c = auth.db().conn().await?;
    let r = c
        .query_opt(
            "select id, code_hash, tries from auth.sms_codes where phone = $1 and (kind = $2 or kind = $3) \
             and used is null and expires > $4 order by created desc limit 1",
            &[&phone, &k1, &k2, &t],
        )
        .await?;
    let Some(r) = r else { return Ok(None) };
    let (id, ch, tries): (String, Option<String>, i32) = (r.get(0), r.get(1), r.get(2));
    drop(c);
    let right = match &ch {
        Some(ch) => crate::keys::same(ch.as_bytes(), hash(phone, code).as_bytes()),
        // the provider keeps the code (Twilio Verify)
        None => !code.trim().is_empty() && sms::verify_check(auth.http(), &auth.cfg().phone, phone, code.trim()).await?,
    };
    let c = auth.db().conn().await?;
    if !right || tries <= 0 {
        c.execute("update auth.sms_codes set tries = tries - 1 where id = $1 and used is null", &[&id]).await?;
        c.execute("update auth.sms_codes set used = $2 where id = $1 and tries <= 0 and used is null", &[&id, &t]).await?;
        return Ok(None);
    }
    let won = c
        .query_opt(
            "update auth.sms_codes set used = $2 where id = $1 and used is null and tries > 0 returning kind, user_id, detail",
            &[&id, &t],
        )
        .await?;
    Ok(won.map(|r| Spent {
        kind: r.get(0),
        user_id: r.get(1),
        detail: serde_json::from_str(&r.get::<_, String>(2)).unwrap_or_else(|_| json!({})),
    }))
}

/// `POST /otp {phone, create_user?, data?, channel?}`: texts a sign-in code. A number with no account gets one when
/// the code is used, if sign-ups are open and `create_user` isn't false.
pub async fn otp(auth: &Auth, h: &HeaderMap, phone: &str, create_user: bool, data: Value, channel: &str) -> Res<Value> {
    on(auth)?;
    let phone = number(phone)?;
    let user = store::user_by_phone(auth.db(), &phone).await?;
    match &user {
        Some(u) if u.disabled => return Err(Fail::forbidden("this account is disabled")),
        Some(_) => {}
        None if !create_user || !auth.cfg().signups => {
            return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "otp_disabled", "signups not allowed for otp"));
        }
        None => {}
    }
    let uid = user.as_ref().map(|u| u.id.clone());
    let mid = send_code(auth, &phone, "sms", uid.as_deref(), json!({"data": data}), channel).await?;
    event(auth, "sms_sent", uid.as_deref(), None, Some(h), json!({"phone": phone, "kind": "sms"})).await;
    Ok(json!({"message_id": mid}))
}

fn bad_code() -> Fail {
    Fail::new(StatusCode::FORBIDDEN, "otp_expired", "token has expired or is invalid: ask for a new code")
}

/// `POST /verify {type: "sms" | "phone_change", phone, token}`: a session for the person the code was texted to (a
/// new account for a new number); for a number change, the number becomes the account's.
pub async fn verify(auth: &Auth, h: &HeaderMap, kind: &str, phone: &str, token: &str) -> Res<Value> {
    on(auth)?;
    let phone = number(phone)?;
    let keys = throttle_keys(&format!("phone:{phone}"), h);
    throttle(auth, &keys, &phone, h).await?;
    let kinds: &[&str] = match kind {
        "sms" => &["sms", "signup"],
        "phone_change" => &["phone_change"],
        _ => return Err(Fail::bad("type is sms or phone_change for a phone")),
    };
    let Some(spent) = take_code(auth, &phone, kinds, token).await? else {
        store::failed(auth.db(), &keys).await?;
        event(auth, "signin_failed", None, None, Some(h), json!({"why": "wrong code", "phone": phone})).await;
        return Err(bad_code());
    };
    let t = now();
    let user = match spent.kind.as_str() {
        "phone_change" => {
            let uid = spent.user_id.clone().ok_or_else(bad_code)?;
            let c = auth.db().conn().await?;
            let r = c
                .execute("update auth.users set phone = $2, phone_verified = $3, updated = $3 where id = $1", &[&uid, &phone, &t])
                .await;
            match r {
                Err(x) if crate::error::is_unique(&x) => {
                    return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "phone_exists", "that number has another account now"));
                }
                r => {
                    r?;
                }
            }
            drop(c);
            let mut u = store::user_by_id(auth.db(), &uid).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
            event(auth, "phone_changed", Some(&u.id), None, Some(h), json!({"phone": phone})).await;
            if u.is_anonymous {
                // an anonymous user with a confirmed number is a permanent one now, with the same id
                let mut app = u.app_metadata.as_object().cloned().unwrap_or_default();
                app.insert("provider".into(), json!("phone"));
                app.insert("providers".into(), json!(["phone"]));
                let c = auth.db().conn().await?;
                c.execute(
                    "update auth.users set is_anonymous = false, app_metadata = $2, updated = $3 where id = $1",
                    &[&uid, &Value::Object(app).to_string(), &t],
                )
                .await?;
                drop(c);
                event(auth, "anonymous_linked", Some(&uid), None, Some(h), json!({"method": "phone"})).await;
                u = store::user_by_id(auth.db(), &uid).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"))?;
            }
            u
        }
        _ => code_user(auth, &phone, &spent, h).await?,
    };
    if user.disabled {
        return Err(Fail::forbidden("this account is disabled"));
    }
    open_session(auth, &user, "sms", h).await
}

/// The person a sign-in code signs in: the number's account (now verified), or a new one.
async fn code_user(auth: &Auth, phone: &str, spent: &Spent, h: &HeaderMap) -> Res<User> {
    let existing = match &spent.user_id {
        Some(id) => store::user_by_id(auth.db(), id).await?.filter(|u| u.phone.as_deref() == Some(phone)),
        None => store::user_by_phone(auth.db(), phone).await?,
    };
    let user = match existing {
        Some(u) => u,
        None if auth.cfg().signups => {
            let data = crate::routes::metadata(Some(spent.detail["data"].clone())).unwrap_or_else(|_| json!({}));
            let made = crate::routes::make_user(
                auth,
                NewUser {
                    id: None,
                    email: None,
                    password_hash: None,
                    name: None,
                    verified: false,
                    app_metadata: json!({"provider": "phone", "providers": ["phone"]}),
                    user_metadata: data,
                    phone: Some(phone),
                    phone_verified: true,
                    anonymous: false,
                },
                h,
            )
            .await?;
            let u = match made {
                Some(u) => u,
                None => store::user_by_phone(auth.db(), phone).await?.ok_or_else(|| Fail::conflict("that number just got an account: sign in again"))?,
            };
            event(auth, "signup", Some(&u.id), None, Some(h), json!({"method": "sms"})).await;
            u
        }
        None => return Err(Fail::forbidden("this app does not take new sign-ups")),
    };
    if user.phone_verified.is_none() {
        let c = auth.db().conn().await?;
        c.execute("update auth.users set phone_verified = $2, updated = $2 where id = $1 and phone_verified is null", &[&user.id, &now()])
            .await?;
        drop(c);
        event(auth, "verified", Some(&user.id), None, Some(h), json!({"by": "sms"})).await;
        return store::user_by_id(auth.db(), &user.id).await?.ok_or_else(|| Fail::unauthorized("this account no longer exists"));
    }
    Ok(user)
}

/// `POST /signup {phone, password, data?}`: a new user with a phone number and a password, and a code texted to
/// confirm the number. Signed in now unless verification is required (then after `POST /verify {type: "sms"}`).
pub async fn signup(auth: &Auth, h: &HeaderMap, phone: &str, password: String, name: Option<String>, data: Value) -> Res<(StatusCode, Value)> {
    on(auth)?;
    let c = auth.cfg();
    let phone = number(phone)?;
    crate::routes::password(&password)?;
    let hash = crate::routes::hash_password(password).await?;
    let made = crate::routes::make_user(
        auth,
        NewUser {
            id: None,
            email: None,
            password_hash: Some(hash),
            name,
            verified: false,
            app_metadata: json!({"provider": "phone", "providers": ["phone"]}),
            user_metadata: data,
            phone: Some(&phone),
            phone_verified: false,
            anonymous: false,
        },
        h,
    )
    .await?;
    let Some(user) = made else {
        return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "phone_exists", "that number already has an account: sign in instead"));
    };
    event(auth, "signup", Some(&user.id), None, Some(h), json!({"method": "phone_password"})).await;
    let sent = send_code(auth, &phone, "signup", Some(&user.id), json!({}), "sms").await;
    if c.require_verified {
        if let Err(e) = sent {
            // an account that must verify, with no code to verify by, could never sign in, nor sign up again
            store::delete_user(auth.db(), &user.id).await?;
            return Err(e);
        }
        return Ok((StatusCode::OK, json!({"user": user.json(), "session": null, "verification_sent": true})));
    }
    if let Err(e) = &sent {
        tracing::warn!("auth: the sign-up code was not texted: {}", e.message);
    }
    let mut out = open_session(auth, &user, "phone_password", h).await?;
    out["verification_sent"] = json!(sent.is_ok());
    Ok((StatusCode::OK, out))
}

/// `PUT /user {phone}`: texts a code to the new number; it becomes the account's with `POST /verify {type:
/// "phone_change"}`.
pub async fn change(auth: &Auth, h: &HeaderMap, user: &User, phone: &str) -> Res<Option<String>> {
    on(auth)?;
    let phone = number(phone)?;
    if user.phone.as_deref() == Some(phone.as_str()) {
        return Ok(None);
    }
    if store::user_by_phone(auth.db(), &phone).await?.is_some() {
        return Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "phone_exists", "that number has another account"));
    }
    send_code(auth, &phone, "phone_change", Some(&user.id), json!({}), "sms").await?;
    event(auth, "sms_sent", Some(&user.id), None, Some(h), json!({"phone": phone, "kind": "phone_change"})).await;
    Ok(Some(phone))
}

/// `POST /resend {type: "sms" | "phone_change", phone}`: another code like the last one sent to the number.
pub async fn resend(auth: &Auth, h: &HeaderMap, kind: &str, phone: &str) -> Res<Value> {
    on(auth)?;
    let phone = number(phone)?;
    let kinds: &[&str] = match kind {
        "sms" => &["signup", "sms"],
        "phone_change" => &["phone_change"],
        _ => return Err(Fail::bad("type is sms or phone_change for a phone")),
    };
    let c = auth.db().conn().await?;
    let last = c
        .query_opt(
            "select kind, user_id, detail from auth.sms_codes where phone = $1 and (kind = $2 or kind = $3) \
             order by created desc limit 1",
            &[&phone, &kinds[0], &kinds[kinds.len() - 1]],
        )
        .await?;
    drop(c);
    let Some(r) = last else {
        return Err(Fail::new(StatusCode::BAD_REQUEST, "validation_failed", "no code was sent to that number: start again"));
    };
    let (k, uid, detail): (String, Option<String>, String) = (r.get(0), r.get(1), r.get(2));
    if k == "signup"
        && let Some(u) = &uid
        && store::user_by_id(auth.db(), u).await?.is_some_and(|u| u.phone_verified.is_some())
    {
        return Err(Fail::new(StatusCode::BAD_REQUEST, "validation_failed", "that number is verified already"));
    }
    let detail: Value = serde_json::from_str(&detail).unwrap_or_else(|_| json!({}));
    let mid = send_code(auth, &phone, &k, uid.as_deref(), detail, "sms").await?;
    event(auth, "sms_sent", uid.as_deref(), None, Some(h), json!({"phone": phone, "kind": k})).await;
    Ok(json!({"message_id": mid}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(number("+1 (555) 555-0100").unwrap(), "15555550100");
        assert_eq!(number("447700900123").unwrap(), "447700900123");
        for bad in ["", "12345", "+0123456789", "phone", "+1555555010012345"] {
            assert!(number(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_otp_map() {
        let m = test_codes("+1 555 555 0100=123456, 15555550101:0000").unwrap();
        assert_eq!(m.get("15555550100").map(String::as_str), Some("123456"));
        assert_eq!(m.get("15555550101").map(String::as_str), Some("0000"));
        assert!(test_codes("").unwrap().is_empty());
        assert!(test_codes("15555550100").is_err());
        assert!(test_codes("15555550100=12").is_err());
        assert!(test_codes("nope=123456").is_err());
    }
}
