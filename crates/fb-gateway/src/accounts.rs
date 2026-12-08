//! People's own accounts (`/gateway/v1/accounts`): a person links their Google, Microsoft, GitHub or Slack account
//! (or one at any OAuth 2 server) through an OAuth connection the admin set up, and Forkbase keeps its tokens, sealed.
//!
//! - **Link:** `link` checks the scopes against the app's, and returns the provider's consent URL with PKCE and a
//!   sealed `state` (the person, the provider, the scopes, where to go back to, the PKCE verifier, an expiry 10
//!   minutes out). Nothing is stored until the callback.
//! - **Callback:** `callback` opens the state (once: its nonce is kept until it would have expired), exchanges the
//!   code, reads the account's identity and the scopes the provider granted (from the provider, not from the
//!   request), stores the tokens sealed, and sends the person back.
//! - **Use:** `access` gives a token that is good now, refreshing it first when it expires within a minute. One
//!   caller refreshes (`refreshing_until` is a lock); the others wait for its tokens. A refresh the provider refuses
//!   marks the account `needs_relink`.
//! - **Unlink:** `unlink` revokes at the provider where it can, then deletes.
//!
//! A token is never returned, logged or put in an event. Every request to a provider goes through the gateway's
//! address checks, and redirects are never followed.

use crate::connections::{Conn, Connections, OAUTH_KINDS};
use crate::net;
use fb_agents::{Fail, Res};
use fb_auth::keys::{Sealer, s256};
use fb_db::Db;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

/// How long a link (its consent URL) works.
const STATE_TTL_MS: i64 = 10 * 60_000;
/// A token this close to its expiry is refreshed before it is used.
const EARLY_MS: i64 = 60_000;
/// How long a refresh may hold the lock before another caller takes over.
const LOCK_MS: i64 = 30_000;
pub(crate) const TIMEOUT: Duration = Duration::from_secs(15);

/// The scopes a provider adds for the account's identity: never asked for, never shown.
const IDENTITY: [&str; 5] = ["openid", "email", "profile", "offline_access", "User.Read"];

/// Where a provider's OAuth app talks to.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub auth: String,
    pub token: String,
    pub api: String,
    pub userinfo: Option<String>,
    pub revoke: Option<String>,
    pkce: bool,
    /// How scopes are joined in the consent URL (and split in the token's answer).
    sep: &'static str,
    /// The consent URL's scope parameter (`user_scope` at Slack).
    scope_param: &'static str,
    /// Scopes always asked for (the account's identity, a refresh token).
    fixed: &'static [&'static str],
    /// Other parameters of the consent URL.
    extra: &'static [(&'static str, &'static str)],
}

impl Endpoints {
    /// The endpoints of OAuth connection `c`: its kind's, or the ones it names.
    pub fn of(c: &Conn) -> Result<Endpoints, String> {
        let m = |k: &str| c.meta_str(k).map(|s| s.trim_end_matches('/').to_string());
        let api_or = |d: &str| m("api_base_url").unwrap_or_else(|| d.to_string());
        let e = match c.kind.as_str() {
            "oauth_google" => Endpoints {
                auth: m("auth_url").unwrap_or_else(|| "https://accounts.google.com/o/oauth2/v2/auth".into()),
                token: m("token_url").unwrap_or_else(|| "https://oauth2.googleapis.com/token".into()),
                api: api_or("https://www.googleapis.com"),
                userinfo: Some(m("userinfo_url").unwrap_or_else(|| "https://openidconnect.googleapis.com/v1/userinfo".into())),
                revoke: Some(m("revoke_url").unwrap_or_else(|| "https://oauth2.googleapis.com/revoke".into())),
                pkce: true,
                sep: " ",
                scope_param: "scope",
                fixed: &["openid", "email"],
                extra: &[("access_type", "offline"), ("prompt", "consent"), ("include_granted_scopes", "true")],
            },
            "oauth_microsoft" => {
                let tenant = c.meta_str("tenant").unwrap_or("common");
                if !tenant.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.') {
                    return Err(format!("meta.tenant {tenant:?} isn't a tenant (common, organizations, consumers, or an id or domain)"));
                }
                let login = format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0");
                Endpoints {
                    auth: m("auth_url").unwrap_or_else(|| format!("{login}/authorize")),
                    token: m("token_url").unwrap_or_else(|| format!("{login}/token")),
                    api: api_or("https://graph.microsoft.com"),
                    userinfo: Some(m("userinfo_url").unwrap_or_else(|| "https://graph.microsoft.com/oidc/userinfo".into())),
                    // Microsoft has no revocation endpoint for one grant
                    revoke: None,
                    pkce: true,
                    sep: " ",
                    scope_param: "scope",
                    fixed: &["openid", "email", "offline_access"],
                    extra: &[],
                }
            }
            "oauth_github" => {
                let api = api_or("https://api.github.com");
                let client_id = c.meta_str("client_id").unwrap_or_default();
                Endpoints {
                    auth: m("auth_url").unwrap_or_else(|| "https://github.com/login/oauth/authorize".into()),
                    token: m("token_url").unwrap_or_else(|| "https://github.com/login/oauth/access_token".into()),
                    userinfo: Some(m("userinfo_url").unwrap_or_else(|| format!("{api}/user"))),
                    revoke: Some(m("revoke_url").unwrap_or_else(|| format!("{api}/applications/{client_id}/grant"))),
                    api,
                    pkce: true,
                    sep: " ",
                    scope_param: "scope",
                    fixed: &[],
                    extra: &[],
                }
            }
            "oauth_slack" => {
                let api = api_or("https://slack.com/api");
                Endpoints {
                    auth: m("auth_url").unwrap_or_else(|| "https://slack.com/oauth/v2/authorize".into()),
                    token: m("token_url").unwrap_or_else(|| format!("{api}/oauth.v2.access")),
                    userinfo: Some(format!("{api}/auth.test")),
                    revoke: Some(format!("{api}/auth.revoke")),
                    api,
                    pkce: false,
                    sep: ",",
                    scope_param: "user_scope",
                    fixed: &[],
                    extra: &[],
                }
            }
            "oauth2" => Endpoints {
                auth: m("auth_url").ok_or("meta.auth_url is missing")?,
                token: m("token_url").ok_or("meta.token_url is missing")?,
                api: m("api_base_url").ok_or("meta.api_base_url is missing")?,
                userinfo: m("userinfo_url"),
                revoke: m("revoke_url"),
                pkce: c.meta["pkce"] != false,
                sep: " ",
                scope_param: "scope",
                fixed: &[],
                extra: &[],
            },
            k => return Err(format!("a {k} connection isn't an OAuth app ({})", OAUTH_KINDS.join(", "))),
        };
        Ok(e)
    }
}

/// The scopes the app lets a person grant.
fn app_scopes(c: &Conn) -> Vec<String> {
    let key = if c.kind == "oauth_slack" { "user_scopes" } else { "scopes" };
    c.meta[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// A scope as the provider names it in a consent URL (Google's short names get their URL).
fn full_scope(kind: &str, s: &str) -> String {
    if kind == "oauth_google" && !s.contains("://") && !IDENTITY.contains(&s) {
        format!("https://www.googleapis.com/auth/{s}")
    } else {
        s.to_string()
    }
}

/// A scope as it is shown and compared: the provider's URL prefix taken off.
fn short_scope(s: &str) -> String {
    for p in ["https://www.googleapis.com/auth/", "https://graph.microsoft.com/"] {
        if let Some(rest) = s.strip_prefix(p) {
            return rest.to_string();
        }
    }
    s.to_string()
}

/// The scopes in a token's answer, short, without the identity ones.
fn granted(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in text.split(|c: char| c == ' ' || c == ',').filter(|s| !s.is_empty()).map(short_scope) {
        if !IDENTITY.contains(&s.as_str()) && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// What the browser comes back with: `?code=&state=` or `?error=&state=`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct Back {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

/// The confirm page's form, posted back to the callback.
#[derive(Debug, serde::Deserialize)]
pub struct Confirm {
    pub confirm: String,
    pub answer: Option<String>,
}

/// What the callback answers: a redirect to the app's page (with the account kept, when it was), or the page asking
/// the person to confirm whose account this is.
pub enum Next {
    Redirect(String, Option<Value>),
    Confirm(String),
}

/// How long the confirm page's form works.
const CONFIRM_TTL_MS: i64 = 5 * 60_000;

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// The page that asks before an account is kept: whose account it is and which person it goes to. A link started by
/// someone else (a consent URL sent to a victim) shows the victim a stranger's name here.
fn confirm_page(provider: &str, account: &str, person: &str, scopes: &[String], sealed: &str, action: &str) -> String {
    let e = html_escape;
    let scopes = if scopes.is_empty() { String::new() } else { format!("<p class=s>It may: {}</p>", e(&scopes.join(", "))) };
    let account = if account.is_empty() { format!("your {provider} account") } else { format!("the {provider} account <b>{}</b>", e(account)) };
    format!(
        "<!doctype html><html><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\">\
<title>Link your account</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#222}}\
.s{{color:#666;font-size:14px}}button{{font:inherit;padding:.5rem 1rem;margin-right:.5rem;border-radius:6px;border:1px solid #888;background:#fff}}\
button[value=yes]{{background:#222;color:#fff;border-color:#222}}</style></head><body>\
<h1>Link this account?</h1><p>Link {account} to <b>{}</b>.</p>{scopes}\
<p class=s>Only continue if <b>{}</b> is you and you started this link. If not, cancel.</p>\
<form method=post action=\"{}\"><input type=hidden name=confirm value=\"{}\">\
<button name=answer value=yes>Link</button><button name=answer value=no>Cancel</button></form></body></html>",
        e(person),
        e(person),
        e(action),
        e(sealed),
        account = account,
        scopes = scopes,
    )
}

/// The tokens of an account, as they are sealed.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Tokens {
    access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh: Option<String>,
}

/// The accounts store. Cheap to clone.
#[derive(Clone)]
pub struct Accounts {
    pub(crate) db: Db,
    pub(crate) connections: Connections,
    /// Seals the tokens.
    tokens: Sealer,
    /// Seals a link's state.
    states: Sealer,
    /// `gateway.account_calls_per_minute` (0: no limit) and `account_max_read_bytes`.
    pub(crate) per_minute: u32,
    pub(crate) read_max: usize,
    /// This minute's calls, per person and provider: (the minute, the calls in it).
    pub(crate) calls: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<(String, String), (i64, u32)>>>,
}

/// An account's token, ready to use, and the connection it goes through.
pub struct Access {
    pub conn: Conn,
    pub endpoints: Endpoints,
    pub token: String,
}

/// A refusal from a provider, its words cut short (never a token: the providers' error answers don't hold one).
pub(crate) fn provider_fail(what: &str, detail: impl std::fmt::Display) -> Fail {
    let mut d = detail.to_string();
    d.truncate(300);
    Fail::new(axum::http::StatusCode::BAD_GATEWAY, "provider", format!("{what}: {d}"))
}

/// An error code safe to put in a URL: lowercase letters, digits and _.
fn code_word(s: &str) -> String {
    let w: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect();
    if w.is_empty() { "error".into() } else { w.to_ascii_lowercase() }
}

/// `to` with these query parameters added.
fn with_query(to: &str, pairs: &[(&str, &str)]) -> String {
    match url::Url::parse(to) {
        Ok(mut u) => {
            {
                let mut q = u.query_pairs_mut();
                for (k, v) in pairs {
                    q.append_pair(k, v);
                }
            }
            u.to_string()
        }
        Err(_) => to.to_string(),
    }
}

impl Accounts {
    pub fn new(db: Db, connections: Connections, secret: &str, cfg: &fb_core::GatewayConfig) -> Accounts {
        Accounts {
            db,
            connections,
            tokens: Sealer::from_secret(&format!("{secret}:gateway-accounts")),
            states: Sealer::from_secret(&format!("{secret}:gateway-account-state")),
            per_minute: cfg.account_calls_per_minute,
            read_max: cfg.account_max_read_bytes,
            calls: Default::default(),
        }
    }

    /// OAuth connection `name`, opened.
    async fn app(&self, name: &str) -> Res<Conn> {
        let c = self.connections.get(name).await?.ok_or_else(|| Fail::not_found(format!("there is no connection {name}")))?;
        if !OAUTH_KINDS.contains(&c.kind.as_str()) {
            return Err(Fail::bad(format!(
                "connection {name} is a {} connection: accounts link through an OAuth app ({})",
                c.kind,
                OAUTH_KINDS.join(", ")
            )));
        }
        Ok(c)
    }

    async fn client(&self, conn: &Conn, u: &str) -> Res<(reqwest::Client, url::Url)> {
        let url = url::Url::parse(u).map_err(|e| Fail::internal(format!("{u}: {e}")))?;
        let client = net::client_for(&url, self.connections.allow_private(conn), TIMEOUT).await.map_err(|e| provider_fail("can't reach the provider", e))?;
        Ok((client, url))
    }

    /// `POST /accounts/link`: the provider's consent URL for `user` to link an account at `provider` with `scopes`
    /// (default: all the app's), coming back through `callback` and then to `redirect`.
    pub async fn link(&self, user: &str, provider: &str, scopes: Option<&Value>, redirect: &str, callback: &str) -> Res<Value> {
        let conn = self.app(provider).await?;
        let ep = Endpoints::of(&conn).map_err(Fail::bad)?;
        let allowed = app_scopes(&conn);
        let asked: Vec<String> = match scopes {
            None | Some(Value::Null) => allowed.clone(),
            Some(Value::Array(a)) => {
                let mut out: Vec<String> = vec![];
                for x in a {
                    let s = x.as_str().filter(|s| !s.is_empty() && s.len() <= 300 && !s.contains([' ', ','])).ok_or_else(|| Fail::bad("scopes: a list of scopes, each without spaces or commas"))?;
                    if !out.iter().any(|o| o == s) {
                        out.push(s.to_string());
                    }
                }
                out
            }
            Some(_) => return Err(Fail::bad("scopes: a list of scopes")),
        };
        if let Some(bad) = asked.iter().find(|s| !allowed.contains(s)) {
            let list = if allowed.is_empty() { "none: set its scopes".to_string() } else { allowed.join(", ") };
            return Err(Fail::bad(format!("scope {bad} isn't one the {provider} app allows (its scopes: {list})")).with(json!({ "allowed": allowed })));
        }
        let verifier = fb_core::token("");
        let nonce = fb_core::token("");
        let expires = crate::now_ms() + STATE_TTL_MS;
        let state = self.states.seal(
            json!({ "u": user, "p": provider, "s": asked, "r": redirect, "c": callback, "v": verifier, "n": nonce, "e": expires }).to_string().as_bytes(),
        );
        let client_id = conn.meta_str("client_id").unwrap_or_default();
        let mut words: Vec<String> = ep.fixed.iter().map(|s| s.to_string()).collect();
        for s in &asked {
            let f = full_scope(&conn.kind, s);
            if !words.contains(&f) {
                words.push(f);
            }
        }
        let mut u = url::Url::parse(&ep.auth).map_err(|e| Fail::internal(format!("auth_url: {e}")))?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("response_type", "code").append_pair("client_id", client_id).append_pair("redirect_uri", callback);
            if !words.is_empty() {
                q.append_pair(ep.scope_param, &words.join(ep.sep));
            }
            q.append_pair("state", &state);
            if ep.pkce {
                q.append_pair("code_challenge", &s256(&verifier)).append_pair("code_challenge_method", "S256");
            }
            for (k, v) in ep.extra {
                q.append_pair(k, v);
            }
        }
        Ok(json!({ "url": u.to_string(), "provider": provider, "scopes": asked, "expires_at": expires }))
    }

    /// `GET /accounts/callback`: where to send the browser next. An error before the state is known is a refusal; one
    /// after goes back to the app's page as `?error=&error_description=`. A good code is exchanged, then the person is
    /// asked to confirm (`Next::Confirm`) before the account is kept: the state proves who started the link, not that
    /// the browser finishing it is theirs.
    pub async fn callback(&self, back: &Back, action: &str) -> Res<Next> {
        let st = back
            .state
            .as_deref()
            .and_then(|s| self.states.open(s))
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(|v| v["k"].is_null())
            .ok_or_else(|| Fail::bad("this link's state isn't one this server made: start the link again"))?;
        let redirect = st["r"].as_str().unwrap_or_default().to_string();
        let fail = |code: &str, words: &str| -> Next { Next::Redirect(with_query(&redirect, &[("error", &code_word(code)), ("error_description", words)]), None) };
        let expires = st["e"].as_i64().unwrap_or(0);
        if expires < crate::now_ms() {
            return Ok(fail("expired", "the link took more than 10 minutes: start it again"));
        }
        if !self.once(st["n"].as_str().unwrap_or_default(), expires).await? {
            return Ok(fail("state_used", "this link was already used: start it again"));
        }
        if let Some(e) = &back.error {
            return Ok(fail(e, "the provider didn't grant access"));
        }
        let Some(code) = back.code.as_deref().filter(|c| !c.is_empty()) else {
            return Ok(fail("no_code", "the provider sent no code"));
        };
        let (user, provider) = (st["u"].as_str().unwrap_or_default(), st["p"].as_str().unwrap_or_default());
        let asked: Vec<String> = st["s"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        let got = match self.exchange(provider, &asked, code, st["c"].as_str().unwrap_or_default(), st["v"].as_str().unwrap_or_default()).await {
            Ok(g) => g,
            Err(f) => {
                // the details stay in the log: the redirect lands in the browser's history and the app's logs
                tracing::warn!(provider, code = f.code, error = %f.message, "linking an account failed");
                return Ok(fail(f.code, "linking the account failed: the server's log says why"));
            }
        };
        let person = self.person_name(user).await;
        let shown_scopes: Vec<String> = got["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        let account = got["account"].as_str().unwrap_or_default().to_string();
        let sealed = self.states.seal(
            json!({ "k": "confirm", "u": user, "p": provider, "g": got, "r": redirect, "n": fb_core::token(""), "e": crate::now_ms() + CONFIRM_TTL_MS })
                .to_string()
                .as_bytes(),
        );
        Ok(Next::Confirm(confirm_page(provider, &account, &person, &shown_scopes, &sealed, action)))
    }

    /// `POST /accounts/callback`: the confirm page's answer. Yes keeps the account and goes back to the app's page.
    pub async fn confirm(&self, form: &Confirm) -> Res<Next> {
        let st = self
            .states
            .open(&form.confirm)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(|v| v["k"] == "confirm")
            .ok_or_else(|| Fail::bad("this form isn't one this server made: start the link again"))?;
        let redirect = st["r"].as_str().unwrap_or_default().to_string();
        let fail = |code: &str, words: &str| -> Next { Next::Redirect(with_query(&redirect, &[("error", code), ("error_description", words)]), None) };
        let expires = st["e"].as_i64().unwrap_or(0);
        if expires < crate::now_ms() {
            return Ok(fail("expired", "the page was open more than 5 minutes: start the link again"));
        }
        if !self.once(st["n"].as_str().unwrap_or_default(), expires).await? {
            return Ok(fail("state_used", "this link was already used: start it again"));
        }
        if form.answer.as_deref() != Some("yes") {
            return Ok(fail("cancelled", "the person cancelled the link"));
        }
        let (user, provider) = (st["u"].as_str().unwrap_or_default(), st["p"].as_str().unwrap_or_default());
        match self.keep(user, provider, &st["g"]).await {
            Ok(account) => {
                let to = with_query(&redirect, &[("account", account["id"].as_str().unwrap_or_default()), ("provider", provider)]);
                Ok(Next::Redirect(to, Some(account)))
            }
            Err(f) => {
                tracing::warn!(provider, code = f.code, error = %f.message, "keeping a linked account failed");
                Ok(fail("server_error", "keeping the account failed: the server's log says why"))
            }
        }
    }

    /// Takes `nonce` once (false: it was taken before), clearing the expired ones.
    async fn once(&self, nonce: &str, expires: i64) -> Res<bool> {
        let c = self.db.conn().await?;
        c.execute("delete from gateway.account_states where expires_at < $1", &[&crate::now_ms()]).await?;
        let n = c
            .execute("insert into gateway.account_states (nonce, expires_at) values ($1, $2) on conflict (nonce) do nothing", &[&nonce, &expires])
            .await?;
        Ok(n == 1)
    }

    /// The person's email (their id when they have none), for the confirm page.
    async fn person_name(&self, user: &str) -> String {
        let email = async {
            let c = self.db.conn().await.ok()?;
            let r = c.query_opt("select email from auth.users where id::text = $1", &[&user]).await.ok()??;
            r.get::<_, Option<String>>(0)
        }
        .await;
        email.filter(|e| !e.is_empty()).unwrap_or_else(|| user.to_string())
    }

    /// Exchanges the code and reads who the account is: `{subject, account, scopes, sealed, expires_at}`, the tokens
    /// sealed, nothing kept yet.
    async fn exchange(&self, provider: &str, asked: &[String], code: &str, callback: &str, verifier: &str) -> Res<Value> {
        let conn = self.app(provider).await?;
        let ep = Endpoints::of(&conn).map_err(Fail::bad)?;
        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", callback.to_string()),
            ("client_id", conn.meta_str("client_id").unwrap_or_default().to_string()),
            ("client_secret", conn.secret_str("client_secret").unwrap_or_default().to_string()),
        ];
        if ep.pkce {
            form.push(("code_verifier", verifier.to_string()));
        }
        let v = self.token_call(&conn, &ep, &form).await.map_err(|(_, f)| f)?;
        let t = if conn.kind == "oauth_slack" { v["authed_user"].clone() } else { v.clone() };
        let access = t["access_token"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| provider_fail("the token answer", "no access_token"))?;
        let tokens = Tokens { access: access.to_string(), refresh: t["refresh_token"].as_str().map(String::from) };
        let expires_at = t["expires_in"].as_i64().filter(|s| *s > 0).map(|s| crate::now_ms() + s * 1000);
        // the scopes the provider granted, read from its answer; one that doesn't say granted what was asked (RFC 6749)
        let scopes = match t["scope"].as_str() {
            Some(s) => granted(s),
            None => asked.to_vec(),
        };
        let (subject, account) = self.identity(&conn, &ep, access, &t).await?;
        let sealed = self.tokens.seal(serde_json::to_string(&tokens).unwrap_or_default().as_bytes());
        Ok(json!({ "subject": subject, "account": account, "scopes": scopes, "sealed": sealed, "expires_at": expires_at }))
    }

    /// Keeps an account `exchange` read, for `user`: the row as `show` gives it.
    async fn keep(&self, user: &str, provider: &str, got: &Value) -> Res<Value> {
        let subject = got["subject"].as_str().unwrap_or_default().to_string();
        let account = got["account"].as_str().unwrap_or_default().to_string();
        let sealed = got["sealed"].as_str().unwrap_or_default().to_string();
        let expires_at = got["expires_at"].as_i64();
        let scopes_json = got["scopes"].to_string();
        let now = crate::now_ms();
        let c = self.db.conn().await?;
        let n = c
            .execute(
                "update gateway.accounts set account = $4, scopes = $5, sealed = $6, expires_at = $7, status = 'ok', refreshing_until = null, \
                 updated_at = $8 where user_id = $1 and provider = $2 and subject = $3",
                &[&user, &provider, &subject, &account, &scopes_json, &sealed, &expires_at, &now],
            )
            .await?;
        if n == 0 {
            c.execute(
                "insert into gateway.accounts (id, user_id, provider, subject, account, scopes, sealed, expires_at, status, linked_at, updated_at) \
                 values ($1, $2, $3, $4, $5, $6, $7, $8, 'ok', $9, $9)",
                &[&fb_core::id("acct_"), &user, &provider, &subject, &account, &scopes_json, &sealed, &expires_at, &now],
            )
            .await?;
        }
        let rows = c
            .query(&format!("select {} from gateway.accounts where user_id = $1 and provider = $2 and subject = $3", Self::COLUMNS), &[&user, &provider, &subject])
            .await?;
        rows.first().map(Self::shown).ok_or_else(|| Fail::internal("the account wasn't kept"))
    }

    /// A call to the token endpoint, its JSON answer. The error says whether the provider refused (a 4xx or an
    /// OAuth error) or couldn't be asked.
    async fn token_call(&self, conn: &Conn, ep: &Endpoints, form: &[(&str, String)]) -> Result<Value, (bool, Fail)> {
        let (client, url) = self.client(conn, &ep.token).await.map_err(|f| (false, f))?;
        let res = client
            .post(url)
            .header("accept", "application/json")
            .form(form)
            .send()
            .await
            .map_err(|e| (false, provider_fail("the provider's token endpoint", crate::connections::net_words(&e))))?;
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let err = v["error"].as_str().map(String::from).or_else(|| (v["ok"] == false).then(|| "not_ok".to_string()));
        // the provider is busy or limiting: try again later, the grant is still good
        let busy = matches!(status.as_u16(), 408 | 425 | 429)
            || matches!(
                err.as_deref(),
                Some("temporarily_unavailable" | "slow_down" | "ratelimited" | "rate_limited" | "server_error" | "service_unavailable" | "request_timeout" | "internal_error" | "fatal_error")
            );
        if status.is_server_error() || busy {
            let words = err.clone().map(|e| code_word(&e)).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            return Err((false, provider_fail("the provider's token endpoint", words)));
        }
        if !status.is_success() || err.is_some() || v.is_null() {
            let words = err.unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            return Err((true, Fail::new(axum::http::StatusCode::BAD_GATEWAY, "provider_refused", format!("the provider refused: {}", code_word(&words)))));
        }
        Ok(v)
    }

    /// Who the account is: the provider's id for it, and an email or login to show.
    async fn identity(&self, conn: &Conn, ep: &Endpoints, access: &str, answer: &Value) -> Res<(String, String)> {
        let Some(info) = &ep.userinfo else {
            // an oauth2 server with no userinfo: one account per person and provider
            return Ok((String::new(), String::new()));
        };
        let (client, url) = self.client(conn, info).await?;
        let req = if conn.kind == "oauth_slack" { client.post(url) } else { client.get(url) };
        let res = req
            .bearer_auth(access)
            .header("accept", "application/json")
            .header("user-agent", "forkbase")
            .send()
            .await
            .map_err(|e| provider_fail("the provider's userinfo endpoint", crate::connections::net_words(&e)))?;
        let status = res.status();
        if !status.is_success() {
            return Err(provider_fail("the provider's userinfo endpoint", format!("HTTP {}", status.as_u16())));
        }
        let v: Value = res.json().await.map_err(|_| provider_fail("the provider's userinfo endpoint", "its answer isn't JSON"))?;
        let text = |k: &str| match &v[k] {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if conn.kind == "oauth_slack" {
            if v["ok"] != true {
                return Err(provider_fail("Slack's auth.test", v["error"].as_str().unwrap_or("not ok")));
            }
            let subject = text("user_id").or_else(|| answer["id"].as_str().map(String::from)).unwrap_or_default();
            let account = match (text("user"), text("team")) {
                (Some(u), Some(t)) => format!("{u}@{t}"),
                (u, _) => u.unwrap_or_default(),
            };
            return Ok((subject, account));
        }
        let subject = text("sub").or_else(|| text("id")).unwrap_or_default();
        let account = text("email").or_else(|| text("preferred_username")).or_else(|| text("login")).or_else(|| text("name")).unwrap_or_default();
        if subject.is_empty() {
            return Err(provider_fail("the provider's userinfo endpoint", "no sub or id for the account"));
        }
        Ok((subject, account))
    }

    const COLUMNS: &str = "id, user_id, provider, account, scopes, status, linked_at, last_used_at, expires_at";

    /// An account as reads show it: never a token.
    fn shown(r: &tokio_postgres::Row) -> Value {
        json!({
            "id": r.get::<_, String>(0), "user_id": r.get::<_, String>(1), "provider": r.get::<_, String>(2),
            "account": r.get::<_, String>(3),
            "scopes": serde_json::from_str::<Value>(&r.get::<_, String>(4)).unwrap_or_else(|_| json!([])),
            "status": r.get::<_, String>(5), "linked_at": r.get::<_, i64>(6), "last_used_at": r.get::<_, Option<i64>>(7),
        })
    }

    /// The accounts of `user` (every account when None), as reads show them.
    pub async fn list(&self, user: Option<&str>, provider: Option<&str>) -> Res<Vec<Value>> {
        let c = self.db.conn().await?;
        let rows = c
            .query(
                &format!(
                    "select {} from gateway.accounts where ($1::text is null or user_id = $1) and ($2::text is null or provider = $2) \
                     order by linked_at, id",
                    Self::COLUMNS
                ),
                &[&user, &provider],
            )
            .await?;
        let mut out: Vec<Value> = rows.iter().map(Self::shown).collect();
        let kinds: std::collections::HashMap<String, String> =
            c.query("select name, kind from gateway.connections", &[]).await?.iter().map(|r| (r.get(0), r.get(1))).collect();
        for a in &mut out {
            a["kind"] = json!(kinds.get(a["provider"].as_str().unwrap_or_default()));
        }
        Ok(out)
    }

    /// Account `id`, if `user` may see it (a person: only their own; None: any). Anyone else's is not found.
    pub async fn show(&self, id: &str, user: Option<&str>) -> Res<Value> {
        let c = self.db.conn().await?;
        let rows = c
            .query(&format!("select {} from gateway.accounts where id = $1 and ($2::text is null or user_id = $2)", Self::COLUMNS), &[&id, &user])
            .await?;
        rows.first().map(Self::shown).ok_or_else(|| Fail::not_found(format!("there is no account {id}")))
    }

    async fn opened(&self, id: &str) -> Res<(Tokens, Option<i64>, String, Option<i64>, String)> {
        let c = self.db.conn().await?;
        let rows = c.query("select sealed, expires_at, status, refreshing_until, provider from gateway.accounts where id = $1", &[&id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("there is no account {id}")))?;
        let tokens = self
            .tokens
            .open(&r.get::<_, String>(0))
            .and_then(|b| serde_json::from_slice::<Tokens>(&b).ok())
            .ok_or_else(|| Fail::internal(format!("account {id}: its tokens can't be opened (was the instance secret changed?)")))?;
        Ok((tokens, r.get(1), r.get(2), r.get(3), r.get(4)))
    }

    /// `DELETE /accounts/:id`: revokes at the provider where it can, then deletes. `{id, provider, revoked, detail}`.
    pub async fn unlink(&self, id: &str, user: Option<&str>) -> Res<Value> {
        let shown = self.show(id, user).await?;
        let provider = shown["provider"].as_str().unwrap_or_default().to_string();
        let (revoked, detail) = match (self.opened(id).await, self.connections.get(&provider).await?) {
            (Ok((tokens, ..)), Some(conn)) => match tokio::time::timeout(TIMEOUT, self.revoke(&conn, &tokens)).await {
                Ok(Ok(d)) => (true, d),
                Ok(Err(d)) => (false, d),
                Err(_) => (false, "the provider didn't answer the revocation in 15 s".into()),
            },
            (Err(_), _) => (false, "the tokens can't be opened, so they weren't revoked".into()),
            (_, None) => (false, format!("the connection {provider} is gone, so the tokens weren't revoked")),
        };
        if !revoked {
            tracing::warn!(account = id, provider, detail = %detail, "unlinked an account whose tokens the provider did not revoke");
        }
        let c = self.db.conn().await?;
        c.execute("delete from gateway.accounts where id = $1", &[&id]).await?;
        Ok(json!({ "id": id, "provider": provider, "account": shown["account"], "user_id": shown["user_id"], "revoked": revoked, "detail": detail }))
    }

    async fn revoke(&self, conn: &Conn, t: &Tokens) -> Result<String, String> {
        let ep = Endpoints::of(conn)?;
        let Some(url) = &ep.revoke else {
            return Err(match conn.kind.as_str() {
                "oauth_microsoft" => "Microsoft has no revocation endpoint: the person can remove the app at myapps.microsoft.com".into(),
                _ => "the connection has no revoke_url".into(),
            });
        };
        let u = url::Url::parse(url).map_err(|e| e.to_string())?;
        let client = net::client_for(&u, self.connections.allow_private(conn), TIMEOUT).await?;
        let (id, secret) = (conn.meta_str("client_id").unwrap_or_default(), conn.secret_str("client_secret").unwrap_or_default());
        let req = match conn.kind.as_str() {
            // the whole grant, so the refresh token goes too
            "oauth_github" => client
                .delete(u)
                .basic_auth(id, Some(secret))
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "forkbase")
                .json(&json!({ "access_token": t.access })),
            "oauth_slack" => client.post(u).bearer_auth(&t.access),
            // RFC 7009: revoking the refresh token ends the grant
            _ => {
                let (token, hint) = match &t.refresh {
                    Some(r) => (r.as_str(), "refresh_token"),
                    None => (t.access.as_str(), "access_token"),
                };
                client.post(u).form(&[("token", token), ("token_type_hint", hint), ("client_id", id), ("client_secret", secret)])
            }
        };
        let res = req.send().await.map_err(|e| crate::connections::net_words(&e))?;
        let s = res.status();
        if conn.kind == "oauth_slack" {
            let v: Value = res.json().await.unwrap_or(Value::Null);
            return if v["ok"] == true { Ok("revoked at Slack".into()) } else { Err(format!("Slack says {}", code_word(v["error"].as_str().unwrap_or("not ok")))) };
        }
        if s.is_success() || s == StatusCode::NO_CONTENT {
            Ok(format!("revoked: HTTP {}", s.as_u16()))
        } else {
            Err(format!("the provider answered the revocation with HTTP {}", s.as_u16()))
        }
    }

    /// A token for account `id` that is good now (refreshed first when it expires within a minute), and its connection.
    /// `user`: the person it must belong to (None: any, for Forkbase's own checks).
    pub async fn access(&self, id: &str, user: Option<&str>, events: Option<&fb_agents::Agents>) -> Res<Access> {
        let shown = self.show(id, user).await?;
        let provider = shown["provider"].as_str().unwrap_or_default().to_string();
        let conn = self.app(&provider).await?;
        let endpoints = Endpoints::of(&conn).map_err(Fail::bad)?;
        for _ in 0..100 {
            let (tokens, expires_at, status, lock, _) = self.opened(id).await?;
            if status != "ok" {
                return Err(Fail::conflict("needs_relink", format!("account {id} needs linking again: the provider refused its refresh")));
            }
            let now = crate::now_ms();
            if expires_at.is_none_or(|e| e > now + EARLY_MS) {
                self.touch(id).await;
                return Ok(Access { conn, endpoints, token: tokens.access });
            }
            let Some(refresh) = tokens.refresh.clone() else {
                if expires_at.is_some_and(|e| e > now) {
                    self.touch(id).await;
                    return Ok(Access { conn, endpoints, token: tokens.access });
                }
                self.relink(id, &shown, events).await?;
                return Err(Fail::conflict("needs_relink", format!("account {id} needs linking again: its token expired and there is no refresh token")));
            };
            if lock.is_some_and(|l| l > now) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            // the lock: one caller refreshes
            let c = self.db.conn().await?;
            let n = c
                .execute(
                    "update gateway.accounts set refreshing_until = $2 where id = $1 and (refreshing_until is null or refreshing_until < $3)",
                    &[&id, &(now + LOCK_MS), &now],
                )
                .await?;
            drop(c);
            if n == 0 {
                continue;
            }
            // read again under the lock: a refresh that finished meanwhile left a good token and, with providers that
            // rotate them, a new refresh token (the one read before the lock would be refused)
            let (tokens, expires_at, status, ..) = match self.opened(id).await {
                Ok(o) => o,
                Err(e) => {
                    self.unlock(id).await;
                    return Err(e);
                }
            };
            if status != "ok" {
                self.unlock(id).await;
                return Err(Fail::conflict("needs_relink", format!("account {id} needs linking again: the provider refused its refresh")));
            }
            if expires_at.is_none_or(|e| e > crate::now_ms() + EARLY_MS) {
                self.unlock(id).await;
                self.touch(id).await;
                return Ok(Access { conn, endpoints, token: tokens.access });
            }
            let refresh = tokens.refresh.unwrap_or(refresh);
            return self.refresh(id, &shown, conn, endpoints, &refresh, events).await;
        }
        Err(Fail::new(axum::http::StatusCode::SERVICE_UNAVAILABLE, "busy", format!("account {id}: another refresh is still running")))
    }

    async fn refresh(&self, id: &str, shown: &Value, conn: Conn, endpoints: Endpoints, refresh: &str, events: Option<&fb_agents::Agents>) -> Res<Access> {
        let form = [
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh.to_string()),
            ("client_id", conn.meta_str("client_id").unwrap_or_default().to_string()),
            ("client_secret", conn.secret_str("client_secret").unwrap_or_default().to_string()),
        ];
        match self.token_call(&conn, &endpoints, &form).await {
            Ok(v) => {
                let t = if conn.kind == "oauth_slack" && v["authed_user"].is_object() { v["authed_user"].clone() } else { v };
                let access = t["access_token"].as_str().filter(|s| !s.is_empty()).map(String::from);
                let Some(access) = access else {
                    self.unlock(id).await;
                    return Err(provider_fail("the refresh", "no access_token"));
                };
                let tokens = Tokens { access: access.clone(), refresh: t["refresh_token"].as_str().map(String::from).or(Some(refresh.to_string())) };
                let expires_at = t["expires_in"].as_i64().filter(|s| *s > 0).map(|s| crate::now_ms() + s * 1000);
                let sealed = self.tokens.seal(serde_json::to_string(&tokens).unwrap_or_default().as_bytes());
                let now = crate::now_ms();
                let c = self.db.conn().await?;
                c.execute(
                    "update gateway.accounts set sealed = $2, expires_at = $3, refreshing_until = null, updated_at = $4, last_used_at = $4 where id = $1",
                    &[&id, &sealed, &expires_at, &now],
                )
                .await?;
                Ok(Access { conn, endpoints, token: access })
            }
            Err((true, _)) => {
                self.relink(id, shown, events).await?;
                Err(Fail::conflict("needs_relink", format!("account {id} needs linking again: the provider refused its refresh")))
            }
            Err((false, f)) => {
                self.unlock(id).await;
                Err(f)
            }
        }
    }

    async fn unlock(&self, id: &str) {
        if let Ok(c) = self.db.conn().await {
            let _ = c.execute("update gateway.accounts set refreshing_until = null where id = $1", &[&id]).await;
        }
    }

    /// Marks account `id` as needing a new link, once, with an `account.needs_relink` event.
    async fn relink(&self, id: &str, shown: &Value, events: Option<&fb_agents::Agents>) -> Res<()> {
        let c = self.db.conn().await?;
        let n = c
            .execute(
                "update gateway.accounts set status = 'needs_relink', refreshing_until = null, updated_at = $2 where id = $1 and status = 'ok'",
                &[&id, &crate::now_ms()],
            )
            .await?;
        if n > 0
            && let Some(a) = events
        {
            a.emit_event(
                "account.needs_relink",
                None,
                json!({ "id": id, "user_id": shown["user_id"], "provider": shown["provider"], "account": shown["account"] }),
            )
            .await;
        }
        Ok(())
    }

    /// Notes that `id` was used: at most once a minute.
    async fn touch(&self, id: &str) {
        let now = crate::now_ms();
        if let Ok(c) = self.db.conn().await {
            let _ = c
                .execute(
                    "update gateway.accounts set last_used_at = $2 where id = $1 and (last_used_at is null or last_used_at < $3)",
                    &[&id, &now, &(now - 60_000)],
                )
                .await;
        }
    }

    /// `POST /accounts/:id/test`: asks the provider who the account is with a token good now. `{ok, account, detail}`.
    pub async fn test(&self, id: &str, user: Option<&str>, events: Option<&fb_agents::Agents>) -> Res<Value> {
        let a = match self.access(id, user, events).await {
            Ok(a) => a,
            Err(f) if f.code == "not_found" => return Err(f),
            Err(f) => return Ok(json!({ "ok": false, "code": f.code, "detail": f.message })),
        };
        Ok(match self.identity(&a.conn, &a.endpoints, &a.token, &Value::Null).await {
            Ok((_, account)) => json!({ "ok": true, "account": account, "detail": "the provider knows the account" }),
            Err(f) => json!({ "ok": false, "code": f.code, "detail": f.message }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(kind: &str, meta: Value) -> Conn {
        Conn { name: "x".into(), kind: kind.into(), meta, secret: json!({ "client_secret": "s" }) }
    }

    #[test]
    fn endpoints_have_defaults_and_overrides() {
        let g = Endpoints::of(&conn("oauth_google", json!({ "client_id": "c" }))).unwrap();
        assert_eq!(g.token, "https://oauth2.googleapis.com/token");
        assert!(g.pkce && g.revoke.is_some());
        let m = Endpoints::of(&conn("oauth_microsoft", json!({ "client_id": "c", "tenant": "acme.com" }))).unwrap();
        assert_eq!(m.auth, "https://login.microsoftonline.com/acme.com/oauth2/v2.0/authorize");
        assert!(m.revoke.is_none());
        assert!(Endpoints::of(&conn("oauth_microsoft", json!({ "tenant": "a/../b" }))).is_err());
        let gh = Endpoints::of(&conn("oauth_github", json!({ "client_id": "abc", "api_base_url": "https://ghe.acme.com/api/v3/" }))).unwrap();
        assert_eq!(gh.revoke.as_deref(), Some("https://ghe.acme.com/api/v3/applications/abc/grant"));
        let s = Endpoints::of(&conn("oauth_slack", json!({}))).unwrap();
        assert_eq!((s.scope_param, s.sep, s.pkce), ("user_scope", ",", false));
        assert!(Endpoints::of(&conn("oauth2", json!({ "auth_url": "https://a" }))).is_err());
        let o = Endpoints::of(&conn("oauth2", json!({ "auth_url": "https://a/auth", "token_url": "https://a/token", "api_base_url": "https://a", "pkce": false }))).unwrap();
        assert!(!o.pkce && o.userinfo.is_none());
        assert!(Endpoints::of(&conn("slack", json!({}))).is_err());
    }

    #[test]
    fn scopes_are_short_and_without_identity() {
        assert_eq!(full_scope("oauth_google", "calendar.events"), "https://www.googleapis.com/auth/calendar.events");
        assert_eq!(full_scope("oauth_google", "openid"), "openid");
        assert_eq!(full_scope("oauth_github", "repo"), "repo");
        assert_eq!(
            granted("openid https://www.googleapis.com/auth/calendar.events email https://www.googleapis.com/auth/calendar.events"),
            vec!["calendar.events"]
        );
        assert_eq!(granted("repo,read:org"), vec!["repo", "read:org"]);
        assert_eq!(granted("https://graph.microsoft.com/Mail.Send offline_access User.Read"), vec!["Mail.Send"]);
    }

    #[test]
    fn error_codes_are_url_safe() {
        assert_eq!(code_word("access_denied"), "access_denied");
        assert_eq!(code_word("<script>"), "script");
        assert_eq!(code_word("  "), "error");
        assert_eq!(with_query("https://app.test/back?x=1", &[("error", "a b")]), "https://app.test/back?x=1&error=a+b");
    }
}
