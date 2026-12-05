//! The SQL editor's saved snippets, kept on the server (`/platform/v1/snippets`) so they follow the person to any
//! browser and can be shared with the team.
//!
//! - `GET /snippets?folder=&q=`: the caller's own snippets and those shared with the team, most recently changed
//!   first; `q` finds by name or text.
//! - `POST /snippets {name, sql, folder?, shared?}`: saves one (201).
//! - `GET /snippets/{id}`, `PATCH /snippets/{id} {name?, sql?, folder?, shared?}` (a null `folder` takes it out of
//!   its folder), `DELETE /snippets/{id}` (204).
//!
//! The owner is the member who saved it (`x-forkbase-member`, set by the team gate) or `service` (the service key).
//! Only its owner changes or deletes a snippet; a shared one is read by every member. Writes are for admins, as the
//! SQL editor is (the team gate refuses others).

use crate::App;
use crate::studio::service;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::body::Bytes;
use fb_auth::{Fail, Res};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The longest name, folder and text.
const NAME_MAX: usize = 200;
const FOLDER_MAX: usize = 100;
const SQL_MAX: usize = 1 << 20;
/// The most snippets one owner keeps.
const PER_OWNER: i64 = 2000;

const COLS: &str = "id, name, sql, folder, owner, owner_email, shared, created_at, updated_at";

/// Who saves: (`owner`, the email shown to the team).
fn owner(h: &HeaderMap) -> (String, Option<String>) {
    let me = crate::team::me(h);
    match (me["kind"].as_str(), me["id"].as_str()) {
        (Some("member"), Some(id)) => (id.to_string(), me["email"].as_str().map(String::from)),
        _ => ("service".to_string(), None),
    }
}

fn show(r: &fb_db::tokio_postgres::Row, me: &str) -> Value {
    let owner: String = r.get(4);
    json!({
        "id": r.get::<_, String>(0),
        "name": r.get::<_, String>(1),
        "sql": r.get::<_, String>(2),
        "folder": r.get::<_, Option<String>>(3),
        "owner": if owner == "service" { json!({ "kind": "service" }) } else { json!({ "kind": "member", "id": owner, "email": r.get::<_, Option<String>>(5) }) },
        "shared": r.get::<_, bool>(6),
        "mine": owner == me,
        "created_at": r.get::<_, i64>(7),
        "updated_at": r.get::<_, i64>(8),
    })
}

fn now() -> i64 {
    crate::studio::now_ms() as i64
}

fn body(b: &[u8]) -> Res<Value> {
    let v: Value = serde_json::from_slice(b).map_err(|e| Fail::bad(format!("send JSON: {e}")))?;
    if !v.is_object() {
        return Err(Fail::bad("send a JSON object"));
    }
    Ok(v)
}

fn name_of(v: &Value) -> Res<String> {
    let n = v.as_str().map(str::trim).ok_or_else(|| Fail::bad("name: text"))?;
    if n.is_empty() || n.chars().count() > NAME_MAX {
        return Err(Fail::bad(format!("name: 1 to {NAME_MAX} characters")));
    }
    Ok(n.to_string())
}

fn sql_of(v: &Value) -> Res<String> {
    let s = v.as_str().ok_or_else(|| Fail::bad("sql: text"))?;
    if s.len() > SQL_MAX {
        return Err(Fail::bad("sql: at most 1 MB"));
    }
    Ok(s.to_string())
}

/// A folder: text (blank is none), or null.
fn folder_of(v: &Value) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => {
            let s = s.trim();
            if s.chars().count() > FOLDER_MAX {
                return Err(Fail::bad(format!("folder: at most {FOLDER_MAX} characters")));
            }
            Ok((!s.is_empty()).then(|| s.to_string()))
        }
        _ => Err(Fail::bad("folder: text, or null")),
    }
}

fn shared_of(v: &Value) -> Res<bool> {
    v.as_bool().ok_or_else(|| Fail::bad("shared: true or false"))
}

/// Refuses fields a snippet doesn't have, so a typo isn't quietly dropped.
fn known(v: &Value) -> Res<()> {
    for k in v.as_object().into_iter().flatten().map(|(k, _)| k) {
        if !matches!(k.as_str(), "name" | "sql" | "folder" | "shared") {
            return Err(Fail::bad(format!("{k} isn't a field of a snippet (name, sql, folder, shared)")));
        }
    }
    Ok(())
}

pub async fn list(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let (me, _) = owner(&h);
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    let rows = c
        .query(&format!("select {COLS} from forkbase.snippets where owner = $1 or shared order by updated_at desc, id"), &[&me])
        .await?;
    let folder = q.get("folder").map(|f| f.trim()).filter(|f| !f.is_empty());
    let find = q.get("q").map(|f| f.trim().to_lowercase()).filter(|f| !f.is_empty());
    let list: Vec<Value> = rows
        .iter()
        .map(|r| show(r, &me))
        .filter(|s| folder.is_none_or(|f| s["folder"] == f))
        .filter(|s| {
            find.as_ref().is_none_or(|f| {
                s["name"].as_str().unwrap_or("").to_lowercase().contains(f) || s["sql"].as_str().unwrap_or("").to_lowercase().contains(f)
            })
        })
        .collect();
    let mut folders: Vec<String> = rows.iter().filter_map(|r| r.get::<_, Option<String>>(3)).collect();
    folders.sort();
    folders.dedup();
    Ok(Json(json!({ "snippets": list, "folders": folders })))
}

pub async fn create(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    let v = body(&b)?;
    known(&v)?;
    let name = name_of(&v["name"])?;
    let sql = sql_of(&v["sql"])?;
    let folder = folder_of(&v["folder"])?;
    let shared = if v["shared"].is_null() { false } else { shared_of(&v["shared"])? };
    let (me, email) = owner(&h);
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    let n: i64 = c.query_one("select count(*) from forkbase.snippets where owner = $1", &[&me]).await?.get(0);
    if n >= PER_OWNER {
        return Err(Fail::new(StatusCode::CONFLICT, "too_many", format!("you keep {n} snippets, the most there may be: delete some first")));
    }
    let id = fb_core::id("snp_");
    let t = now();
    c.execute(
        "insert into forkbase.snippets (id, name, sql, folder, owner, owner_email, shared, created_at, updated_at) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
        &[&id, &name, &sql, &folder, &me, &email, &shared, &t],
    )
    .await?;
    let r = c.query_one(&format!("select {COLS} from forkbase.snippets where id = $1"), &[&id]).await?;
    Ok((StatusCode::CREATED, Json(show(&r, &me))).into_response())
}

/// A snippet the caller may see; not found otherwise.
async fn visible(app: &App, id: &str, me: &str) -> Res<fb_db::tokio_postgres::Row> {
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    c.query_opt(&format!("select {COLS} from forkbase.snippets where id = $1 and (owner = $2 or shared)"), &[&id, &me])
        .await?
        .ok_or_else(|| Fail::not_found(format!("there is no snippet {id}")))
}

pub async fn one(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let (me, _) = owner(&h);
    Ok(Json(show(&visible(&app, &id, &me).await?, &me)))
}

fn mine(r: &fb_db::tokio_postgres::Row, me: &str) -> Res<()> {
    if r.get::<_, String>(4) != me {
        return Err(Fail::forbidden("this snippet is shared with you: only the person who saved it changes it (save a copy instead)"));
    }
    Ok(())
}

pub async fn change(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let v = body(&b)?;
    known(&v)?;
    let (me, _) = owner(&h);
    let r = visible(&app, &id, &me).await?;
    mine(&r, &me)?;
    let o = v.as_object().cloned().unwrap_or_default();
    let name = match o.get("name") {
        Some(x) => name_of(x)?,
        None => r.get(1),
    };
    let sql = match o.get("sql") {
        Some(x) => sql_of(x)?,
        None => r.get(2),
    };
    let folder: Option<String> = match o.get("folder") {
        Some(x) => folder_of(x)?,
        None => r.get(3),
    };
    let shared = match o.get("shared") {
        Some(x) => shared_of(x)?,
        None => r.get(6),
    };
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    c.execute(
        "update forkbase.snippets set name = $2, sql = $3, folder = $4, shared = $5, updated_at = $6 where id = $1 and owner = $7",
        &[&id, &name, &sql, &folder, &shared, &now(), &me],
    )
    .await?;
    Ok(Json(show(&visible(&app, &id, &me).await?, &me)))
}

pub async fn remove(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    let (me, _) = owner(&h);
    let r = visible(&app, &id, &me).await?;
    mine(&r, &me)?;
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    c.execute("delete from forkbase.snippets where id = $1 and owner = $2", &[&id, &me]).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_checked() {
        assert!(name_of(&json!("  ")).is_err());
        assert_eq!(name_of(&json!(" Top users ")).unwrap(), "Top users");
        assert!(name_of(&json!("x".repeat(NAME_MAX + 1))).is_err());
        assert_eq!(folder_of(&json!(" ")).unwrap(), None);
        assert_eq!(folder_of(&json!("reports")).unwrap().as_deref(), Some("reports"));
        assert!(folder_of(&json!(3)).is_err());
        assert!(sql_of(&json!(1)).is_err());
        assert!(known(&json!({"name": "a", "sharde": true})).is_err());
        assert!(known(&json!({"name": "a", "shared": true, "folder": null})).is_ok());
    }

    #[test]
    fn the_owner_is_the_member_or_the_service_key() {
        let mut h = HeaderMap::new();
        assert_eq!(owner(&h), ("service".to_string(), None));
        h.insert(fb_core::MEMBER_HEADER, r#"{"id":"mem_1","email":"a@b.co","role":"admin"}"#.parse().unwrap());
        assert_eq!(owner(&h), ("mem_1".to_string(), Some("a@b.co".to_string())));
    }
}
