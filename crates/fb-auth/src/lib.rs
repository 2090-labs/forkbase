//! Sign-in for the app's people, at `/auth/v1`: email and password, emailed links and six-digit codes, phone numbers
//! (texted codes, or a password), social providers (Google, GitHub, Apple and the rest in `providers`), and SSO (SAML
//! 2.0 or OIDC identity providers, in `sso`). Each sign-in is a session: a short-lived access token (a JWT signed EdDSA, checkable offline against
//! `/auth/v1/.well-known/jwks.json`) and a refresh token that rotates on every use; a spent refresh token presented
//! again means it was copied, and its session ends.
//!
//! Every call carries an API key (`apikey` header): `anon` in browsers and phones, `service_role` on the app's
//! servers only (it can do anything, `/auth/v1/admin` included). Other services ask `Auth::caller` who is calling.
//!
//! Emailed links and social sign-ins end on the app's own page (an allowed redirect) with a one-time `?code=`, which
//! the page trades for tokens with the PKCE verifier only it has: tokens never travel in a URL.

mod admin;
mod captcha;
pub mod error;
pub mod hooks;
mod jwt;
pub mod keys;
pub mod mail;
pub mod mfa;
mod phone;
mod providers;
mod routes;
mod saml;
mod settings;
mod sms;
mod social;
mod sso;
pub mod store;
mod xmldsig;

pub use error::{Fail, Res};
pub use keys::ApiKeys;
pub use routes::{allowed_redirect, check_password, dummy_hash, hash_password, redirect_for};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use fb_core::AuthConfig;
use fb_db::Db;
use serde_json::Value;
use std::sync::Arc;

pub const PREFIX: &str = "/auth/v1";

/// The auth service. Cheap to clone.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    /// The settings from the file (`forkbase.toml`, `FORKBASE_*`): what the dashboard's settings start from.
    file: AuthConfig,
    /// The settings in force: the file's with the dashboard's on top, and the mailer they make. Swapped whole when
    /// the dashboard saves (here, or on another instance: see `start_pruning`).
    live: std::sync::RwLock<settings::Live>,
    sealer: keys::Sealer,
    keys: keys::Keys,
    http: reqwest::Client,
}

/// Who is calling, by their API key and access token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The `anon` key alone: someone not signed in.
    Anon,
    /// A signed-in person's access token.
    Authenticated,
    /// The `service_role` key: the app's own server. Bypasses row-level security.
    Service,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Anon => "anon",
            Role::Authenticated => "authenticated",
            Role::Service => "service_role",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Caller {
    pub role: Role,
    /// The claims of the token that decided the role (for a person: `sub`, `email`, `session_id`, ...).
    pub claims: Value,
}

impl Caller {
    pub fn user_id(&self) -> Option<&str> {
        (self.role == Role::Authenticated).then(|| self.claims["sub"].as_str()).flatten()
    }
}

impl Auth {
    /// `secret` is the instance's own (`secrets.json`): it seals the signing keys kept in the database.
    pub fn new(db: Db, cfg: &AuthConfig, secret: &str) -> Result<Auth, String> {
        let base = cfg.external_url.clone().ok_or("auth.external_url is not set")?;
        let issuer = format!("{}{PREFIX}", base.trim_end_matches('/'));
        let sealer = keys::Sealer::from_secret(secret);
        let keys = keys::Keys::new(db.clone(), sealer.clone(), issuer);
        let live = settings::Live::new(cfg.clone(), Default::default())?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("forkbase/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Auth { inner: Arc::new(Inner { db, file: cfg.clone(), live: std::sync::RwLock::new(live), sealer, keys, http }) })
    }

    pub(crate) fn db(&self) -> &Db {
        &self.inner.db
    }
    /// The settings in force now (the file's, with the dashboard's on top).
    pub(crate) fn cfg(&self) -> Arc<AuthConfig> {
        self.inner.live.read().unwrap_or_else(|e| e.into_inner()).cfg.clone()
    }
    pub(crate) fn file_cfg(&self) -> &AuthConfig {
        &self.inner.file
    }
    pub(crate) fn sealer(&self) -> &keys::Sealer {
        &self.inner.sealer
    }
    pub(crate) fn set_live(&self, live: settings::Live) {
        *self.inner.live.write().unwrap_or_else(|e| e.into_inner()) = live;
    }
    pub fn keys(&self) -> &keys::Keys {
        &self.inner.keys
    }
    /// The mailer for the settings in force.
    pub fn mailer(&self) -> Arc<mail::Mailer> {
        self.inner.live.read().unwrap_or_else(|e| e.into_inner()).mailer.clone()
    }
    /// Whether sign-in emails go anywhere: a mailer, or the send-email hook.
    pub fn emails_on(&self) -> bool {
        self.mailer().on() || self.cfg().hooks.send_email.on()
    }
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.inner.http
    }

    /// This server's auth base, as tokens name it (`<external_url>/auth/v1`).
    pub fn issuer(&self) -> &str {
        self.inner.keys.issuer()
    }

    /// Makes the signing key if there is none, puts the dashboard's settings in force, and returns the API keys. Run
    /// once at start.
    pub async fn prepare(&self) -> Res<ApiKeys> {
        self.inner.keys.prepare().await?;
        settings::load(self).await?;
        self.inner.keys.api_keys().await
    }

    /// Removes expired rows once an hour, off any request's path; and every `settings::REFRESH`, takes up settings
    /// another instance saved.
    pub fn start_pruning(&self) -> tokio::task::JoinHandle<()> {
        let auth = self.clone();
        tokio::spawn(async move {
            let mut last = std::time::Instant::now() - std::time::Duration::from_secs(3600);
            loop {
                if last.elapsed() >= std::time::Duration::from_secs(3600) {
                    last = std::time::Instant::now();
                    if let Err(e) = store::prune(auth.db(), store::Lifetimes::of(&auth.cfg())).await {
                        tracing::warn!("auth pruning: {}", e.message);
                    }
                }
                if let Err(e) = settings::refresh(&auth).await {
                    tracing::warn!("auth settings: {}", e.message);
                }
                tokio::time::sleep(settings::REFRESH).await;
            }
        })
    }

    /// The `/auth/v1` routes, with their CORS.
    pub fn router(&self) -> Router {
        routes::router(self.clone())
            .merge(admin::router(self.clone()))
            .merge(social::router(self.clone()))
            .merge(sso::router(self.clone()))
            .merge(settings::router(self.clone()))
            .merge(mfa::router(self.clone()))
            .layer(axum::middleware::from_fn_with_state(self.clone(), cors))
    }

    /// Who is calling: the `apikey` header must hold an API key this server signed; then an
    /// `Authorization: Bearer` token, if any, decides (a person's access token, or the service key).
    pub async fn caller(&self, headers: &HeaderMap) -> Res<Caller> {
        let bearer = bearer(headers);
        let apikey = headers.get("apikey").and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
        let key = apikey.or(bearer).ok_or_else(|| {
            Fail::unauthorized("send your API key in the apikey header (the anon key in browsers, service_role on servers)")
        })?;
        let claims = self.inner.keys.verify(key).await.ok_or_else(|| Fail::unauthorized("the API key is not valid"))?;
        let role = match claims["role"].as_str() {
            Some("anon") => Role::Anon,
            Some("service_role") => Role::Service,
            _ if apikey.is_none() => {
                return Err(Fail::unauthorized("send the API key in the apikey header beside the access token"));
            }
            _ => return Err(Fail::unauthorized("the apikey header holds an access token, not an API key")),
        };
        let Some(b) = bearer.filter(|b| Some(*b) != apikey) else { return Ok(Caller { role, claims }) };
        let bc = self
            .inner
            .keys
            .verify(b)
            .await
            .ok_or_else(|| Fail::unauthorized("the access token is not valid or has expired: refresh it"))?;
        match bc["role"].as_str() {
            Some("authenticated") => Ok(Caller { role: Role::Authenticated, claims: bc }),
            Some("service_role") => Ok(Caller { role: Role::Service, claims: bc }),
            Some("anon") => Ok(Caller { role: Role::Anon, claims: bc }),
            _ => Err(Fail::unauthorized("the access token is not valid")),
        }
    }

    /// Whether a browser at `origin` may call this server.
    pub fn origin_allowed(&self, origin: &str) -> bool {
        let cfg = self.cfg();
        cfg.origins.iter().any(|o| o.trim_end_matches('/').eq_ignore_ascii_case(origin))
            || cfg.site_url.as_deref().and_then(origin_of).is_some_and(|o| o.eq_ignore_ascii_case(origin))
            || cfg.redirect_urls.iter().filter_map(|u| origin_of(u)).any(|o| o.eq_ignore_ascii_case(origin))
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn origin_of(u: &str) -> Option<String> {
    url::Url::parse(u).ok().map(|u| u.origin().ascii_serialization()).filter(|o| o != "null")
}

/// CORS: an allowed `Origin` is answered (preflight included); any other browser origin gets no CORS headers, so its
/// page can't read the answer. Calls without `Origin` (servers) pass.
pub async fn cors(State(auth): State<Auth>, req: Request, next: Next) -> Response {
    let origin = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).map(String::from);
    let allowed = origin.as_deref().is_some_and(|o| auth.origin_allowed(o));
    let preflight = req.method() == Method::OPTIONS && req.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let mut r = if preflight {
        if allowed {
            StatusCode::NO_CONTENT.into_response()
        } else {
            Fail::forbidden("this origin may not call this server: add it to auth.origins").into_response()
        }
    } else {
        next.run(req).await
    };
    if allowed {
        let h = r.headers_mut();
        if let Some(o) = origin.as_deref().and_then(|o| HeaderValue::from_str(o).ok()) {
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
        }
        h.insert(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, HeaderValue::from_static("true"));
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(
                "content-range, location, etag, content-disposition, accept-ranges, content-length, last-modified, \
                 upload-offset, upload-length, upload-expires, tus-resumable, tus-version, tus-extension, tus-max-size",
            ),
        );
        h.append(header::VARY, HeaderValue::from_static("Origin"));
        if preflight {
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(
                    "authorization, apikey, content-type, prefer, range, x-client-info, accept-profile, content-profile, \
                     x-upsert, cache-control, x-metadata, if-none-match, if-modified-since, if-range, tus-resumable, \
                     upload-length, upload-defer-length, upload-metadata, upload-offset, x-http-method-override, x-signature",
                ),
            );
            h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
        }
    }
    r
}

/// Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso(1_796_083_199), "2026-11-30T23:59:59Z");
    }

    #[test]
    fn origins() {
        assert_eq!(origin_of("http://localhost:3000/app?x=1").as_deref(), Some("http://localhost:3000"));
        assert_eq!(origin_of("not a url"), None);
    }
}
