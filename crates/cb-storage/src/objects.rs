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
use cb_auth::Caller;
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

const COLS: &str =
    "id, bucket_id, name, owner, version, size, mime_type, etag, cache_control, user_metadata, created_at, updated_at";
/// The most rows one listing reads (its folders and files are made from them).
const LIST_SCAN: usize = 10_000;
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
fn shown(o: &Value, name: &str) -> Value {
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

fn upsert(h: &HeaderMap) -> bool {
    h.get("x-upsert").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// `3600` is `max-age=3600`; anything else is kept as written.
fn cache_control(v: &str) -> Option<String> {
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
struct Upload {
    bytes: Bytes,
    mime: String,
    cache: Option<String>,
    user: Option<String>,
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
enum Mode {
    /// A new file: a file already at the path is a conflict.
    New,
    /// A new file, or the one at the path replaced.
    Upsert,
    /// The file at the path replaced: none there is not found.
    Replace,
}

/// A file's facts, written with its row.
struct Facts {
    size: i64,
    mime: String,
    etag: String,
    cache: Option<String>,
    user: Option<String>,
}

impl Storage {
    /// Checks `size` and `mime` against the bucket's limits and the server's.
    async fn fits(&self, bucket: &str, size: u64, mime: &str) -> Res<()> {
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
    async fn record(&self, who: &Caller, bucket: &str, name: &str, f: &Facts, version: &str, mode: Mode, owner: &str) -> Res<String> {
        let old = if mode == Mode::New {
            None
        } else {
            self.admin_rows("select version from storage.objects where bucket_id = $1::text and name = $2::text", &[bucket.into(), name.into()])
                .await?
                .first()
                .and_then(|r| r["version"].as_str().map(String::from))
        };
        let at = now_ms().to_string();
        let facts = [version.to_string(), f.size.to_string(), f.mime.clone(), f.etag.clone(), f.cache.clone().unwrap_or_default(), f.user.clone().unwrap_or_default(), at];
        let ran = if mode == Mode::Replace {
            let mut params = vec![bucket.to_string(), name.to_string()];
            params.extend(facts);
            self.rows(
                who,
                "update storage.objects set version = $3::text, size = cast($4::text as bigint), mime_type = $5::text, \
                 etag = $6::text, cache_control = nullif($7::text, ''), user_metadata = nullif($8::text, ''), \
                 updated_at = cast($9::text as bigint) where bucket_id = $1::text and name = $2::text returning id",
                &params,
            )
            .await
        } else {
            let mut params = vec![cb_core::id("obj_"), bucket.to_string(), name.to_string(), owner.to_string()];
            params.extend(facts);
            let on = if mode == Mode::Upsert {
                " on conflict (bucket_id, name) do update set version = excluded.version, size = excluded.size, \
                 mime_type = excluded.mime_type, etag = excluded.etag, cache_control = excluded.cache_control, \
                 user_metadata = excluded.user_metadata, updated_at = excluded.updated_at"
            } else {
                ""
            };
            self.rows(
                who,
                &format!(
                    "insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, cache_control, \
                     user_metadata, created_at, updated_at) values ($1::text, $2::text, $3::text, nullif($4::text, ''), \
                     $5::text, cast($6::text as bigint), $7::text, $8::text, nullif($9::text, ''), nullif($10::text, ''), \
                     cast($11::text as bigint), cast($11::text as bigint)){on} returning id"
                ),
                &params,
            )
            .await
        };
        let id = match ran {
            Ok(rows) => rows.first().and_then(|r| r["id"].as_str().map(String::from)),
            Err(e) => {
                self.drop_if_unused(version).await;
                return Err(e);
            }
        };
        let Some(id) = id else {
            self.drop_if_unused(version).await;
            return Err(StorageError::not_found("Object"));
        };
        if let Some(old) = old.filter(|o| o != version) {
            self.drop_if_unused(&old).await;
        }
        Ok(id)
    }

    /// Stores an upload's bytes as a new version and writes its row.
    async fn put(&self, who: &Caller, bucket: &str, name: &str, up: Upload, mode: Mode, owner: &str) -> Res<Value> {
        check_bucket_id(bucket)?;
        check_name(name)?;
        self.fits(bucket, up.bytes.len() as u64, &up.mime).await?;
        let version = cb_core::id("v");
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
    async fn object(&self, who: &Caller, bucket: &str, name: &str) -> Res<Value> {
        self.rows(who, &format!("select {COLS} from storage.objects where bucket_id = $1::text and name = $2::text"), &[bucket.into(), name.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Object"))
    }

    /// The file `bucket/name` whatever the policies (for public buckets and signed URLs).
    async fn object_admin(&self, bucket: &str, name: &str) -> Res<Value> {
        self.admin_rows(&format!("select {COLS} from storage.objects where bucket_id = $1::text and name = $2::text"), &[bucket.into(), name.into()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::not_found("Object"))
    }

    /// The file's bytes as the response.
    async fn serve(&self, o: &Value, h: &HeaderMap, q: &HashMap<String, String>) -> Res<Response> {
        let etag = o["etag"].as_str().unwrap_or("");
        let mut r = if h.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == etag)) {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            let version = o["version"].as_str().unwrap_or("");
            let got = match self.inner.store.get(&bytes_at(version)).await {
                Ok(g) => g,
                Err(object_store::Error::NotFound { .. }) => return Err(StorageError::not_found("Object")),
                Err(e) => return Err(StorageError::internal(e)),
            };
            let stream = got.into_stream().map_err(std::io::Error::other);
            let mut r = Body::from_stream(stream).into_response();
            let hs = r.headers_mut();
            if let Ok(v) = HeaderValue::from_str(o["mime_type"].as_str().unwrap_or("application/octet-stream")) {
                hs.insert(header::CONTENT_TYPE, v);
            }
            hs.insert(header::CONTENT_LENGTH, HeaderValue::from(o["size"].as_u64().unwrap_or(0)));
            if let Some(d) = q.get("download") {
                let file = if d.is_empty() { o["name"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("") } else { d };
                let file: String = file.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
                if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{file}\"")) {
                    hs.insert(header::CONTENT_DISPOSITION, v);
                }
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
        Ok(r)
    }

    /// The bucket, if it is public.
    async fn public_bucket(&self, bucket: &str) -> Res<()> {
        match self.bucket(bucket).await {
            Ok(b) if b["public"].as_bool() == Some(true) => Ok(()),
            _ => Err(StorageError::not_found("Object")),
        }
    }

    async fn sign_token(&self, claims: Value) -> Res<String> {
        self.inner.auth.keys().sign(claims).await.map_err(|f| StorageError::internal(f.message))
    }

    /// The claims of a signed URL's token for `url` and `purpose`.
    async fn token(&self, q: &HashMap<String, String>, purpose: &str, url: &str) -> Res<Value> {
        let bad = || StorageError::new(StatusCode::BAD_REQUEST, "invalid_signature", "the signed URL is not valid or has expired");
        let t = q.get("token").ok_or_else(bad)?;
        let c = self.inner.auth.keys().verify(t).await.ok_or_else(bad)?;
        if c["storage"] != purpose || c["url"] != url {
            return Err(bad());
        }
        Ok(c)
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
fn like_escape(s: &str) -> String {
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
    let rows = st
        .rows(
            &who,
            &format!("select {COLS} from storage.objects where bucket_id = $1::text and name like $2::text escape '\\' order by name limit {LIST_SCAN}"),
            &[bucket.clone(), pattern],
        )
        .await?;
    let mut folders = BTreeSet::new();
    let mut items: Vec<Value> = vec![];
    for o in &rows {
        let Some(rest) = o["name"].as_str().and_then(|n| n.strip_prefix(folder.as_str())) else { continue };
        match rest.split_once('/') {
            Some((f, _)) => {
                if folders.insert(f.to_string()) {
                    items.push(json!({"name": f, "id": null, "updated_at": null, "created_at": null, "last_accessed_at": null, "metadata": null}));
                }
            }
            None => items.push(shown(o, rest)),
        }
    }
    let key = |x: &Value| (x[column].as_str().map(String::from), x["name"].as_str().unwrap_or("").to_string());
    items.sort_by(|a, b| key(a).cmp(&key(b)));
    if desc {
        items.reverse();
    }
    Ok(Json(Value::Array(items.into_iter().skip(offset).take(limit).collect())))
}

/// Deletes `names` in `bucket` as `who`: the files deleted.
async fn delete(st: &Storage, who: &Caller, bucket: &str, names: &[String]) -> Res<Vec<Value>> {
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
    let version = cb_core::id("v");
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
    let exp = expires(&body_json(&b)?)?;
    st.object(&who, &bucket, &name).await?;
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
/// lets it replace a file there). The upload runs as its maker: their policies judge the real file then, and this
/// check (a dummy row, rolled back) only refuses early a URL that could never be used.
async fn upload_url(State(st): State<Storage>, Path((bucket, name)): Path<(String, String)>, h: HeaderMap) -> Res<Json<Value>> {
    let who = st.caller(&h).await?;
    check_bucket_id(&bucket)?;
    check_name(&name)?;
    st.bucket(&bucket).await?;
    let up = upsert(&h);
    let owner = who.user_id().unwrap_or("").to_string();
    // the upload as the caller, rolled back: their policies decide now, not when the URL is used
    let on = if up { " on conflict (bucket_id, name) do update set updated_at = excluded.updated_at" } else { "" };
    let probe = st
        .rows_checked(
            &who,
            &format!(
                "insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, created_at, updated_at) \
                 values ($1::text, $2::text, $3::text, nullif($4::text, ''), 'probe', 0, 'application/octet-stream', '', 0, 0){on} returning id"
            ),
            &[cb_core::id("obj_"), bucket.clone(), name.clone(), owner.clone()],
            |_| Err(StorageError::new(StatusCode::OK, "probe", "")),
        )
        .await;
    match probe {
        Err(e) if e.error == "probe" => {}
        Err(e) => return Err(e),
        Ok(_) => return Err(StorageError::internal("the upload check was kept")),
    }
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
    fn like_patterns_escape_wildcards() {
        assert_eq!(like_escape("a_b%c\\"), "a\\_b\\%c\\\\");
    }
}
