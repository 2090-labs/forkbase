//! Storage (`/storage/v1`): files in buckets, as Supabase Storage serves them (the API `supabase-js` speaks).
//!
//! Each file is a row in `storage.objects` and its bytes are in the backend (a folder, or S3) under a version made
//! on every upload. Every request reads and writes those rows **as the caller** (their role, their token's claims),
//! so row-level security policies on `storage.objects` and `storage.buckets` decide who may upload, read, list,
//! move and delete; with no policy, only the service key reaches them. A public bucket's files are read by anyone,
//! and a signed URL (made by someone who may read the file) lets anyone read it until it expires.
//!
//! Also: resumable uploads (TUS 1.0, `tus`), byte ranges and conditional downloads (`objects`), image
//! transformations (`render`), and an S3-compatible endpoint with its access keys (`s3`).

mod buckets;
mod dates;
mod objects;
mod parts;
mod render;
mod s3;
mod tus;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fb_auth::keys::Sealer;
use fb_auth::{Auth, Caller, Role};
use fb_core::{StorageBackend, StorageConfig};
use fb_db::Db;
use fb_rest::{Ran, Rest, RunError};
use object_store::ObjectStore;
use serde_json::{Value, json};
use std::sync::Arc;

pub const PREFIX: &str = "/storage/v1";

/// The storage service.
#[derive(Clone)]
pub struct Storage {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    rest: Rest,
    store: Arc<dyn ObjectStore>,
    cfg: StorageConfig,
    /// Seals S3 access keys' secrets.
    sealer: Sealer,
    /// Image transformations at once (each decodes a whole image in memory).
    renders: tokio::sync::Semaphore,
}

/// An answer that isn't the file: `{"statusCode", "error", "message"}`, as Supabase Storage sends it.
#[derive(Debug, Clone)]
pub struct StorageError {
    pub status: StatusCode,
    pub error: &'static str,
    pub message: String,
}

pub type Res<T> = Result<T, StorageError>;

impl StorageError {
    pub fn new(status: StatusCode, error: &'static str, message: impl Into<String>) -> StorageError {
        StorageError { status, error, message: message.into() }
    }
    pub(crate) fn bad(message: impl Into<String>) -> StorageError {
        StorageError::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
    pub(crate) fn not_found(what: &str) -> StorageError {
        StorageError::new(StatusCode::NOT_FOUND, "not_found", format!("{what} not found"))
    }
    pub(crate) fn internal(e: impl std::fmt::Display) -> StorageError {
        tracing::error!("storage: {e}");
        StorageError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "something went wrong on the server: try again")
    }
    fn from_run(e: RunError, role: Role) -> StorageError {
        let RunError::Sql(e) = e else {
            let r = e.rest(role);
            return if r.status.is_server_error() {
                StorageError::internal(r.message)
            } else {
                StorageError { status: r.status, error: "invalid_request", message: r.message }
            };
        };
        let Some(d) = e.as_db_error() else { return StorageError::internal(fb_db::sql_words(&e)) };
        match d.code().code() {
            "42501" => StorageError::new(
                StatusCode::FORBIDDEN,
                "unauthorized",
                "not allowed: no row-level security policy lets you do this (new row violates row-level security policy)",
            ),
            "23505" => StorageError::new(StatusCode::CONFLICT, "duplicate", "the resource already exists"),
            "23503" => StorageError::not_found("Bucket"),
            c if c.starts_with("22") => StorageError::bad(d.message().to_string()),
            _ => StorageError::internal(fb_db::sql_words(&e)),
        }
    }
}

impl IntoResponse for StorageError {
    fn into_response(self) -> Response {
        let body = json!({"statusCode": self.status.as_u16().to_string(), "error": self.error, "message": self.message});
        (self.status, axum::Json(body)).into_response()
    }
}

/// A client for `bucket` with storage's S3 settings (`storage.s3_region`, `s3_endpoint`, its keys, and the usual
/// `AWS_*` variables): the bucket files are kept in, or another (backups).
pub fn s3_store(cfg: &StorageConfig, bucket: &str) -> Result<Arc<dyn ObjectStore>, String> {
    let mut b = object_store::aws::AmazonS3Builder::from_env().with_bucket_name(bucket);
    if let Some(r) = &cfg.s3_region {
        b = b.with_region(r);
    }
    if let Some(e) = &cfg.s3_endpoint {
        b = b.with_endpoint(e).with_virtual_hosted_style_request(false).with_allow_http(e.starts_with("http://"));
    }
    if let Some(k) = &cfg.s3_access_key_id {
        b = b.with_access_key_id(k);
    }
    if let Some(s) = &cfg.s3_secret_access_key {
        b = b.with_secret_access_key(s.as_str());
    }
    Ok(Arc::new(b.build().map_err(|e| e.to_string())?))
}

impl Storage {
    /// The backend from `cfg` (a local folder is made if missing).
    /// `secret` is the instance's own (`secrets.json`): S3 access keys' secrets are sealed with a key made from it.
    pub fn new(db: Db, auth: Auth, rest: Rest, cfg: StorageConfig, secret: &str) -> Result<Storage, String> {
        let store: Arc<dyn ObjectStore> = match cfg.backend {
            StorageBackend::Local => {
                let dir = cfg.path.clone().ok_or("storage.path is not set")?;
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                Arc::new(
                    object_store::local::LocalFileSystem::new_with_prefix(&dir)
                        .map_err(|e| format!("{}: {e}", dir.display()))?,
                )
            }
            StorageBackend::S3 => s3_store(&cfg, &cfg.s3_bucket).map_err(|e| format!("storage on S3: {e}"))?,
        };
        let sealer = Sealer::from_secret(&format!("{secret}:storage-s3"));
        let renders = tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).max(1));
        Ok(Storage { inner: Arc::new(Inner { db, auth, rest, store, cfg, sealer, renders }) })
    }

    /// Lets the request roles reach the storage tables (policies still decide which rows). Run after the REST
    /// API's `prepare`, which makes the roles.
    pub async fn prepare(&self) -> Result<(), String> {
        let c = self.inner.db.conn().await.map_err(|e| e.to_string())?;
        for q in [
            "grant usage on schema storage to anon, authenticated, service_role",
            "grant select, insert, update, delete on storage.buckets, storage.objects to anon, authenticated, service_role",
            "grant execute on function storage.foldername(text), storage.filename(text), storage.extension(text) \
             to anon, authenticated, service_role",
        ] {
            if let Err(e) = c.batch_execute(q).await {
                tracing::warn!("{q}: {}", fb_db::sql_words(&e));
            }
        }
        Ok(())
    }

    pub fn router(&self) -> Router {
        let limit = usize::try_from(self.inner.cfg.file_size_limit).unwrap_or(usize::MAX).saturating_add(1 << 20);
        let mut r = objects::router().merge(buckets::router()).merge(tus::router()).merge(render::router()).merge(s3::keys_router());
        if self.inner.cfg.s3_protocol {
            r = r.merge(s3::router());
        }
        r.with_state(self.clone())
            .layer(DefaultBodyLimit::max(limit))
            .layer(axum::middleware::from_fn_with_state(self.inner.auth.clone(), fb_auth::cors))
    }

    fn limit(&self) -> u64 {
        self.inner.cfg.file_size_limit
    }

    /// Removes resumable and multipart uploads past their expiry, with their parts, every ten minutes.
    pub fn start(&self) -> tokio::task::JoinHandle<()> {
        let st = self.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(600));
            loop {
                every.tick().await;
                st.clean_expired().await;
            }
        })
    }

    /// Removes every expired resumable or multipart upload and its parts; the number removed.
    pub async fn clean_expired(&self) -> usize {
        let now = now_ms().to_string();
        let mut n = 0;
        for table in ["storage.resumable_uploads", "storage.multipart_uploads"] {
            let gone = match self
                .admin_rows(&format!("delete from {table} where expires_at < cast($1::text as bigint) returning id"), &[now.clone()])
                .await
            {
                Ok(g) => g,
                Err(e) => {
                    tracing::warn!("storage: removing expired uploads: {}", e.message);
                    continue;
                }
            };
            for g in gone {
                let Some(id) = g["id"].as_str() else { continue };
                if let Err(e) = self.admin_rows("delete from storage.multipart_parts where upload_id = $1::text returning upload_id", &[id.into()]).await
                {
                    tracing::warn!("storage: removing the parts of {id}: {}", e.message);
                }
                self.remove_prefix(&parts::upload_dir(id)).await;
                n += 1;
            }
        }
        n
    }

    /// Deletes every object under `prefix` in the backend (warnings only: what is left is cleaned later).
    async fn remove_prefix(&self, prefix: &object_store::path::Path) {
        use futures_util::StreamExt;
        let mut list = self.inner.store.list(Some(prefix));
        while let Some(m) = list.next().await {
            match m {
                Ok(m) => {
                    if let Err(e) = self.inner.store.delete(&m.location).await
                        && !matches!(e, object_store::Error::NotFound { .. })
                    {
                        tracing::warn!("storage: removing {}: {e}", m.location);
                    }
                }
                Err(object_store::Error::NotFound { .. }) => break,
                Err(e) => {
                    tracing::warn!("storage: listing {prefix}: {e}");
                    break;
                }
            }
        }
    }

    /// This server's address as apps reach it (the auth issuer without `/auth/v1`), e.g. `https://api.example.com`
    /// or `https://host/p/shop`.
    fn external_base(&self) -> String {
        self.inner.auth.issuer().trim_end_matches(fb_auth::PREFIX).trim_end_matches('/').to_string()
    }

    async fn caller(&self, h: &axum::http::HeaderMap) -> Res<Caller> {
        self.inner.auth.caller(h).await.map_err(|f| StorageError::new(f.status, "unauthorized", f.message))
    }

    /// `sql` (a select, or a write with `returning`) run as `who`: its rows as JSON objects.
    async fn rows(&self, who: &Caller, sql: &str, params: &[String]) -> Res<Vec<Value>> {
        let wrapped = format!("with r as ({sql}) select cast(json_agg(r) as text) from r");
        let ran = self.inner.rest.run(who, &wrapped, params, true).await.map_err(|e| StorageError::from_run(e, who.role))?;
        Ok(agg(ran))
    }

    /// `sql` run as Forkbase itself (no role, no policies): for what the server decides, never what a caller
    /// reads.
    async fn admin_rows(&self, sql: &str, params: &[String]) -> Res<Vec<Value>> {
        let wrapped = format!("with r as ({sql}) select cast(json_agg(r) as text) from r");
        let c = self.inner.db.conn().await.map_err(StorageError::internal)?;
        let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn fb_db::tokio_postgres::types::ToSql + Sync)).collect();
        let rows = c.query(&wrapped, &refs).await.map_err(|e| StorageError::internal(fb_db::sql_words(&e)))?;
        Ok(parse_agg(rows.first().and_then(|r| r.get::<_, Option<String>>(0))))
    }

    /// `sql`, a write of the file at `bucket/name`, run as `who` (their role, claims and policies) in one transaction
    /// with a read of the version it replaces, taken under a row lock (`for update`, as Forkbase itself, so the
    /// caller's policies can't hide it): two writes of one file at once take turns, and each learns the version it
    /// really replaced. `keep` sees (that version, the rows written); false rolls it all back (and gives None).
    pub(crate) async fn write_replacing(
        &self,
        who: &Caller,
        bucket: &str,
        name: &str,
        sql: &str,
        params: &[String],
        keep: impl FnOnce(&Option<String>, &[Value]) -> bool,
    ) -> Res<Option<(Option<String>, Vec<Value>)>> {
        let run = |e: fb_db::tokio_postgres::Error| StorageError::from_run(RunError::Sql(e), who.role);
        let mut c = self.inner.db.conn().await.map_err(StorageError::internal)?;
        let tx = c.transaction().await.map_err(run)?;
        let old: Option<String> = tx
            .query(
                "select version from storage.objects where bucket_id = $1::text and name = $2::text for update",
                &[&bucket.to_string(), &name.to_string()],
            )
            .await
            .map_err(run)?
            .first()
            .and_then(|r| r.get::<_, Option<String>>(0));
        fb_core::fault::paused(&format!("storage.record:{bucket}/{name}")).await;
        let (role, claims) = fb_rest::role_and_claims(who);
        tx.batch_execute(&format!("set local role {role}")).await.map_err(run)?;
        tx.execute("select set_config('request.jwt.claims', $1, true)", &[&claims]).await.map_err(run)?;
        let wrapped = format!("with r as ({sql}) select cast(json_agg(r) as text) from r");
        let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn fb_db::tokio_postgres::types::ToSql + Sync)).collect();
        let rows = tx.query(&wrapped, &refs).await.map_err(run)?;
        let out = parse_agg(rows.first().and_then(|r| r.get::<_, Option<String>>(0)));
        if !keep(&old, &out) {
            return Ok(None); // dropping `tx` rolls it back
        }
        tx.commit().await.map_err(run)?;
        Ok(Some((old, out)))
    }

    /// The bucket `id` as the server sees it (whatever the caller may read of it).
    async fn bucket(&self, id: &str) -> Res<Value> {
        self.admin_rows(&format!("select {} from storage.buckets where id = $1::text", buckets::COLS), &[id.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Bucket"))
    }

    /// Removes the bytes of `version` if no row refers to them any more.
    async fn drop_if_unused(&self, version: &str) {
        match self.admin_rows("select 1 as one from storage.objects where version = $1::text", &[version.into()]).await {
            Ok(r) if r.is_empty() => {
                if let Err(e) = self.inner.store.delete(&bytes_at(version)).await
                    && !matches!(e, object_store::Error::NotFound { .. })
                {
                    tracing::warn!("storage: removing {version}: {e}");
                }
                self.remove_prefix(&render::renders_of(version)).await;
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("storage: checking {version}: {}", e.message),
        }
    }
}

/// Where a version's bytes are in the backend.
fn bytes_at(version: &str) -> object_store::path::Path {
    let shard = version.get(2..4).unwrap_or("00");
    object_store::path::Path::from(format!("objects/{shard}/{version}"))
}

fn agg(ran: Ran) -> Vec<Value> {
    agg_ref(&ran)
}

fn agg_ref(ran: &Ran) -> Vec<Value> {
    match ran {
        Ran::Rows(r) => parse_agg(r.first().and_then(|r| r.get::<_, Option<String>>(0))),
        Ran::Count(_) => vec![],
    }
}

fn parse_agg(text: Option<String>) -> Vec<Value> {
    text.and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| if let Value::Array(a) = v { Some(a) } else { None })
        .unwrap_or_default()
}

/// Unix milliseconds now.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn iso_ms(v: &Value) -> Value {
    match v.as_i64() {
        Some(ms) => {
            let s = fb_auth::iso(ms.div_euclid(1000));
            json!(format!("{}.{:03}Z", s.trim_end_matches('Z'), ms.rem_euclid(1000)))
        }
        None => Value::Null,
    }
}

/// A bucket id: letters, digits, `-`, `_`, `.`; at most 100.
fn check_bucket_id(id: &str) -> Res<()> {
    let ok = !id.is_empty()
        && id.len() <= 100
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && id != "."
        && id != "..";
    if ok { Ok(()) } else { Err(StorageError::bad(format!("bucket name {id:?}: use letters, digits, -, _ and . (at most 100)"))) }
}

/// A file's path in its bucket: `folders/file.png`, no empty, `.` or `..` part, at most 1024 bytes.
fn check_name(name: &str) -> Res<()> {
    let bad = name.is_empty()
        || name.len() > 1024
        || name.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        || name.chars().any(|c| c.is_control() || c == '\\');
    if bad {
        Err(StorageError::bad(format!(
            "the path {name:?} is not valid: parts separated by /, none empty, . or .., at most 1024 bytes"
        )))
    } else {
        Ok(())
    }
}

/// A path segment for a URL: unreserved characters kept, the rest %-encoded; `/` kept between parts.
fn url_path(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The caller a signed upload URL was made by, from its token (`as_role`, `as`): the upload runs as them, so their
/// policies judge the real file. None if the token names no known role.
fn maker(token: &Value) -> Option<Caller> {
    let role = match token["as_role"].as_str()? {
        "anon" => Role::Anon,
        "authenticated" => Role::Authenticated,
        "service_role" => Role::Service,
        _ => return None,
    };
    Some(Caller { role, claims: token["as"].clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_buckets_are_checked() {
        assert!(check_name("a/b/c.png").is_ok());
        assert!(check_name("só ü 1.png").is_ok());
        for bad in ["", "/a", "a//b", "a/", "a/../b", ".", "a\\b", "a\nb"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_bucket_id("avatars-2_x.y").is_ok());
        for bad in ["", "a/b", "..", "a b"] {
            assert!(check_bucket_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn paths_are_encoded_for_urls() {
        assert_eq!(url_path("a b/ü.png"), "a%20b/%C3%BC.png");
        assert_eq!(bytes_at("v_abcdef").to_string(), "objects/ab/v_abcdef");
    }

    #[test]
    fn times_keep_milliseconds() {
        assert_eq!(iso_ms(&json!(1_700_000_000_123i64)), json!("2023-11-14T22:13:20.123Z"));
        assert_eq!(iso_ms(&Value::Null), Value::Null);
    }
}
