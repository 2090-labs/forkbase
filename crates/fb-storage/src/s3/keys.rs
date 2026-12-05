//! S3 access keys: `GET /s3-credentials` lists them, `POST /s3-credentials` `{"description"}` makes one (its secret
//! is shown that once), `DELETE /s3-credentials/{id}` revokes one. Only the service key (or a dashboard admin)
//! manages them: a request signed with one acts with the service role. Secrets are kept sealed.

use crate::{PREFIX, Res, Storage, StorageError, iso_ms, now_ms};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{delete, get};
use bytes::Bytes;
use fb_auth::Role;
use serde_json::{Value, json};

pub(crate) fn router() -> Router<Storage> {
    Router::new()
        .route(&format!("{PREFIX}/s3-credentials"), get(list).post(create))
        .route(&format!("{PREFIX}/s3-credentials/{{id}}"), delete(revoke))
}

impl Storage {
    async fn service_only(&self, h: &HeaderMap) -> Res<()> {
        let who = self.caller(h).await?;
        if who.role == Role::Service {
            Ok(())
        } else {
            Err(StorageError::new(StatusCode::FORBIDDEN, "unauthorized", "S3 access keys are managed with the service key"))
        }
    }
}

fn shown(r: &Value) -> Value {
    json!({
        "id": r["id"],
        "access_key": r["access_key"],
        "description": r["description"],
        "created_at": iso_ms(&r["created_at"]),
        "created_by": r["created_by"],
    })
}

async fn list(State(st): State<Storage>, h: HeaderMap) -> Res<Json<Value>> {
    st.service_only(&h).await?;
    let rows = st
        .admin_rows("select id, access_key, description, created_at, created_by from storage.s3_credentials order by created_at desc", &[])
        .await?;
    Ok(Json(json!({"data": rows.iter().map(shown).collect::<Vec<_>>()})))
}

async fn create(State(st): State<Storage>, h: HeaderMap, b: Bytes) -> Res<(StatusCode, Json<Value>)> {
    st.service_only(&h).await?;
    let v: Value = if b.is_empty() { json!({}) } else { serde_json::from_slice(&b).map_err(|e| StorageError::bad(format!("the body is not JSON: {e}")))? };
    let description = v["description"].as_str().unwrap_or("").trim().to_string();
    if description.is_empty() || description.len() > 200 {
        return Err(StorageError::bad("description: 1 to 200 characters, what the key is for"));
    }
    // who made it: a dashboard member (set by the team gate, never by a client)
    let by = h
        .get(fb_core::MEMBER_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| serde_json::from_str::<Value>(v).ok())
        .and_then(|m| m["email"].as_str().map(String::from))
        .unwrap_or_default();
    let id = fb_core::id("s3k_");
    let access_key = fb_core::token("")[..32].to_string();
    let secret = fb_core::token("");
    let sealed = st.inner.sealer.seal(secret.as_bytes());
    let rows = st
        .admin_rows(
            "insert into storage.s3_credentials (id, access_key, secret, description, created_at, created_by) values ($1::text, \
             $2::text, $3::text, $4::text, cast($5::text as bigint), nullif($6::text, '')) \
             returning id, access_key, description, created_at, created_by",
            &[id, access_key, sealed, description, now_ms().to_string(), by],
        )
        .await?;
    let r = rows.first().ok_or_else(|| StorageError::internal("the key was not recorded"))?;
    let mut out = shown(r);
    out["secret_key"] = json!(secret);
    Ok((StatusCode::CREATED, Json(out)))
}

async fn revoke(State(st): State<Storage>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    st.service_only(&h).await?;
    let gone = st.admin_rows("delete from storage.s3_credentials where id = $1::text returning id", &[id]).await?;
    if gone.is_empty() {
        return Err(StorageError::not_found("Access key"));
    }
    Ok(Json(json!({"message": "Successfully deleted"})))
}
