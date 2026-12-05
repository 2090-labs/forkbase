//! Social sign-in: Google, GitHub, Apple, Microsoft (Azure), GitLab, Bitbucket, Discord, Facebook, X (Twitter),
//! Slack, Spotify, Twitch, LinkedIn, Notion, Zoom, Keycloak, WorkOS, Figma and Kakao, each described as data in
//! `providers`. `GET /auth/v1/authorize?provider=&redirect_to=&code_challenge=` sends the browser to the provider; it
//! comes back to `/auth/v1/callback/<provider>` (a `GET`, or a form `POST` from Apple), which finds or makes the
//! person and goes on to the app's page with a one-time `?code=` (redeemed with `grant_type=pkce`).
//!
//! An account at a provider is linked to a user by the provider's own id. The first time, it is linked to the user
//! with the same address only when the provider says the address is verified.

use crate::error::{Fail, Res};
use crate::keys::{now, s256};
use crate::providers::{self, Extra, Source, Spec};
use crate::routes::{CODE_TTL_S, MAX_NAME, allowed_redirect, challenge, event, page, redirect_for, with_params};
use crate::store::{self, NewOnce, NewUser, User};
use crate::{Auth, PREFIX};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use fb_core::config::Provider;
use serde::Deserialize;
use serde_json::{Value, json};

const STATE_TTL_S: i64 = 600;

pub fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/authorize"), get(authorize))
        .route(&format!("{PREFIX}/callback/{{provider}}"), get(callback_get).post(callback_post))
        .with_state(auth)
}

pub(crate) fn label(p: &str) -> &'static str {
    providers::spec(p).map(|s| s.label).unwrap_or("the provider")
}

/// Whether provider `p` is set up in `cfg`.
pub(crate) fn on(cfg: &fb_core::AuthConfig, p: &str) -> bool {
    match (providers::spec(p), cfg.provider(p)) {
        (Some(sp), Some(s)) => providers::ready(sp, s),
        _ => false,
    }
}

fn setup(auth: &Auth, p: &str) -> Res<(&'static Spec, Provider)> {
    let sp = providers::spec(p).ok_or_else(|| {
        Fail::bad(format!("provider is one of: {}", providers::ids().collect::<Vec<_>>().join(", ")))
    })?;
    let cfg = auth.cfg();
    let s = cfg.provider(p).cloned().unwrap_or_default();
    if providers::ready(sp, &s) { Ok((sp, s)) } else { Err(Fail::bad(format!("{} sign-in is not set up on this server", sp.label))) }
}

fn callback_url(auth: &Auth, p: &str) -> String {
    format!("{}/callback/{p}", auth.issuer())
}

#[derive(Deserialize)]
struct Start {
    provider: String,
    redirect_to: Option<String>,
    code_challenge: Option<String>,
    /// More scopes, beside the provider's (supabase-js `options.scopes`).
    scopes: Option<String>,
    /// WorkOS: which connection, organization or provider signs in.
    connection: Option<String>,
    organization: Option<String>,
    workos_provider: Option<String>,
}

async fn authorize(State(auth): State<Auth>, Query(q): Query<Start>) -> Res<Response> {
    let (sp, s) = setup(&auth, &q.provider)?;
    let back = redirect_for(&auth, q.redirect_to.as_deref())?
        .ok_or_else(|| Fail::bad("there is no page to come back to: set auth.site_url, or send redirect_to"))?;
    let app_challenge = challenge(q.code_challenge.as_deref())?;
    if sp.id == "workos" && q.connection.is_none() && q.organization.is_none() && q.workos_provider.is_none() {
        return Err(Fail::bad("WorkOS needs connection, organization or workos_provider"));
    }
    let state = fb_core::token("st_");
    let verifier = fb_core::token("pk_");
    let c = auth.db().conn().await?;
    c.execute(
        "insert into auth.oauth_states (state, provider, redirect_to, verifier, app_challenge, expires) \
         values ($1, $2, $3, $4, $5, $6)",
        &[&state, &q.provider, &back, &verifier, &app_challenge, &(now() + STATE_TTL_S)],
    )
    .await?;
    let u = providers::urls(sp, &s);
    let redirect_uri = callback_url(&auth, sp.id);
    let mut scope = s.scopes.clone().filter(|x| !x.trim().is_empty()).unwrap_or_else(|| sp.scopes.to_string());
    if let Some(more) = q.scopes.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
        for m in more.split([' ', ',']).filter(|m| !m.is_empty()) {
            if !scope.split(' ').any(|have| have == m) {
                scope = format!("{scope} {m}").trim().to_string();
            }
        }
    }
    let challenge = s256(&verifier);
    let mut ps: Vec<(&str, &str)> =
        vec![("client_id", s.client_id.as_str()), ("redirect_uri", redirect_uri.as_str()), ("response_type", "code"), ("state", state.as_str())];
    if !scope.is_empty() {
        ps.push(("scope", scope.as_str()));
    }
    if sp.pkce {
        ps.push(("code_challenge", challenge.as_str()));
        ps.push(("code_challenge_method", "S256"));
    }
    ps.extend_from_slice(sp.params);
    for (k, v) in [("connection", &q.connection), ("organization", &q.organization), ("provider", &q.workos_provider)] {
        if sp.id == "workos"
            && let Some(v) = v
        {
            ps.push((k, v.as_str()));
        }
    }
    Ok(Redirect::to(&with_params(&u.auth, &ps)).into_response())
}

#[derive(Deserialize, Default)]
struct Back {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    /// Apple, on a first sign-in: `{"name": {"firstName", "lastName"}, "email"}`.
    user: Option<String>,
}

#[derive(Default)]
pub(crate) struct Profile {
    pub subject: String,
    pub email: Option<String>,
    pub verified: bool,
    pub name: Option<String>,
    pub avatar: Option<String>,
}

async fn callback_get(State(auth): State<Auth>, Path(provider): Path<String>, h: HeaderMap, Query(q): Query<Back>) -> Response {
    callback(auth, provider, h, q).await
}

async fn callback_post(State(auth): State<Auth>, Path(provider): Path<String>, h: HeaderMap, Form(q): Form<Back>) -> Response {
    callback(auth, provider, h, q).await
}

async fn callback(auth: Auth, provider: String, h: HeaderMap, q: Back) -> Response {
    let row = async {
        let c = auth.db().conn().await?;
        let r = c
            .query_opt(
                "delete from auth.oauth_states where state = $1 and provider = $2 and expires > $3 \
                 returning redirect_to, verifier, app_challenge",
                &[&q.state.as_deref().unwrap_or(""), &provider, &now()],
            )
            .await?;
        Ok::<_, Fail>(r)
    }
    .await;
    let Ok(Some(row)) = row else {
        return page("This sign-in has expired", "Go back to the app and start signing in again.");
    };
    let (back, verifier, app_challenge): (String, String, String) = (row.get(0), row.get(1), row.get(2));
    if allowed_redirect(&auth, &back).is_err() {
        return page("This sign-in can't finish", "The page it would return to is no longer one this app allows.");
    }
    let fail = |code: &str, why: &str| Redirect::to(&with_params(&back, &[("error", code), ("error_description", why)])).into_response();
    if q.error.is_some() {
        return fail("access_denied", &format!("{} sign-in was cancelled", label(&provider)));
    }
    match finish(&auth, &provider, &q, &verifier, &app_challenge, &h).await {
        Ok(code) => Redirect::to(&with_params(&back, &[("code", &code), ("type", &provider)])).into_response(),
        Err(e) => fail(e.code, &e.message),
    }
}

async fn finish(auth: &Auth, p: &str, q: &Back, verifier: &str, app_challenge: &str, h: &HeaderMap) -> Res<String> {
    let (sp, s) = setup(auth, p)?;
    let profile = fetch_profile(auth, sp, &s, q, verifier).await?;
    let user = person(auth, p, sp.label, &profile, h).await?;
    once_code(auth, &user, p, app_challenge).await
}

/// The one-time `?code=` a sign-in by `method` hands the app's page.
pub(crate) async fn once_code(auth: &Auth, user: &User, method: &str, app_challenge: &str) -> Res<String> {
    let (code, _) = store::new_once(
        auth.db(),
        NewOnce {
            kind: "code",
            email: &user.email,
            user_id: Some(&user.id),
            ttl_s: CODE_TTL_S,
            code: false,
            detail: json!({"method": method, "challenge": app_challenge}),
        },
    )
    .await?;
    Ok(code)
}

/// The user a provider's account signs in: linked before, else the one with its (verified) address, else new.
/// `p` names the provider in identities and `app_metadata` (`google`, `sso:<id>`), `label` in messages.
pub(crate) async fn person(auth: &Auth, p: &str, label: &str, prof: &Profile, h: &HeaderMap) -> Res<User> {
    let t = now();
    let c = auth.db().conn().await?;
    let linked = c
        .query_opt(
            "update auth.identities set last_use = $3 where provider = $1 and subject = $2 returning user_id",
            &[&p, &prof.subject, &t],
        )
        .await?;
    drop(c);
    let mut user = match linked {
        Some(r) => {
            let uid: String = r.get(0);
            store::user_by_id(auth.db(), &uid).await?.ok_or_else(|| Fail::unauthorized("the account is gone"))?
        }
        None => {
            let e = prof
                .email
                .as_deref()
                .map(crate::routes::email)
                .transpose()?
                .ok_or_else(|| Fail::bad(format!("{label} didn't share an email address: allow it and try again")))?;
            let user = match store::user_by_email(auth.db(), &e).await? {
                Some(u) if prof.verified => {
                    if u.email_verified.is_none() {
                        // Nobody proved this address before: whoever made the account may not own it, so their
                        // password, sessions and pending links go before the address's proven owner is let in.
                        store::disown(auth.db(), &u.id).await?;
                        event(auth, "unproven_credentials_removed", Some(&u.id), Some(&e), Some(h), json!({"provider": p}))
                            .await;
                        store::user_by_id(auth.db(), &u.id).await?.ok_or_else(|| Fail::unauthorized("the account is gone"))?
                    } else {
                        u
                    }
                }
                Some(_) => {
                    return Err(Fail::conflict(format!(
                        "an account with {e} exists, and {label} hasn't verified that address: sign in another way"
                    )));
                }
                None if auth.cfg().signups => {
                    let name = prof.name.as_deref().map(|n| n.trim().chars().take(MAX_NAME).collect::<String>()).filter(|n| !n.is_empty());
                    let mut meta = serde_json::Map::new();
                    if let Some(n) = &name {
                        meta.insert("full_name".into(), json!(n));
                    }
                    if let Some(a) = prof.avatar.as_deref().filter(|a| a.starts_with("https://") || a.starts_with("http://")) {
                        meta.insert("avatar_url".into(), json!(a));
                    }
                    let made = crate::routes::make_user(
                        auth,
                        NewUser {
                            id: None,
                            email: Some(&e),
                            password_hash: None,
                            name,
                            verified: prof.verified,
                            app_metadata: json!({"provider": p, "providers": [p]}),
                            user_metadata: Value::Object(meta),
                            anonymous: false,
                            phone: None,
                            phone_verified: false,
                        },
                        h,
                    )
                    .await?;
                    // Lost a race to another sign-up for this address: start over, so the account that won goes
                    // through the checks above (verified address, unproven credentials) like any found one.
                    let Some(u) = made else {
                        return Err(Fail::conflict("that email just got an account: sign in again"));
                    };
                    event(auth, "signup", Some(&u.id), Some(&e), Some(h), json!({"method": p})).await;
                    u
                }
                None => return Err(Fail::forbidden("this app does not take new sign-ups")),
            };
            let c = auth.db().conn().await?;
            let r = c
                .execute(
                    "insert into auth.identities (provider, subject, user_id, email, created, last_use) \
                     values ($1, $2, $3, $4, $5, $5)",
                    &[&p, &prof.subject, &user.id, &e, &t],
                )
                .await;
            drop(c);
            if let Err(x) = r
                && !crate::error::is_unique(&x)
            {
                return Err(x.into());
            }
            event(auth, "identity_linked", Some(&user.id), Some(&e), Some(h), json!({"provider": p})).await;
            user
        }
    };
    if user.disabled {
        return Err(Fail::forbidden("this account is disabled"));
    }
    if prof.verified && prof.email.as_deref().map(str::to_ascii_lowercase).as_deref() == Some(user.email.as_str()) {
        store::mark_verified(auth.db(), &mut user).await?;
    }
    Ok(user)
}

fn upstream(label: &str, what: &str) -> Fail {
    Fail::upstream(format!("{label} sign-in failed ({what}): try again"))
}

/// The client secret: the setting, or (Apple) one made from the key.
fn secret(sp: &Spec, s: &Provider) -> Res<String> {
    if !s.client_secret.is_empty() || !sp.apple {
        return Ok(s.client_secret.as_str().to_string());
    }
    crate::jwt::apple_secret(s.team_id.trim(), s.key_id.trim(), s.client_id.trim(), s.private_key.as_str())
        .map_err(|e| Fail::bad(format!("Apple sign-in: {e}")))
}

/// Trades the code for the provider's token answer.
async fn token(auth: &Auth, sp: &Spec, s: &Provider, code: &str, verifier: &str) -> Res<Value> {
    let u = providers::urls(sp, s);
    let redirect_uri = callback_url(auth, sp.id);
    let secret = secret(sp, s)?;
    let mut form: Vec<(&str, &str)> =
        vec![("code", code), ("redirect_uri", redirect_uri.as_str()), ("grant_type", "authorization_code")];
    if sp.pkce {
        form.push(("code_verifier", verifier));
    }
    if !sp.basic {
        form.push(("client_id", s.client_id.as_str()));
        form.push(("client_secret", secret.as_str()));
    }
    let mut req = auth.http().post(&u.token).header("accept", "application/json");
    if sp.basic {
        req = req.basic_auth(&s.client_id, Some(&secret));
    }
    req = if sp.json_token {
        let body: serde_json::Map<String, Value> = form.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        req.json(&body)
    } else {
        req.form(&form)
    };
    let res = req.send().await.map_err(|_| upstream(sp.label, "no answer"))?;
    let ok = res.status().is_success();
    let text = res.text().await.map_err(|_| upstream(sp.label, "an unreadable answer"))?;
    // JSON, or a form-encoded answer (older OAuth servers)
    let t: Value = serde_json::from_str(&text).unwrap_or_else(|_| {
        Value::Object(url::form_urlencoded::parse(text.as_bytes()).map(|(k, v)| (k.into_owned(), json!(v.into_owned()))).collect())
    });
    if !ok || t["access_token"].as_str().is_none() {
        return Err(upstream(sp.label, "the code was refused"));
    }
    Ok(t)
}

async fn get_json(auth: &Auth, sp: &Spec, s: &Provider, url: &str, token: &str) -> Res<Value> {
    let mut req = auth.http().get(url).bearer_auth(token).header("accept", "application/json");
    for (k, v) in sp.headers {
        req = req.header(*k, *v);
    }
    if let Some(hn) = sp.client_id_header {
        req = req.header(hn, s.client_id.as_str());
    }
    req.send()
        .await
        .map_err(|_| upstream(sp.label, "no profile"))?
        .error_for_status()
        .map_err(|_| upstream(sp.label, "the profile was refused"))?
        .json()
        .await
        .map_err(|_| upstream(sp.label, "an unreadable profile"))
}

/// The person at the provider, by the code it handed back.
async fn fetch_profile(auth: &Auth, sp: &Spec, s: &Provider, q: &Back, verifier: &str) -> Res<Profile> {
    let code = q.code.as_deref().unwrap_or("");
    if code.is_empty() {
        return Err(upstream(sp.label, "no code"));
    }
    let t = token(auth, sp, s, code, verifier).await?;
    let access = t["access_token"].as_str().unwrap_or_default().to_string();
    let u = providers::urls(sp, s);
    let v: Value = match sp.from {
        Source::Profile => {
            // GitHub's and Bitbucket's setting is the API's base: the person is at /user under it
            let at = match sp.extra {
                Extra::GithubEmails | Extra::BitbucketEmails => format!("{}/user", u.profile),
                _ => u.profile.clone(),
            };
            get_json(auth, sp, s, &at, &access).await?
        }
        Source::Token(path) => providers::at(&t, path).cloned().ok_or_else(|| upstream(sp.label, "no profile in the answer"))?,
        Source::IdToken => {
            let idt = t["id_token"].as_str().ok_or_else(|| upstream(sp.label, "no ID token"))?;
            let jwks = s.jwks_url.clone().unwrap_or_else(|| sp.jwks.to_string());
            let claims = crate::jwt::verify(auth.http(), &jwks, idt).await.map_err(|e| upstream(sp.label, &e.message))?;
            crate::jwt::check_claims(&claims, Some(sp.issuer), s.client_id.trim(), None).map_err(|e| upstream(sp.label, &e))?;
            claims
        }
    };
    let subject = providers::text(&v, sp.id_at).ok_or_else(|| upstream(sp.label, "no account id"))?;
    let mut p = Profile {
        subject,
        email: providers::text(&v, sp.email_at),
        verified: providers::verified(sp, &v),
        name: providers::text(&v, sp.name_at),
        avatar: providers::text(&v, sp.avatar_at),
    };
    match sp.extra {
        Extra::GithubEmails => {
            // the primary, verified address (the profile's public one may be absent or unverified)
            let emails = get_json(auth, sp, s, &format!("{}/user/emails", u.profile), &access).await.unwrap_or(json!([]));
            let primary = emails.as_array().and_then(|a| a.iter().find(|e| e["primary"] == true && e["verified"] == true));
            match primary {
                Some(e) => {
                    p.email = e["email"].as_str().map(String::from);
                    p.verified = true;
                }
                None => p.verified = false,
            }
        }
        Extra::BitbucketEmails => {
            let emails = get_json(auth, sp, s, &format!("{}/user/emails", u.profile), &access).await.unwrap_or(json!({}));
            let primary = emails["values"].as_array().and_then(|a| a.iter().find(|e| e["is_primary"] == true));
            if let Some(e) = primary {
                p.email = e["email"].as_str().map(String::from);
                p.verified = e["is_confirmed"] == true;
            }
        }
        Extra::DiscordAvatar => {
            if let (Some(id), Some(h)) = (v["id"].as_str(), v["avatar"].as_str()) {
                p.avatar = Some(format!("https://cdn.discordapp.com/avatars/{id}/{h}.png"));
            }
        }
        Extra::None => {}
    }
    if sp.id == "workos" {
        let last = providers::text(&v, &["last_name"]);
        p.name = match (p.name.take(), last) {
            (Some(f), Some(l)) => Some(format!("{f} {l}")),
            (f, l) => f.or(l),
        };
    }
    if sp.id == "zoom"
        && let (Some(f), Some(l)) = (providers::text(&v, &["first_name"]), providers::text(&v, &["last_name"]))
        && providers::text(&v, &["display_name"]).is_none()
    {
        p.name = Some(format!("{f} {l}"));
    }
    if sp.apple
        && p.name.is_none()
        && let Some(u) = q.user.as_deref().and_then(|u| serde_json::from_str::<Value>(u).ok())
    {
        let f = providers::text(&u, &["name.firstName"]);
        let l = providers::text(&u, &["name.lastName"]);
        p.name = match (f, l) {
            (Some(f), Some(l)) => Some(format!("{f} {l}")),
            (f, l) => f.or(l),
        };
    }
    Ok(p)
}
