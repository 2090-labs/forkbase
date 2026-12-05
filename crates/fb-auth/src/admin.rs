//! `/auth/v1/admin`: managing people from the app's server (the `service_role` key only). List, find, make, change,
//! disable and remove users; invite by email; end someone's sessions; read what happened; rotate the signing key.

use crate::error::{Body, Fail, Res};
use crate::keys::now;
use crate::routes::{event, hash_password, metadata, name, password, redirect_for, send_reset, service};
use crate::store::{self, NewUser, USER_COLS, User};
use crate::{Auth, PREFIX};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/admin/users"), get(list).post(create))
        .route(&format!("{PREFIX}/admin/users/{{id}}"), get(one).put(update).delete(remove))
        .route(&format!("{PREFIX}/admin/users/{{id}}/sessions"), get(sessions))
        .route(&format!("{PREFIX}/admin/users/{{id}}/logout"), post(logout))
        .route(&format!("{PREFIX}/admin/invite"), post(invite))
        .route(&format!("{PREFIX}/admin/events"), get(events))
        .route(&format!("{PREFIX}/admin/keys"), get(keys))
        .route(&format!("{PREFIX}/admin/keys/rotate"), post(rotate))
        .route(&format!("{PREFIX}/admin/keys/{{kid}}/retire"), post(retire))
        .with_state(auth)
}

#[derive(Deserialize)]
struct ListQuery {
    page: Option<i64>,
    per_page: Option<i64>,
    /// part of an email address
    q: Option<String>,
}

/// `GET /admin/users?page=1&per_page=50&q=`: newest first.
async fn list(State(auth): State<Auth>, h: HeaderMap, Query(q): Query<ListQuery>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let per = q.per_page.unwrap_or(50).clamp(1, 1000);
    let page = q.page.unwrap_or(1).max(1);
    let off = (page - 1) * per;
    let c = auth.db().conn().await?;
    let pattern = q.q.as_deref().map(|s| format!("%{}%", s.trim().to_ascii_lowercase().replace('\\', "").replace('%', "").replace('_', "")));
    let (rows, total) = match &pattern {
        Some(p) => (
            c.query(
                &format!(
                    "select {USER_COLS} from auth.users where email like $1 or phone like $1 \
                     order by created desc, id desc limit $2 offset $3"
                ),
                &[p, &per, &off],
            )
            .await?,
            c.query_one("select count(*) from auth.users where email like $1 or phone like $1", &[p]).await?.get::<_, i64>(0),
        ),
        None => (
            c.query(&format!("select {USER_COLS} from auth.users order by created desc, id desc limit $1 offset $2"), &[&per, &off])
                .await?,
            c.query_one("select count(*) from auth.users", &[]).await?.get::<_, i64>(0),
        ),
    };
    let users: Vec<Value> = rows.iter().map(|r| User::of(r).admin_json()).collect();
    Ok(Json(json!({"users": users, "total": total, "page": page, "per_page": per})))
}

async fn found(auth: &Auth, id: &str) -> Res<User> {
    store::user_by_id(auth.db(), id).await?.ok_or_else(|| Fail::not_found("no such user"))
}

/// `GET /admin/users/{id}`.
async fn one(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let u = found(&auth, &id).await?;
    let c = auth.db().conn().await?;
    let ids = c
        .query("select provider, email, created, last_use from auth.identities where user_id = $1 order by created", &[&id])
        .await?;
    let mut u = u;
    crate::mfa::load_factors(&auth, &mut u).await?;
    let mut v = u.admin_json();
    v["identities"] = ids
        .iter()
        .map(|r| {
            json!({"provider": r.get::<_, String>(0), "email": r.get::<_, Option<String>>(1),
                   "created_at": crate::iso(r.get(2)), "last_use_at": crate::iso(r.get(3))})
        })
        .collect();
    Ok(Json(v))
}

#[derive(Deserialize)]
struct NewBody {
    email: Option<String>,
    /// a phone number, beside or instead of the email
    phone: Option<String>,
    /// the phone number counts as verified
    phone_confirm: Option<bool>,
    password: Option<String>,
    name: Option<String>,
    /// the address counts as verified
    email_confirm: Option<bool>,
    app_metadata: Option<Value>,
    user_metadata: Option<Value>,
}

/// `POST /admin/users {email?, phone?, password?, name?, email_confirm?, phone_confirm?, app_metadata?,
/// user_metadata?}`: an email, a phone number, or both.
async fn create(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<NewBody>) -> Res<(StatusCode, Json<Value>)> {
    service(&auth, &h).await?;
    let e = match b.email.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
        Some(x) => crate::routes::email(x)?,
        None => String::new(),
    };
    let phone = b.phone.as_deref().map(str::trim).filter(|x| !x.is_empty()).map(crate::phone::number).transpose()?;
    if e.is_empty() && phone.is_none() {
        return Err(Fail::bad("send an email, a phone, or both"));
    }
    let hash = match b.password {
        Some(p) => {
            password(&p)?;
            Some(hash_password(p).await?)
        }
        None => None,
    };
    let mut app = metadata(b.app_metadata)?;
    app.as_object_mut().expect("object").entry("provider").or_insert(json!(if e.is_empty() { "phone" } else { "email" }));
    let made = store::create_user(
        auth.db(),
        NewUser {
            id: None,
            email: (!e.is_empty()).then_some(e.as_str()),
            password_hash: hash,
            name: name(b.name.as_deref())?,
            verified: b.email_confirm.unwrap_or(false),
            app_metadata: app,
            user_metadata: metadata(b.user_metadata)?,
            phone: phone.as_deref(),
            phone_verified: b.phone_confirm.unwrap_or(false),
            anonymous: false,
        },
    )
    .await?
    .ok_or_else(|| Fail::conflict("that email or phone already has an account"))?;
    event(&auth, "admin_created", Some(&made.id), (!e.is_empty()).then_some(e.as_str()), Some(&h), json!({})).await;
    Ok((StatusCode::CREATED, Json(made.admin_json())))
}

#[derive(Deserialize)]
struct Change {
    email: Option<String>,
    /// a phone number ("" removes it)
    phone: Option<String>,
    phone_confirm: Option<bool>,
    password: Option<String>,
    name: Option<String>,
    email_confirm: Option<bool>,
    disabled: Option<bool>,
    app_metadata: Option<Value>,
    user_metadata: Option<Value>,
}

/// `PUT /admin/users/{id}`: any of email, password, name, email_confirm, disabled, app_metadata, user_metadata
/// (metadata replaced whole). Disabling, or a new password, ends their sessions.
async fn update(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>, Body(b): Body<Change>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let u = found(&auth, &id).await?;
    let t = now();
    let c = auth.db().conn().await?;
    let mut end = false;
    if let Some(e) = &b.email {
        let e = crate::routes::email(e)?;
        if e != u.email {
            let r = c.execute("update auth.users set email = $2, email_verified = null, is_anonymous = false, updated = $3 where id = $1", &[&id, &e, &t]).await;
            match r {
                Err(x) if crate::error::is_unique(&x) => return Err(Fail::conflict("that email already has an account")),
                r => {
                    r?;
                }
            }
            // links already mailed to the old address must not work for the account now
            c.execute("update auth.one_time set used = $2 where user_id = $1 and used is null", &[&id, &t]).await?;
        }
    }
    if let Some(ph) = b.phone.as_deref().map(str::trim) {
        let ph = if ph.is_empty() { None } else { Some(crate::phone::number(ph)?) };
        if ph.is_none() && u.email.is_empty() {
            return Err(Fail::bad("this user has no email: they need their phone number"));
        }
        if ph != u.phone {
            let r = c.execute("update auth.users set phone = $2, phone_verified = null, updated = $3 where id = $1", &[&id, &ph, &t]).await;
            match r {
                Err(x) if crate::error::is_unique(&x) => return Err(Fail::conflict("that phone already has an account")),
                r => {
                    r?;
                }
            }
            // codes texted to the old number must not work for the account now
            c.execute("update auth.sms_codes set used = $2 where user_id = $1 and used is null", &[&id, &t]).await?;
        }
    }
    match b.phone_confirm {
        Some(true) => {
            c.execute(
                "update auth.users set phone_verified = $2, updated = $2 where id = $1 and phone is not null and phone_verified is null",
                &[&id, &t],
            )
            .await?;
        }
        Some(false) => {
            c.execute("update auth.users set phone_verified = null, updated = $2 where id = $1", &[&id, &t]).await?;
        }
        None => {}
    }
    if let Some(p) = b.password {
        password(&p)?;
        let hash = hash_password(p).await?;
        c.execute("update auth.users set password_hash = $2, updated = $3 where id = $1", &[&id, &hash, &t]).await?;
        end = true;
    }
    if b.name.is_some() {
        let n = name(b.name.as_deref())?;
        c.execute("update auth.users set name = $2, updated = $3 where id = $1", &[&id, &n, &t]).await?;
    }
    match b.email_confirm {
        Some(true) => {
            c.execute("update auth.users set email_verified = $2, updated = $2 where id = $1 and email_verified is null", &[&id, &t])
                .await?;
        }
        Some(false) => {
            c.execute("update auth.users set email_verified = null, updated = $2 where id = $1", &[&id, &t]).await?;
        }
        None => {}
    }
    if let Some(d) = b.disabled {
        c.execute("update auth.users set disabled = $2, updated = $3 where id = $1", &[&id, &d, &t]).await?;
        end |= d;
    }
    if b.app_metadata.is_some() {
        let m = metadata(b.app_metadata)?.to_string();
        c.execute("update auth.users set app_metadata = $2, updated = $3 where id = $1", &[&id, &m, &t]).await?;
    }
    if b.user_metadata.is_some() {
        let m = metadata(b.user_metadata)?.to_string();
        c.execute("update auth.users set user_metadata = $2, updated = $3 where id = $1", &[&id, &m, &t]).await?;
    }
    drop(c);
    if end {
        store::end_sessions(auth.db(), &id, None).await?;
    }
    event(&auth, "admin_updated", Some(&id), Some(&u.email), Some(&h), json!({})).await;
    Ok(Json(found(&auth, &id).await?.admin_json()))
}

/// `DELETE /admin/users/{id}`: the user and everything theirs.
async fn remove(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<StatusCode> {
    service(&auth, &h).await?;
    let u = found(&auth, &id).await?;
    store::delete_user(auth.db(), &id).await?;
    event(&auth, "admin_deleted", Some(&id), Some(&u.email), Some(&h), json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn sessions(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    found(&auth, &id).await?;
    Ok(Json(json!({"sessions": store::sessions(auth.db(), &id).await?})))
}

/// `POST /admin/users/{id}/logout`: ends every session they have.
async fn logout(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let u = found(&auth, &id).await?;
    let n = store::end_sessions(auth.db(), &id, None).await?;
    event(&auth, "admin_signout", Some(&id), Some(&u.email), Some(&h), json!({"sessions": n})).await;
    Ok(Json(json!({"ended": n})))
}

#[derive(Deserialize)]
struct Invite {
    email: String,
    redirect_to: Option<String>,
    name: Option<String>,
    user_metadata: Option<Value>,
}

/// `POST /admin/invite {email, redirect_to?, name?, user_metadata?}`: makes the user (if new) and emails a link to
/// the app's page (`?type=invite&token=`), where they set a password with `POST /reset`.
async fn invite(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<Invite>) -> Res<(StatusCode, Json<Value>)> {
    service(&auth, &h).await?;
    if !auth.emails_on() {
        return Err(Fail::new(StatusCode::SERVICE_UNAVAILABLE, "email_off", "email is not set up on this server"));
    }
    let e = crate::routes::email(&b.email)?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?
        .ok_or_else(|| Fail::bad("there is no page to accept the invitation on: set auth.site_url, or send redirect_to"))?;
    let user = match store::user_by_email(auth.db(), &e).await? {
        Some(u) => u,
        None => store::create_user(
            auth.db(),
            NewUser {
                id: None,
                email: Some(&e),
                password_hash: None,
                name: name(b.name.as_deref())?,
                verified: false,
                app_metadata: json!({"provider": "email", "invited": true}),
                user_metadata: metadata(b.user_metadata)?,
                phone: None,
                phone_verified: false,
                anonymous: false,
            },
        )
        .await?
        .ok_or_else(|| Fail::conflict("that email just got an account"))?,
    };
    if !send_reset(&auth, &user, &back, true).await? {
        return Err(Fail::new(StatusCode::TOO_MANY_REQUESTS, "too_many_emails", "that address had enough emails this hour"));
    }
    event(&auth, "invited", Some(&user.id), Some(&e), Some(&h), json!({})).await;
    Ok((StatusCode::CREATED, Json(user.admin_json())))
}

#[derive(Deserialize)]
struct EventsQuery {
    user_id: Option<String>,
    limit: Option<i64>,
}

/// `GET /admin/events?user_id=&limit=100`: what happened, newest first.
async fn events(State(auth): State<Auth>, h: HeaderMap, Query(q): Query<EventsQuery>) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    Ok(Json(json!({"events": store::events(auth.db(), q.user_id.as_deref(), limit).await?})))
}

async fn keys(State(auth): State<Auth>, h: HeaderMap) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    Ok(Json(json!({"keys": auth.keys().list().await?})))
}

/// `POST /admin/keys/rotate`: a new signing key, and the API keys it signs. The old key keeps verifying (old
/// sessions and API keys work) until it is retired.
async fn rotate(State(auth): State<Auth>, h: HeaderMap) -> Res<Json<Value>> {
    service(&auth, &h).await?;
    let kid = auth.keys().rotate().await?;
    let api = auth.keys().api_keys().await?;
    event(&auth, "key_rotated", None, None, Some(&h), json!({"kid": kid})).await;
    Ok(Json(json!({"kid": kid, "anon": api.anon, "service_role": api.service_role})))
}

/// `POST /admin/keys/{kid}/retire`: stops accepting what an old key signed (its API keys and sessions end).
async fn retire(State(auth): State<Auth>, h: HeaderMap, Path(kid): Path<String>) -> Res<StatusCode> {
    service(&auth, &h).await?;
    auth.keys().retire(&kid).await?;
    event(&auth, "key_retired", None, None, Some(&h), json!({"kid": kid})).await;
    Ok(StatusCode::NO_CONTENT)
}
