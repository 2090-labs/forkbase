//! Buckets: `GET`/`POST /bucket`, `GET`/`PUT`/`DELETE /bucket/{id}`, `POST /bucket/{id}/empty`. Each runs as the
//! caller on `storage.buckets` (so, with no policy there, only the service key manages buckets).

use crate::{PREFIX, Res, Storage, StorageError, check_bucket_id, iso_ms, now_ms};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{get, post};
use axum::Router;
use bytes::Bytes;
use serde_json::{Value, json};

pub(crate) const COLS: &str = "id, name, owner, public, file_size_limit, allowed_mime_types, created_at, updated_at";

pub(crate) fn router() -> Router<Storage> {
    Router::new()
        .route(&format!("{PREFIX}/bucket"), get(list).post(create))
        .route(&format!("{PREFIX}/bucket/{{id}}"), get(one).put(change).delete(remove))
        .route(&format!("{PREFIX}/bucket/{{id}}/empty"), post(empty))
}

/// A bucket row as the API shows it.
pub(crate) fn shown(b: &Value) -> Value {
    let types = b["allowed_mime_types"].as_str().and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or(Value::Null);
    json!({
        "id": b["id"],
        "name": b["name"],
        "owner": b["owner"].as_str().unwrap_or(""),
        "public": b["public"],
        "file_size_limit": b["file_size_limit"],
        "allowed_mime_types": types,
        "created_at": iso_ms(&b["created_at"]),
        "updated_at": iso_ms(&b["updated_at"]),
    })
}

/// `file_size_limit`: bytes as a number, or text like `"5MB"`, `"500KB"`, `"1GB"`; null for none.
fn size_limit(v: &Value) -> Res<Option<i64>> {
    let bad = || StorageError::bad(format!("file_size_limit {v}: a number of bytes, or text like \"5MB\""));
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => n.as_i64().filter(|n| *n > 0).map(Some).ok_or_else(bad),
        Value::String(s) => {
            let t = s.trim().to_ascii_uppercase();
            let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(t.len()));
            let n: f64 = num.parse().map_err(|_| bad())?;
            let mult = match unit.trim() {
                "" | "B" => 1.0,
                "KB" => 1024.0,
                "MB" => 1024.0 * 1024.0,
                "GB" => 1024.0 * 1024.0 * 1024.0,
                _ => return Err(bad()),
            };
            let bytes = (n * mult) as i64;
            if bytes > 0 { Ok(Some(bytes)) } else { Err(bad()) }
        }
        _ => Err(bad()),
    }
}

/// `allowed_mime_types`: a list of types (`image/png`, `image/*`) as stored JSON text; null for any.
fn mime_types(v: &Value) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::Array(a) if a.iter().all(|x| x.as_str().is_some_and(|s| s.contains('/') && s.len() <= 255)) => {
            Ok(if a.is_empty() { None } else { Some(v.to_string()) })
        }
        _ => Err(StorageError::bad("allowed_mime_types: a list of types, as [\"image/png\", \"image/*\"]")),
    }
}

/// Whether `mime` is one of `allowed` (a JSON list, `type/*` matching any subtype); no list allows any.
pub(crate) fn mime_allowed(allowed: &Value, mime: &str) -> bool {
    let Some(list) = allowed.as_str().and_then(|t| serde_json::from_str::<Vec<String>>(t).ok()) else { return true };
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    list.iter().any(|a| {
        let a = a.trim().to_ascii_lowercase();
        a == mime || a == "*/*" || a.strip_suffix("/*").is_some_and(|t| mime.split('/').next() == Some(t))
    })
}

fn body(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| StorageError::bad(format!("the body is not JSON: {e}")))
}

async fn list(State(st): State<Storage>, h: HeaderMap) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let rows = st.rows(&who, &format!("select {COLS} from storage.buckets order by name"), &[]).await?;
    Ok(Json(Value::Array(rows.iter().map(shown).collect())))
}

async fn one(State(st): State<Storage>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let rows = st.rows(&who, &format!("select {COLS} from storage.buckets where id = $1::text"), &[id]).await?;
    rows.first().map(|b| Json(shown(b))).ok_or_else(|| StorageError::not_found("Bucket"))
}

async fn create(State(st): State<Storage>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body(&b)?;
    let id = v["id"].as_str().or(v["name"].as_str()).unwrap_or("").to_string();
    check_bucket_id(&id)?;
    let name = v["name"].as_str().unwrap_or(&id).to_string();
    check_bucket_id(&name)?;
    let public = match &v["public"] {
        Value::Null => false,
        Value::Bool(p) => *p,
        _ => return Err(StorageError::bad("public: true or false")),
    };
    let limit = size_limit(&v["file_size_limit"])?;
    let types = mime_types(&v["allowed_mime_types"])?;
    let at = now_ms().to_string();
    let rows = st
        .rows(
            &who,
            "insert into storage.buckets (id, name, owner, public, file_size_limit, allowed_mime_types, created_at, updated_at) \
             values ($1::text, $2::text, nullif($3::text, ''), cast($4::text as boolean), cast(nullif($5::text, '') as bigint), \
             nullif($6::text, ''), cast($7::text as bigint), cast($7::text as bigint)) returning id",
            &[
                id.clone(),
                name,
                who.user_id().unwrap_or("").to_string(),
                public.to_string(),
                limit.map(|l| l.to_string()).unwrap_or_default(),
                types.unwrap_or_default(),
                at,
            ],
        )
        .await?;
    if rows.is_empty() {
        return Err(StorageError::new(StatusCode::FORBIDDEN, "unauthorized", "not allowed to make this bucket"));
    }
    Ok(Json(json!({"name": id})))
}

async fn change(State(st): State<Storage>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body(&b)?;
    let mut sets = vec![];
    let mut params = vec![id];
    let mut add = |col: &str, cast: &str, val: String| {
        params.push(val);
        sets.push(format!("{col} = {}", cast.replace("$", &format!("${}", params.len()))));
    };
    if let Some(o) = v.as_object() {
        if let Some(p) = o.get("public") {
            let p = p.as_bool().ok_or_else(|| StorageError::bad("public: true or false"))?;
            add("public", "cast($::text as boolean)", p.to_string());
        }
        if let Some(l) = o.get("file_size_limit") {
            add("file_size_limit", "cast(nullif($::text, '') as bigint)", size_limit(l)?.map(|l| l.to_string()).unwrap_or_default());
        }
        if let Some(t) = o.get("allowed_mime_types") {
            add("allowed_mime_types", "nullif($::text, '')", mime_types(t)?.unwrap_or_default());
        }
    }
    add("updated_at", "cast($::text as bigint)", now_ms().to_string());
    let sql = format!("update storage.buckets set {} where id = $1::text returning id", sets.join(", "));
    if st.rows(&who, &sql, &params).await?.is_empty() {
        return Err(StorageError::not_found("Bucket"));
    }
    Ok(Json(json!({"message": "Successfully updated"})))
}

/// Removes every file of the bucket the caller may delete.
async fn empty(State(st): State<Storage>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    st.bucket(&id).await?;
    let gone = st.rows(&who, "delete from storage.objects where bucket_id = $1::text returning version", &[id]).await?;
    for g in gone {
        if let Some(v) = g["version"].as_str() {
            st.drop_if_unused(v).await;
        }
    }
    Ok(Json(json!({"message": "Successfully emptied"})))
}

/// Deletes an empty bucket.
async fn remove(State(st): State<Storage>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    st.bucket(&id).await?;
    let any = st.admin_rows("select 1 as one from storage.objects where bucket_id = $1::text limit 1", &[id.clone()]).await?;
    if !any.is_empty() {
        return Err(StorageError::new(
            StatusCode::CONFLICT,
            "invalid_request",
            "The bucket you tried to delete is not empty: empty it first",
        ));
    }
    if st.rows(&who, "delete from storage.buckets where id = $1::text returning id", &[id]).await?.is_empty() {
        return Err(StorageError::not_found("Bucket"));
    }
    Ok(Json(json!({"message": "Successfully deleted"})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_read_numbers_and_units() {
        assert_eq!(size_limit(&json!(100)).unwrap(), Some(100));
        assert_eq!(size_limit(&json!("5MB")).unwrap(), Some(5 * 1024 * 1024));
        assert_eq!(size_limit(&json!("1.5kb")).unwrap(), Some(1536));
        assert_eq!(size_limit(&Value::Null).unwrap(), None);
        assert!(size_limit(&json!("lots")).is_err());
        assert!(size_limit(&json!(0)).is_err());
    }

    #[test]
    fn mime_types_match_wildcards() {
        let list = json!(r#"["image/*", "application/pdf"]"#);
        assert!(mime_allowed(&list, "image/png"));
        assert!(mime_allowed(&list, "application/pdf; charset=binary"));
        assert!(!mime_allowed(&list, "text/plain"));
        assert!(mime_allowed(&Value::Null, "text/plain"), "no list allows any");
    }
}
