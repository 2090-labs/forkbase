//! Auth settings the dashboard changes, over the file's (`forkbase.toml`, `FORKBASE_*`), at
//! `/auth/v1/admin/settings` (the `service_role` key only):
//!
//! - `GET`: every setting the dashboard may change, with its value in force, the file's, and whether the dashboard
//!   set it. A secret's value is never sent back, only whether it has one.
//! - `PATCH {"<name>": value | null}`: sets some (`null` gives a setting back to the file). All are checked, and
//!   the mailer they make is built, before anything is saved; then they take effect at once, no restart.
//! - `POST /test-email {"to"}`: sends a test email with the settings in force; a failure says what the mail server
//!   answered.
//!
//! Saved in `auth.settings`, a row a setting; secrets sealed with the instance's key. Other instances on the same
//! database take a change up within `REFRESH`. The server's own address (`external_url`) is not one of them: tokens
//! name it as their issuer.

use crate::error::{Fail, Res};
use crate::keys::now;
use crate::mail::{Kind, Mailer, Templates};
use crate::routes::service;
use crate::{Auth, PREFIX};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use fb_core::AuthConfig;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// How often an instance looks for settings another one saved.
pub const REFRESH: Duration = Duration::from_secs(10);

/// What a setting holds, and so how its value is checked.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Bool,
    Int(u64, u64),
    /// Seconds up to the most, or 0 / "never" for no limit.
    Life,
    Text(usize),
    /// An absolute http(s) URL, or "" for none.
    Url,
    Urls,
    /// Browser origins (`https://app.example.com`).
    Origins,
    Secret,
    Mode,
    Tls,
    /// Who sends texts (`fb_core::config::SMS_PROVIDERS`).
    Sms,
    /// `number=code` pairs that get a fixed code, never texted.
    TestOtp,
    /// Apple's `.p8` private key (a secret).
    P8,
    /// `hcaptcha`, `turnstile`, or "" for none.
    Captcha,
}

const FIELDS: &[(&str, Ty)] = &[
    ("signups", Ty::Bool),
    ("passwords", Ty::Bool),
    ("magic_links", Ty::Bool),
    ("require_verified", Ty::Bool),
    ("access_ttl_s", Ty::Int(60, 7 * 86_400)),
    ("session_ttl_s", Ty::Life),
    ("inactivity_ttl_s", Ty::Life),
    ("site_url", Ty::Url),
    ("redirect_urls", Ty::Urls),
    ("origins", Ty::Origins),
    ("email.mode", Ty::Mode),
    ("email.from", Ty::Text(320)),
    ("email.smtp_host", Ty::Text(255)),
    ("email.smtp_port", Ty::Int(1, 65_535)),
    ("email.smtp_user", Ty::Text(320)),
    ("email.smtp_password", Ty::Secret),
    ("email.smtp_tls", Ty::Tls),
    ("google.client_id", Ty::Text(512)),
    ("google.client_secret", Ty::Secret),
    ("github.client_id", Ty::Text(512)),
    ("github.client_secret", Ty::Secret),
    ("phone.enabled", Ty::Bool),
    ("phone.provider", Ty::Sms),
    ("phone.twilio_account_sid", Ty::Text(64)),
    ("phone.twilio_auth_token", Ty::Secret),
    ("phone.twilio_message_service_sid", Ty::Text(64)),
    ("phone.twilio_verify_service_sid", Ty::Text(64)),
    ("phone.messagebird_access_key", Ty::Secret),
    ("phone.messagebird_originator", Ty::Text(32)),
    ("phone.vonage_api_key", Ty::Text(64)),
    ("phone.vonage_api_secret", Ty::Secret),
    ("phone.vonage_from", Ty::Text(32)),
    ("phone.template", Ty::Text(500)),
    ("phone.otp_ttl_s", Ty::Int(30, 86_400)),
    ("phone.max_frequency_s", Ty::Int(0, 3600)),
    ("phone.test_otp", Ty::TestOtp),
    ("anonymous_sign_ins", Ty::Bool),
    ("mfa.totp", Ty::Bool),
    ("mfa.max_factors", Ty::Int(1, 50)),
    ("captcha.provider", Ty::Captcha),
    ("captcha.secret", Ty::Secret),
    ("hooks.custom_access_token.url", Ty::Url),
    ("hooks.custom_access_token.secret", Ty::Secret),
    ("hooks.custom_access_token.timeout_ms", Ty::Int(100, 30_000)),
    ("hooks.send_email.url", Ty::Url),
    ("hooks.send_email.secret", Ty::Secret),
    ("hooks.send_email.timeout_ms", Ty::Int(100, 30_000)),
    ("hooks.send_sms.url", Ty::Url),
    ("hooks.send_sms.secret", Ty::Secret),
    ("hooks.send_sms.timeout_ms", Ty::Int(100, 30_000)),
    ("hooks.before_user_created.url", Ty::Url),
    ("hooks.before_user_created.secret", Ty::Secret),
    ("hooks.before_user_created.timeout_ms", Ty::Int(100, 30_000)),
];

/// The settings of each social provider beside Google and GitHub (`<provider>.<field>`).
const PROVIDER_FIELDS: &[(&str, Ty)] = &[
    ("client_id", Ty::Text(512)),
    ("client_secret", Ty::Secret),
    ("url", Ty::Url),
    ("scopes", Ty::Text(1000)),
];
/// Apple's, beside those: the client secret is made from a key.
const APPLE_FIELDS: &[(&str, Ty)] = &[("team_id", Ty::Text(32)), ("key_id", Ty::Text(32)), ("private_key", Ty::P8)];

fn is_secret(t: Ty) -> bool {
    matches!(t, Ty::Secret | Ty::P8)
}

const PARTS: [(&str, usize); 3] = [("subject", 200), ("body", 2000), ("button", 60)];

/// The settings in force and the mailer they make.
pub(crate) struct Live {
    pub cfg: Arc<AuthConfig>,
    pub mailer: Arc<Mailer>,
    /// The rows they were made from (sealed secrets as stored), to see whether another instance changed them.
    rows: BTreeMap<String, String>,
}

impl Live {
    pub fn new(cfg: AuthConfig, words: Templates) -> Result<Live, String> {
        // what only makes sense together (a captcha and its secret, a hook and its signing secret)
        cfg.captcha.check()?;
        cfg.hooks.check()?;
        let mailer = Mailer::with_templates(&cfg.email, words)?;
        Ok(Live { cfg: Arc::new(cfg), mailer: Arc::new(mailer), rows: BTreeMap::new() })
    }
}

fn ty(name: &str) -> Option<Ty> {
    if let Some(rest) = name.strip_prefix("templates.") {
        let (kind, part) = rest.split_once('.')?;
        Kind::ALL.iter().find(|k| k.as_str() == kind)?;
        return PARTS.iter().find(|(p, _)| *p == part).map(|(_, n)| Ty::Text(*n));
    }
    if let Some(t) = FIELDS.iter().find(|(n, _)| *n == name).map(|(_, t)| *t) {
        return Some(t);
    }
    let (p, field) = name.split_once('.')?;
    if !fb_core::config::MORE_PROVIDERS.contains(&p) {
        return None;
    }
    let extra: &[(&str, Ty)] = if p == "apple" { APPLE_FIELDS } else { &[] };
    PROVIDER_FIELDS.iter().chain(extra).find(|(f, _)| *f == field).map(|(_, t)| *t)
}

/// Every setting's name, templates included.
fn names() -> Vec<String> {
    let mut v: Vec<String> = FIELDS.iter().map(|(n, _)| n.to_string()).collect();
    for p in fb_core::config::MORE_PROVIDERS {
        let extra: &[(&str, Ty)] = if *p == "apple" { APPLE_FIELDS } else { &[] };
        for (f, _) in PROVIDER_FIELDS.iter().chain(extra) {
            v.push(format!("{p}.{f}"));
        }
    }
    for k in Kind::ALL {
        for (p, _) in PARTS {
            v.push(format!("templates.{}.{p}", k.as_str()));
        }
    }
    v
}

/// A value the dashboard sent, checked for its setting (and tidied: trimmed, lists without blanks).
fn check(name: &str, v: &Value) -> Result<Value, String> {
    let t = ty(name).ok_or_else(|| format!("{name} is not a setting the dashboard can change"))?;
    let want = |what: &str| format!("{name}: {what}");
    Ok(match t {
        Ty::Bool => Value::Bool(v.as_bool().ok_or_else(|| want("true or false"))?),
        Ty::Int(lo, hi) => {
            let n = v.as_u64().ok_or_else(|| want("a whole number"))?;
            if n < lo || n > hi {
                return Err(want(&format!("from {lo} to {hi}")));
            }
            json!(n)
        }
        Ty::Life => {
            let n = match v {
                Value::String(s) => fb_core::config::parse_ttl(s),
                _ => v.as_u64(),
            }
            .ok_or_else(|| want("a number of seconds, or \"never\""))?;
            if n > fb_core::config::MAX_SESSION_TTL_S {
                return Err(want(&format!("at most {} seconds (0: never)", fb_core::config::MAX_SESSION_TTL_S)));
            }
            json!(n)
        }
        Ty::Secret => Value::String(v.as_str().ok_or_else(|| want("text"))?.to_string()),
        Ty::P8 => {
            let s = v.as_str().ok_or_else(|| want("the .p8 key's text"))?.trim();
            if !s.is_empty() && !crate::jwt::p8_ok(s) {
                return Err(want("the .p8 file's text (-----BEGIN PRIVATE KEY----- ...), an EC P-256 key"));
            }
            Value::String(s.to_string())
        }
        Ty::Sms => {
            let s = v.as_str().ok_or_else(|| want("text"))?.trim();
            if !fb_core::config::SMS_PROVIDERS.contains(&s) {
                return Err(want(&fb_core::config::SMS_PROVIDERS.join(", ")));
            }
            Value::String(s.to_string())
        }
        Ty::TestOtp => {
            let s = v.as_str().ok_or_else(|| want("number=code pairs"))?.trim();
            crate::phone::test_codes(s).map_err(|e| want(&e))?;
            Value::String(s.to_string())
        }
        Ty::Text(max) => {
            let s = v.as_str().ok_or_else(|| want("text"))?.trim().to_string();
            if s.chars().count() > max {
                return Err(want(&format!("at most {max} characters")));
            }
            if name.ends_with(".subject") && s.contains(['\r', '\n']) {
                return Err(want("one line"));
            }
            Value::String(s)
        }
        Ty::Url => {
            let s = v.as_str().ok_or_else(|| want("a URL"))?.trim();
            if !s.is_empty() {
                web_url(s).map_err(|e| want(&e))?;
            }
            Value::String(s.to_string())
        }
        Ty::Urls | Ty::Origins => {
            let list = v.as_array().ok_or_else(|| want("a list"))?;
            let mut out = vec![];
            for x in list {
                let s = x.as_str().ok_or_else(|| want("a list of URLs"))?.trim();
                let s = if t == Ty::Origins { s.trim_end_matches('/') } else { s };
                if s.is_empty() {
                    continue;
                }
                let u = web_url(s).map_err(|e| want(&e))?;
                if t == Ty::Origins && u.origin().ascii_serialization() != s.to_ascii_lowercase() {
                    return Err(want(&format!("{s} is not an origin: scheme, host and port only, like https://app.example.com")));
                }
                out.push(Value::String(s.to_string()));
            }
            if out.len() > 100 {
                return Err(want("at most 100"));
            }
            Value::Array(out)
        }
        Ty::Mode => {
            let s = v.as_str().ok_or_else(|| want("log, smtp or off"))?;
            match s {
                "log" | "smtp" | "off" | "file" => Value::String(s.into()),
                _ => return Err(want("log, smtp or off")),
            }
        }
        Ty::Captcha => {
            let s = v.as_str().ok_or_else(|| want("hcaptcha, turnstile, or \"\" for none"))?.trim().to_ascii_lowercase();
            match s.as_str() {
                "" | "hcaptcha" | "turnstile" => Value::String(s),
                _ => return Err(want("hcaptcha, turnstile, or \"\" for none")),
            }
        }
        Ty::Tls => {
            let s = v.as_str().ok_or_else(|| want("starttls, tls or none"))?;
            match s {
                "starttls" | "tls" | "none" => Value::String(s.into()),
                _ => return Err(want("starttls, tls or none")),
            }
        }
    })
}

fn web_url(s: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(s).map_err(|_| format!("{s} is not a URL"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err(format!("{s} is not an http or https URL"));
    }
    Ok(u)
}

/// The file's settings with `over` on top (plain values, secrets opened), and the templates among them.
fn build(file: &AuthConfig, over: &BTreeMap<String, Value>) -> Result<(AuthConfig, Templates), String> {
    let mut v = serde_json::to_value(file).map_err(|e| e.to_string())?;
    let mut words = Templates::new();
    for (name, val) in over {
        if let Some(rest) = name.strip_prefix("templates.") {
            if let Some(s) = val.as_str() {
                words.insert(rest.to_string(), s.to_string());
            }
            continue;
        }
        let mut at = &mut v;
        let parts: Vec<&str> = name.split('.').collect();
        for p in &parts[..parts.len() - 1] {
            at = at.get_mut(*p).ok_or_else(|| format!("no setting {name}"))?;
        }
        let last = parts[parts.len() - 1];
        // "" is no site URL at all
        // "" is none, for a setting that may be absent
        let optional = name == "site_url" || ty(name) == Some(Ty::Url) || name.ends_with(".scopes");
        let val = if optional && val.as_str() == Some("") { Value::Null } else { val.clone() };
        at.as_object_mut().ok_or_else(|| format!("no setting {name}"))?.insert(last.to_string(), val);
    }
    let cfg: AuthConfig = serde_json::from_value(v).map_err(|e| e.to_string())?;
    Ok((cfg, words))
}

/// The value at `name` in a config (or the default words for a template).
fn value_of(cfg: &AuthConfig, words: &Templates, name: &str) -> Value {
    if let Some(rest) = name.strip_prefix("templates.") {
        if let Some(w) = words.get(rest) {
            return Value::String(w.clone());
        }
        let (kind, part) = rest.split_once('.').unwrap_or_default();
        let k = Kind::ALL.into_iter().find(|k| k.as_str() == kind).unwrap_or(Kind::Verify);
        let (s, b, x) = k.words();
        return Value::String(match part { "subject" => s, "body" => b, _ => x }.to_string());
    }
    let v = serde_json::to_value(cfg).unwrap_or_default();
    let mut at = &v;
    for p in name.split('.') {
        at = at.get(p).unwrap_or(&Value::Null);
    }
    at.clone()
}

/// The saved rows, secrets opened. A row that no longer opens (the instance's key changed) is left out, said why.
async fn rows(auth: &Auth) -> Res<(BTreeMap<String, String>, BTreeMap<String, Value>)> {
    let c = auth.db().conn().await?;
    let rs = c.query("select name, value from auth.settings", &[]).await?;
    let mut raw = BTreeMap::new();
    let mut open = BTreeMap::new();
    for r in rs {
        let (name, text): (String, String) = (r.get(0), r.get(1));
        raw.insert(name.clone(), text.clone());
        let Some(t) = ty(&name) else { continue };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let v = if is_secret(t) {
            match v.as_str().and_then(|s| auth.sealer().open(s)).and_then(|b| String::from_utf8(b).ok()) {
                Some(s) => Value::String(s),
                None => {
                    tracing::warn!("the saved auth setting {name} can't be opened with this instance's key: the file's is used");
                    continue;
                }
            }
        } else {
            v
        };
        open.insert(name, v);
    }
    Ok((raw, open))
}

fn make(auth: &Auth, raw: BTreeMap<String, String>, over: &BTreeMap<String, Value>) -> Result<Live, String> {
    let (cfg, words) = build(auth.file_cfg(), over)?;
    let mut live = Live::new(cfg, words)?;
    live.rows = raw;
    Ok(live)
}

/// Puts the saved settings in force (at start).
pub(crate) async fn load(auth: &Auth) -> Res<()> {
    let (raw, over) = rows(auth).await?;
    match make(auth, raw, &over) {
        Ok(l) => auth.set_live(l),
        // a saved setting the server can't use (an SMTP host it can't resolve now) must not stop it starting
        Err(e) => tracing::warn!("the dashboard's auth settings don't work ({e}): using the file's"),
    }
    Ok(())
}

/// Takes up settings another instance saved.
pub(crate) async fn refresh(auth: &Auth) -> Res<()> {
    let (raw, over) = rows(auth).await?;
    let same = auth.inner.live.read().unwrap_or_else(|e| e.into_inner()).rows == raw;
    if !same {
        match make(auth, raw, &over) {
            Ok(l) => auth.set_live(l),
            Err(e) => tracing::warn!("the dashboard's auth settings don't work ({e}): keeping the ones in force"),
        }
    }
    Ok(())
}

pub(crate) fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/admin/settings"), get(read).patch(change))
        .route(&format!("{PREFIX}/admin/settings/test-email"), post(test_email))
        .with_state(auth)
}

async fn answer(auth: &Auth) -> Res<Value> {
    let (_, over) = rows(auth).await?;
    let cfg = auth.cfg();
    let (_, words_now) = build(auth.file_cfg(), &over).unwrap_or_default();
    let file = auth.file_cfg();
    let none = Templates::new();
    let mut out = Map::new();
    for name in names() {
        let secret = ty(&name).is_some_and(is_secret);
        let now = value_of(&cfg, &words_now, &name);
        let was = value_of(file, &none, &name);
        let mut e = json!({ "set": over.contains_key(&name) });
        if secret {
            e["secret"] = true.into();
            e["has"] = now.as_str().is_some_and(|s| !s.trim().is_empty()).into();
            e["file_has"] = was.as_str().is_some_and(|s| !s.trim().is_empty()).into();
        } else {
            e["value"] = now;
            e["file"] = was;
        }
        out.insert(name, e);
    }
    let base = auth.issuer();
    let mut callbacks = Map::new();
    let mut on = Map::new();
    for p in crate::providers::ids() {
        callbacks.insert(p.into(), json!(format!("{base}/callback/{p}")));
        on.insert(p.into(), json!(crate::social::on(&cfg, p)));
    }
    let sp = crate::sso::sp(auth);
    Ok(json!({
        "settings": out,
        "external_url": base.trim_end_matches(PREFIX),
        "callbacks": callbacks,
        "providers_on": on,
        "email_on": auth.emails_on(),
        "google_on": crate::social::on(&cfg, "google"),
        "github_on": crate::social::on(&cfg, "github"),
        "phone_on": cfg.phone.enabled,
        "sms_ready": if cfg.hooks.send_sms.on() { None } else { crate::sms::check(&cfg.phone).err() },
        "saml": { "entity_id": sp.entity_id, "acs_url": sp.acs, "metadata_url": sp.entity_id },
        "oidc_redirect_uri": format!("{base}/sso/oidc/callback"),
        "captcha_on": cfg.captcha.on(),
        "hooks_on": {
            "custom_access_token": cfg.hooks.custom_access_token.on(),
            "send_email": cfg.hooks.send_email.on(),
            "send_sms": cfg.hooks.send_sms.on(),
            "before_user_created": cfg.hooks.before_user_created.on(),
        },
    }))
}

/// `GET /admin/settings`.
async fn read(State(auth): State<Auth>, h: HeaderMap) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    Ok(Json(answer(&auth).await?))
}

/// `PATCH /admin/settings {"<name>": value | null}`.
async fn change(State(auth): State<Auth>, h: HeaderMap, Json(body): Json<Value>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let body = body.as_object().ok_or_else(|| Fail::bad("send an object of settings: {\"signups\": false}"))?;
    if body.is_empty() {
        return Err(Fail::bad("no settings to change"));
    }
    let mut set: BTreeMap<String, Value> = BTreeMap::new();
    let mut reset: Vec<String> = vec![];
    for (k, v) in body {
        if v.is_null() {
            ty(k).ok_or_else(|| Fail::bad(format!("{k} is not a setting the dashboard can change")))?;
            reset.push(k.clone());
        } else {
            set.insert(k.clone(), check(k, v).map_err(Fail::bad)?);
        }
    }
    let (_, mut over) = rows(&auth).await?;
    for k in &reset {
        over.remove(k);
    }
    over.extend(set.clone());
    // build what would be in force first: a mail server that can't be set up refuses the change, nothing saved
    let (cfg, words) = build(auth.file_cfg(), &over).map_err(Fail::bad)?;
    Live::new(cfg, words).map_err(Fail::bad)?;
    let mut c = auth.db().conn().await?;
    let tx = c.transaction().await?;
    let t = now();
    for k in reset.iter().chain(set.keys()) {
        tx.execute("delete from auth.settings where name = $1", &[k]).await?;
    }
    for (k, v) in &set {
        let text = if ty(k).is_some_and(is_secret) {
            Value::String(auth.sealer().seal(v.as_str().unwrap_or_default().as_bytes())).to_string()
        } else {
            v.to_string()
        };
        tx.execute("insert into auth.settings (name, value, updated_at) values ($1, $2, $3)", &[k, &text, &t]).await?;
    }
    tx.commit().await?;
    let (raw, over) = rows(&auth).await?;
    auth.set_live(make(&auth, raw, &over).map_err(Fail::bad)?);
    let names: Vec<&String> = reset.iter().chain(set.keys()).collect();
    tracing::info!(?names, "auth settings changed from the dashboard");
    Ok(Json(answer(&auth).await?))
}

/// `POST /admin/settings/test-email {"to"}`.
async fn test_email(State(auth): State<Auth>, h: HeaderMap, Json(body): Json<Value>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let to = body["to"].as_str().map(str::trim).filter(|s| s.contains('@')).ok_or_else(|| Fail::bad("to: an email address"))?;
    let link = format!("{}/dashboard/auth/settings/", auth.issuer().trim_end_matches(PREFIX));
    auth.mailer().test(to, &link).await?;
    Ok(Json(json!({ "sent": true, "to": to })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_values() {
        assert_eq!(check("signups", &json!(false)).unwrap(), json!(false));
        assert!(check("signups", &json!("no")).is_err());
        assert!(check("access_ttl_s", &json!(10)).is_err());
        assert_eq!(check("access_ttl_s", &json!(900)).unwrap(), json!(900));
        assert_eq!(check("session_ttl_s", &json!("never")).unwrap(), json!(0));
        assert_eq!(check("session_ttl_s", &json!(86_400)).unwrap(), json!(86_400));
        assert_eq!(check("inactivity_ttl_s", &json!(0)).unwrap(), json!(0));
        assert!(check("inactivity_ttl_s", &json!(-5)).is_err());
        assert!(check("session_ttl_s", &json!("later")).is_err());
        assert!(check("session_ttl_s", &json!(u64::MAX)).is_err());
        assert!(check("site_url", &json!("ftp://x")).is_err());
        assert_eq!(check("site_url", &json!(" ")).unwrap(), json!(""));
        assert_eq!(check("origins", &json!(["https://a.test/", ""])).unwrap(), json!(["https://a.test"]));
        assert!(check("origins", &json!(["https://a.test/path"])).is_err());
        assert!(check("email.mode", &json!("pigeon")).is_err());
        assert!(check("templates.magic.subject", &json!("two\nlines")).is_err());
        assert!(check("templates.nope.subject", &json!("x")).is_err());
        assert!(check("external_url", &json!("https://x.test")).is_err(), "the issuer is not the dashboard's");
        assert_eq!(check("google.client_secret", &json!(" s ")).unwrap(), json!(" s "), "secrets are kept as sent");
    }

    #[test]
    fn builds_over_the_file() {
        let file = AuthConfig::default();
        let mut over = BTreeMap::new();
        over.insert("signups".to_string(), json!(false));
        over.insert("email.smtp_port".to_string(), json!(2525));
        over.insert("google.client_id".to_string(), json!("gid"));
        over.insert("site_url".to_string(), json!(""));
        over.insert("templates.magic.subject".to_string(), json!("Come in"));
        let (cfg, words) = build(&file, &over).unwrap();
        assert!(!cfg.signups);
        assert_eq!(cfg.email.smtp_port, 2525);
        assert_eq!(cfg.google.client_id, "gid");
        assert_eq!(cfg.site_url, None);
        assert_eq!(words.get("magic.subject").map(String::as_str), Some("Come in"));
        assert_eq!(value_of(&cfg, &words, "templates.magic.subject"), json!("Come in"));
        assert_eq!(value_of(&cfg, &words, "templates.reset.button"), json!("Choose a new password"));
        assert_eq!(names().len(), FIELDS.len() + 4 * fb_core::config::MORE_PROVIDERS.len() + 3 + 12);
        over.insert("gitlab.url".to_string(), json!(""));
        over.insert("gitlab.client_id".to_string(), json!("gl"));
        over.insert("phone.provider".to_string(), json!("vonage"));
        let (cfg, _) = build(&file, &over).unwrap();
        assert_eq!(cfg.gitlab.url, None, "\"\" is no URL");
        assert_eq!(cfg.gitlab.client_id, "gl");
        assert_eq!(cfg.phone.provider, "vonage");
    }

    #[test]
    fn provider_and_phone_settings() {
        assert_eq!(ty("azure.client_secret"), Some(Ty::Secret));
        assert_eq!(ty("apple.private_key"), Some(Ty::P8));
        assert_eq!(ty("azure.private_key"), None, "only Apple has a key");
        assert_eq!(ty("google.url"), None);
        assert!(check("phone.provider", &json!("pigeon")).is_err());
        assert_eq!(check("phone.provider", &json!("twilio")).unwrap(), json!("twilio"));
        assert!(check("phone.test_otp", &json!("15550001111=12")).is_err());
        assert!(check("phone.test_otp", &json!("15550001111=123456")).is_ok());
        assert!(check("apple.private_key", &json!("not a key")).is_err());
        assert_eq!(check("apple.private_key", &json!("")).unwrap(), json!(""));
        assert!(check("keycloak.url", &json!("ftp://kc")).is_err());
    }
}
