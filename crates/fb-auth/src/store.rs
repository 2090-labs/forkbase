//! The `auth` schema's rows: users, sessions, refresh tokens, one-time tokens, failed sign-ins and events. Plain SQL
//! that runs on Postgres and on the Chronos engine: times are Unix seconds made here, JSON is text, and every
//! "spend once" is a single conditional `update ... returning`, so two requests at once can't both win.

use crate::error::{Fail, Res, is_unique};
use crate::keys::now;
use fb_db::Db;
use fb_db::tokio_postgres::Row;
use serde_json::{Value, json};

/// How long a spent refresh token is kept, so that presenting it again (a copy) ends its session.
pub const SPENT_KEEP_S: i64 = 30 * 86_400;
/// An unspent refresh token's `expires`: its session's lifetime and inactivity rules decide when it stops working,
/// at refresh, with the settings in force then (so changing them applies to sessions already open).
const UNSPENT_KEEP_S: i64 = 100 * 365 * 86_400;
/// Failed sign-ins allowed per email and per address in the window, before the next is refused.
pub const MAX_FAILURES: i64 = 10;
pub const FAILURE_WINDOW_S: i64 = 15 * 60;
/// Emails of one kind to one address in an hour, at most.
pub const MAX_EMAILS_PER_HOUR: i64 = 5;
/// Wrong six-digit codes allowed per sign-in email.
pub const CODE_TRIES: i32 = 5;

pub fn hash(token: &str) -> String {
    fb_core::sha256_hex(token)
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: String,
    /// "" for an anonymous user, who has no address yet.
    pub email: String,
    pub name: Option<String>,
    pub app_metadata: Value,
    pub user_metadata: Value,
    pub disabled: bool,
    pub email_verified: Option<i64>,
    pub created: i64,
    pub updated: i64,
    pub last_sign_in: Option<i64>,
    pub(crate) password_hash: Option<String>,
    /// Digits, without the "+".
    pub phone: Option<String>,
    pub phone_verified: Option<i64>,
    pub is_anonymous: bool,
    /// The person's MFA factors, when loaded (`load_factors`): shown on the user as Supabase does.
    pub factors: Option<Vec<Value>>,
}

pub const USER_COLS: &str = "id, email, name, app_metadata, user_metadata, disabled, email_verified, created, updated, \
                             last_sign_in, password_hash, coalesce(is_anonymous, false), phone, phone_verified";

fn obj(text: &str) -> Value {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

impl User {
    pub fn of(r: &Row) -> User {
        User {
            id: r.get(0),
            // (a person signed up by phone has no address)
            email: r.get::<_, Option<String>>(1).unwrap_or_default(),
            name: r.get(2),
            app_metadata: obj(&r.get::<_, String>(3)),
            user_metadata: obj(&r.get::<_, String>(4)),
            disabled: r.get(5),
            email_verified: r.get(6),
            created: r.get(7),
            updated: r.get(8),
            last_sign_in: r.get(9),
            password_hash: r.get(10),
            is_anonymous: r.get(11),
            factors: None,
            phone: r.get(12),
            phone_verified: r.get(13),
        }
    }

    pub fn has_password(&self) -> bool {
        self.password_hash.is_some()
    }

    /// As the app sees it.
    pub fn json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "aud": "authenticated",
            "email": self.email,
            "email_verified": self.email_verified.is_some(),
            "name": self.name,
            "role": "authenticated",
            "is_anonymous": self.is_anonymous,
            "app_metadata": self.app_metadata,
            "user_metadata": self.user_metadata,
            "created_at": crate::iso(self.created),
            "updated_at": crate::iso(self.updated),
            "last_sign_in_at": self.last_sign_in.map(crate::iso),
            "phone": self.phone.clone().unwrap_or_default(),
            "phone_verified": self.phone_verified.is_some(),
            "phone_confirmed_at": self.phone_verified.map(crate::iso),
        });
        if let Some(f) = &self.factors {
            v["factors"] = json!(f);
        }
        v
    }

    /// As an admin sees it: also whether it is disabled, when it was verified, whether it has a password.
    pub fn admin_json(&self) -> Value {
        let mut v = self.json();
        v["disabled"] = json!(self.disabled);
        v["email_verified_at"] = json!(self.email_verified.map(crate::iso));
        v["has_password"] = json!(self.has_password());
        v
    }
}

pub async fn user_by_email(db: &Db, email: &str) -> Res<Option<User>> {
    let c = db.conn().await?;
    let r = c.query_opt(&format!("select {USER_COLS} from auth.users where email = $1"), &[&email]).await?;
    Ok(r.as_ref().map(User::of))
}

pub async fn user_by_id(db: &Db, id: &str) -> Res<Option<User>> {
    let c = db.conn().await?;
    let r = c.query_opt(&format!("select {USER_COLS} from auth.users where id = $1"), &[&id]).await?;
    Ok(r.as_ref().map(User::of))
}

pub struct NewUser<'a> {
    /// Made here when None (a before-user-created hook is told the id first).
    pub id: Option<String>,
    /// None for an anonymous user.
    pub email: Option<&'a str>,
    pub password_hash: Option<String>,
    pub name: Option<String>,
    pub verified: bool,
    pub app_metadata: Value,
    pub user_metadata: Value,
    pub anonymous: bool,
    /// A phone number (digits) instead of, or beside, the address.
    pub phone: Option<&'a str>,
    pub phone_verified: bool,
}

pub async fn user_by_phone(db: &Db, phone: &str) -> Res<Option<User>> {
    let c = db.conn().await?;
    let r = c.query_opt(&format!("select {USER_COLS} from auth.users where phone = $1"), &[&phone]).await?;
    Ok(r.as_ref().map(User::of))
}

/// A new user, or None when the address (or phone number) has an account already.
pub async fn create_user(db: &Db, n: NewUser<'_>) -> Res<Option<User>> {
    let c = db.conn().await?;
    let t = now();
    let id = n.id.unwrap_or_else(new_user_id);
    let email: Option<&str> = n.email.filter(|e| !e.is_empty());
    let verified: Option<i64> = (n.verified && email.is_some()).then_some(t);
    let phone_verified: Option<i64> = (n.phone_verified && n.phone.is_some()).then_some(t);
    let r = c
        .execute(
            "insert into auth.users (id, email, password_hash, name, app_metadata, user_metadata, disabled, \
             email_verified, created, updated, is_anonymous, phone, phone_verified) \
             values ($1, $2, $3, $4, $5, $6, false, $7, $8, $8, $9, $10, $11)",
            &[
                &id,
                &email,
                &n.password_hash,
                &n.name,
                &n.app_metadata.to_string(),
                &n.user_metadata.to_string(),
                &verified,
                &t,
                &n.anonymous,
                &n.phone,
                &phone_verified,
            ],
        )
        .await;
    match r {
        Ok(_) => {}
        Err(e) if is_unique(&e) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    drop(c);
    user_by_id(db, &id).await
}

/// A new user id.
pub fn new_user_id() -> String {
    fb_core::id("usr_")
}

pub async fn mark_verified(db: &Db, user: &mut User) -> Res<()> {
    if user.email_verified.is_none() {
        let t = now();
        let c = db.conn().await?;
        c.execute(
            "update auth.users set email_verified = $2, updated = $2 where id = $1 and email_verified is null",
            &[&user.id, &t],
        )
        .await?;
        user.email_verified = Some(t);
    }
    Ok(())
}

/// Removes a user and everything that is theirs.
pub async fn delete_user(db: &Db, id: &str) -> Res<bool> {
    let mut c = db.conn().await?;
    let tx = c.transaction().await?;
    tx.execute(
        "delete from auth.refresh_tokens where session_id in (select id from auth.sessions where user_id = $1)",
        &[&id],
    )
    .await?;
    tx.execute("delete from auth.sessions where user_id = $1", &[&id]).await?;
    tx.execute("delete from auth.identities where user_id = $1", &[&id]).await?;
    tx.execute("delete from auth.one_time where user_id = $1", &[&id]).await?;
    tx.execute("delete from auth.sms_codes where user_id = $1", &[&id]).await?;
    tx.execute(
        "delete from auth.mfa_challenges where factor_id in (select id from auth.mfa_factors where user_id = $1)",
        &[&id],
    )
    .await?;
    tx.execute("delete from auth.mfa_factors where user_id = $1", &[&id]).await?;
    // the accounts they linked (the gateway's): their tokens go with them
    tx.execute("delete from gateway.accounts where user_id = $1", &[&id]).await?;
    let n = tx.execute("delete from auth.users where id = $1", &[&id]).await?;
    tx.commit().await?;
    Ok(n > 0)
}

// ---- sessions ----

pub async fn open_session(db: &Db, user_id: &str, method: &str, ip: Option<&str>, ua: Option<&str>) -> Res<String> {
    let sid = fb_core::id("ses_");
    let t = now();
    let amr = json!([{"method": amr_method(method), "timestamp": t}]).to_string();
    let c = db.conn().await?;
    c.execute(
        "insert into auth.sessions (id, user_id, method, ip, user_agent, created, last_use, aal, amr) \
         values ($1, $2, $3, $4, $5, $6, $6, 'aal1', $7)",
        &[&sid, &user_id, &method, &ip, &ua, &t, &amr],
    )
    .await?;
    c.execute("update auth.users set last_sign_in = $2 where id = $1", &[&user_id, &t]).await?;
    Ok(sid)
}

/// The `amr` method GoTrue names for a way of signing in.
pub fn amr_method(method: &str) -> &str {
    match method {
        "email_code" | "magic_link" | "sms" => "otp",
        "phone_password" => "password",
        "reset" => "recovery",
        m if m.starts_with("sso/saml") => "sso/saml",
        m if m.starts_with("sso/oidc") => "sso/oidc",
        m if crate::providers::spec(m).is_some() => "oauth",
        m => m,
    }
}

/// A session's assurance level and its `amr` (newest first).
pub async fn session_auth(db: &Db, sid: &str) -> Res<(String, Vec<Value>)> {
    let c = db.conn().await?;
    let r = c.query_opt("select aal, amr, method, created from auth.sessions where id = $1", &[&sid]).await?;
    let Some(r) = r else { return Ok(("aal1".into(), vec![])) };
    let aal = r.get::<_, Option<String>>(0).filter(|a| a == "aal2").unwrap_or_else(|| "aal1".into());
    let amr = r
        .get::<_, Option<String>>(1)
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        // a session opened before amr was kept: its sign-in method
        .unwrap_or_else(|| vec![json!({"method": amr_method(&r.get::<_, String>(2)), "timestamp": r.get::<_, i64>(3)})]);
    Ok((aal, amr))
}

/// When an open session began; None when it has ended or never was.
pub async fn session_created(db: &Db, sid: &str) -> Res<Option<i64>> {
    let c = db.conn().await?;
    let r = c.query_opt("select created from auth.sessions where id = $1 and ended is null", &[&sid]).await?;
    Ok(r.map(|r| r.get(0)))
}

/// A fresh refresh token for session `sid`.
pub async fn new_refresh(db: &Db, sid: &str) -> Res<String> {
    let rt = fb_core::token("rt_");
    let t = now();
    let c = db.conn().await?;
    c.execute(
        "insert into auth.refresh_tokens (token_hash, session_id, created, expires, spent) values ($1, $2, $3, $4, false)",
        &[&hash(&rt), &sid, &t, &(t + UNSPENT_KEEP_S)],
    )
    .await?;
    Ok(rt)
}

pub enum Refresh {
    /// Spent now: the session, its user, and when the session ends at the latest (its lifetime), if it does.
    Ok { session: String, user_id: String, ends: Option<i64> },
    /// Unknown, expired, or its session ended.
    Invalid,
    /// The session ran past its lifetime or sat unused past the inactivity timeout: it has been ended now.
    Expired { session: String, user_id: String },
    /// Spent before: it was copied. Its session has been ended.
    Reused { session: String, user_id: String },
}

/// How long sessions may last: from sign-in (`session_s`) and since their last refresh (`idle_s`), 0 for no limit.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lifetimes {
    pub session_s: i64,
    pub idle_s: i64,
}

impl Lifetimes {
    pub fn of(cfg: &fb_core::AuthConfig) -> Lifetimes {
        Lifetimes { session_s: cfg.session_ttl_s as i64, idle_s: cfg.inactivity_ttl_s as i64 }
    }

    /// When a session begun at `created` ends at the latest, if it does.
    pub fn ends(&self, created: i64) -> Option<i64> {
        (self.session_s > 0).then(|| created + self.session_s)
    }

    /// Whether a session begun at `created`, last refreshed at `last_use`, is over at `t`.
    pub fn over(&self, created: i64, last_use: i64, t: i64) -> bool {
        self.ends(created).is_some_and(|e| t >= e) || (self.idle_s > 0 && t >= last_use + self.idle_s)
    }
}

/// Spends a refresh token, if its session is open and within `life`. One request wins even when two come at once
/// (a conditional update).
pub async fn spend_refresh(db: &Db, rt: &str, life: Lifetimes) -> Res<Refresh> {
    let h = hash(rt);
    let t = now();
    let c = db.conn().await?;
    let spent = c
        .query_opt(
            "update auth.refresh_tokens set spent = true, expires = $3 where token_hash = $1 and spent = false \
             and expires > $2 returning session_id",
            &[&h, &t, &(t + SPENT_KEEP_S)],
        )
        .await?;
    let sid: String = match spent {
        Some(r) => r.get(0),
        None => {
            let again = c
                .query_opt("select session_id from auth.refresh_tokens where token_hash = $1 and spent = true", &[&h])
                .await?;
            let Some(r) = again else { return Ok(Refresh::Invalid) };
            let sid: String = r.get(0);
            c.execute("update auth.sessions set ended = $2 where id = $1 and ended is null", &[&sid, &t]).await?;
            let uid = c.query_opt("select user_id from auth.sessions where id = $1", &[&sid]).await?;
            let user_id = uid.map(|r| r.get::<_, String>(0)).unwrap_or_default();
            return Ok(Refresh::Reused { session: sid, user_id });
        }
    };
    let s = c.query_opt("select user_id, ended, created, last_use from auth.sessions where id = $1", &[&sid]).await?;
    let Some(s) = s else { return Ok(Refresh::Invalid) };
    let ended: Option<i64> = s.get(1);
    if ended.is_some() {
        return Ok(Refresh::Invalid);
    }
    let (user_id, created, last_use): (String, i64, i64) = (s.get(0), s.get(2), s.get(3));
    if life.over(created, last_use, t) {
        c.execute("update auth.sessions set ended = $2 where id = $1 and ended is null", &[&sid, &t]).await?;
        return Ok(Refresh::Expired { session: sid, user_id });
    }
    c.execute("update auth.sessions set last_use = $2 where id = $1", &[&sid, &t]).await?;
    Ok(Refresh::Ok { session: sid, user_id, ends: life.ends(created) })
}

/// Ends one session; its user, if it was open.
pub async fn end_session(db: &Db, sid: &str) -> Res<Option<String>> {
    let c = db.conn().await?;
    let r = c
        .query_opt("update auth.sessions set ended = $2 where id = $1 and ended is null returning user_id", &[&sid, &now()])
        .await?;
    Ok(r.map(|r| r.get(0)))
}

/// The session a refresh token belongs to.
pub async fn session_of_refresh(db: &Db, rt: &str) -> Res<Option<String>> {
    let c = db.conn().await?;
    let r = c.query_opt("select session_id from auth.refresh_tokens where token_hash = $1", &[&hash(rt)]).await?;
    Ok(r.map(|r| r.get(0)))
}

/// Whether a session is still open (an access token outlives a sign-out until it expires; checked where it matters).
pub async fn session_open(db: &Db, sid: &str) -> Res<bool> {
    let c = db.conn().await?;
    let r = c.query_opt("select ended from auth.sessions where id = $1", &[&sid]).await?;
    Ok(r.is_some_and(|r| r.get::<_, Option<i64>>(0).is_none()))
}

/// Ends every open session of a user, but `keep`; how many.
pub async fn end_sessions(db: &Db, user_id: &str, keep: Option<&str>) -> Res<u64> {
    let c = db.conn().await?;
    let keep = keep.unwrap_or("");
    Ok(c.execute(
        "update auth.sessions set ended = $3 where user_id = $1 and ended is null and id <> $2",
        &[&user_id, &keep, &now()],
    )
    .await?)
}

pub async fn sessions(db: &Db, user_id: &str) -> Res<Vec<Value>> {
    let c = db.conn().await?;
    let rows = c
        .query(
            "select id, method, ip, user_agent, created, last_use from auth.sessions \
             where user_id = $1 and ended is null order by last_use desc",
            &[&user_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            json!({"id": r.get::<_, String>(0), "method": r.get::<_, String>(1), "ip": r.get::<_, Option<String>>(2),
                   "user_agent": r.get::<_, Option<String>>(3), "created_at": crate::iso(r.get(4)),
                   "last_use_at": crate::iso(r.get(5))})
        })
        .collect())
}

// ---- one-time tokens ----

pub struct Once {
    pub kind: String,
    pub email: String,
    pub user_id: Option<String>,
    pub detail: Value,
}

pub struct NewOnce<'a> {
    pub kind: &'a str,
    pub email: &'a str,
    pub user_id: Option<&'a str>,
    pub ttl_s: i64,
    /// A six-digit code beside the token (a sign-in email's).
    pub code: bool,
    pub detail: Value,
}

/// A new one-time token, and its code if asked for.
pub async fn new_once(db: &Db, n: NewOnce<'_>) -> Res<(String, Option<String>)> {
    let token = fb_core::token("ot_");
    let code = n.code.then(|| format!("{:06}", rand::random::<u32>() % 1_000_000));
    let code_hash = code.as_deref().map(|c| hash(&format!("{}:{c}", n.email)));
    let t = now();
    let c = db.conn().await?;
    c.execute(
        "insert into auth.one_time (token_hash, kind, email, user_id, code_hash, tries, detail, created, expires) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[&hash(&token), &n.kind, &n.email, &n.user_id, &code_hash, &CODE_TRIES, &n.detail.to_string(), &t, &(t + n.ttl_s)],
    )
    .await?;
    Ok((token, code))
}

/// `new_once` for a token that is emailed: None when the address had its hourly share of this kind.
pub async fn new_once_mailed(db: &Db, n: NewOnce<'_>) -> Res<Option<(String, Option<String>)>> {
    // the count and the new row as one step, in this process (another instance can still race it by one)
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _g = ONE_AT_A_TIME.lock().await;
    let c = db.conn().await?;
    let r = c
        .query_one(
            "select count(*) from auth.one_time where kind = $1 and email = $2 and created > $3",
            &[&n.kind, &n.email, &(now() - 3600)],
        )
        .await?;
    drop(c);
    if r.get::<_, i64>(0) >= MAX_EMAILS_PER_HOUR {
        return Ok(None);
    }
    new_once(db, n).await.map(Some)
}

/// Forgets a one-time token (its email didn't go out: it shouldn't count against the address).
pub async fn drop_once(db: &Db, token: &str) {
    if let Ok(c) = db.conn().await {
        let _ = c.execute("delete from auth.one_time where token_hash = $1", &[&hash(token)]).await;
    }
}

fn once_of(r: &Row) -> Once {
    Once { kind: r.get(0), email: r.get(1), user_id: r.get(2), detail: obj(&r.get::<_, String>(3)) }
}

/// Spends a one-time token of one of `kinds` (one or two): what it was for, or None if unknown, expired or used.
pub async fn take_once(db: &Db, kinds: &[&str], token: &str) -> Res<Option<Once>> {
    let k1 = kinds.first().copied().unwrap_or("");
    let k2 = kinds.get(1).copied().unwrap_or(k1);
    let c = db.conn().await?;
    let r = c
        .query_opt(
            "update auth.one_time set used = $2 where token_hash = $1 and used is null and expires > $2 \
             and (kind = $3 or kind = $4) returning kind, email, user_id, detail",
            &[&hash(token), &now(), &k1, &k2],
        )
        .await?;
    drop(c);
    still_theirs(db, r.as_ref().map(once_of)).await
}

/// A spent token, if the address it went to is still its account's (an email changed since: the old mailbox's
/// links are void).
async fn still_theirs(db: &Db, once: Option<Once>) -> Res<Option<Once>> {
    let Some(o) = once else { return Ok(None) };
    if let Some(uid) = &o.user_id {
        match user_by_id(db, uid).await? {
            Some(u) if u.email == o.email => {}
            _ => return Ok(None),
        }
    }
    Ok(Some(o))
}

/// The kind of a live one-time token, without spending it.
pub async fn peek_once(db: &Db, token: &str) -> Res<Option<String>> {
    let c = db.conn().await?;
    let r = c
        .query_opt(
            "select kind from auth.one_time where token_hash = $1 and used is null and expires > $2",
            &[&hash(token), &now()],
        )
        .await?;
    Ok(r.map(|r| r.get(0)))
}

/// Spends the newest sign-in email of `email` by its six-digit code. A wrong code uses up one of its tries.
pub async fn take_code(db: &Db, email: &str, code: &str) -> Res<Option<Once>> {
    let t = now();
    let c = db.conn().await?;
    let r = c
        .query_opt(
            "select token_hash, code_hash, tries from auth.one_time where kind = 'magic' and email = $1 and used is null \
             and expires > $2 order by created desc limit 1",
            &[&email, &t],
        )
        .await?;
    let Some(r) = r else { return Ok(None) };
    let (th, ch, tries): (String, Option<String>, i32) = (r.get(0), r.get(1), r.get(2));
    let given = hash(&format!("{email}:{}", code.trim()));
    let right = ch.as_deref().is_some_and(|ch| crate::keys::same(ch.as_bytes(), given.as_bytes()));
    if !right || tries <= 0 {
        c.execute(
            "update auth.one_time set tries = tries - 1 where token_hash = $1 and used is null",
            &[&th],
        )
        .await?;
        c.execute("update auth.one_time set used = $2 where token_hash = $1 and tries <= 0 and used is null", &[&th, &t])
            .await?;
        return Ok(None);
    }
    let won = c
        .query_opt(
            "update auth.one_time set used = $2 where token_hash = $1 and used is null and tries > 0 \
             returning kind, email, user_id, detail",
            &[&th, &t],
        )
        .await?;
    drop(c);
    still_theirs(db, won.as_ref().map(once_of)).await
}

/// Spends every unused one-time token of `kind` a user has (a reset used: the others go too).
pub async fn spend_all(db: &Db, user_id: &str, kind: &str) -> Res<()> {
    let c = db.conn().await?;
    c.execute(
        "update auth.one_time set used = $3 where user_id = $1 and kind = $2 and used is null",
        &[&user_id, &kind, &now()],
    )
    .await?;
    Ok(())
}

/// Voids every unused one-time token a user has (their address changed: links sent to the old one must not work).
pub async fn void_once(db: &Db, user_id: &str) -> Res<()> {
    let c = db.conn().await?;
    c.execute("update auth.one_time set used = $2 where user_id = $1 and used is null", &[&user_id, &now()]).await?;
    Ok(())
}

/// Takes away what an account's maker set up without proving its address (password, linked sign-in providers,
/// sessions, pending links), before someone who did prove it is let in. The address was never verified, so nothing
/// linked to the account so far proved it.
pub async fn disown(db: &Db, user_id: &str) -> Res<()> {
    let c = db.conn().await?;
    c.execute("update auth.users set password_hash = null, updated = $2 where id = $1", &[&user_id, &now()]).await?;
    c.execute("delete from auth.identities where user_id = $1", &[&user_id]).await?;
    drop(c);
    end_sessions(db, user_id, None).await?;
    void_once(db, user_id).await
}

// ---- throttling and events ----

/// The most failures any of `keys` had in the window.
pub async fn failures(db: &Db, keys: &[String]) -> Res<i64> {
    let c = db.conn().await?;
    let since = now() - FAILURE_WINDOW_S;
    let mut worst = 0;
    for k in keys {
        let r = c.query_one("select count(*) from auth.failures where key = $1 and at > $2", &[k, &since]).await?;
        worst = worst.max(r.get::<_, i64>(0));
    }
    Ok(worst)
}

/// How many times `key` was counted (`failed`) since `since`: a rate kept in the same table.
pub async fn count_since(db: &Db, key: &str, since: i64) -> Res<i64> {
    let c = db.conn().await?;
    let r = c.query_one("select count(*) from auth.failures where key = $1 and at > $2", &[&key, &since]).await?;
    Ok(r.get(0))
}

pub async fn failed(db: &Db, keys: &[String]) -> Res<()> {
    let c = db.conn().await?;
    let t = now();
    for k in keys {
        c.execute("insert into auth.failures (key, at) values ($1, $2)", &[k, &t]).await?;
    }
    Ok(())
}

pub struct Event<'a> {
    pub kind: &'a str,
    pub user_id: Option<&'a str>,
    pub email: Option<&'a str>,
    pub ip: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub detail: Value,
}

/// Records an event. Never fails the call it is part of: a failure goes to the log.
pub async fn event(db: &Db, e: Event<'_>) {
    let r = async {
        let c = db.conn().await?;
        c.execute(
            "insert into auth.events (id, at, kind, user_id, email, ip, user_agent, detail) \
             values ($1, $2, $3, $4, $5, $6, $7, $8)",
            &[&fb_core::id("evt_"), &now(), &e.kind, &e.user_id, &e.email, &e.ip, &e.user_agent, &e.detail.to_string()],
        )
        .await?;
        Ok::<_, Fail>(())
    }
    .await;
    if let Err(x) = r {
        tracing::warn!(kind = e.kind, "auth event not recorded: {}", x.message);
    }
}

pub async fn events(db: &Db, user_id: Option<&str>, limit: i64) -> Res<Vec<Value>> {
    let c = db.conn().await?;
    let rows = match user_id {
        Some(u) => {
            c.query(
                "select id, at, kind, user_id, email, ip, user_agent, detail from auth.events where user_id = $1 \
                 order by at desc, id desc limit $2",
                &[&u, &limit],
            )
            .await?
        }
        None => {
            c.query(
                "select id, at, kind, user_id, email, ip, user_agent, detail from auth.events \
                 order by at desc, id desc limit $1",
                &[&limit],
            )
            .await?
        }
    };
    Ok(rows
        .iter()
        .map(|r| {
            json!({"id": r.get::<_, String>(0), "at": crate::iso(r.get(1)), "kind": r.get::<_, String>(2),
                   "user_id": r.get::<_, Option<String>>(3), "email": r.get::<_, Option<String>>(4),
                   "ip": r.get::<_, Option<String>>(5), "user_agent": r.get::<_, Option<String>>(6),
                   "detail": obj(&r.get::<_, String>(7))})
        })
        .collect())
}

/// Removes what is no longer needed: old events (90 days), spent or expired tokens, old failures, abandoned social
/// sign-ins, sessions ended a month ago. Ends open sessions past `life` first.
pub async fn prune(db: &Db, life: Lifetimes) -> Res<()> {
    let t = now();
    let c = db.conn().await?;
    if life.session_s > 0 {
        c.execute("update auth.sessions set ended = $1 where ended is null and created <= $2", &[&t, &(t - life.session_s)])
            .await?;
    }
    if life.idle_s > 0 {
        c.execute("update auth.sessions set ended = $1 where ended is null and last_use <= $2", &[&t, &(t - life.idle_s)])
            .await?;
    }
    c.execute("delete from auth.events where at < $1", &[&(t - 90 * 86_400)]).await?;
    c.execute("delete from auth.one_time where expires < $1", &[&(t - 86_400)]).await?;
    c.execute("delete from auth.failures where at < $1", &[&(t - 86_400)]).await?;
    c.execute("delete from auth.oauth_states where expires < $1", &[&t]).await?;
    c.execute("delete from auth.sso_states where expires < $1", &[&t]).await?;
    c.execute("delete from auth.saml_assertions where expires < $1", &[&t]).await?;
    c.execute("delete from auth.sms_codes where expires < $1", &[&(t - 86_400)]).await?;
    c.execute("delete from auth.mfa_challenges where expires < $1", &[&(t - 86_400)]).await?;
    c.execute("delete from auth.refresh_tokens where expires < $1", &[&t]).await?;
    c.execute(
        "delete from auth.refresh_tokens where session_id in (select id from auth.sessions where ended < $1)",
        &[&(t - 30 * 86_400)],
    )
    .await?;
    c.execute("delete from auth.sessions where ended < $1", &[&(t - 30 * 86_400)]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Lifetimes;

    #[test]
    fn session_lifetimes() {
        let never = Lifetimes::default();
        assert_eq!(never.ends(100), None);
        assert!(!never.over(0, 0, i64::MAX / 2), "0 and 0: a session never expires");
        let boxed = Lifetimes { session_s: 50, idle_s: 0 };
        assert_eq!(boxed.ends(100), Some(150));
        assert!(!boxed.over(100, 149, 149));
        assert!(boxed.over(100, 149, 150), "past its lifetime however recently refreshed");
        let idle = Lifetimes { session_s: 0, idle_s: 10 };
        assert!(!idle.over(0, 1000, 1009));
        assert!(idle.over(0, 1000, 1010), "unused for the timeout");
    }
}
