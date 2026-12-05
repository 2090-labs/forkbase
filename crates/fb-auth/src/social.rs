//! Sign-in with Google or GitHub. `GET /auth/v1/authorize?provider=&redirect_to=&code_challenge=` sends the browser
//! to the provider; it comes back to `/auth/v1/callback/<provider>`, which finds or makes the person and goes on to
//! the app's page with a one-time `?code=` (redeemed with `grant_type=pkce`).
//!
//! An account at a provider is linked to a user by the provider's own id. The first time, it is linked to the user
//! with the same address only when the provider says the address is verified.

use crate::error::{Fail, Res};
use crate::keys::{now, s256};
use crate::routes::{CODE_TTL_S, MAX_NAME, allowed_redirect, challenge, event, page, redirect_for, with_params};
use crate::store::{self, NewOnce, NewUser, User};
use crate::{Auth, PREFIX};
use axum::Router;
use axum::extract::{Path, Query, State};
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
        .route(&format!("{PREFIX}/callback/{{provider}}"), get(callback))
        .with_state(auth)
}

fn label(p: &str) -> &'static str {
    match p {
        "google" => "Google",
        "github" => "GitHub",
        _ => "the provider",
    }
}

fn setup(auth: &Auth, p: &str) -> Res<Provider> {
    let cfg = auth.cfg();
    let s = match p {
        "google" => cfg.google.clone(),
        "github" => cfg.github.clone(),
        _ => return Err(Fail::bad("provider is google or github")),
    };
    if s.on() { Ok(s) } else { Err(Fail::bad(format!("{} sign-in is not set up on this server", label(p)))) }
}

struct Urls {
    auth: String,
    token: String,
    api: String,
}

fn urls(p: &str, s: &Provider) -> Urls {
    let (a, t, api) = match p {
        "google" => (
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://oauth2.googleapis.com/token",
            "https://openidconnect.googleapis.com/v1/userinfo",
        ),
        _ => ("https://github.com/login/oauth/authorize", "https://github.com/login/oauth/access_token", "https://api.github.com"),
    };
    Urls {
        auth: s.auth_url.clone().unwrap_or_else(|| a.into()),
        token: s.token_url.clone().unwrap_or_else(|| t.into()),
        api: s.api_url.clone().unwrap_or_else(|| api.into()).trim_end_matches('/').to_string(),
    }
}

fn callback_url(auth: &Auth, p: &str) -> String {
    format!("{}/callback/{p}", auth.issuer())
}

#[derive(Deserialize)]
struct Start {
    provider: String,
    redirect_to: Option<String>,
    code_challenge: Option<String>,
}

async fn authorize(State(auth): State<Auth>, Query(q): Query<Start>) -> Res<Response> {
    let s = setup(&auth, &q.provider)?;
    let back = redirect_for(&auth, q.redirect_to.as_deref())?
        .ok_or_else(|| Fail::bad("there is no page to come back to: set auth.site_url, or send redirect_to"))?;
    let app_challenge = challenge(q.code_challenge.as_deref())?;
    let state = fb_core::token("st_");
    let verifier = fb_core::token("pk_");
    let c = auth.db().conn().await?;
    c.execute(
        "insert into auth.oauth_states (state, provider, redirect_to, verifier, app_challenge, expires) \
         values ($1, $2, $3, $4, $5, $6)",
        &[&state, &q.provider, &back, &verifier, &app_challenge, &(now() + STATE_TTL_S)],
    )
    .await?;
    let u = urls(&q.provider, &s);
    let redirect_uri = callback_url(&auth, &q.provider);
    let to = match q.provider.as_str() {
        "google" => with_params(
            &u.auth,
            &[
                ("client_id", s.client_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("response_type", "code"),
                ("scope", "openid email profile"),
                ("state", state.as_str()),
                ("code_challenge", s256(&verifier).as_str()),
                ("code_challenge_method", "S256"),
                ("prompt", "select_account"),
            ],
        ),
        _ => with_params(
            &u.auth,
            &[
                ("client_id", s.client_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("scope", "read:user user:email"),
                ("state", state.as_str()),
                ("code_challenge", s256(&verifier).as_str()),
                ("code_challenge_method", "S256"),
            ],
        ),
    };
    Ok(Redirect::to(&to).into_response())
}

#[derive(Deserialize)]
struct Back {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub(crate) struct Profile {
    pub subject: String,
    pub email: Option<String>,
    pub verified: bool,
    pub name: Option<String>,
}

async fn callback(State(auth): State<Auth>, Path(provider): Path<String>, h: HeaderMap, Query(q): Query<Back>) -> Response {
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
    match finish(&auth, &provider, q.code.as_deref().unwrap_or(""), &verifier, &app_challenge, &h).await {
        Ok(code) => Redirect::to(&with_params(&back, &[("code", &code), ("type", &provider)])).into_response(),
        Err(e) => fail(e.code, &e.message),
    }
}

async fn finish(auth: &Auth, p: &str, code: &str, verifier: &str, app_challenge: &str, h: &HeaderMap) -> Res<String> {
    let s = setup(auth, p)?;
    let profile = match p {
        "google" => google(auth, &s, code, verifier).await?,
        _ => github(auth, &s, code, verifier).await?,
    };
    let user = person(auth, p, &profile, h).await?;
    let (code, _) = store::new_once(
        auth.db(),
        NewOnce {
            kind: "code",
            email: &user.email,
            user_id: Some(&user.id),
            ttl_s: CODE_TTL_S,
            code: false,
            detail: json!({"method": p, "challenge": app_challenge}),
        },
    )
    .await?;
    Ok(code)
}

/// The user a provider's account signs in: linked before, else the one with its (verified) address, else new.
async fn person(auth: &Auth, p: &str, prof: &Profile, h: &HeaderMap) -> Res<User> {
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
            let e = prof.email.as_deref().map(crate::routes::email).transpose()?.ok_or_else(|| {
                Fail::bad(format!("{} didn't share an email address: allow it and try again", label(p)))
            })?;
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
                        "an account with {e} exists, and {} hasn't verified that address: sign in another way",
                        label(p)
                    )));
                }
                None if auth.cfg().signups => {
                    let name = prof.name.as_deref().map(|n| n.trim().chars().take(MAX_NAME).collect::<String>()).filter(|n| !n.is_empty());
                    let made = crate::routes::make_user(
                        auth,
                        NewUser {
                            id: None,
                            email: Some(&e),
                            password_hash: None,
                            name,
                            verified: prof.verified,
                            app_metadata: json!({"provider": p, "providers": [p]}),
                            user_metadata: json!({}),
                            anonymous: false,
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

fn upstream(p: &str, what: &str) -> Fail {
    Fail::upstream(format!("{} sign-in failed ({what}): try again", label(p)))
}

async fn token(auth: &Auth, p: &str, s: &Provider, code: &str, verifier: &str) -> Res<String> {
    let u = urls(p, s);
    let redirect_uri = callback_url(auth, p);
    let t: Value = auth
        .http()
        .post(&u.token)
        .header("accept", "application/json")
        .form(&[
            ("code", code),
            ("client_id", s.client_id.as_str()),
            ("client_secret", s.client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .map_err(|_| upstream(p, "no answer"))?
        .json()
        .await
        .map_err(|_| upstream(p, "an unreadable answer"))?;
    t["access_token"].as_str().map(String::from).ok_or_else(|| upstream(p, "the code was refused"))
}

async fn get_json(auth: &Auth, p: &str, url: &str, token: &str) -> Res<Value> {
    auth.http()
        .get(url)
        .bearer_auth(token)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| upstream(p, "no profile"))?
        .error_for_status()
        .map_err(|_| upstream(p, "the profile was refused"))?
        .json()
        .await
        .map_err(|_| upstream(p, "an unreadable profile"))
}

async fn google(auth: &Auth, s: &Provider, code: &str, verifier: &str) -> Res<Profile> {
    let tok = token(auth, "google", s, code, verifier).await?;
    let u = get_json(auth, "google", &urls("google", s).api, &tok).await?;
    Ok(Profile {
        subject: u["sub"].as_str().ok_or_else(|| upstream("google", "no account id"))?.to_string(),
        email: u["email"].as_str().map(String::from),
        verified: u["email_verified"].as_bool().unwrap_or(false),
        name: u["name"].as_str().map(String::from),
    })
}

async fn github(auth: &Auth, s: &Provider, code: &str, verifier: &str) -> Res<Profile> {
    let tok = token(auth, "github", s, code, verifier).await?;
    let api = urls("github", s).api;
    let u = get_json(auth, "github", &format!("{api}/user"), &tok).await?;
    let subject = u["id"].as_i64().map(|i| i.to_string()).ok_or_else(|| upstream("github", "no account id"))?;
    // the primary, verified address (the profile's public one may be absent or unverified)
    let emails = get_json(auth, "github", &format!("{api}/user/emails"), &tok).await.unwrap_or(json!([]));
    let primary = emails.as_array().and_then(|a| a.iter().find(|e| e["primary"] == true && e["verified"] == true));
    let (email, verified) = match primary {
        Some(e) => (e["email"].as_str().map(String::from), true),
        None => (u["email"].as_str().map(String::from), false),
    };
    Ok(Profile {
        subject,
        email,
        verified,
        name: u["name"].as_str().or(u["login"].as_str()).map(String::from),
    })
}
