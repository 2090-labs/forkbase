//! Files: upload (`POST`, `PUT` to replace, `x-upsert: true` to do either), download (as the caller, from a public
//! bucket, or by signed URL), info, list, move, copy, delete, signed URLs to read and to upload.

use crate::buckets::mime_allowed;
use crate::{
    PREFIX, Res, Storage, StorageError, bytes_at, check_bucket_id, check_name, iso_ms, now_ms, maker, url_path,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use fb_auth::Caller;
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

pub(crate) const COLS: &str =
    "id, bucket_id, name, owner, version, size, mime_type, etag, cache_control, user_metadata, created_at, updated_at";
/// How long a signed upload URL works.
const UPLOAD_URL_LIFE_S: i64 = 2 * 3600;
/// The longest a signed URL may be asked to work.
const MAX_SIGNED_S: i64 = 365 * 86_400;

pub(crate) fn router() -> Router<Storage> {
    let o = |p: &str| format!("{PREFIX}/object{p}");
    Router::new()
        .route(&o("/{bucket}/{*path}"), post(upload).put(upload).get(download).delete(remove_one))
        .route(&o("/{bucket}"), axum::routing::delete(remove_many))
        .route(&o("/authenticated/{bucket}/{*path}"), get(download))
        .route(&o("/public/{bucket}/{*path}"), get(public))
        .route(&o("/info/{bucket}/{*path}"), get(info))
        .route(&o("/info/authenticated/{bucket}/{*path}"), get(info))
        .route(&o("/info/public/{bucket}/{*path}"), get(public_info))
        .route(&o("/list/{bucket}"), post(list))
        .route(&o("/move"), post(move_one))
        .route(&o("/copy"), post(copy))
        .route(&o("/sign/{bucket}"), post(sign_many))
        .route(&o("/sign/{bucket}/{*path}"), post(sign).get(signed))
        .route(&o("/upload/sign/{bucket}/{*path}"), post(upload_url).put(signed_upload))
}

/// A file as the API shows it (`name` as given: the full path, or its last part in a listing).
pub(crate) fn shown(o: &Value, name: &str) -> Value {
    json!({
        "name": name,
        "bucket_id": o["bucket_id"],
        "owner": o["owner"].as_str().unwrap_or(""),
        "id": o["id"],
        "version": o["version"],
        "created_at": iso_ms(&o["created_at"]),
        "updated_at": iso_ms(&o["updated_at"]),
        "last_accessed_at": iso_ms(&o["updated_at"]),
        "metadata": {
            "eTag": o["etag"],
            "size": o["size"],
            "mimetype": o["mime_type"],
            "cacheControl": o["cache_control"].as_str().unwrap_or("no-cache"),
            "lastModified": iso_ms(&o["updated_at"]),
            "contentLength": o["size"],
            "httpStatusCode": 200,
        },
        "user_metadata": o["user_metadata"].as_str().and_then(|m| serde_json::from_str::<Value>(m).ok()).unwrap_or(Value::Null),
    })
}

fn body_json(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| StorageError::bad(format!("the body is not JSON: {e}")))
}

pub(crate) fn upsert(h: &HeaderMap) -> bool {
    h.get("x-upsert").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// `3600` is `max-age=3600`; anything else is kept as written.
pub(crate) fn cache_control(v: &str) -> Option<String> {
    let v = v.trim();
    if v.is_empty() {
        None
    } else if v.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("max-age={v}"))
    } else {
        Some(v.to_string())
    }
}

/// What an upload brings.
pub(crate) struct Upload {
    pub bytes: Bytes,
    pub mime: String,
    pub cache: Option<String>,
    pub user: Option<String>,
}

/// The upload's file: a `multipart/form-data` body (its file part, `cacheControl`, `metadata`), or the raw body
/// with its `content-type`, `cache-control` and `x-metadata` headers.
async fn read_upload(req: Request, limit: u64) -> Res<Upload> {
    let h = req.headers().clone();
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let too_big = || {
        StorageError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", "The object exceeded the maximum allowed size")
    };
    let read_err = |e: String| if e.contains("length limit") || e.contains("too large") { too_big() } else { StorageError::bad(e) };
    let user = |s: &str| serde_json::from_str::<Value>(s).ok().filter(|v| v.is_object()).map(|v| v.to_string());
    if ct.to_ascii_lowercase().starts_with("multipart/form-data") {
        let mut mp = Multipart::from_request(req, &()).await.map_err(|e| StorageError::bad(e.body_text()))?;
        let (mut file, mut cache, mut meta) = (None, None, None);
        while let Some(f) = mp.next_field().await.map_err(|e| read_err(e.body_text()))? {
            match f.name().unwrap_or("") {
                "cacheControl" => cache = f.text().await.ok().and_then(|t| cache_control(&t)),
                "metadata" => meta = f.text().await.ok().and_then(|t| user(&t)),
                _ if file.is_none() => {
                    let mime = f.content_type().unwrap_or("application/octet-stream").to_string();
                    let bytes = f.bytes().await.map_err(|e| read_err(e.body_text()))?;
                    file = Some((bytes, mime));
                }
                _ => {}
            }
        }
        let (bytes, mime) = file.ok_or_else(|| StorageError::bad("the form has no file"))?;
        return Ok(Upload { bytes, mime, cache, user: meta });
    }
    let cache = h.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).and_then(cache_control);
    let meta = h.get("x-metadata").and_then(|v| v.to_str().ok()).and_then(user);
    let cap = usize::try_from(limit).unwrap_or(usize::MAX).saturating_add(1);
    let bytes = axum::body::to_bytes(req.into_body(), cap).await.map_err(|e| read_err(e.to_string()))?;
    let mime = if ct.is_empty() { "application/octet-stream".to_string() } else { ct };
    Ok(Upload { bytes, mime, cache, user: meta })
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    /// A new file: a file already at the path is a conflict.
    New,
    /// A new file, or the one at the path replaced.
    Upsert,
    /// The file at the path replaced: none there is not found.
    Replace,
}

/// A file's facts, written with its row.
pub(crate) struct Facts {
    pub size: i64,
    pub mime: String,
    pub etag: String,
    pub cache: Option<String>,
    pub user: Option<String>,
}

impl Storage {
    /// Checks `size` and `mime` against the bucket's limits and the server's.
    pub(crate) async fn fits(&self, bucket: &str, size: u64, mime: &str) -> Res<()> {
        let b = self.bucket(bucket).await?;
        let limit = b["file_size_limit"].as_u64().map_or(self.limit(), |l| l.min(self.limit()));
        if size > limit {
            return Err(StorageError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("The object exceeded the maximum allowed size ({limit} bytes)"),
            ));
        }
        if !mime_allowed(&b["allowed_mime_types"], mime) {
            return Err(StorageError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "invalid_mime_type",
                format!("mime type {mime} is not supported in bucket {bucket}"),
            ));
        }
        Ok(())
    }

    /// Writes the row for `bucket/name` pointing at `version` (whose bytes are already in the backend) as `who`.
    /// On failure the new bytes are removed; on success the bytes it replaced are, if nothing else uses them.
    pub(crate) async fn record(&self, who: &Caller, bucket: &str, name: &str, f: &Facts, version: &str, mode: Mode, owner: &str) -> Res<String> {
        // an upsert that found no file, then met one another request had just made, replaced a version it never read:
        // it is rolled back and tried again (now reading that version under the lock)
        for _ in 0..5 {
            match self.record_once(who, bucket, name, f, version, mode, owner).await {
                Ok(Some(id)) => return Ok(id),
                Ok(None) => continue,
                Err(e) => {
                    self.drop_if_unused(version).await;
                    return Err(e);
                }
            }
        }
        self.drop_if_unused(version).await;
        Err(StorageError::new(StatusCode::CONFLICT, "conflict", "the file kept changing while it was written: try again"))
    }

    /// One try of `record`: None when it must be tried again.
    #[allow(clippy::too_many_arguments)]
    async fn record_once(&self, who: &Caller, bucket: &str, name: &str, f: &Facts, version: &str, mode: Mode, owner: &str) -> Res<Option<String>> {
        let at = now_ms().to_string();
        let facts = [version.to_string(), f.size.to_string(), f.mime.clone(), f.etag.clone(), f.cache.clone().unwrap_or_default(), f.user.clone().unwrap_or_default(), at];
        let new_id = fb_core::id("obj_");
        let (sql, params) = if mode == Mode::Replace {
            let mut params = vec![bucket.to_string(), name.to_string()];
            params.extend(facts);
            (
                "update storage.objects set version = $3::text, size = cast($4::text as bigint), mime_type = $5::text, \
                 etag = $6::text, cache_control = nullif($7::text, ''), user_metadata = nullif($8::text, ''), \
                 updated_at = cast($9::text as bigint) where bucket_id = $1::text and name = $2::text returning id"
                    .to_string(),
                params,
            )
        } else {
            let mut params = vec![new_id.clone(), bucket.to_string(), name.to_string(), owner.to_string()];
            params.extend(facts);
            let on = if mode == Mode::Upsert {
                " on conflict (bucket_id, name) do update set version = excluded.version, size = excluded.size, \
                 mime_type = excluded.mime_type, etag = excluded.etag, cache_control = excluded.cache_control, \
                 user_metadata = excluded.user_metadata, updated_at = excluded.updated_at"
            } else {
                ""
            };
            (
                format!(
                    "insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, cache_control, \
                     user_metadata, created_at, updated_at) values ($1::text, $2::text, $3::text, nullif($4::text, ''), \
                     $5::text, cast($6::text as bigint), $7::text, $8::text, nullif($9::text, ''), nullif($10::text, ''), \
                     cast($11::text as bigint), cast($11::text as bigint)){on} returning id"
                ),
                params,
            )
        };
        let keep = |old: &Option<String>, rows: &[Value]| {
            let id = rows.first().and_then(|r| r["id"].as_str());
            !(mode == Mode::Upsert && old.is_none() && id.is_some_and(|id| id != new_id))
        };
        let Some((old, rows)) = self.write_replacing(who, bucket, name, &sql, &params, keep).await? else {
            return Ok(None);
        };
        let Some(id) = rows.first().and_then(|r| r["id"].as_str().map(String::from)) else {
            return Err(StorageError::not_found("Object"));
        };
        if let Some(old) = old.filter(|o| o != version) {
            self.drop_if_unused(&old).await;
        }
        Ok(Some(id))
    }

    /// Stores an upload's bytes as a new version and writes its row.
    pub(crate) async fn put(&self, who: &Caller, bucket: &str, name: &str, up: Upload, mode: Mode, owner: &str) -> Res<Value> {
        check_bucket_id(bucket)?;
        check_name(name)?;
        self.fits(bucket, up.bytes.len() as u64, &up.mime).await?;
        let version = fb_core::id("v");
        let etag = {
            use sha2::Digest;
            format!("\"{}\"", hex::encode(&sha2::Sha256::digest(&up.bytes)[..16]))
        };
        let f = Facts { size: up.bytes.len() as i64, mime: up.mime, etag, cache: up.cache, user: up.user };
        self.inner.store.put(&bytes_at(&version), up.bytes.into()).await.map_err(StorageError::internal)?;
        let id = self.record(who, bucket, name, &f, &version, mode, owner).await?;
        Ok(json!({"Id": id, "Key": format!("{bucket}/{name}")}))
    }

    /// The file `bucket/name` as `who` may read it.
    pub(crate) async fn object(&self, who: &Caller, bucket: &str, name: &str) -> Res<Value> {
        self.rows(who, &format!("select {COLS} from storage.objects where bucket_id = $1::text and name = $2::text"), &[bucket.into(), name.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Object"))
    }

    /// The file `bucket/name` whatever the policies (for public buckets and signed URLs).
    pub(crate) async fn object_admin(&self, bucket: &str, name: &str) -> Res<Value> {
        self.admin_rows(&format!("select {COLS} from storage.objects where bucket_id = $1::text and name = $2::text"), &[bucket.into(), name.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Object"))
    }

    /// The file's bytes as the response: whole, or one byte range (`Range: bytes=...`, answered 206); 304 when
    /// `If-None-Match` names its ETag or (without it) `If-Modified-Since` is not before its last change.
    pub(crate) async fn serve(&self, o: &Value, h: &HeaderMap, q: &HashMap<String, String>) -> Res<Response> {
        let etag = o["etag"].as_str().unwrap_or("");
        let size = o["size"].as_u64().unwrap_or(0);
        let changed_s = o["updated_at"].as_i64().unwrap_or(0) / 1000;
        let mut r = if not_modified(h, etag, changed_s) {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            let range = match h.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                Some(v) if if_range_holds(h, etag, changed_s) => match byte_range(v, size) {
                    Ranged::Whole => None,
                    Ranged::Part(a, b) => Some((a, b)),
                    Ranged::Unsatisfiable => {
                        let mut r = StorageError::new(
                            StatusCode::RANGE_NOT_SATISFIABLE,
                            "invalid_range",
                            format!("the range {v} is not within the file's {size} bytes"),
                        )
                        .into_response();
                        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                            r.headers_mut().insert(header::CONTENT_RANGE, v);
                        }
                        r.headers_mut().insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                        return Ok(r);
                    }
                },
                _ => None,
            };
            let version = o["version"].as_str().unwrap_or("");
            let at = bytes_at(version);
            let got = match range {
                // an empty file has no bytes to ask the backend for
                _ if size == 0 => None,
                Some((a, b)) => Some(
                    self.inner
                        .store
                        .get_opts(&at, object_store::GetOptions { range: Some((a..b + 1).into()), ..Default::default() })
                        .await,
                ),
                None => Some(self.inner.store.get(&at).await),
            };
            let mut r = match got {
                None => Body::empty().into_response(),
                Some(Ok(g)) => Body::from_stream(g.into_stream().map_err(std::io::Error::other)).into_response(),
                Some(Err(object_store::Error::NotFound { .. })) => return Err(StorageError::not_found("Object")),
                Some(Err(e)) => return Err(StorageError::internal(e)),
            };
            let hs = r.headers_mut();
            if let Ok(v) = HeaderValue::from_str(o["mime_type"].as_str().unwrap_or("application/octet-stream")) {
                hs.insert(header::CONTENT_TYPE, v);
            }
            match range {
                Some((a, b)) => {
                    hs.insert(header::CONTENT_LENGTH, HeaderValue::from(b - a + 1));
                    if let Ok(v) = HeaderValue::from_str(&format!("bytes {a}-{b}/{size}")) {
                        hs.insert(header::CONTENT_RANGE, v);
                    }
                }
                None => {
                    hs.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
                }
            }
            if let Some(d) = q.get("download") {
                let file = if d.is_empty() { o["name"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("") } else { d };
                let file: String = file.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
                if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{file}\"")) {
                    hs.insert(header::CONTENT_DISPOSITION, v);
                }
            }
            if range.is_some() {
                *r.status_mut() = StatusCode::PARTIAL_CONTENT;
            }
            r
        };
        let hs = r.headers_mut();
        if let Ok(v) = HeaderValue::from_str(etag) {
            hs.insert(header::ETAG, v);
        }
        if let Ok(v) = HeaderValue::from_str(o["cache_control"].as_str().unwrap_or("no-cache")) {
            hs.insert(header::CACHE_CONTROL, v);
        }
        if let Ok(v) = HeaderValue::from_str(&crate::dates::http_date(changed_s)) {
            hs.insert(header::LAST_MODIFIED, v);
        }
        hs.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        Ok(r)
    }

    /// The bucket, if it is public.
    pub(crate) async fn public_bucket(&self, bucket: &str) -> Res<()> {
        match self.bucket(bucket).await {
            Ok(b) if b["public"].as_bool() == Some(true) => Ok(()),
            _ => Err(StorageError::not_found("Object")),
        }
    }

    pub(crate) async fn sign_token(&self, claims: Value) -> Res<String> {
        self.inner.auth.keys().sign(claims).await.map_err(|f| StorageError::internal(f.message))
    }

    /// The claims of a signed URL's token for `url` and `purpose`.
    pub(crate) async fn token(&self, q: &HashMap<String, String>, purpose: &str, url: &str) -> Res<Value> {
        let bad = || StorageError::new(StatusCode::BAD_REQUEST, "invalid_signature", "the signed URL is not valid or has expired");
        let t = q.get("token").ok_or_else(bad)?;
        let c = self.inner.auth.keys().verify(t).await.ok_or_else(bad)?;
        if c["storage"] != purpose || c["url"] != url {
            return Err(bad());
        }
        Ok(c)
    }
}

/// Whether the client's copy is current: `If-None-Match` lists the ETag (or `*`), or, with no `If-None-Match`,
/// `If-Modified-Since` is not before the last change.
pub(crate) fn not_modified(h: &HeaderMap, etag: &str, changed_s: i64) -> bool {
    if let Some(v) = h.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        return v.split(',').any(|t| {
            let t = t.trim();
            t == "*" || t == etag || t.strip_prefix("W/") == Some(etag)
        });
    }
    h.get(header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::dates::parse_http_date)
        .is_some_and(|since| changed_s <= since)
}

/// `If-Range`: the range applies only if the client's copy (by ETag or date) is still the file's.
fn if_range_holds(h: &HeaderMap, etag: &str, changed_s: i64) -> bool {
    match h.get(header::IF_RANGE).and_then(|v| v.to_str().ok()).map(str::trim) {
        None => true,
        Some(v) if v.starts_with('"') => v == etag,
        Some(v) => crate::dates::parse_http_date(v).is_some_and(|d| d >= changed_s),
    }
}

/// What a `Range` header asks of a file of `size` bytes.
#[derive(Debug, PartialEq)]
pub(crate) enum Ranged {
    /// Not one byte range this server answers (several ranges, another unit, unreadable): the whole file.
    Whole,
    /// Bytes `a` to `b`, both included.
    Part(u64, u64),
    /// A range wholly past the end (416).
    Unsatisfiable,
}

/// `bytes=a-b`, `bytes=a-` or `bytes=-n` (the last n bytes).
pub(crate) fn byte_range(v: &str, size: u64) -> Ranged {
    let Some(spec) = v.trim().strip_prefix("bytes=") else { return Ranged::Whole };
    if spec.contains(',') {
        return Ranged::Whole;
    }
    let Some((a, b)) = spec.trim().split_once('-') else { return Ranged::Whole };
    let (a, b) = (a.trim(), b.trim());
    let num = |x: &str| if x.chars().all(|c| c.is_ascii_digit()) { x.parse::<u64>().ok() } else { None };
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ranged::Whole,
        (true, false) => match num(b) {
            Some(0) => Ranged::Unsatisfiable,
            Some(_) if size == 0 => Ranged::Unsatisfiable,
            Some(n) => Ranged::Part(size.saturating_sub(n), size - 1),
            None => Ranged::Whole,
        },
        (false, _) => {
            let Some(a) = num(a) else { return Ranged::Whole };
            let end = if b.is_empty() { Some(u64::MAX) } else { num(b) };
            match end {
                None => Ranged::Whole,
                Some(e) if e < a => Ranged::Whole,
                Some(_) if a >= size => Ranged::Unsatisfiable,
                Some(e) => Ranged::Part(a, e.min(size - 1)),
            }
        }
    }
}

async fn upload(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, req: Request) -> Res<Json<Value>> {
    let who = st.caller(req.headers()).await?;
    let mode = match (req.method() == Method::PUT, upsert(req.headers())) {
        (true, _) => Mode::Replace,
        (false, true) => Mode::Upsert,
        (false, false) => Mode::New,
    };
    check_bucket_id(&bucket)?;
    check_name(&name)?;
    let up = read_upload(req, st.limit()).await?;
    let owner = who.user_id().unwrap_or("").to_string();
    Ok(Json(st.put(&who, &bucket, &name, up, mode, &owner).await?))
}

async fn download(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    let who = st.caller(&h).await?;
    let o = st.object(&who, &bucket, &name).await?;
    st.serve(&o, &h, &q).await
}

async fn public(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    st.public_bucket(&bucket).await?;
    let o = st.object_admin(&bucket, &name).await?;
    st.serve(&o, &h, &q).await
}

async fn info(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, h: HeaderMap) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let o = st.object(&who, &bucket, &name).await?;
    Ok(Json(shown(&o, &name)))
}

async fn public_info(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>) -> Res<Json<Value>> {
    st.public_bucket(&bucket).await?;
    let o = st.object_admin(&bucket, &name).await?;
    Ok(Json(shown(&o, &name)))
}

/// `like` pattern text for `s`, its wildcards escaped.
pub(crate) fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// The folders and files directly in `prefix`: `{prefix, limit, offset, search, sortBy: {column, order}}`.
async fn list(State(st): State<Storage>, Path(bucket): Path<String>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body_json(&b)?;
    let prefix = v["prefix"].as_str().unwrap_or("").trim_matches('/');
    let folder = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
    let search = v["search"].as_str().unwrap_or("");
    let limit = v["limit"].as_u64().unwrap_or(100).clamp(1, 1000) as usize;
    let offset = v["offset"].as_u64().unwrap_or(0) as usize;
    let column = v["sortBy"]["column"].as_str().unwrap_or("name");
    if !matches!(column, "name" | "created_at" | "updated_at" | "last_accessed_at") {
        return Err(StorageError::bad("sortBy.column: name, created_at, updated_at or last_accessed_at"));
    }
    let desc = v["sortBy"]["order"].as_str().is_some_and(|o| o.eq_ignore_ascii_case("desc"));
    let pattern = format!("{}{}%", like_escape(&folder), like_escape(search));
    // folders and files are made, ordered and paged in the database, however many files the prefix holds
    let rows = st.rows(&who, &list_sql(&folder, column, desc, limit, offset), &[bucket, pattern]).await?;
    let items = rows
        .iter()
        .map(|o| {
            let name = o["name"].as_str().unwrap_or("");
            if o["folder"].as_bool() == Some(true) {
                json!({"name": name, "id": null, "updated_at": null, "created_at": null, "last_accessed_at": null, "metadata": null})
            } else {
                shown(o, name)
            }
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

/// The columns a listing reads but `name` (its name there is what follows the folder), in the order of `nulls`.
const LIST_COLS: &str =
    "id, bucket_id, owner, version, size, mime_type, etag, cache_control, user_metadata, created_at, updated_at";

/// A listing's query (`$1` the bucket, `$2` the `like` pattern of the folder and search): the files directly in
/// `folder` and one row per folder under it (`folder` true, its other columns null), ordered by `column` (a folder,
/// having no dates, before the files ascending), then name, in byte order; `desc` reverses it all.
fn list_sql(folder: &str, column: &str, desc: bool, limit: usize, offset: usize) -> String {
    // where the name after `folder` starts (in characters, as `substr` counts)
    let at = folder.chars().count() + 1;
    let rest = format!("substr(name, {at})");
    let scan = "from storage.objects where bucket_id = $1::text and name like $2::text escape '\\'";
    let nulls = "cast(null as text), cast(null as text), cast(null as text), cast(null as text), cast(null as bigint), \
                 cast(null as text), cast(null as text), cast(null as text), cast(null as text), cast(null as bigint), \
                 cast(null as bigint)";
    let dir = if desc { " desc" } else { "" };
    let order = match column {
        "name" => format!("name collate \"C\"{dir}"),
        c => {
            // last_accessed_at is shown as updated_at
            let c = if c == "last_accessed_at" { "updated_at" } else { c };
            format!("case when {c} is null then 0 else 1 end{dir}, {c}{dir}, name collate \"C\"{dir}")
        }
    };
    format!(
        "select * from (\
           select {rest} as name, false as folder, {LIST_COLS} {scan} and strpos({rest}, '/') = 0 \
           union all \
           select split_part({rest}, '/', 1), true, {nulls} {scan} and strpos({rest}, '/') > 0 \
           group by split_part({rest}, '/', 1)\
         ) x order by {order} limit {limit} offset {offset}"
    )
}

/// Deletes `names` in `bucket` as `who`: the files deleted.
pub(crate) async fn delete(st: &Storage, who: &Caller, bucket: &str, names: &[String]) -> Res<Vec<Value>> {
    let mut params = vec![bucket.to_string()];
    let mut marks = vec![];
    for n in names {
        params.push(n.clone());
        marks.push(format!("${}::text", params.len()));
    }
    let gone = st
        .rows(who, &format!("delete from storage.objects where bucket_id = $1::text and name in ({}) returning {COLS}", marks.join(", ")), &params)
        .await?;
    for g in &gone {
        if let Some(v) = g["version"].as_str() {
            st.drop_if_unused(v).await;
        }
    }
    Ok(gone)
}

async fn remove_one(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, h: HeaderMap) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let gone = delete(&st, &who, &bucket, std::slice::from_ref(&name)).await?;
    if gone.is_empty() {
        return Err(StorageError::not_found("Object"));
    }
    Ok(Json(json!({"message": "Successfully deleted"})))
}

/// `{"prefixes": ["a.png", "folder/b.png"]}`: the files deleted.
async fn remove_many(State(st): State<Storage>, Path(bucket): Path<String>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body_json(&b)?;
    let names: Vec<String> =
        v["prefixes"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if names.is_empty() || names.len() > 1000 {
        return Err(StorageError::bad("prefixes: 1 to 1000 paths"));
    }
    let gone = delete(&st, &who, &bucket, &names).await?;
    Ok(Json(Value::Array(gone.iter().map(|o| shown(o, o["name"].as_str().unwrap_or(""))).collect())))
}

/// `{bucketId, sourceKey, destinationKey, destinationBucket}`: (from bucket, from name, to bucket, to name).
fn from_to(v: &Value) -> Res<(String, String, String, String)> {
    let s = |k: &str| v[k].as_str().map(String::from);
    let (Some(b), Some(from), Some(to)) = (s("bucketId"), s("sourceKey"), s("destinationKey")) else {
        return Err(StorageError::bad("bucketId, sourceKey and destinationKey are needed"));
    };
    let tb = s("destinationBucket").unwrap_or_else(|| b.clone());
    for x in [&b, &tb] {
        check_bucket_id(x)?;
    }
    check_name(&from)?;
    check_name(&to)?;
    Ok((b, from, tb, to))
}

async fn move_one(State(st): State<Storage>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let (fb, from, tb, to) = from_to(&body_json(&b)?)?;
    if tb != fb {
        let o = st.object(&who, &fb, &from).await?;
        st.fits(&tb, o["size"].as_u64().unwrap_or(0), o["mime_type"].as_str().unwrap_or("")).await?;
    }
    let moved = st
        .rows(
            &who,
            "update storage.objects set bucket_id = $3::text, name = $4::text, updated_at = cast($5::text as bigint) \
             where bucket_id = $1::text and name = $2::text returning id",
            &[fb, from, tb, to, now_ms().to_string()],
        )
        .await?;
    if moved.is_empty() {
        return Err(StorageError::not_found("Object"));
    }
    Ok(Json(json!({"message": "Successfully moved"})))
}

async fn copy(State(st): State<Storage>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let (fb, from, tb, to) = from_to(&body_json(&b)?)?;
    let o = st.object(&who, &fb, &from).await?;
    let size = o["size"].as_i64().unwrap_or(0);
    let mime = o["mime_type"].as_str().unwrap_or("application/octet-stream").to_string();
    st.fits(&tb, size as u64, &mime).await?;
    let version = fb_core::id("v");
    let src = bytes_at(o["version"].as_str().unwrap_or(""));
    st.inner.store.copy(&src, &bytes_at(&version)).await.map_err(StorageError::internal)?;
    let f = Facts {
        size,
        mime,
        etag: o["etag"].as_str().unwrap_or("").to_string(),
        cache: o["cache_control"].as_str().map(String::from),
        user: o["user_metadata"].as_str().map(String::from),
    };
    let mode = if upsert(&h) { Mode::Upsert } else { Mode::New };
    let id = st.record(&who, &tb, &to, &f, &version, mode, who.user_id().unwrap_or("")).await?;
    Ok(Json(json!({"Id": id, "Key": format!("{tb}/{to}")})))
}

fn expires(v: &Value) -> Res<i64> {
    v["expiresIn"]
        .as_i64()
        .filter(|s| (1..=MAX_SIGNED_S).contains(s))
        .ok_or_else(|| StorageError::bad(format!("expiresIn: seconds, 1 to {MAX_SIGNED_S}")))
}

fn now_s() -> i64 {
    now_ms() / 1000
}

/// `{expiresIn}`: a URL anyone can read the file at until then (made only by someone who may read it).
async fn sign(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body_json(&b)?;
    let exp = expires(&v)?;
    st.object(&who, &bucket, &name).await?;
    // with `transform`, a URL of the transformed image (the transformation is in the token, as Supabase does)
    if let Some(tr) = v.get("transform").filter(|t| t.is_object()) {
        let opts = crate::render::Opts::from_json(tr, st.inner.cfg.image_max_dimension)?;
        let t = st
            .sign_token(json!({"storage": "render", "url": format!("{bucket}/{name}"), "transform": opts.to_json(), "exp": now_s() + exp}))
            .await?;
        return Ok(Json(json!({"signedURL": format!("/render/image/sign/{bucket}/{}?token={t}", url_path(&name))})));
    }
    let t = st.sign_token(json!({"storage": "read", "url": format!("{bucket}/{name}"), "exp": now_s() + exp})).await?;
    Ok(Json(json!({"signedURL": format!("/object/sign/{bucket}/{}?token={t}", url_path(&name))})))
}

/// `{expiresIn, paths}`: a signed URL for each path the caller may read.
async fn sign_many(State(st): State<Storage>, Path(bucket): Path<String>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    let v = body_json(&b)?;
    let exp = expires(&v)?;
    let paths: Vec<String> = v["paths"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if paths.is_empty() || paths.len() > 1000 {
        return Err(StorageError::bad("paths: 1 to 1000 paths"));
    }
    let mut params = vec![bucket.clone()];
    let mut marks = vec![];
    for p in &paths {
        params.push(p.clone());
        marks.push(format!("${}::text", params.len()));
    }
    let seen: BTreeSet<String> = st
        .rows(&who, &format!("select name from storage.objects where bucket_id = $1::text and name in ({})", marks.join(", ")), &params)
        .await?
        .iter()
        .filter_map(|r| r["name"].as_str().map(String::from))
        .collect();
    let mut out = vec![];
    for p in paths {
        if seen.contains(&p) {
            let t = st.sign_token(json!({"storage": "read", "url": format!("{bucket}/{p}"), "exp": now_s() + exp})).await?;
            out.push(json!({"error": null, "path": p, "signedURL": format!("/object/sign/{bucket}/{}?token={t}", url_path(&p))}));
        } else {
            out.push(json!({"error": "Either the object does not exist or you do not have access to it", "path": p, "signedURL": null}));
        }
    }
    Ok(Json(Value::Array(out)))
}

async fn signed(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    st.token(&q, "read", &format!("{bucket}/{name}")).await?;
    let o = st.object_admin(&bucket, &name).await?;
    st.serve(&o, &h, &q).await
}

/// A URL anyone can upload this one file to for two hours, made by someone who may upload it (`x-upsert: true`
/// lets it replace a file there). The upload runs as its maker, so their policies judge the real file then.
async fn upload_url(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, h: HeaderMap) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    check_bucket_id(&bucket)?;
    check_name(&name)?;
    st.bucket(&bucket).await?;
    let up = upsert(&h);
    let owner = who.user_id().unwrap_or("").to_string();
    let t = st
        .sign_token(json!({
            "storage": "upload",
            "url": format!("{bucket}/{name}"),
            "owner": owner,
            "upsert": up,
            "as_role": who.role.as_str(),
            "as": who.claims,
            "exp": now_s() + UPLOAD_URL_LIFE_S,
        }))
        .await?;
    Ok(Json(json!({"url": format!("/object/upload/sign/{bucket}/{}?token={t}", url_path(&name)), "token": t})))
}

async fn signed_upload(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Res<Json<Value>> {
    let c = st.token(&q, "upload", &format!("{bucket}/{name}")).await?;
    let up = read_upload(req, st.limit()).await?;
    let mode = if c["upsert"] == true { Mode::Upsert } else { Mode::New };
    let owner = c["owner"].as_str().unwrap_or("").to_string();
    let who = maker(&c).ok_or_else(|| StorageError::new(StatusCode::BAD_REQUEST, "invalid_signature", "the signed URL is not valid"))?;
    Ok(Json(st.put(&who, &bucket, &name, up, mode, &owner).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_control_takes_seconds() {
        assert_eq!(cache_control("3600").as_deref(), Some("max-age=3600"));
        assert_eq!(cache_control("no-store").as_deref(), Some("no-store"));
        assert_eq!(cache_control(" "), None);
    }

    #[test]
    fn ranges_are_read() {
        assert_eq!(byte_range("bytes=0-9", 100), Ranged::Part(0, 9));
        assert_eq!(byte_range("bytes=90-", 100), Ranged::Part(90, 99));
        assert_eq!(byte_range("bytes=-10", 100), Ranged::Part(90, 99));
        assert_eq!(byte_range("bytes=-500", 100), Ranged::Part(0, 99));
        assert_eq!(byte_range("bytes=50-500", 100), Ranged::Part(50, 99));
        assert_eq!(byte_range("bytes=100-", 100), Ranged::Unsatisfiable);
        assert_eq!(byte_range("bytes=-0", 100), Ranged::Unsatisfiable);
        assert_eq!(byte_range("bytes=0-1,5-6", 100), Ranged::Whole, "several ranges: the whole file");
        assert_eq!(byte_range("items=0-1", 100), Ranged::Whole);
        assert_eq!(byte_range("bytes=9-2", 100), Ranged::Whole);
        assert_eq!(byte_range("bytes=0-", 0), Ranged::Unsatisfiable);
    }

    #[test]
    fn conditions_read_etags_and_dates() {
        let mut h = HeaderMap::new();
        h.insert(header::IF_MODIFIED_SINCE, HeaderValue::from_static("Sun, 06 Nov 1994 08:49:37 GMT"));
        assert!(not_modified(&h, "\"a\"", 784_111_777));
        assert!(!not_modified(&h, "\"a\"", 784_111_778));
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"b\""));
        assert!(!not_modified(&h, "\"a\"", 0), "If-None-Match decides when both are sent");
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("W/\"a\", \"c\""));
        assert!(not_modified(&h, "\"a\"", 0));
    }

    #[test]
    fn like_patterns_escape_wildcards() {
        assert_eq!(like_escape("a_b%c\\"), "a\\_b\\%c\\\\");
    }
}
