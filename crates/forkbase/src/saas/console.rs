//! The console, at `<console_host>.<base_domain>`: sign up, sign in, and your projects (make one, see its URL and
//! keys, restore it when paused, delete it). Forms work without script until the dashboard handoff.
//!
//! A session is a random token in an HttpOnly, SameSite=Lax cookie; the registry keeps its sha256 only. Every form
//! that changes something is checked for the console's own Origin (or Referer), and, signed in, for the session's
//! CSRF token. Sign-in, sign-up, resets and project making are rate-limited. Organization and project access uses account ids.

use crate::saas::accounts;
use crate::saas::config::MailConfig;
use crate::saas::router::{Out, full};
use crate::saas::service::{Cloud, Invalid, span};
use crate::saas::store::{Account, Org, Project, State};
mod admin;
mod workspace;
use crate::saas::util::{self, html};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use std::collections::HashMap;

const COOKIE: &str = "fbc_session";
pub const PROJECT_COOKIE: &str = "fbc_project";
const VERIFY_TTL: u64 = 24 * 3600;
const RESET_TTL: u64 = 3600;

/// One request's view of who's asking.
struct Who {
    account: Account,
    csrf: String,
    token_hash: String,
    orgs: Vec<Org>,
    active: Option<Org>,
    profile: String,
    path: String,
}

pub async fn handle(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    // the fonts and the mark: no session, no database
    if method == Method::GET
        && let Some(r) = path.strip_prefix("/_/").and_then(asset)
    {
        return r;
    }
    let raw_query = req.uri().query().unwrap_or("").to_owned();
    let query = util::form(&raw_query);
    let ip = req
        .headers()
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown")
        .to_string();
    let session_token = cookie(&req, COOKIE);
    let same_origin = same_origin(cloud, &req);
    let (resolved, minted_cookie) = authenticate(cloud, &req).await;
    let mut who = resolved.map(|(account, csrf, token_hash)| Who {
        account,
        csrf,
        token_hash,
        orgs: vec![],
        active: None,
        profile: String::new(),
        path: path.clone(),
    });
    let form = if method == Method::POST {
        if !same_origin {
            return page(
                cloud,
                StatusCode::FORBIDDEN,
                "Not allowed",
                None,
                "<p>This form came from another site.</p>",
            );
        }
        match Limited::new(req.into_body(), 16 * 1024).collect().await {
            Ok(b) => util::form(&String::from_utf8_lossy(&b.to_bytes())),
            Err(_) => {
                return page(
                    cloud,
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Too large",
                    None,
                    "<p>That form is too large.</p>",
                );
            }
        }
    } else {
        HashMap::new()
    };
    let f = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    // signed in, every form carries the session's CSRF token
    if method == Method::POST
        && let Some(w) = &who
        && !util::same(f("csrf").as_bytes(), w.csrf.as_bytes())
    {
        return page(
            cloud,
            StatusCode::FORBIDDEN,
            "Not allowed",
            None,
            "<p>This form has expired. Go back and try again.</p>",
        );
    }
    let parts: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    if let Some(w) = &mut who {
        let reference = match parts.as_slice() {
            ["projects", r, ..] => Some(*r),
            ["projects"] if method == Method::GET => query.get("from").map(String::as_str),
            _ => None,
        };
        let selected = if method == Method::POST {
            form.get("org")
        } else {
            query.get("org")
        };
        if let Err(e) = workspace::load(cloud, w, reference, selected) {
            return failed(cloud, e);
        }
        if selected.is_some() && w.active.is_none() {
            return not_found(cloud);
        }
    }
    let is_signout = parts.as_slice() == ["signout"];
    let mut res = match (&method, parts.as_slice(), who) {
        (&Method::GET, [], Some(_)) => redirect("/projects", None),
        (&Method::GET, [] | ["signin"], None) => {
            let mut response = signin_page(cloud, &query, "", "");
            if session_token.is_some() {
                response.headers_mut().insert(header::SET_COOKIE, clear_cookie(cloud).parse().unwrap());
            }
            response
        }
        (&Method::GET, ["signin", ..], None) if cloud.clerk.is_some() => signin_page(cloud, &query, "", ""),
        (&Method::GET, ["signup"], None) => signup_page(cloud, "", ""),
        (&Method::GET, ["signup", ..], None) if cloud.clerk.is_some() => signup_page(cloud, "", ""),
        (&Method::GET, ["signin" | "signup", ..], Some(_)) => redirect("/projects", None),
        (&Method::POST, ["signin"], _) => signin(cloud, &ip, f("email"), f("password"), f("next")).await,
        (&Method::POST, ["signup"], _) => signup(cloud, &ip, f("email"), f("password")).await,
        (&Method::POST, ["signout"], Some(w)) => {
            let _ = cloud.store().delete_session(&w.token_hash);
            let mut res = if cloud.clerk.is_some() {
                clerk_signout_page(cloud)
            } else {
                redirect("/signin", None)
            };
            res.headers_mut().append(header::SET_COOKIE, clear_cookie(cloud).parse().unwrap());
            res.headers_mut().append(header::SET_COOKIE, clear_project_cookie(cloud).parse().unwrap());
            res
        }
        (&Method::GET, ["signout"], w) if cloud.clerk.is_some() => {
            if let Some(w) = w {
                let _ = cloud.store().delete_session(&w.token_hash);
            }
            let mut res = clerk_signout_page(cloud);
            res.headers_mut().append(header::SET_COOKIE, clear_cookie(cloud).parse().unwrap());
            res.headers_mut().append(header::SET_COOKIE, clear_project_cookie(cloud).parse().unwrap());
            res
        }
        (&Method::GET, ["verify"], w) => verify(cloud, query.get("token").map(String::as_str).unwrap_or(""), w.is_some()),
        (&Method::POST, ["verify", "resend"], Some(w)) => {
            if w.account.verified_at.is_none()
                && cloud.limits.allow(&format!("verify:{}", w.account.id), 3, 3600, cloud.now())
            {
                send_verification(cloud, &w.account).await;
            }
            redirect("/projects?m=sent", None)
        }
        (&Method::GET, ["forgot"], w) => forgot_page(cloud, "", w.as_ref()),
        (&Method::POST, ["forgot"], w) => forgot(cloud, &ip, f("email"), w.as_ref()).await,
        (&Method::GET, ["reset"], w) => {
            reset_page(cloud, query.get("token").map(String::as_str).unwrap_or(""), "", w.as_ref())
        }
        (&Method::POST, ["reset"], w) => reset(cloud, f("token"), f("password"), w.as_ref()).await,
        (&Method::GET, ["oauth", "authorize"], None) => {
            let target = if raw_query.is_empty() {
                "/oauth/authorize".to_owned()
            } else {
                format!("/oauth/authorize?{raw_query}")
            };
            redirect(&format!("/signin?next={}", util::encode(&target)), None)
        }
        (&Method::GET, ["oauth", "authorize"], Some(w)) => oauth_authorize_get(cloud, &w, &query),
        (&Method::POST, ["oauth", "authorize"], Some(w)) => oauth_authorize_post(cloud, &w, &form),
        (&Method::POST, ["oauth", "authorize"], None) => error_page(
            cloud,
            StatusCode::UNAUTHORIZED,
            "Session expired",
            "<p>Sign in again to authorize this MCP client.</p><p><a href=\"/signin\">Sign in</a></p>",
        ),
        (&Method::POST, ["projects" | "organizations" | "account" | "verify" | "admin" | "tour", ..], None) => error_page(
            cloud,
            StatusCode::UNAUTHORIZED,
            "Session expired",
            "<p>Sign in again to continue. Your changes were not saved.</p><p><a href=\"/signin\">Sign in</a></p>",
        ),
        (
            _,
            [
                "projects" | "organizations" | "usage" | "billing" | "account" | "help" | "settings" | "admin",
                ..,
            ],
            None,
        ) => {
            if cloud.clerk.is_some() {
                let target = if raw_query.is_empty() {
                    path.clone()
                } else {
                    format!("{path}?{raw_query}")
                };
                redirect(&format!("/signin?next={}", util::encode(&target)), None)
            } else {
                redirect("/signin", None)
            }
        }
        (_, ["admin", ..], Some(w)) => admin::route(cloud, &w, &method, &parts, &form, &query).await,
        (_, ["organizations" | "usage" | "billing" | "account" | "help" | "settings", ..], Some(w)) => {
            workspace::route(cloud, &w, &method, &parts, &form, &query).unwrap_or_else(|e| failed(cloud, e))
        }
        (&Method::POST, ["projects", r, "key"], Some(w)) => workspace::key(cloud, &w, r, f("kind")),
        (&Method::GET, ["projects", r, "state"], Some(w)) => match visible(cloud, &w, r) {
            Some(p) => with_headers(full(StatusCode::OK, "text/plain", state_of(cloud, &p))),
            None => not_found(cloud),
        },
        (&Method::GET, ["projects"], Some(w)) => projects_view(
            cloud,
            &w,
            query.get("m").map(String::as_str),
            "",
            query.get("from").map(String::as_str),
            "",
        ),
        (&Method::POST, ["projects"], Some(w)) => create(cloud, &w, f("name")).await,
        (&Method::POST, ["tour", "complete"], Some(w)) => {
            let _ = cloud.store().set_tour_done(w.account.id, Some(cloud.now()));
            if f("async") == "1" {
                with_headers(full(StatusCode::NO_CONTENT, "text/plain", ""))
            } else {
                let next = safe_next(f("next")).unwrap_or("/projects");
                redirect(next, None)
            }
        }
        (&Method::POST, ["tour", "replay"], Some(w)) => {
            let _ = cloud.store().set_tour_done(w.account.id, None);
            redirect("/projects", None)
        }
        (&Method::GET, ["projects", r, "enter"], Some(w)) => match owned(cloud, &w, r) {
            Some(p) => launch_to(cloud, &w, &p, query.get("next").map(String::as_str).unwrap_or("")),
            None => not_found(cloud),
        },
        (&Method::POST, ["projects", r, "open"], Some(w)) => match owned(cloud, &w, r) {
            Some(p) => launch_to(cloud, &w, &p, f("next")),
            None => not_found(cloud),
        },
        (&Method::GET, ["projects", r], Some(w)) => match visible(cloud, &w, r) {
            Some(p) => project_page(cloud, &w, &p, query.get("m").map(String::as_str), ""),
            None => not_found(cloud),
        },
        (&Method::POST, ["projects", r, "restore"], Some(w)) => match owned(cloud, &w, r) {
            Some(p) => match cloud.restore(&p.reference).await {
                Ok(()) if f("next") == "dashboard" => match owned(cloud, &w, r) {
                    Some(restored) => launch(cloud, &w, &restored),
                    None => not_found(cloud),
                },
                Ok(()) => redirect(&format!("/projects/{}?m=restored", p.reference), None),
                Err(e) => {
                    tracing::warn!(reference = %p.reference, error = %format!("{e:#}"), "console restore");
                    project_page(
                        cloud,
                        &w,
                        &p,
                        None,
                        "It couldn't be restored just now. Try again in a minute.",
                    )
                }
            },
            None => not_found(cloud),
        },
        (&Method::POST, ["projects", r, "rename"], Some(w)) => {
            let Some(p) = owned(cloud, &w, r).filter(|p| p.owner_account == Some(w.account.id)) else {
                return not_found(cloud);
            };
            let name = f("name").trim();
            if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
                return project_page(cloud, &w, &p, None, "Enter a project name between 1 and 64 characters.");
            }
            let renamed = cloud.store().rename_project(w.account.id, r, name);
            match renamed {
                Ok(true) => redirect(&format!("/projects/{r}?m=renamed"), None),
                Ok(false) => not_found(cloud),
                Err(e) => failed(cloud, e),
            }
        }
        (&Method::POST, ["projects", r, "delete"], Some(w)) => match owned(cloud, &w, r) {
            Some(p) if p.owner_account != Some(w.account.id) => not_found(cloud),
            Some(p) if f("confirm") == p.name => match cloud.delete(&p.reference).await {
                Ok(()) => redirect(&format!("/projects?org={}&m=deleted", p.org_id.unwrap()), None),
                Err(e) => {
                    tracing::warn!(reference = %p.reference, error = %format!("{e:#}"), "console delete");
                    project_page(cloud, &w, &p, None, "It couldn't be deleted just now. Try again in a minute.")
                }
            },
            Some(p) => project_page(cloud, &w, &p, None, "Type the project's name exactly to delete it."),
            None => not_found(cloud),
        },
        _ => not_found(cloud),
    };
    if !is_signout
        && let Some(c) = minted_cookie
        && let Ok(v) = HeaderValue::from_str(&c)
    {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

// ---------------------------------------------------------------- requests

/// Resolves the signed-in account from our 30-day rolling `fbc_session` cookie, or upgrades a fresh Clerk `__session`
/// JWT into a persistent `fbc_session` cookie so Clerk's 60-second JWT TTL never drops the user's session.
pub async fn authenticate(cloud: &Cloud, req: &Request<Incoming>) -> (Option<(Account, String, String)>, Option<String>) {
    let now = cloud.now();
    if let Some(t) = cookie(req, COOKIE) {
        let h = util::sha256_hex(&t);
        let found = cloud.store().session(&h, now);
        if let Ok(Some((account, csrf))) = found {
            if cloud.store().is_account_suspended(account.id) {
                return (None, Some(clear_cookie(cloud)));
            }
            let _ = cloud.store().touch_session(&h, now, cloud.config.session_ttl_s);
            return (Some((account, csrf, h)), None);
        }
    }
    let Some(clerk) = &cloud.clerk else {
        return (None, None);
    };
    let mut verified = None;
    for jwt in clerk_session_cookies(req) {
        if let Some(claims) = clerk.verify_session(&jwt, now).await {
            verified = Some(claims);
            break;
        }
    }
    let Some(claims) = verified else {
        return (None, None);
    };
    let existing = cloud.store().account_by_clerk_id(&claims.sub);
    let account = match existing {
        Ok(Some(a)) => Some(a),
        Ok(None) => match clerk.fetch_user(&claims.sub).await {
            Ok(u) => match cloud
                .store()
                .upsert_clerk_account(&u.id, &u.email, &u.name, now)
            {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "upsert clerk account");
                    None
                }
            },
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "clerk user lookup");
                None
            }
        },
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "clerk account query");
            None
        }
    };
    let Some(account) = account else {
        return (None, None);
    };
    if cloud.store().is_account_suspended(account.id) {
        return (None, None);
    }
    let (token, csrf) = (util::token(), util::token());
    let h = util::sha256_hex(&token);
    if let Err(e) = cloud
        .store()
        .insert_session(&h, account.id, &csrf, now, cloud.config.session_ttl_s)
    {
        tracing::warn!(error = %format!("{e:#}"), "mint persistent clerk session");
        return (None, None);
    }
    (Some((account, csrf, h)), Some(session_cookie(cloud, &token)))
}

pub fn session_token_hash(req: &Request<Incoming>) -> Option<String> {
    cookie(req, COOKIE).map(|t| util::sha256_hex(&t))
}

pub fn project_cookie_value(req: &Request<Incoming>) -> Option<String> {
    req.headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == PROJECT_COOKIE)
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

pub fn set_project_cookie(cloud: &Cloud, reference: &str) -> String {
    format!(
        "{PROJECT_COOKIE}={reference}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
        cloud.config.session_ttl_s,
        secure(cloud)
    )
}

pub fn clear_project_cookie(cloud: &Cloud) -> String {
    format!("{PROJECT_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}", secure(cloud))
}

pub fn clear_session_cookie(cloud: &Cloud) -> String {
    clear_cookie(cloud)
}

pub fn project_service_key(cloud: &Cloud, p: &Project) -> Option<String> {
    keys(cloud, p).map(|(_, key)| key)
}

fn cookie(req: &Request<Incoming>, name: &str) -> Option<String> {
    req.headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn clerk_session_cookies(req: &Request<Incoming>) -> Vec<String> {
    req.headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .filter(|(k, _)| *k == "__session" || k.starts_with("__session_"))
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty() && v.contains('.'))
        .collect()
}

/// The console's origin (`scheme://host[:port]`), from `console_url`.
fn origin(cloud: &Cloud) -> String {
    let u = cloud.config.console_url.trim_end_matches('/');
    match u.find("://") {
        Some(i) => match u[i + 3..].find('/') {
            Some(j) => u[..i + 3 + j].to_string(),
            None => u.to_string(),
        },
        None => u.to_string(),
    }
}

/// Whether a form came from the console itself: its Origin, or (a browser that sends none) its Referer.
fn same_origin(cloud: &Cloud, req: &Request<Incoming>) -> bool {
    let o = origin(cloud);
    let h = |n| req.headers().get(n).and_then(|v: &HeaderValue| v.to_str().ok());
    match (h(header::ORIGIN), h(header::REFERER)) {
        (Some(got), _) => got == o,
        (None, Some(r)) => r == o || r.starts_with(&format!("{o}/")),
        (None, None) => false,
    }
}

fn secure(cloud: &Cloud) -> &'static str {
    if cloud.config.console_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    }
}

fn session_cookie(cloud: &Cloud, token: &str) -> String {
    format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
        cloud.config.session_ttl_s,
        secure(cloud)
    )
}

fn clear_cookie(cloud: &Cloud) -> String {
    format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}", secure(cloud))
}

fn visible(cloud: &Cloud, w: &Who, r: &str) -> Option<Project> {
    cloud.store().accessible_project(w.account.id, r, false).ok().flatten()
}

fn owned(cloud: &Cloud, w: &Who, r: &str) -> Option<Project> {
    cloud.store().accessible_project(w.account.id, r, true).ok().flatten()
}

/// Its anon and service keys, from its data folder (none while it's paused).
fn keys(cloud: &Cloud, p: &Project) -> Option<(String, String)> {
    let raw = std::fs::read(cloud.config.data_root.join(&p.reference).join("api-keys.json")).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    Some((v["anon"].as_str()?.to_string(), v["service_role"].as_str()?.to_string()))
}

// ---------------------------------------------------------------- actions

async fn new_session(cloud: &Cloud, account: i64) -> anyhow::Result<String> {
    let (token, csrf) = (util::token(), util::token());
    cloud.store().insert_session(
        &util::sha256_hex(&token),
        account,
        &csrf,
        cloud.now(),
        cloud.config.session_ttl_s,
    )?;
    Ok(token)
}

fn safe_oauth_next(next: &str) -> Option<&str> {
    if next.starts_with("/oauth/authorize") && !next.contains('\r') && !next.contains('\n') {
        Some(next)
    } else {
        None
    }
}

fn safe_next(next: &str) -> Option<&str> {
    if next.starts_with('/') && !next.starts_with("//") && !next.contains('\r') && !next.contains('\n') {
        Some(next)
    } else {
        None
    }
}

async fn signin(cloud: &Cloud, ip: &str, email: &str, password: &str, next: &str) -> Response<Out> {
    let now = cloud.now();
    let mut err_query = HashMap::new();
    if let Some(n) = safe_oauth_next(next) {
        err_query.insert("next".to_owned(), n.to_owned());
    }
    let Some(email) = accounts::email(email) else {
        return signin_page(cloud, &err_query, email, "That isn't an email address.");
    };
    let ip_key = format!("signin:ip:{ip}");
    let email_key = format!("signin:email:{email}");
    if !cloud.limits.allow(&ip_key, 20, 900, now) || !cloud.limits.allow(&email_key, 10, 900, now) {
        return signin_page(
            cloud,
            &err_query,
            &email,
            "Too many tries. Wait 15 minutes and try again.",
        );
    }
    let account = cloud.store().account_by_email(&email).ok().flatten();
    if !accounts::verify(password, account.as_ref().map(|a| a.password_hash.as_str())).await {
        return signin_page(cloud, &err_query, &email, "The email or the password is wrong.");
    }
    let account = account.expect("verified against it");
    cloud.limits.clear(&email_key);
    let dest = safe_oauth_next(next).unwrap_or("/projects");
    match new_session(cloud, account.id).await {
        Ok(token) => redirect(dest, Some(session_cookie(cloud, &token))),
        Err(e) => failed(cloud, e),
    }
}

async fn signup(cloud: &Cloud, ip: &str, email: &str, password: &str) -> Response<Out> {
    let Some(email) = accounts::email(email) else {
        return signup_page(cloud, email, "That isn't an email address.");
    };
    if let Err(m) = accounts::acceptable(password) {
        return signup_page(cloud, &email, m);
    }
    if !cloud.limits.allow(&format!("signup:{ip}"), 5, 3600, cloud.now()) {
        return signup_page(cloud, &email, "Too many sign-ups from here. Try again in an hour.");
    }
    let hash = match accounts::hash(password).await {
        Ok(h) => h,
        Err(e) => return failed(cloud, e),
    };
    // (with mail only in the log, nothing can be verified: an account counts as verified at once)
    let verified = matches!(cloud.config.mail, MailConfig::Log);
    let id = match cloud.store().create_account(&email, &hash, cloud.now(), verified) {
        Ok(Some(id)) => id,
        Ok(None) => {
            return signup_page(
                cloud,
                &email,
                "An account has this email already. Sign in, or reset its password.",
            );
        }
        Err(e) => return failed(cloud, e),
    };
    tracing::info!(account = id, "signed up");
    // (the registry's lock is let go before the email is sent)
    let unverified = if verified {
        None
    } else {
        cloud.store().account_by_email(&email).ok().flatten()
    };
    if let Some(a) = unverified {
        send_verification(cloud, &a).await;
    }
    match new_session(cloud, id).await {
        Ok(token) => redirect("/projects?m=welcome", Some(session_cookie(cloud, &token))),
        Err(e) => failed(cloud, e),
    }
}

async fn send_verification(cloud: &Cloud, a: &Account) {
    let token = util::token();
    if cloud
        .store()
        .insert_token(&util::sha256_hex(&token), a.id, "verify", cloud.now() + VERIFY_TTL)
        .is_err()
    {
        return;
    }
    let link = format!("{}/verify?token={token}", cloud.config.console_url.trim_end_matches('/'));
    let body = format!(
        "Confirm your email for Forkbase Cloud by opening this link (it works for 24 hours):\n\n{link}\n\n\
         If you didn't sign up, you can ignore this email."
    );
    if let Err(e) = cloud
        .mailer()
        .send(&a.email, "Confirm your email for Forkbase Cloud", &body)
        .await
    {
        tracing::warn!(account = a.id, error = %format!("{e:#}"), "verification email not sent");
    }
}

fn verify(cloud: &Cloud, token: &str, signed_in: bool) -> Response<Out> {
    let now = cloud.now();
    // (one hold of the registry: a second lock inside a match on the first would wait forever)
    let taken = cloud.store().take_token(&util::sha256_hex(token), "verify", now);
    let ok = match taken {
        Ok(Some(a)) => cloud.store().set_verified(a, now).is_ok(),
        _ => false,
    };
    match (ok, signed_in) {
        (true, true) => redirect("/projects?m=verified", None),
        (true, false) => redirect("/signin?m=verified", None),
        (false, _) => error_page(
            cloud,
            StatusCode::BAD_REQUEST,
            "Link expired",
            "<p>That link has expired or was used already. Sign in to send a new one.</p><p><a href=\"/signin\">Sign in</a></p>",
        ),
    }
}

async fn forgot(cloud: &Cloud, ip: &str, email: &str, who: Option<&Who>) -> Response<Out> {
    let now = cloud.now();
    let sent = "If an account has this email, we've sent it a link to set a new password. It works for an hour.";
    let Some(email) = accounts::email(email) else {
        return forgot_page(cloud, "That isn't an email address.", who);
    };
    if !cloud.limits.allow(&format!("forgot:{ip}"), 5, 3600, now)
        || !cloud.limits.allow(&format!("forgot:{email}"), 3, 3600, now)
    {
        return forgot_page(cloud, "Too many requests. Try again in an hour.", who);
    }
    let account = cloud.store().account_by_email(&email).ok().flatten();
    if let Some(a) = account {
        let token = util::token();
        if cloud
            .store()
            .insert_token(&util::sha256_hex(&token), a.id, "reset", now + RESET_TTL)
            .is_ok()
        {
            let link = format!("{}/reset?token={token}", cloud.config.console_url.trim_end_matches('/'));
            let body = format!(
                "Set a new password for Forkbase Cloud by opening this link (it works for an hour):\n\n{link}\n\n\
                 If you didn't ask for this, you can ignore this email: your password stays as it is."
            );
            if let Err(e) = cloud
                .mailer()
                .send(&a.email, "Reset your Forkbase Cloud password", &body)
                .await
            {
                tracing::warn!(account = a.id, error = %format!("{e:#}"), "reset email not sent");
            }
        }
    }
    forgot_page(cloud, sent, who)
}

async fn reset(cloud: &Cloud, token: &str, password: &str, who: Option<&Who>) -> Response<Out> {
    if let Err(m) = accounts::acceptable(password) {
        return reset_page(cloud, token, m, who);
    }
    let now = cloud.now();
    let Ok(Some(account)) = cloud.store().take_token(&util::sha256_hex(token), "reset", now) else {
        return error_page(
            cloud,
            StatusCode::BAD_REQUEST,
            "Link expired",
            "<p>That link has expired or was used already.</p><p><a href=\"/forgot\">Send a new one</a></p>",
        );
    };
    let hash = match accounts::hash(password).await {
        Ok(h) => h,
        Err(e) => return failed(cloud, e),
    };
    let s = cloud.store();
    // (a new password ends every session; the link proved the address)
    let done = s
        .set_password(account, &hash)
        .and_then(|()| s.delete_sessions_of(account))
        .and_then(|()| s.set_verified(account, now));
    drop(s);
    match done {
        Ok(()) => redirect("/signin?m=reset", None),
        Err(e) => failed(cloud, e),
    }
}

fn launch(cloud: &Cloud, w: &Who, p: &Project) -> Response<Out> {
    launch_to(cloud, w, p, "")
}

// Keep user input out of the inline redirect script: allow known section aliases or validated `/dashboard/...` paths.
fn destination(next: &str) -> String {
    match next {
        "branches" => "/dashboard/settings/branches/".into(),
        "functions" => "/dashboard/jobs/functions/".into(),
        "jobs" => "/dashboard/jobs/".into(),
        "tables" => "/dashboard/tables/".into(),
        "sql" => "/dashboard/sql/".into(),
        "storage" => "/dashboard/storage/".into(),
        "logs" => "/dashboard/logs/".into(),
        p if p.starts_with("/dashboard/")
            && !p.starts_with("//")
            && p.len() <= 1024
            && p.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.' | b'?' | b'=' | b'&' | b'%')
            }) =>
        {
            p.to_string()
        }
        _ => "/dashboard/".into(),
    }
}

fn launch_to(cloud: &Cloud, _w: &Who, p: &Project, next: &str) -> Response<Out> {
    if !matches!(p.state, State::Awake | State::Asleep) {
        return redirect(&format!("/projects/{}", p.reference), None);
    }
    let dest = destination(next);
    redirect(&dest, Some(set_project_cookie(cloud, &p.reference)))
}

fn bridge(cloud: &Cloud, target: &str, body: &str, script: &str) -> Response<Out> {
    let console = html(cloud.config.console_url.trim_end_matches('/'));
    let nonce = util::token();
    let doc = format!(
        r#"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>Opening dashboard</title>
        <style nonce="{nonce}">{FEEDBACK}</style>
        <script nonce="{nonce}">try {{document.documentElement.dataset.theme=localStorage.getItem('fb.theme')||'dark'}} catch {{}}</script>
        <main class="fb-opening">
          <div class="fb-window" aria-hidden=true>
            <div class="fb-toolbar">{MARK}<i></i><i></i><i></i></div>
            <div class="fb-frame"><aside><i></i><i></i><i></i><i></i><i></i></aside>
            <section><i></i><div><i></i><i></i><i></i></div><i></i><i></i></section></div>
          </div>
          <strong role=status>Opening dashboard…</strong>
          {body}<a href="{console}/projects">Back to projects</a>
        </main><script nonce="{nonce}">
        const opening = document.querySelector('main');
        try {{ {script} }} catch {{
          opening.querySelector('strong').textContent='Allow browser storage, then reopen the project.';
          opening.classList.add('stalled');
        }}
        setTimeout(() => opening.classList.add('stalled'), 8000);
        </script></html>"#
    );
    let mut res = with_headers(full(StatusCode::OK, "text/html; charset=utf-8", doc));
    // Cross-origin POST needs the console Origin, without any path or query.
    res.headers_mut()
        .insert(header::REFERRER_POLICY, HeaderValue::from_static("origin"));
    let policy = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; form-action {target}; base-uri 'none'; frame-ancestors 'none'"
    );
    res.headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, policy.parse().unwrap());
    res
}

pub async fn exchange(cloud: &Cloud, r: &str, req: Request<Incoming>) -> Response<Out> {
    let denied = || {
        error_page(
            cloud,
            StatusCode::FORBIDDEN,
            "Dashboard link expired",
            "<p>Open this project again from Forkbase Cloud.</p>",
        )
    };
    if req.method() != Method::POST || !same_origin(cloud, &req) {
        return denied();
    }
    let Ok(body) = Limited::new(req.into_body(), 4096).collect().await else {
        return denied();
    };
    let fields = util::form(&String::from_utf8_lossy(&body.to_bytes()));
    let Some(code) = fields.get("code") else { return denied() };
    let to = destination(fields.get("next").map(String::as_str).unwrap_or(""));
    let token = format!("fbts_cloud_{}", util::token());
    if !cloud
        .store()
        .redeem(&util::sha256_hex(code), r, &util::sha256_hex(&token), cloud.now())
        .unwrap_or(false)
    {
        return denied();
    }
    let project_name = cloud.get(r).ok().flatten().map(|p| p.name).unwrap_or_default();
    let encoded_name = util::encode(&project_name);
    let theme = if fields.get("theme").is_some_and(|t| t == "light") { "light" } else { "dark" };
    bridge(
        cloud,
        "'none'",
        "<noscript>Enable JavaScript to open the dashboard.</noscript>",
        &format!(
            "for(const k of ['fb.api','fb.project','fb.branch','fb.key']) localStorage.removeItem(k);
         localStorage.setItem('fb.theme','{theme}');
         sessionStorage.setItem('fb.cloudName',decodeURIComponent('{encoded_name}'));
         sessionStorage.setItem('fb.key','{token}'); location.replace('{to}');"
        ),
    )
}

pub fn dashboard_key(cloud: &Cloud, r: &str, digest: &str) -> Option<String> {
    let account = cloud.store().dashboard_owner(digest, r, cloud.now()).ok()??;
    let p = cloud.store().accessible_project(account, r, true).ok()??;
    keys(cloud, &p).map(|(_, key)| key)
}

async fn create(cloud: &Cloud, w: &Who, name: &str) -> Response<Out> {
    if w.account.verified_at.is_none() {
        return projects_page(cloud, w, name, "Confirm your email first: we sent you a link.");
    }
    if !cloud
        .limits
        .allow(&format!("create:{}", w.account.id), 10, 86400, cloud.now())
    {
        return projects_page(cloud, w, name, "You've made many projects today. Try again tomorrow.");
    }
    let Some(org) = w.active.as_ref().filter(|org| org.owner == w.account.id) else {
        return not_found(cloud);
    };
    match cloud
        .create(name, &w.account.email, &util::token(), Some((w.account.id, org.id)))
        .await
    {
        Ok(c) => launch(cloud, w, &c.project),
        Err(e) => match e.downcast_ref::<Invalid>() {
            Some(Invalid(m)) => projects_page(cloud, w, name, m),
            None => {
                tracing::warn!(account = w.account.id, error = %format!("{e:#}"), "console create");
                projects_page(
                    cloud,
                    w,
                    name,
                    "The project couldn't be made just now. Try again in a minute.",
                )
            }
        },
    }
}

// ---------------------------------------------------------------- pages
//
// Ember, the design system of forkbase.tech and the Forkbase dashboard (https://forkbase.tech/design): near-black
// ground, lit cards, sunk fields, one ember accent for the primary action, status hues for status only. Inter for
// words, JetBrains Mono for refs, URLs and keys. Sentence case; no arrows on links, the primary button's own excepted.

/// The fonts and the mark, built in: served from the console itself (its CSP allows nothing from elsewhere).
pub fn asset(name: &str) -> Option<Response<Out>> {
    let (body, ty): (&'static [u8], &str) = match name {
        "inter.woff2" => (include_bytes!("../../assets/saas/Inter.woff2"), "font/woff2"),
        "mono.woff2" => (include_bytes!("../../assets/saas/JetBrainsMono.woff2"), "font/woff2"),
        "favicon.svg" => (include_bytes!("../../assets/saas/favicon.svg"), "image/svg+xml"),
        _ => return None,
    };
    let mut r = full(StatusCode::OK, ty, bytes::Bytes::from_static(body));
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    r.headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Some(r)
}

fn with_headers(mut r: Response<Out>) -> Response<Out> {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; font-src 'self'; img-src 'self'; form-action 'self'; \
             base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    r
}

fn redirect(to: &str, cookie: Option<String>) -> Response<Out> {
    let mut r = full(StatusCode::SEE_OTHER, "text/plain", "");
    if let Ok(v) = HeaderValue::from_str(to) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    if let Some(c) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        r.headers_mut().insert(header::SET_COOKIE, c);
    }
    with_headers(r)
}

fn failed(cloud: &Cloud, e: anyhow::Error) -> Response<Out> {
    tracing::warn!(error = %format!("{e:#}"), "console");
    error_page(
        cloud,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong",
        "<p>Cloud couldn't complete this request. Try again in a minute.</p>",
    )
}

fn not_found(cloud: &Cloud) -> Response<Out> {
    error_page(
        cloud,
        StatusCode::NOT_FOUND,
        "Page not found",
        "<p>Check the link or choose a project you have access to.</p>",
    )
}

const FEEDBACK: &str = include_str!("../../assets/saas/feedback.css");

/// Also used on project hosts. Keep this document self-contained and link back to the console.
pub fn error_page(cloud: &Cloud, status: StatusCode, title: &str, body: &str) -> Response<Out> {
    let console = html(cloud.config.console_url.trim_end_matches('/'));
    let title = html(title);
    let code = status.as_u16();
    let doc = format!(
        r#"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
      <title>{code} · {title} · Forkbase Cloud</title><style>body{{margin:0}}{FEEDBACK}
      @media(prefers-color-scheme:light){{:root{{--bg:#f7f7f5;--bg-field:white;--fg:#181818;--fg-light:#444;--brand:#b32c00}}}}</style>
      <main class="fb-error"><article><strong>{MARK}forkbase</strong><code>HTTP {code}</code>
      <h1>{title}</h1>{body}<footer><a href="{console}/projects">Your projects</a><a href="{console}/help">Help</a></footer></article></main></html>"#
    );
    with_headers(full(status, "text/html; charset=utf-8", doc))
}

const STYLE: &str = concat!(
    include_str!("../../../../dashboard/app/tokens.css"),
    include_str!("../../assets/saas/console.css"),
    include_str!("../../../../dashboard/app/components.css"),
    include_str!("../../assets/saas/workspace.css"),
    include_str!("../../assets/saas/feedback.css"),
    include_str!("../../assets/saas/clerk.css")
);
const SCRIPT: &str = concat!(
    include_str!("../../assets/saas/console.js"),
    "\n",
    include_str!("../../assets/saas/workspace.js")
);
const FORK: &str = include_str!("../../assets/saas/fork.svg");

/// The forkbase mark: main along the bottom, a world lifting off it in ember.
pub const MARK: &str = "<svg class=mk width=26 height=13 viewBox=\"0 0 32 16\" aria-hidden=true><path class=m d=\"M0 16L6 10H32L26 16Z\"/><path class=w d=\"M7.4 8.6L16 0H32L26 6H18.49L15.89 8.6Z\"/></svg>";

/// The arrow a primary button ends with (it nudges right on hover).
const ARROW: &str = "<svg width=16 height=16 viewBox=\"0 0 24 24\" fill=none stroke=currentColor stroke-width=2 stroke-linecap=round stroke-linejoin=round aria-hidden=true><path d=\"M5 12h14M13 6l6 6-6 6\"/></svg>";

fn page(_cloud: &Cloud, status: StatusCode, title: &str, who: Option<&Who>, body: &str) -> Response<Out> {
    if status.is_server_error() || matches!(status, StatusCode::FORBIDDEN | StatusCode::PAYLOAD_TOO_LARGE) {
        return error_page(_cloud, status, title, body);
    }
    let logo = format!(r#"<a class="lockup" href="/">{MARK}<span>forkbase</span></a>"#);
    let theme = r#"<button hidden type="button" class="icon theme" aria-label="Switch color theme">
        <svg viewBox="0 0 24 24" aria-hidden="true"><g class="sun"><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"/></g>
        <path class="moon" d="M21 13A9 9 0 1 1 11 3a7 7 0 0 0 10 10Z"/></svg></button>"#;
    let content = match who {
        Some(w) if admin::is_admin_path(&w.path) && _cloud.config.is_admin(&w.account.email) => {
            admin::shell(_cloud, w, &logo, theme, body)
        }
        Some(w) => workspace::shell(_cloud, w, &logo, theme, body),
        None => format!(
            r#"<main class="split"><section class="auth">
                <div class="brand">{logo}{theme}</div>
                {body}
                <footer>Built on Chronos<a href="https://forkbase.tech/docs" target="_blank" rel="noopener noreferrer">Docs{ARROW}</a></footer>
            </section>
            <aside class="ember">
                <h2>Every <em>agent run</em> gets a fork of your data.</h2>
                <p>Review changes before they reach main. Merge policies handle the rest.</p>
                {FORK}
            </aside></main>"#
        ),
    };
    let nonce = util::token();
    let clerk_head = match (&_cloud.clerk, who.is_none()) {
        (Some(clerk), true) => format!(
            r##"<script defer crossorigin="anonymous" data-clerk-publishable-key="{}" src="{}"></script>
            <script defer crossorigin="anonymous" src="{}"></script>
            <script nonce="{nonce}">
            (() => {{
              let booted = false;
              const boot = async () => {{
                if (booted) return;
                booted = true;
                const mount = document.getElementById("clerk-auth");
                const unavailable = (msg) => {{
                  if (!mount || mount.childElementCount > 0) return;
                  const alert = document.createElement("p");
                  alert.className = "note err";
                  alert.role = "alert";
                  alert.textContent = msg || "Couldn’t load authentication. If a browser shield or ad-blocker is active, allow Clerk for this site and try again.";
                  const retry = document.createElement("button");
                  retry.type = "button";
                  retry.className = "btn";
                  retry.textContent = "Try again";
                  retry.onclick = () => window.location.reload();
                  mount.replaceChildren(alert, retry);
                }};
                const watchdog = setTimeout(() => unavailable(), 12000);
                if (!window.Clerk) {{
                  clearTimeout(watchdog);
                  return unavailable();
                }}
                const styles = getComputedStyle(document.documentElement);
                const token = name => styles.getPropertyValue("--" + name).trim();
                const appearance = {{
                  variables: {{
                    colorPrimary: token("brand-fill"),
                    colorPrimaryForeground: token("brand-ink"),
                    colorBackground: token("bg"),
                    colorForeground: token("fg"),
                    colorMutedForeground: token("fg-lighter"),
                    colorInput: token("bg-field"),
                    colorInputForeground: token("fg"),
                    colorBorder: token("border-control"),
                    colorRing: token("brand-soft"),
                    colorNeutral: token("fg"),
                    colorDanger: token("destructive"),
                    borderRadius: token("radius-md"),
                    fontFamily: token("font-sans"),
                    fontSize: token("text-base")
                  }},
                  options: {{
                    socialButtonsPlacement: "top",
                    socialButtonsVariant: "blockButton",
                    showOptionalFields: false,
                    shimmer: false
                  }},
                }};
                const ui = window.__internal_ClerkUICtor ? {{ ClerkUI: window.__internal_ClerkUICtor }} : undefined;
                try {{
                  await window.Clerk.load({{ signInUrl: "/signin", signUpUrl: "/signup", appearance, ui, telemetry: {{ disabled: true }} }});
                }} catch {{
                  clearTimeout(watchdog);
                  return unavailable();
                }}
                const syncCookie = async () => {{
                  if (!window.Clerk.session) return false;
                  try {{
                    const tok = await window.Clerk.session.getToken();
                    if (!tok) return false;
                    const sec = window.location.protocol === "https:" ? "; Secure" : "";
                    document.cookie = "__session=" + tok + "; Path=/; SameSite=Lax" + sec;
                    return true;
                  }} catch {{
                    return false;
                  }}
                }};
                if (!mount) {{
                  clearTimeout(watchdog);
                  await syncCookie();
                  setInterval(syncCookie, 45000);
                  return;
                }}
                const mode = mount.dataset.mode || "signin";
                const next = mount.dataset.next || "/projects";
                if (mode === "signout") {{
                  clearTimeout(watchdog);
                  document.cookie = "__session=; Path=/; Max-Age=0; SameSite=Lax";
                  try {{ await window.Clerk.signOut({{ redirectUrl: "/signin" }}); }} catch {{}}
                  window.location.replace("/signin");
                  return;
                }}
                if (window.Clerk.user) {{
                  clearTimeout(watchdog);
                  const now = Date.now();
                  const last = Number(sessionStorage.getItem("fb_clerk_redir") || "0");
                  if (now - last < 4000) {{
                    mount.innerHTML = '<div style="padding:16px 0;color:#ececea"><p style="margin:0 0 12px;color:#9a9a98">Could not complete sign-in session sync.</p><button type="button" id="fb-retry-signout" class="pri full">Sign out and try again</button></div>';
                    document.getElementById("fb-retry-signout")?.addEventListener("click", async () => {{
                      sessionStorage.removeItem("fb_clerk_redir");
                      document.cookie = "__session=; Path=/; Max-Age=0; SameSite=Lax";
                      try {{ await window.Clerk.signOut({{ redirectUrl: "/signin" }}); }} catch {{}}
                      window.location.replace("/signin");
                    }});
                    return;
                  }}
                  await syncCookie();
                  sessionStorage.setItem("fb_clerk_redir", String(now));
                  window.location.replace(next);
                  return;
                }}
                sessionStorage.removeItem("fb_clerk_redir");
                try {{
                  if (mode === "signup") {{
                    window.Clerk.mountSignUp(mount, {{ routing: "path", path: "/signup", signInUrl: "/signin", fallbackRedirectUrl: next, forceRedirectUrl: next }});
                  }} else {{
                    window.Clerk.mountSignIn(mount, {{ routing: "path", path: "/signin", signUpUrl: "/signup", fallbackRedirectUrl: next, forceRedirectUrl: next }});
                  }}
                  clearTimeout(watchdog);
                }} catch {{
                  clearTimeout(watchdog);
                  unavailable();
                }}
              }};
              if (document.readyState === "loading") {{
                document.addEventListener("DOMContentLoaded", boot, {{ once: true }});
              }} else {{
                boot();
              }}
            }})();
            </script>"##,
            html(clerk.publishable_key()),
            html(&clerk.script_url()),
            html(&clerk.ui_script_url()),
        ),
        (None, _) | (_, false) => String::new(),
    };
    let doc = format!(
        r#"<!doctype html><html lang=en><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
        <title>{} · Forkbase Cloud</title><link rel=icon href=/_/favicon.svg type="image/svg+xml">
        <style>{STYLE}</style><script nonce="{nonce}">{SCRIPT}</script>{clerk_head}</head><body>{content}</body></html>"#,
        html(title)
    );
    let mut res = with_headers(full(status, "text/html; charset=utf-8", doc));
    let policy = if let (Some(clerk), true) = (&_cloud.clerk, who.is_none()) {
        let fapi = format!("https://{}", clerk.frontend_api());
        format!(
            "default-src 'self'; script-src 'self' 'nonce-{nonce}' {fapi} https://*.clerk.accounts.dev https://*.clerk.com https://challenges.cloudflare.com; \
             connect-src 'self' {fapi} https://*.clerk.accounts.dev:* https://*.clerk.com:* https://clerk-telemetry.com; \
             img-src 'self' data: https://img.clerk.com {fapi}; \
             style-src 'self' 'unsafe-inline'; font-src 'self' data:; \
             frame-src 'self' {fapi} https://*.clerk.accounts.dev https://*.clerk.com https://challenges.cloudflare.com; \
             worker-src 'self' blob:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
        )
    } else {
        let base = res.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        format!("{base}; script-src 'nonce-{nonce}'; connect-src 'self'")
    };
    res.headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, policy.parse().unwrap());
    res
}

fn notice(text: &str, kind: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let role = if kind == "err" { "alert" } else { "status" };
    format!(r#"<p class="note {kind}" role="{role}">{}</p>"#, html(text))
}

fn password_field(new: bool) -> String {
    let (label, attrs, help) = if new {
        (
            "New password",
            "autocomplete=new-password minlength=8 aria-describedby=length",
            "<small id=length>Use at least 8 characters.</small>",
        )
    } else {
        ("Password", "autocomplete=current-password", "")
    };
    format!(
        r#"<label for=password>{label}</label>
        <div class="auth-password"><input id=password name=password type=password {attrs} required>
        <button type=button hidden class="icon reveal" aria-label="Show password" aria-controls=password>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12Q12 -4 22 12Q12 28 2 12Z"/><circle cx="12" cy="12" r="3"/><path class="slash" d="M3 3l18 18"/></svg></button></div>{help}"#
    )
}

fn clerk_signout_page(cloud: &Cloud) -> Response<Out> {
    let body = r#"<div class=narrow><h1>Signing out<span>…</span></h1>
        <p>Closing your session on Forkbase Cloud.</p>
        <div id="clerk-auth" data-mode="signout" data-next="/signin"></div></div>"#;
    page(cloud, StatusCode::OK, "Sign out", None, body)
}

fn signin_page(cloud: &Cloud, query: &HashMap<String, String>, email: &str, error: &str) -> Response<Out> {
    if cloud.clerk.is_some() {
        let next = query
            .get("next")
            .and_then(|n| safe_next(n))
            .unwrap_or("/projects");
        let body = format!(
            r#"<div class=narrow><div id="clerk-auth" data-mode="signin" data-next="{}"></div><noscript>Enable JavaScript to sign in.</noscript></div>"#,
            html(next)
        );
        return page(cloud, StatusCode::OK, "Sign in", None, &body);
    }
    let ok = match query.get("m").map(String::as_str) {
        Some("verified") => "Your email is confirmed. Sign in.",
        Some("reset") => "Your password is changed. Sign in with the new one.",
        _ => "",
    };
    let next_input = query
        .get("next")
        .and_then(|n| safe_oauth_next(n))
        .map(|n| format!(r#"<input type=hidden name=next value="{}">"#, html(n)))
        .unwrap_or_default();
    let body = format!(
        r#"<div class=narrow><h1>Sign in to Forkbase</h1>
         <p>Access your projects and organization settings.</p>
         {}{}<form method=post action=/signin>{next_input}
         <label for=email>Email</label><input id=email name=email type=email autocomplete=username required placeholder="you@company.com" value="{}">
         {}
         <a class=forgot href=/forgot>Forgot your password?</a>
         <button class="pri full">Sign in{ARROW}</button></form>
         <p class=links>New to Forkbase? <a href=/signup>Create an account</a></p></div>"#,
        notice(ok, "ok"),
        notice(error, "err"),
        html(email),
        password_field(false)
    );
    page(
        cloud,
        if error.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        },
        "Sign in",
        None,
        &body,
    )
}

fn signup_page(cloud: &Cloud, email: &str, error: &str) -> Response<Out> {
    if cloud.clerk.is_some() {
        let body = r#"<div class=narrow><div id="clerk-auth" data-mode="signup" data-next="/projects"></div><noscript>Enable JavaScript to create your account.</noscript></div>"#;
        return page(cloud, StatusCode::OK, "Create an account", None, body);
    }
    let c = &cloud.config;
    let body = format!(
        r#"<div class=narrow><h1>Create your account</h1><p>Use your email to get started with Forkbase.</p>{}<form method=post action=/signup>
         <label for=email>Email</label><input id=email name=email type=email autocomplete=username required placeholder="you@company.com" value="{}">
         {}
         <button class="pri full">Create account{ARROW}</button>
         <details class=cap><summary>Free plan · up to {} projects</summary>
         <p>{}</p></details></form>
         <p class=links>Already have an account? <a href=/signin>Sign in</a></p></div>"#,
        notice(error, "err"),
        html(email),
        password_field(true),
        c.max_projects_per_account,
        if c.local_development {
            "Local projects stay awake while the server runs. Only deploy trusted functions.".to_owned()
        } else if c.resident("free") {
            "Projects stay awake for scheduled jobs, even without web traffic.".to_owned()
        } else {
            format!("Projects sleep after {} of inactivity and wake on request. After {}, restore paused projects from your project list.",span(c.sleep_after_s),span(c.pause_after_s))
        }
    );
    page(
        cloud,
        if error.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        },
        "Make an account",
        None,
        &body,
    )
}

fn recovery_csrf(who: Option<&Who>) -> String {
    who.map(|w| format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf)))
        .unwrap_or_default()
}

fn forgot_page(cloud: &Cloud, message: &str, who: Option<&Who>) -> Response<Out> {
    let csrf = recovery_csrf(who);
    let kind = if message.starts_with("If an account") { "ok" } else { "err" };
    let body = format!(
        r#"<div class=narrow><h1>Forgot your password?</h1>
         <p>Enter your account email to request a reset link.</p>{}<form method=post action=/forgot>{csrf}
         <label for=email>Email</label><input id=email name=email type=email autocomplete=email placeholder="you@company.com" required>
         <button class="pri full">Send reset link{ARROW}</button></form><p class=links><a href=/signin>Back to sign in</a></p></div>"#,
        notice(message, kind)
    );
    page(cloud, StatusCode::OK, "Forgot your password", None, &body)
}

fn reset_page(cloud: &Cloud, token: &str, error: &str, who: Option<&Who>) -> Response<Out> {
    let csrf = recovery_csrf(who);
    let body = format!(
        r#"<div class=narrow><h1>Set a new password</h1>{}<form method=post action=/reset>{csrf}
         <input type=hidden name=token value="{}">{}
         <button class="pri full">Update password{ARROW}</button></form></div>"#,
        notice(error, "err"),
        html(token),
        password_field(true)
    );
    page(cloud, StatusCode::OK, "Set a new password", None, &body)
}

fn state_of(cloud: &Cloud, p: &Project) -> String {
    cloud.describe(p)["state"].as_str().unwrap_or("").to_string()
}

fn pill(state: &str) -> String {
    format!("<span class=\"pill {s}\">{s}</span>", s = html(state))
}

fn projects_page(cloud: &Cloud, w: &Who, name: &str, error: &str) -> Response<Out> {
    projects_view(cloud, w, None, error, None, name)
}

fn age(now: u64, timestamp: u64) -> String {
    let elapsed = now.saturating_sub(timestamp);
    let relative = if elapsed < 60 {
        "Just now".to_owned()
    } else {
        format!("{} ago", span(elapsed))
    };
    format!(r#"<time data-unix="{timestamp}">{relative}</time>"#)
}

fn project_card(cloud: &Cloud, w: &Who, p: &Project, current: bool, detail: bool) -> String {
    let description = cloud.describe(p);
    let state = description["state"].as_str().unwrap_or("unknown");
    let name = html(&p.name);
    let r = html(&p.reference);
    let url = html(&cloud.config.project_url(&p.reference));
    let badge = if current { "<span class=current>Current</span>" } else { "" };
    let now = cloud.now();
    let created = age(now, p.created_at);
    let activity = age(now, description["last_active"].as_u64().unwrap_or(p.last_active));
    let mut third = ("Engine", "Chronos".to_string());
    let mut retention = String::new();
    let admin = w.active.as_ref().is_some_and(Org::admin);
    let action = match state {
        "busy" | "creating" => format!(r#"<span class="pending" data-watch="{r}">Updating…</span>"#),
        _ if !admin => "<span class=muted>Viewer</span>".to_string(),
        "paused" => {
            if let Some(paused) = p.paused_at {
                third = ("Paused", age(now, paused));
                let due = paused.saturating_add(cloud.config.delete_after_s);
                let reminder = if cloud.config.resident(&p.plan) {
                    "Restore this project to resume processing jobs.".to_owned()
                } else if due > now {
                    let remaining = span(due - now);
                    format!(r#"Restore <time data-unix="{due}" data-deadline>within {remaining}</time> to keep your data."#)
                } else {
                    "The retention period has ended. Restore now to keep your data.".to_string()
                };
                retention = format!(
                    r#"<div class="retention"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg><span>{reminder}</span></div>"#
                );
            }
            format!(
                r#"<form method=post action="/projects/{r}/restore">
                <input type=hidden name=csrf value="{}"><input type=hidden name=next value=dashboard>
                <button class=primary><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 4v6h6M3.5 10a8.5 8.5 0 1 1 .7 6"/></svg>Restore project</button></form>"#,
                html(&w.csrf)
            )
        }
        "awake" | "asleep" => {
            let text = if current { "Resume" } else { "Open dashboard" };
            format!(
                r#"<form method=post action="/projects/{r}/open"><input type=hidden name=csrf value="{}">
                <button class=primary>{text}{ARROW}</button></form>"#,
                html(&w.csrf)
            )
        }
        _ => String::new(),
    };
    let (label, value) = third;
    let mut shortcuts = String::new();
    if admin && matches!(state, "awake" | "asleep") {
        let csrf = html(&w.csrf);
        shortcuts.push_str(&format!(r#"<form class="shortcuts" method=post action="/projects/{r}/open" aria-label="Open {name}">
            <input type=hidden name=csrf value="{csrf}">"#));
        for (route, text) in [("branches","Branches"), ("functions","Functions"), ("jobs","Jobs")] {
            shortcuts.push_str(&format!(r#"<button name=next value="{route}">{}{text}</button>"#,workspace::glyph(route)));
        }
        shortcuts.push_str("</form>");
    }
    let settings = if detail {
        format!(
            r#"<span class="muted">{} · {}</span>"#,
            html(&p.plan),
            if admin { "Database access" } else { "Read only" }
        )
    } else {
        format!(r#"<a href="/projects/{r}" aria-label="Settings for {name}">Settings {ARROW}</a>"#)
    };
    let filter_key = html(&format!("{} {} {}", p.name, p.reference, state));
    format!(
        r#"<li class="project" data-state="{state}" data-filter-item="{filter_key}">
        <div class="scape">
            <canvas aria-hidden="true" data-seed="{}"></canvas>
            <div class="title"><h2>{name}</h2>{badge}{}</div>
            <div class="endpoint"><code>{url}</code><button hidden type="button" class="icon copy" aria-label="Copy URL for {name}">
            <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M15 5V3H3v12h2"/></svg></button><span role="status"></span></div>
        </div>
        <dl class="facts"><div><dt>Created</dt><dd>{created}</dd></div><div><dt>Last active</dt><dd>{activity}</dd></div><div><dt>{label}</dt><dd>{value}</dd></div></dl>
        {retention}{shortcuts}<div class="actions">{settings}{action}</div></li>"#,
        p.id,
        pill(state)
    )
}

fn projects_view(cloud: &Cloud, w: &Who, m: Option<&str>, error: &str, from: Option<&str>, draft: &str) -> Response<Out> {
    let draft = html(draft);
    let c = &cloud.config;
    let Some(org) = w.active.as_ref() else {
        return workspace::onboarding(cloud, w, m, error);
    };
    let org_id = org.id;
    let projects = match cloud.store().org_projects(w.account.id, org_id) {
        Ok(rows) => rows,
        Err(e) => return failed(cloud, e),
    };
    let ok = match m {
        Some("welcome") => "Welcome to Forkbase Cloud.",
        Some("deleted") => "The project is deleted.",
        Some("verified") => "Your email is confirmed.",
        Some("sent") => "We've sent you a new link.",
        _ => "",
    };
    let switching = projects.iter().any(|p| Some(p.reference.as_str()) == from);
    let heading = if switching { "Switch project" } else { "Your projects" };
    let live = match cloud.store().quota_used(org.owner) {
        Ok(n) => n,
        Err(e) => return failed(cloud, e),
    };
    let limit = cloud.store().account_project_limit(org.owner, c.max_projects_per_account);
    let available = live < limit;
    let can_add = available && w.account.verified_at.is_some() && org.owner == w.account.id;
    let org_name = html(&org.name);
    let mut body = format!(
        r#"<div class="heading"><div><h1>{heading}</h1><p class="heading-sub">{org_name} · {live} of {limit} hosted project slots used</p></div><div class="tools">"#
    );
    if !projects.is_empty() {
        body.push_str(r#"<div hidden class="views" role="group" aria-label="Project layout">
            <button type="button" class="icon" aria-label="Card view" title="Card view" aria-pressed="true">
            <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg></button>
            <button type="button" class="icon" aria-label="Compact view" title="Compact view" aria-pressed="false">
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 5h1m4 0h11M4 12h1m4 0h11M4 19h1m4 0h11"/></svg></button></div>"#);
        if can_add {
            body.push_str(r##"<a class="pri add" href="#new-project"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4v16M4 12h16"/></svg>New project</a>"##);
        }
    }
    body.push_str(&format!(
        "</div></div>{}{}<div class=overview><div>",
        notice(ok, "ok"),
        notice(error, "err")
    ));
    if w.account.verified_at.is_none() {
        body.push_str(&format!(
            "<div class=\"note warn\"><span>Confirm your email to make a project: we sent a link to {}.</span>\
             <form class=inline method=post action=/verify/resend><input type=hidden name=csrf value=\"{}\">\
             <button class=\"line sm\">Send it again</button></form></div>",
            html(&w.account.email),
            html(&w.csrf)
        ));
    }
    if !projects.is_empty() {
        let mut c_awake = 0usize;
        let mut c_asleep = 0usize;
        let mut c_paused = 0usize;
        for p in &projects {
            match state_of(cloud, p).as_str() {
                "awake" | "busy" | "creating" => c_awake += 1,
                "asleep" => c_asleep += 1,
                "paused" => c_paused += 1,
                _ => {}
            }
        }
        body.push_str(&format!(
            r##"<div class="fleet-bar">
              <div class="chip-group" role="group" aria-label="Filter projects by state">
                <button type=button class="chip-btn" data-state-filter="#fleet-projects" data-state-value="all" aria-pressed="true">All ({})</button>
                <button type=button class="chip-btn" data-state-filter="#fleet-projects" data-state-value="awake" aria-pressed="false">Awake ({c_awake})</button>
                <button type=button class="chip-btn" data-state-filter="#fleet-projects" data-state-value="asleep" aria-pressed="false">Asleep ({c_asleep})</button>
                <button type=button class="chip-btn" data-state-filter="#fleet-projects" data-state-value="paused" aria-pressed="false">Paused ({c_paused})</button>
              </div>
              <label class="field" style="width:230px;height:var(--control-sm)">{}<input type="search" placeholder="Filter projects…" aria-label="Filter projects" data-filter="#fleet-projects"></label>
            </div>
            <ul class=projects id="fleet-projects">"##,
            projects.len(),
            workspace::glyph("search"),
        ));
        for p in &projects {
            body.push_str(&project_card(cloud, w, p, Some(p.reference.as_str()) == from, false));
        }
        body.push_str("</ul>");
    }
    if can_add {
        if projects.is_empty() {
            let scheme = &c.url_scheme;
            let domain = html(&c.base_domain);
            let port_sfx = c.url_port.map(|p| format!(":{p}")).unwrap_or_default();
            body.push_str(&format!(
                r##"<section id="new-project" class="card ov-card first visible">
                  <div class="ov-card-h">
                    <h2 id="create-title">Create your first project</h2>
                    <span class="sp"></span>
                    <span class="pill brand">Chronos engine</span>
                  </div>
                  <form method=post action=/projects class="prov-body">
                    <input type=hidden name=org value="{org_id}"><input type=hidden name=csrf value="{}">
                    <div class="fl">
                      <label for=name>Project name</label>
                      <div class="prov-form-row">
                        <input class="in" id=name name=name required maxlength=64 value="{draft}" placeholder="My agent app" autocomplete=off data-slug-source="#prov-slug">
                        <button class="btn btn-primary">Create project{ARROW}</button>
                      </div>
                    </div>
                    <div class="prov-presets">
                      <span>Templates:</span>
                      <button type=button class="prov-chip" data-fill-target data-fill-value="Agent Backend">Agent Backend</button>
                      <button type=button class="prov-chip" data-fill-target data-fill-value="SaaS App">SaaS App</button>
                      <button type=button class="prov-chip" data-fill-target data-fill-value="RAG Knowledge Base">RAG Knowledge Base</button>
                      <button type=button class="prov-chip" data-fill-target data-fill-value="Customer Support Bot">Customer Support Bot</button>
                    </div>
                    <div class="prov-url-bar">
                      <div class="prov-url-host">
                        <span class="muted">Endpoint:</span>
                        <code>{scheme}://<strong id="prov-slug">my-agent-app</strong>.{domain}{port_sfx}</code>
                      </div>
                      <div class="prov-routes">
                        <code>/rest/v1</code>
                        <code>/auth/v1</code>
                        <code>/agents/v1</code>
                        <code>/mcp</code>
                      </div>
                    </div>
                  </form>
                  <div class="prov-stack">
                    <div class="prov-cap">
                      <div class="prov-cap-h">{}<span>REST, Auth &amp; Storage</span></div>
                      <p>Drop-in Postgres API compatible with <code>supabase-js</code> and <code>supabase-py</code>, with RLS out of the box.</p>
                    </div>
                    <div class="prov-cap">
                      <div class="prov-cap-h">{}<span>Copy-on-Write Branches</span></div>
                      <p>Every AI agent task gets an isolated branch. Merge policies auto-merge safe writes and hold risky diffs.</p>
                    </div>
                    <div class="prov-cap">
                      <div class="prov-cap-h">{}<span>OAuth 2.1 MCP &amp; Jobs</span></div>
                      <p>Connect Claude Code, Cursor, or Codex directly to <code>/mcp</code> and run scheduled workers in container.</p>
                    </div>
                  </div>
                </section>"##,
                html(&w.csrf),
                workspace::glyph("db"),
                workspace::glyph("branches"),
                workspace::glyph("plug"),
            ));
        } else {
            let blocked = if error.is_empty() { "" } else { " visible" };
            body.push_str(&format!(
                r#"<section id="new-project" class="card first{blocked}" style="padding:28px">
                <h2 id="create-title">New project</h2><p class=muted>Choose a name. Your dashboard opens automatically.</p>
                <form method=post action=/projects><input type=hidden name=org value="{org_id}"><input type=hidden name=csrf value="{}">
                <div class=row><div><label for=name>Project name</label><input id=name name=name required maxlength=64 value="{draft}" placeholder="My app" autocomplete=off></div>
                <div class=go><button class=pri>Create project{ARROW}</button></div></div></form></section>"#,
                html(&w.csrf)
            ));
        }
    }
    if projects.is_empty() && !can_add {
        body.push_str(
            "<p class=muted>No projects here yet. The organization owner can create projects within the account limit.</p>",
        );
    }
    let hide_meter = if org.owner == w.account.id { "" } else { "hidden" };
    let (scope, count, percent) = if org.owner == w.account.id {
        (
            "All organizations",
            format!("{live} of {limit}"),
            (live * 100 / limit.max(1)).min(100),
        )
    } else {
        ("Projects in this organization", projects.len().to_string(), 0)
    };
    let free_plan = c.plans.get("free");
    let mem_spec = free_plan.map(|p| format!("{} MB", p.memory_mb)).unwrap_or_else(|| "Shared".into());
    let cpu_spec = free_plan.map(|p| format!("{:.2} vCPU", p.cpus)).unwrap_or_else(|| "Shared".into());
    let disk_spec = format!("{} MB", c.disk_quota_mb);
    let mode_spec = if c.resident("free") {
        "Always awake".to_string()
    } else {
        format!("Sleep {}", span(c.sleep_after_s))
    };
    body.push_str(&format!(
        r#"</div><aside class="plan">
        <div class="plan-head"><h2>Account usage</h2><span>Free plan</span></div>
        <div class="quota">{scope} <b>{count}</b></div>
        <div class="meter" aria-hidden="true" {hide_meter}><div style="width:{percent}%"></div></div>
        <div class="plan-specs">
          <div class="plan-spec"><span>Memory</span><strong>{mem_spec}</strong></div>
          <div class="plan-spec"><span>CPU</span><strong>{cpu_spec}</strong></div>
          <div class="plan-spec"><span>Disk quota</span><strong>{disk_spec}</strong></div>
          <div class="plan-spec"><span>Policy</span><strong>{mode_spec}</strong></div>
        </div>"#
    ));
    if !available && org.owner == w.account.id {
        body.push_str("<p class=cap>Free plan limit reached.</p>");
    }
    if c.resident("free") {
        let (title, advice) = if c.local_development {
            ("Local development", "Only run trusted code on this machine.")
        } else {
            ("Project runtime", "Run functions and scheduled jobs in the project container.")
        };
        body.push_str(&format!(
            r##"<section class="lifecycle local"><h2>{title}</h2>
            <div>{}<p><b>Always awake</b>Idle projects stay online for scheduled jobs.</p></div>
            <div>{}<p><b>Project branches</b>Test changes in a separate database.</p></div>
            <div>{}<p><b>Function workers</b>{advice}</p></div>
            </section>"##,
            workspace::glyph("jobs"),
            workspace::glyph("branches"),
            workspace::glyph("functions")
        ));
    } else {
        body.push_str(&format!(
            r#"<section class="lifecycle"><h2>Project lifecycle</h2>
            <div><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21 13A9 9 0 1 1 11 3a7 7 0 0 0 10 10Z"/></svg>
            <p><b>Sleep after {}</b>Idle projects wake on the next request.</p></div>
            <div><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M10 9v6m4-6v6"/></svg>
            <p><b>Pause after {}</b>Restore a paused project to bring it back online.</p></div>
            <div><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 4h18v5H3zm2 5v11h14V9m-9 4h4"/></svg>
            <p><b>Data retention</b>Cloud keeps paused projects for {} before deletion.</p></div>
            </section>"#,
            span(c.sleep_after_s),
            span(c.pause_after_s),
            span(c.delete_after_s)
        ));
    }
    if org.admin() {
        body.push_str(&format!(
            r#"<a class="mcp-link" href="/account?org={}#mcp">{} MCP connections {ARROW}</a>"#,
            org.id,
            workspace::glyph("plug")
        ));
    }
    body.push_str("</aside></div>");
    page(cloud, StatusCode::OK, "Your projects", Some(w), &body)
}

fn project_page(cloud: &Cloud, w: &Who, p: &Project, m: Option<&str>, error: &str) -> Response<Out> {
    workspace::details(cloud, w, p, m, error)
}

// Bind the original authorization request to this session. Only org and access are user choices.
fn consent_tag(w: &Who, fields: [&str; 5]) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(w.token_hash.as_bytes()).expect("session key");
    mac.update(b"forkbase-mcp-consent-v1");
    for field in fields {
        mac.update(&(field.len() as u64).to_be_bytes());
        mac.update(field.as_bytes());
    }
    util::hex(&mac.finalize().into_bytes())
}

fn admin_requested(scope: &str) -> bool {
    scope.split_whitespace().any(|s| s == "mcp:admin")
}

fn oauth_authorize_get(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> Response<Out> {
    let q = |k: &str| query.get(k).map(|s| s.trim()).unwrap_or("");
    let client_id = q("client_id");
    let redirect_uri = q("redirect_uri");
    let response_type = q("response_type");
    let challenge = q("code_challenge");
    let challenge_method = q("code_challenge_method");
    let state = q("state");
    let scope = q("scope");

    let Ok(Some(client)) = cloud.store().oauth_client(client_id) else {
        return error_page(
            cloud,
            StatusCode::BAD_REQUEST,
            "Unknown OAuth client",
            "<p>This client is not registered with Forkbase Cloud. Reconnect from your MCP client to register it again.</p>",
        );
    };
    if !super::oauth::client_allows_redirect(&client, redirect_uri) {
        return error_page(
            cloud,
            StatusCode::BAD_REQUEST,
            "Invalid redirect URI",
            "<p>The redirect address does not match this client’s registered redirects.</p>",
        );
    }
    if response_type != "code" || challenge.is_empty() || challenge_method != "S256" {
        let loc = super::oauth::redirect_with_params(
            redirect_uri,
            &[
                ("error", "invalid_request"),
                ("error_description", "response_type=code and PKCE S256 are required"),
                ("state", state),
            ],
        );
        return redirect(&loc, None);
    }
    if w.account.verified_at.is_none() {
        return error_page(
            cloud,
            StatusCode::FORBIDDEN,
            "Verify your email first",
            "<p>Confirm your email address before authorizing an MCP client.</p><p><a href=\"/projects\">Back to projects</a></p>",
        );
    }
    let admin_orgs: Vec<&crate::saas::store::Org> = w.orgs.iter().filter(|o| o.admin()).collect();
    if admin_orgs.is_empty() {
        return error_page(
            cloud,
            StatusCode::FORBIDDEN,
            "No eligible organization",
            "<p>You must be an owner or database admin of at least one organization to connect an MCP client.</p><p><a href=\"/projects\">Back to projects</a></p>",
        );
    }
    let mut org_opts = String::new();
    for o in &admin_orgs {
        let sel = if w.active.as_ref().is_some_and(|a| a.id == o.id) { " selected" } else { "" };
        org_opts.push_str(&format!(
            r#"<option value="{}"{sel}>{} ({})</option>"#,
            o.id,
            html(&o.name),
            html(&o.role)
        ));
    }
    let tag = consent_tag(w, [client_id, redirect_uri, challenge, state, scope]);
    let lifetime = if scope.split_whitespace().any(|s| s == "offline_access") {
        "1h access · 30d rotating refresh"
    } else {
        "1h access"
    };
    let access_field = if admin_requested(scope) {
        r#"<div class="fl"><label for=oauth-access>Permission level</label>
            <select class="in" id=oauth-access name=access>
              <option value=read selected>Read metadata only (mcp:read) · schemas, projects, branches, functions</option>
              <option value=admin>Full admin (mcp:admin) · all APIs and SQL, including writes and deletes</option>
            </select></div>"#
    } else {
        r#"<input type=hidden name=access value=read><p class="muted">Read-only access (<code>mcp:read</code>).</p>"#
    };
    let redirect_host = url::Url::parse(redirect_uri)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| format!("{}://{h}{}", u.scheme(), u.port().map(|p| format!(":{p}")).unwrap_or_default()))
                .or_else(|| Some(format!("{}://", u.scheme())))
        })
        .unwrap_or_else(|| redirect_uri.to_owned());

    let body = format!(
        r#"<section class="card ov-card oauth-card">
          <div class="ov-card-h">
            <div class="tile t-brand">{}</div>
            <div>
              <h2>Authorize {}</h2>
              <span class="muted" style="font-size:var(--text-xs)">OAuth 2.1 · MCP Authorization</span>
            </div>
          </div>
          <div class="ov-card-b">
            <p class="muted" style="margin:0"><strong>{}</strong> wants to connect to your Forkbase Cloud MCP server on behalf of <code>{}</code>.</p>
            <dl class="kv">
              <dt>Client ID</dt><dd><span class="mono">{}</span></dd>
              <dt>Redirect</dt><dd><span class="mono">{}</span></dd>
              <dt>Security</dt><dd>PKCE S256 · {lifetime}</dd>
            </dl>
            <form method=post action="/oauth/authorize" style="display:flex;flex-direction:column;gap:var(--space-4)">
              <input type=hidden name=csrf value="{}">
              <input type=hidden name=client_id value="{}">
              <input type=hidden name=redirect_uri value="{}">
              <input type=hidden name=code_challenge value="{}">
              <input type=hidden name=state value="{}">
              <input type=hidden name=scope value="{}">
              <input type=hidden name=consent value="{tag}">
              <div class="fl"><label for=oauth-org>Organization</label><select class="in" id=oauth-org name=org_id>{org_opts}</select></div>
              {access_field}
              <div class="buttonrow oauth-actions" style="margin-top:0">
                <button type=submit name=decision value=deny class="btn">Deny</button>
                <button type=submit name=decision value=approve class="btn btn-primary">Authorize client</button>
              </div>
            </form>
          </div>
        </section>"#,
        workspace::glyph("plug"),
        html(&client.client_name),
        html(&client.client_name),
        html(&w.account.email),
        html(&client.client_id),
        html(&redirect_host),
        html(&w.csrf),
        html(client_id),
        html(redirect_uri),
        html(challenge),
        html(state),
        html(scope),
    );
    page(cloud, StatusCode::OK, "Authorize MCP client", Some(w), &body)
}

fn oauth_authorize_post(cloud: &Cloud, w: &Who, form: &HashMap<String, String>) -> Response<Out> {
    let f = |k: &str| form.get(k).map(|s| s.trim()).unwrap_or("");
    let client_id = f("client_id");
    let redirect_uri = f("redirect_uri");
    let challenge = f("code_challenge");
    let state = f("state");
    let requested_scope = f("scope");
    let decision = f("decision");

    let Ok(Some(client)) = cloud.store().oauth_client(client_id) else {
        return error_page(cloud, StatusCode::BAD_REQUEST, "Unknown OAuth client", "<p>Client not found.</p>");
    };
    if !super::oauth::client_allows_redirect(&client, redirect_uri) {
        return error_page(cloud, StatusCode::BAD_REQUEST, "Invalid redirect URI", "<p>Redirect mismatch.</p>");
    }
    if decision != "approve" {
        let loc = super::oauth::redirect_with_params(
            redirect_uri,
            &[("error", "access_denied"), ("state", state)],
        );
        return redirect(&loc, None);
    }
    let org_id: i64 = f("org_id").parse().unwrap_or(-1);
    let tag = consent_tag(w, [client_id, redirect_uri, challenge, state, requested_scope]);
    let writable = f("access") == "admin";
    if !util::same(tag.as_bytes(), f("consent").as_bytes())
        || (writable && !admin_requested(requested_scope))
    {
        return error_page(
            cloud,
            StatusCode::BAD_REQUEST,
            "Invalid authorization request",
            "<p>Reconnect from your MCP client to review the requested permissions.</p>",
        );
    }
    let mut granted_scope = if writable { "mcp:admin" } else { "mcp:read" }.to_owned();
    if requested_scope.split_whitespace().any(|s| s == "offline_access") {
        granted_scope.push_str(" offline_access");
    }
    let Ok(Some(code)) = cloud.store().issue_oauth_code(
        client_id,
        w.account.id,
        org_id,
        writable,
        redirect_uri,
        challenge,
        &granted_scope,
        cloud.now(),
    ) else {
        let loc = super::oauth::redirect_with_params(
            redirect_uri,
            &[("error", "access_denied"), ("state", state)],
        );
        return redirect(&loc, None);
    };
    let loc = super::oauth::redirect_with_params(redirect_uri, &[("code", &code), ("state", state)]);
    redirect(&loc, None)
}
