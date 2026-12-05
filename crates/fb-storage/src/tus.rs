//! Resumable uploads: the TUS 1.0 protocol at `/upload/resumable`, as Supabase Storage serves it (tus-js-client,
//! Uppy). Extensions: creation, creation-with-upload, creation-defer-length, termination, expiration.
//!
//! `POST /upload/resumable` starts one: `Upload-Length` (or `Upload-Defer-Length: 1`), `Upload-Metadata` with
//! `bucketName`, `objectName` and optionally `contentType`, `cacheControl`, `metadata` (JSON); `x-upsert: true` to
//! replace a file there. It is checked then as an upload would be (the bucket's size and type limits, and the
//! caller's row-level security policies, tried and rolled back), and again for real when the last byte comes. Each
//! `PATCH` adds a part at `Upload-Offset`; `HEAD` tells the offset; `DELETE` ends it. Every request after the first
//! must come from the same caller. `/upload/resumable/sign` does the same with a signed upload URL's token in
//! `x-signature` instead of a key. Unfinished uploads are removed after `storage.upload_expiry_s`.

use crate::objects::{Facts, Mode, cache_control, upsert};
use crate::parts::{etag_of, part_at, upload_dir, write_stream};
use crate::{PREFIX, Res, Storage, StorageError, check_bucket_id, check_name, maker, now_ms};
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use base64::Engine;
use fb_auth::Caller;
use serde_json::{Value, json};
use std::collections::HashMap;

const VERSION: &str = "1.0.0";
const EXTENSIONS: &str = "creation,creation-with-upload,creation-defer-length,termination,expiration";
const OCTETS: &str = "application/offset+octet-stream";
const COLS: &str = "id, bucket_id, name, owner, role, signed, upsert, length, received, mime_type, cache_control, \
                    user_metadata, created_at, expires_at";

pub(crate) fn router() -> Router<Storage> {
    let u = |p: &str| format!("{PREFIX}/upload/resumable{p}");
    Router::new()
        .route(&u(""), post(create).options(options))
        .route(&u("/sign"), post(create_signed).options(options))
        .route(&u("/sign/{id}"), post(override_signed).patch(patch_signed).head(head_signed).delete(delete_signed).options(options))
        .route(&u("/{id}"), post(override_plain).patch(patch_plain).head(head_plain).delete(delete_plain).options(options))
}

/// Every answer carries `Tus-Resumable`.
fn tus(mut r: Response) -> Response {
    r.headers_mut().insert("tus-resumable", HeaderValue::from_static(VERSION));
    r
}

fn answer(r: Res<Response>) -> Response {
    tus(r.unwrap_or_else(|e| e.into_response()))
}

async fn options(State(st): State<Storage>) -> Response {
    let mut r = StatusCode::NO_CONTENT.into_response();
    let h = r.headers_mut();
    h.insert("tus-version", HeaderValue::from_static(VERSION));
    h.insert("tus-extension", HeaderValue::from_static(EXTENSIONS));
    h.insert("tus-max-size", HeaderValue::from(st.limit()));
    tus(r)
}

/// `Tus-Resumable: 1.0.0` is required on every request but OPTIONS.
fn check_version(h: &HeaderMap) -> Res<()> {
    match h.get("tus-resumable").and_then(|v| v.to_str().ok()) {
        Some(VERSION) => Ok(()),
        _ => Err(StorageError::new(StatusCode::PRECONDITION_FAILED, "invalid_request", "send Tus-Resumable: 1.0.0 (the only version served)")),
    }
}

/// `Upload-Metadata`: `key base64value` pairs separated by commas (a key alone has an empty value).
pub(crate) fn metadata(v: &str) -> Res<HashMap<String, String>> {
    let mut out = HashMap::new();
    for pair in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, val) = match pair.split_once(' ') {
            Some((k, val)) => (k, val.trim()),
            None => (pair, ""),
        };
        let raw = base64::engine::general_purpose::STANDARD
            .decode(val)
            .map_err(|_| StorageError::bad(format!("Upload-Metadata: the value of {k} is not base64")))?;
        let text = String::from_utf8(raw).map_err(|_| StorageError::bad(format!("Upload-Metadata: the value of {k} is not UTF-8 text")))?;
        out.insert(k.to_string(), text);
    }
    Ok(out)
}

fn number(h: &HeaderMap, name: &str) -> Res<Option<i64>> {
    match h.get(name).and_then(|v| v.to_str().ok()) {
        None => Ok(None),
        Some(v) => v.trim().parse::<i64>().ok().filter(|n| *n >= 0).map(Some).ok_or_else(|| StorageError::bad(format!("{name}: a number of bytes"))),
    }
}

/// Who is asking: a caller from their key and token, or a signed upload URL's token (`x-signature`).
struct Asker {
    who: Caller,
    /// their token's `sub`, or the URL maker's; '' for an API key
    owner: String,
    /// SHA-256 of the signed URL's token, and its claims
    signed: Option<(String, Value)>,
}

impl Storage {
    async fn asker(&self, h: &HeaderMap, signed: bool) -> Res<Asker> {
        if !signed {
            let who = self.caller(h).await?;
            let owner = who.user_id().unwrap_or("").to_string();
            return Ok(Asker { who, owner, signed: None });
        }
        let bad = || StorageError::new(StatusCode::FORBIDDEN, "invalid_signature", "the x-signature token is not valid or has expired");
        let t = h.get("x-signature").and_then(|v| v.to_str().ok()).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(bad)?;
        let c = self.inner.auth.keys().verify(t).await.ok_or_else(bad)?;
        if c["storage"] != "upload" {
            return Err(bad());
        }
        let who = maker(&c).ok_or_else(bad)?;
        let owner = c["owner"].as_str().unwrap_or("").to_string();
        Ok(Asker { who, owner, signed: Some((fb_core::sha256_hex(t), c)) })
    }

    /// The upload `id` if it is the asker's and has not expired.
    async fn resumable(&self, id: &str, a: &Asker) -> Res<Value> {
        let row = self
            .admin_rows(&format!("select {COLS} from storage.resumable_uploads where id = $1::text"), &[id.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Upload"))?;
        let signed = a.signed.as_ref().map(|(h, _)| h.as_str()).unwrap_or("");
        let theirs = row["role"] == a.who.role.as_str()
            && row["owner"].as_str() == Some(a.owner.as_str())
            && row["signed"].as_str().unwrap_or("") == signed;
        let url_ok = a.signed.as_ref().is_none_or(|(_, c)| {
            c["url"].as_str() == Some(format!("{}/{}", row["bucket_id"].as_str().unwrap_or(""), row["name"].as_str().unwrap_or("")).as_str())
        });
        if !theirs || !url_ok || row["expires_at"].as_i64().unwrap_or(0) < now_ms() {
            return Err(StorageError::not_found("Upload"));
        }
        Ok(row)
    }

    /// Tries the insert (or upsert) of a file at `bucket/name` as `who`, and rolls it back: whether their policies
    /// would let the finished upload in, and whether a file is already there (409 without upsert).
    pub(crate) async fn try_insert(&self, who: &Caller, bucket: &str, name: &str, mime: &str, mode: Mode, owner: &str) -> Res<()> {
        let on = if mode == Mode::Upsert {
            " on conflict (bucket_id, name) do update set version = excluded.version, size = excluded.size, \
             mime_type = excluded.mime_type, etag = excluded.etag, updated_at = excluded.updated_at"
        } else {
            ""
        };
        let sql = format!(
            "insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, created_at, updated_at) \
             values ($1::text, $2::text, $3::text, nullif($4::text, ''), $5::text, 0, $6::text, '', \
             cast($7::text as bigint), cast($7::text as bigint)){on} returning id"
        );
        let params = [fb_core::id("obj_"), bucket.into(), name.into(), owner.into(), fb_core::id("v"), mime.into(), now_ms().to_string()];
        let tried = self
            .inner
            .rest
            .run_checked(who, &sql, &params, true, |_| {
                Err(fb_rest::error::RestError::new(StatusCode::OK, "tried", "rolled back on purpose"))
            })
            .await;
        match tried {
            Err(fb_rest::RunError::Refused(_)) => Ok(()),
            Err(e) => Err(StorageError::from_run(e, who.role)),
            Ok(_) => Err(StorageError::internal("a tried insert was kept")),
        }
    }

    /// Adds a part of `size` bytes at `offset` to the upload, if it is still at `offset` (else another request
    /// got there first: false).
    async fn add_resumable_part(&self, id: &str, offset: i64, size: i64, part: &str, etag: &str) -> Res<bool> {
        let sql = |e: fb_db::tokio_postgres::Error| StorageError::internal(fb_db::sql_words(&e));
        let mut c = self.inner.db.conn().await.map_err(StorageError::internal)?;
        let tx = c.transaction().await.map_err(sql)?;
        let n = tx
            .execute(
                "update storage.resumable_uploads set received = received + cast($3::text as bigint) \
                 where id = $1::text and received = cast($2::text as bigint)",
                &[&id.to_string(), &offset.to_string(), &size.to_string()],
            )
            .await
            .map_err(sql)?;
        if n != 1 {
            return Ok(false);
        }
        tx.execute(
            "insert into storage.multipart_parts (upload_id, part_number, version, size, etag, created_at) \
             select $1::text, coalesce(max(part_number), 0) + 1, $2::text, cast($3::text as bigint), $5::text, cast($4::text as bigint) \
             from storage.multipart_parts where upload_id = $1::text",
            &[&id.to_string(), &part.to_string(), &size.to_string(), &now_ms().to_string(), &etag.to_string()],
        )
        .await
        .map_err(sql)?;
        tx.commit().await.map_err(sql)?;
        Ok(true)
    }

    /// Removes an upload: its row, its parts' rows and bytes.
    pub(crate) async fn drop_upload(&self, id: &str, table: &str) {
        for q in [
            "delete from storage.multipart_parts where upload_id = $1::text returning upload_id".to_string(),
            format!("delete from {table} where id = $1::text returning id"),
        ] {
            if let Err(e) = self.admin_rows(&q, &[id.into()]).await {
                tracing::warn!("storage: removing upload {id}: {}", e.message);
            }
        }
        self.remove_prefix(&upload_dir(id)).await;
    }

    /// The parts of an upload in order: (backend path, size).
    pub(crate) async fn upload_parts(&self, id: &str) -> Res<Vec<(object_store::path::Path, i64, Value)>> {
        let rows = self
            .admin_rows(
                "select part_number, version, size, etag from storage.multipart_parts where upload_id = $1::text order by part_number",
                &[id.into()],
            )
            .await?;
        Ok(rows.into_iter().map(|r| (part_at(id, r["version"].as_str().unwrap_or("")), r["size"].as_i64().unwrap_or(0), r)).collect())
    }

    /// The finished upload as a file: its parts joined, the row written as the asker (their policies decide). A
    /// refusal (4xx) ends the upload; a server failure keeps it, to try again.
    async fn finish(&self, row: &Value, a: &Asker) -> Res<()> {
        let id = row["id"].as_str().unwrap_or("");
        let parts = self.upload_parts(id).await?;
        let total: i64 = parts.iter().map(|p| p.1).sum();
        if Some(total) != row["length"].as_i64() {
            return Err(StorageError::internal(format!("upload {id}: its parts hold {total} bytes, not {}", row["length"])));
        }
        let paths: Vec<_> = parts.into_iter().map(|p| p.0).collect();
        let (version, size, etag) = crate::parts::assemble(&self.inner.store, &paths).await?;
        let s = |k: &str| row[k].as_str().map(String::from);
        let f = Facts { size: size as i64, mime: s("mime_type").unwrap_or_default(), etag, cache: s("cache_control"), user: s("user_metadata") };
        let mode = if row["upsert"] == true { Mode::Upsert } else { Mode::New };
        let (bucket, name) = (s("bucket_id").unwrap_or_default(), s("name").unwrap_or_default());
        let done = self.record(&a.who, &bucket, &name, &f, &version, mode, &a.owner).await;
        match done {
            Ok(_) => {
                self.drop_upload(id, "storage.resumable_uploads").await;
                Ok(())
            }
            Err(e) => {
                if e.status.is_client_error() {
                    self.drop_upload(id, "storage.resumable_uploads").await;
                }
                Err(e)
            }
        }
    }

    /// A PATCH's body at the upload's offset; the response's headers when it is kept.
    async fn receive(&self, row: Value, a: &Asker, req: Request) -> Res<Response> {
        let h = req.headers().clone();
        let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        if !ct.trim().eq_ignore_ascii_case(OCTETS) {
            return Err(StorageError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_request", format!("Content-Type: {OCTETS}")));
        }
        let id = row["id"].as_str().unwrap_or("").to_string();
        let received = row["received"].as_i64().unwrap_or(0);
        let offset = number(&h, "upload-offset")?.ok_or_else(|| StorageError::bad("Upload-Offset is needed"))?;
        if offset != received {
            return Err(StorageError::new(StatusCode::CONFLICT, "invalid_request", format!("Upload-Offset is {received}, not {offset}")));
        }
        let mut row = row;
        let bucket = row["bucket_id"].as_str().unwrap_or("").to_string();
        if row["length"].is_null()
            && let Some(len) = number(&h, "upload-length")?
        {
            if len < received {
                return Err(StorageError::bad(format!("Upload-Length {len} is less than the {received} bytes already sent")));
            }
            self.fits(&bucket, len as u64, row["mime_type"].as_str().unwrap_or("")).await?;
            self.admin_rows(
                "update storage.resumable_uploads set length = cast($2::text as bigint) where id = $1::text and length is null returning id",
                &[id.clone(), len.to_string()],
            )
            .await?;
            row["length"] = json!(len);
        }
        let cap = match row["length"].as_i64() {
            Some(len) => (len - received).max(0) as u64,
            None => {
                let b = self.bucket(&bucket).await?;
                let limit = b["file_size_limit"].as_u64().map_or(self.limit(), |l| l.min(self.limit()));
                limit.saturating_sub(received as u64)
            }
        };
        let part = fb_core::id("p");
        let at = part_at(&id, &part);
        let body = Box::pin(req.into_body().into_data_stream());
        let w = write_stream(&self.inner.store, &at, body, cap).await?;
        let mut now = received;
        if let Some(cut) = &w.cut
            && cut.status == StatusCode::PAYLOAD_TOO_LARGE
        {
            // more than the upload may hold: nothing of this request is kept
            let _ = self.inner.store.delete(&at).await;
            return Err(StorageError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "the body goes past Upload-Length, or past the bucket's size limit",
            ));
        }
        if w.size > 0 {
            if !self.add_resumable_part(&id, received, w.size as i64, &part, &etag_of(&w.hash)).await? {
                let _ = self.inner.store.delete(&at).await;
                return Err(StorageError::new(StatusCode::CONFLICT, "invalid_request", "another request wrote to this upload at the same offset"));
            }
            now += w.size as i64;
        }
        if let Some(cut) = w.cut {
            return Err(cut);
        }
        if row["length"].as_i64() == Some(now) {
            row["received"] = json!(now);
            self.finish(&row, a).await?;
        }
        let mut r = StatusCode::NO_CONTENT.into_response();
        r.headers_mut().insert("upload-offset", HeaderValue::from(now));
        expires_header(&mut r, &row);
        Ok(r)
    }

    async fn create_upload(&self, signed: bool, req: Request) -> Res<Response> {
        let h = req.headers().clone();
        check_version(&h)?;
        let a = self.asker(&h, signed).await?;
        let length = number(&h, "upload-length")?;
        let deferred = h.get("upload-defer-length").and_then(|v| v.to_str().ok()).map(str::trim) == Some("1");
        if length.is_none() && !deferred {
            return Err(StorageError::bad("send Upload-Length, or Upload-Defer-Length: 1"));
        }
        let meta = metadata(h.get("upload-metadata").and_then(|v| v.to_str().ok()).unwrap_or(""))?;
        let bucket = meta.get("bucketName").cloned().unwrap_or_default();
        let name = meta.get("objectName").cloned().unwrap_or_default();
        check_bucket_id(&bucket)?;
        check_name(&name)?;
        if let Some((_, c)) = &a.signed
            && c["url"].as_str() != Some(format!("{bucket}/{name}").as_str())
        {
            return Err(StorageError::new(StatusCode::FORBIDDEN, "invalid_signature", "the signed URL is for another file"));
        }
        let mime = meta.get("contentType").map(|m| m.trim()).filter(|m| !m.is_empty()).unwrap_or("application/octet-stream").to_string();
        let cache = meta.get("cacheControl").and_then(|c| cache_control(c));
        let user = match meta.get("metadata") {
            None => None,
            Some(m) => Some(
                serde_json::from_str::<Value>(m)
                    .ok()
                    .filter(|v| v.is_object())
                    .ok_or_else(|| StorageError::bad("Upload-Metadata: metadata is a JSON object"))?
                    .to_string(),
            ),
        };
        let up = match &a.signed {
            Some((_, c)) => c["upsert"] == true,
            None => upsert(&h),
        };
        self.fits(&bucket, length.unwrap_or(0) as u64, &mime).await?;
        let mode = if up { Mode::Upsert } else { Mode::New };
        self.try_insert(&a.who, &bucket, &name, &mime, mode, &a.owner).await?;
        let id = fb_core::id("tus_");
        let now = now_ms();
        let expires = now + (self.inner.cfg.upload_expiry_s as i64).saturating_mul(1000);
        let row = self
            .admin_rows(
                &format!(
                    "insert into storage.resumable_uploads (id, bucket_id, name, owner, role, signed, upsert, length, received, \
                     mime_type, cache_control, user_metadata, created_at, expires_at) values ($1::text, $2::text, $3::text, $4::text, \
                     $5::text, nullif($6::text, ''), cast($7::text as boolean), cast(nullif($8::text, '') as bigint), 0, $9::text, \
                     nullif($10::text, ''), nullif($11::text, ''), cast($12::text as bigint), cast($13::text as bigint)) returning {COLS}"
                ),
                &[
                    id.clone(),
                    bucket,
                    name,
                    a.owner.clone(),
                    a.who.role.as_str().into(),
                    a.signed.as_ref().map(|s| s.0.clone()).unwrap_or_default(),
                    up.to_string(),
                    length.map(|l| l.to_string()).unwrap_or_default(),
                    mime,
                    cache.unwrap_or_default(),
                    user.unwrap_or_default(),
                    now.to_string(),
                    expires.to_string(),
                ],
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::internal("the upload was not recorded"))?;
        let location = format!("{}{PREFIX}/upload/resumable{}/{id}", self.external_base(), if signed { "/sign" } else { "" });
        let with_body = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.trim().eq_ignore_ascii_case(OCTETS));
        let empty_file = length == Some(0);
        let mut r = if with_body {
            // creation-with-upload: the body is the first part (Upload-Offset 0)
            let (mut parts, body) = req.into_parts();
            parts.headers.insert("upload-offset", HeaderValue::from_static("0"));
            let got = self.receive(row.clone(), &a, Request::from_parts(parts, body)).await?;
            let off = got.headers().get("upload-offset").cloned();
            let mut r = StatusCode::CREATED.into_response();
            if let Some(o) = off {
                r.headers_mut().insert("upload-offset", o);
            }
            r
        } else {
            if empty_file {
                self.finish(&row, &a).await?;
            }
            StatusCode::CREATED.into_response()
        };
        if let Ok(v) = HeaderValue::from_str(&location) {
            r.headers_mut().insert(header::LOCATION, v);
        }
        expires_header(&mut r, &row);
        Ok(r)
    }

    async fn head_of(&self, id: &str, signed: bool, h: &HeaderMap) -> Res<Response> {
        check_version(h)?;
        let a = self.asker(h, signed).await?;
        let row = self.resumable(id, &a).await?;
        let mut r = StatusCode::OK.into_response();
        let hs = r.headers_mut();
        hs.insert("upload-offset", HeaderValue::from(row["received"].as_i64().unwrap_or(0)));
        match row["length"].as_i64() {
            Some(l) => hs.insert("upload-length", HeaderValue::from(l)),
            None => hs.insert("upload-defer-length", HeaderValue::from_static("1")),
        };
        hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        expires_header(&mut r, &row);
        Ok(r)
    }

    async fn patch_of(&self, id: &str, signed: bool, req: Request) -> Res<Response> {
        check_version(req.headers())?;
        let a = self.asker(req.headers(), signed).await?;
        let row = self.resumable(id, &a).await?;
        self.receive(row, &a, req).await
    }

    async fn delete_of(&self, id: &str, signed: bool, h: &HeaderMap) -> Res<Response> {
        check_version(h)?;
        let a = self.asker(h, signed).await?;
        self.resumable(id, &a).await?;
        self.drop_upload(id, "storage.resumable_uploads").await;
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    /// `POST` with `X-HTTP-Method-Override` (for clients that can't send PATCH or DELETE).
    async fn overridden(&self, id: &str, signed: bool, req: Request) -> Res<Response> {
        let m = req.headers().get("x-http-method-override").and_then(|v| v.to_str().ok()).map(|m| m.trim().to_ascii_uppercase());
        match m.as_deref() {
            Some("PATCH") => self.patch_of(id, signed, req).await,
            Some("DELETE") => self.delete_of(id, signed, &req.headers().clone()).await,
            Some("HEAD") => self.head_of(id, signed, &req.headers().clone()).await,
            _ => Err(StorageError::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "POST here needs X-HTTP-Method-Override: PATCH")),
        }
    }
}

fn expires_header(r: &mut Response, row: &Value) {
    if let Some(ms) = row["expires_at"].as_i64()
        && let Ok(v) = HeaderValue::from_str(&crate::dates::http_date(ms / 1000))
    {
        r.headers_mut().insert("upload-expires", v);
    }
}

async fn create(State(st): State<Storage>, req: Request) -> Response {
    answer(st.create_upload(false, req).await)
}
async fn create_signed(State(st): State<Storage>, req: Request) -> Response {
    answer(st.create_upload(true, req).await)
}
async fn head_plain(State(st): State<Storage>, Path(id): Path<String>, h: HeaderMap) -> Response {
    answer(st.head_of(&id, false, &h).await)
}
async fn head_signed(State(st): State<Storage>, Path(id): Path<String>, h: HeaderMap) -> Response {
    answer(st.head_of(&id, true, &h).await)
}
async fn patch_plain(State(st): State<Storage>, Path(id): Path<String>, req: Request) -> Response {
    answer(st.patch_of(&id, false, req).await)
}
async fn patch_signed(State(st): State<Storage>, Path(id): Path<String>, req: Request) -> Response {
    answer(st.patch_of(&id, true, req).await)
}
async fn delete_plain(State(st): State<Storage>, Path(id): Path<String>, h: HeaderMap) -> Response {
    answer(st.delete_of(&id, false, &h).await)
}
async fn delete_signed(State(st): State<Storage>, Path(id): Path<String>, h: HeaderMap) -> Response {
    answer(st.delete_of(&id, true, &h).await)
}
async fn override_plain(State(st): State<Storage>, Path(id): Path<String>, req: Request) -> Response {
    answer(st.overridden(&id, false, req).await)
}
async fn override_signed(State(st): State<Storage>, Path(id): Path<String>, req: Request) -> Response {
    answer(st.overridden(&id, true, req).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_metadata_is_read() {
        let m = metadata("bucketName ZG9jcw==,objectName YS9iLnR4dA==, flag").unwrap();
        assert_eq!(m["bucketName"], "docs");
        assert_eq!(m["objectName"], "a/b.txt");
        assert_eq!(m["flag"], "");
        assert!(metadata("bucketName !!!").is_err());
        assert!(metadata("").unwrap().is_empty());
    }

    #[test]
    fn the_version_is_required() {
        let mut h = HeaderMap::new();
        assert_eq!(check_version(&h).unwrap_err().status, StatusCode::PRECONDITION_FAILED);
        h.insert("tus-resumable", HeaderValue::from_static("1.0.0"));
        assert!(check_version(&h).is_ok());
    }
}
