//! The S3-compatible endpoint at `/storage/v1/s3`, as Supabase serves it: path-style requests (`forcePathStyle`)
//! signed with AWS Signature Version 4, in the `Authorization` header or a presigned URL.
//!
//! Two ways to sign: an S3 access key made in the dashboard or at `/storage/v1/s3-credentials` (the request then
//! acts with the service role, as Supabase's keys do), or a session token: the access key id is anything (the
//! project's name), the secret is the anon key and the session token a signed-in person's access token (the
//! request then acts as them, and row-level security policies decide, as for every other storage request).
//!
//! Operations: ListBuckets, CreateBucket, DeleteBucket, HeadBucket, GetBucketLocation, GetBucketVersioning,
//! ListObjects (v1 and v2), GetObject (with Range), HeadObject, PutObject, CopyObject, DeleteObject,
//! DeleteObjects, and multipart uploads (CreateMultipartUpload, UploadPart, CompleteMultipartUpload,
//! AbortMultipartUpload, ListParts, ListMultipartUploads). Answers and errors are S3's XML.

mod chunked;
mod keys;
mod sigv4;
mod xml;

pub(crate) use keys::router as keys_router;

use crate::objects::{Facts, Mode, Ranged, Upload, byte_range, cache_control, like_escape, not_modified};
use crate::parts::{assemble, etag_of, part_at};
use crate::{Storage, StorageError, bytes_at, check_bucket_id, check_name, now_ms};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use fb_auth::{Caller, Role};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use xml::{doc, el};

pub(crate) const S3_PREFIX: &str = "/storage/v1/s3";
/// The most keys one listing or one DeleteObjects takes.
const MAX_KEYS: usize = 1000;
const MAX_PARTS: i64 = 10_000;

pub(crate) fn router() -> Router<Storage> {
    Router::new()
        .route(S3_PREFIX, any(handle))
        .route(&format!("{S3_PREFIX}/"), any(handle))
        .route(&format!("{S3_PREFIX}/{{bucket}}"), any(handle))
        .route(&format!("{S3_PREFIX}/{{bucket}}/"), any(handle))
        .route(&format!("{S3_PREFIX}/{{bucket}}/{{*key}}"), any(handle))
}

/// An S3 error: `<Error><Code>...</Code><Message>...</Message></Error>`.
#[derive(Debug)]
pub(crate) struct S3Error {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl S3Error {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> S3Error {
        S3Error { status, code, message: message.into() }
    }
    fn bad(code: &'static str, message: impl Into<String>) -> S3Error {
        S3Error::new(StatusCode::BAD_REQUEST, code, message)
    }
    fn no_upload() -> S3Error {
        S3Error::new(StatusCode::NOT_FOUND, "NoSuchUpload", "The specified multipart upload does not exist")
    }
    fn not_implemented(what: &str) -> S3Error {
        S3Error::new(StatusCode::NOT_IMPLEMENTED, "NotImplemented", format!("{what} is not served by this endpoint"))
    }
}

impl From<StorageError> for S3Error {
    fn from(e: StorageError) -> S3Error {
        let code = match e.status {
            StatusCode::NOT_FOUND if e.message.starts_with("Bucket") => "NoSuchBucket",
            StatusCode::NOT_FOUND if e.message.starts_with("Upload") => "NoSuchUpload",
            StatusCode::NOT_FOUND => "NoSuchKey",
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => "AccessDenied",
            StatusCode::PAYLOAD_TOO_LARGE => {
                return S3Error::bad("EntityTooLarge", e.message);
            }
            StatusCode::UNSUPPORTED_MEDIA_TYPE => return S3Error::bad("InvalidArgument", e.message),
            StatusCode::RANGE_NOT_SATISFIABLE => "InvalidRange",
            StatusCode::CONFLICT => "OperationAborted",
            s if s.is_server_error() => "InternalError",
            _ => "InvalidArgument",
        };
        S3Error { status: e.status, code, message: e.message }
    }
}

impl IntoResponse for S3Error {
    fn into_response(self) -> Response {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error>{}{}{}</Error>",
            el("Code", self.code),
            el("Message", &self.message),
            el("RequestId", &fb_core::id("")),
        );
        (self.status, [(header::CONTENT_TYPE, "application/xml")], body).into_response()
    }
}

type R<T> = Result<T, S3Error>;

fn xml_ok(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/xml")], body).into_response()
}

fn hdr<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty())
}

fn put_header(h: &mut HeaderMap, k: &'static str, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        h.insert(k, v);
    }
}

/// Who signed the request, with the signature (for a chunked body's) and the secret it was made with.
struct Signer {
    who: Caller,
    sig: sigv4::Signed,
    secret: String,
}

impl Signer {
    fn owner(&self) -> String {
        self.who.user_id().unwrap_or("").to_string()
    }
}

impl Storage {
    async fn authorize(&self, method: &Method, path: &str, raw_query: &str, h: &HeaderMap) -> R<Signer> {
        let sig = sigv4::parse(h, raw_query, now_ms() / 1000)?;
        if sig.service != "s3" {
            return Err(S3Error::bad("AuthorizationHeaderMalformed", "sign for the s3 service"));
        }
        let (secret, who) = match &sig.session_token {
            Some(tok) => {
                // a session token: the secret is the anon key, the caller the token's person
                let anon = self.inner.auth.keys().api_keys().await.map_err(|f| StorageError::internal(f.message))?.anon;
                let mut hh = HeaderMap::new();
                put_header(&mut hh, "apikey", &anon);
                put_header(&mut hh, "authorization", &format!("Bearer {tok}"));
                let who = self
                    .inner
                    .auth
                    .caller(&hh)
                    .await
                    .map_err(|f| S3Error::new(StatusCode::FORBIDDEN, "InvalidToken", format!("the session token is not valid: {}", f.message)))?;
                (anon, who)
            }
            None => {
                let rows = self
                    .admin_rows("select secret from storage.s3_credentials where access_key = $1::text", &[sig.access_key.clone()])
                    .await?;
                let sealed = rows.first().and_then(|r| r["secret"].as_str().map(String::from)).ok_or_else(|| {
                    S3Error::new(StatusCode::FORBIDDEN, "InvalidAccessKeyId", "The AWS Access Key Id you provided does not exist in our records.")
                })?;
                let secret = self
                    .inner
                    .sealer
                    .open(&sealed)
                    .and_then(|b| String::from_utf8(b).ok())
                    .ok_or_else(|| StorageError::internal("an S3 access key's secret does not open: was secrets.json replaced?"))?;
                (secret, Caller { role: Role::Service, claims: json!({"role": "service_role"}) })
            }
        };
        // the client signed the path and host it sent: in front of a proxy (a project's `/p/<name>`, a path
        // prefix in external_url) they differ from what arrives here
        let mut paths = vec![path.to_string()];
        let base = self.external_base();
        if let Some(i) = base.find("://")
            && let Some(slash) = base[i + 3..].find('/')
        {
            paths.push(format!("{}{path}", &base[i + 3 + slash..]));
        }
        if let Some(p) = hdr(h, "x-forwarded-prefix") {
            paths.push(format!("{}{path}", p.trim_end_matches('/')));
        }
        let mut hosts: Vec<String> = vec![];
        for k in ["host", "x-forwarded-host"] {
            if let Some(v) = hdr(h, k) {
                hosts.push(v.split(',').next().unwrap_or(v).trim().to_string());
            }
        }
        if hosts.is_empty() {
            hosts.push(String::new());
        }
        if !sigv4::verify(&sig, &secret, method.as_str(), &paths, raw_query, h, &hosts) {
            return Err(S3Error::new(
                StatusCode::FORBIDDEN,
                "SignatureDoesNotMatch",
                "The request signature we calculated does not match the signature you provided. Check your key and signing method.",
            ));
        }
        Ok(Signer { who, sig, secret })
    }
}

async fn handle(State(st): State<Storage>, req: Request) -> Response {
    run(st, req).await.unwrap_or_else(|e| e.into_response())
}

/// Splits `/storage/v1/s3/<bucket>/<key>` (raw) into the bucket and key, decoded.
fn bucket_and_key(path: &str) -> R<(String, String)> {
    let rest = path.strip_prefix(S3_PREFIX).unwrap_or("").trim_start_matches('/');
    let (b, k) = rest.split_once('/').unwrap_or((rest, ""));
    let text = |s: &str| String::from_utf8(sigv4::decode(s)).map_err(|_| S3Error::bad("InvalidURI", "the path is not UTF-8"));
    Ok((text(b)?, text(k)?))
}

async fn run(st: Storage, req: Request) -> R<Response> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let raw_q = parts.uri.query().unwrap_or("").to_string();
    let h = parts.headers;
    let m = parts.method;
    let signer = st.authorize(&m, &path, &raw_q, &h).await?;
    let (bucket, key) = bucket_and_key(&path)?;
    let q: HashMap<String, String> = sigv4::query_pairs(&raw_q).into_iter().collect();
    let has = |k: &str| q.contains_key(k);
    // no subresource: only signing parameters, or the `x-id` newer AWS SDKs add
    let plain = q.keys().all(|k| k.starts_with("X-Amz-") || k == "x-id");
    if bucket.is_empty() {
        return match m {
            Method::GET => list_buckets(&st, &signer).await,
            _ => Err(S3Error::new(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed", "the service root is only listed")),
        };
    }
    check_bucket_id(&bucket).map_err(|e| S3Error::bad("InvalidBucketName", e.message))?;
    if key.is_empty() {
        return match m {
            Method::PUT if plain => create_bucket(&st, &signer, &bucket).await,
            Method::DELETE if plain => delete_bucket(&st, &signer, &bucket).await,
            Method::HEAD => head_bucket(&st, &signer, &bucket).await,
            Method::GET if has("location") => {
                st.bucket(&bucket).await?;
                Ok(xml_ok(format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<LocationConstraint xmlns=\"{}\"></LocationConstraint>", xml::NS)))
            }
            Method::GET if has("versioning") => {
                st.bucket(&bucket).await?;
                Ok(xml_ok(doc("VersioningConfiguration", "")))
            }
            Method::GET if has("uploads") => list_uploads(&st, &signer, &bucket, &q).await,
            Method::GET if ["acl", "policy", "cors", "lifecycle", "tagging", "encryption", "website", "logging", "notification", "replication", "object-lock"]
                .iter()
                .any(|s| has(s)) =>
            {
                Err(S3Error::not_implemented("this bucket subresource"))
            }
            Method::GET => list_objects(&st, &signer, &bucket, &q).await,
            Method::POST if has("delete") => {
                let b = read_body(body, &signer, &h, 4 << 20).await?;
                delete_objects(&st, &signer, &bucket, &b).await
            }
            _ => Err(S3Error::not_implemented(&format!("{m} on a bucket with this query"))),
        };
    }
    check_name(&key).map_err(|e| S3Error::bad("InvalidArgument", e.message))?;
    let copy = hdr(&h, "x-amz-copy-source").map(String::from);
    match m {
        Method::PUT if has("uploadId") || has("partNumber") => {
            if copy.is_some() {
                return Err(S3Error::not_implemented("UploadPartCopy"));
            }
            upload_part(&st, &signer, &bucket, &key, &q, &h, body).await
        }
        Method::PUT if copy.is_some() => copy_object(&st, &signer, &bucket, &key, copy.as_deref().unwrap_or(""), &h).await,
        Method::PUT if plain => put_object(&st, &signer, &bucket, &key, &h, body).await,
        Method::GET if has("uploadId") => list_parts(&st, &signer, &bucket, &key, &q).await,
        Method::GET => get_object(&st, &signer, &bucket, &key, &q, &h, false).await,
        Method::HEAD => get_object(&st, &signer, &bucket, &key, &q, &h, true).await,
        Method::DELETE if has("uploadId") => {
            let row = multipart(&st, &signer, q.get("uploadId").map(String::as_str).unwrap_or(""), &bucket, &key).await?;
            st.drop_upload(row["id"].as_str().unwrap_or(""), "storage.multipart_uploads").await;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Method::DELETE => {
            st.bucket(&bucket).await?;
            crate::objects::delete(&st, &signer.who, &bucket, std::slice::from_ref(&key)).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Method::POST if has("uploads") => create_multipart(&st, &signer, &bucket, &key, &h).await,
        Method::POST if has("uploadId") => {
            let b = read_body(body, &signer, &h, 4 << 20).await?;
            complete_multipart(&st, &signer, &bucket, &key, q.get("uploadId").map(String::as_str).unwrap_or(""), &b).await
        }
        _ => Err(S3Error::not_implemented(&format!("{m} on an object with this query"))),
    }
}

/// The request's body, decoded (aws-chunked) and checked; at most `cap` bytes.
async fn read_body(body: Body, s: &Signer, h: &HeaderMap, cap: u64) -> R<Vec<u8>> {
    // chunk framing is a little over the data
    let raw_cap = usize::try_from(cap.saturating_add(cap / 32).saturating_add(64 * 1024)).unwrap_or(usize::MAX);
    let raw = axum::body::to_bytes(body, raw_cap).await.map_err(|e| {
        let t = e.to_string();
        if t.contains("length limit") || t.contains("too large") {
            S3Error::bad("EntityTooLarge", format!("Your proposed upload exceeds the maximum allowed size ({cap} bytes)"))
        } else {
            S3Error::bad("IncompleteBody", format!("the body ended early: {t}"))
        }
    })?;
    let data = chunked::decode(&raw, &s.sig, &s.secret, h)?;
    if data.len() as u64 > cap {
        return Err(S3Error::bad("EntityTooLarge", format!("Your proposed upload exceeds the maximum allowed size ({cap} bytes)")));
    }
    Ok(data)
}

/// `x-amz-meta-*` headers as the file's own metadata (JSON), if any.
fn user_metadata(h: &HeaderMap) -> Option<String> {
    let mut m = Map::new();
    for (k, v) in h {
        if let Some(name) = k.as_str().strip_prefix("x-amz-meta-") {
            m.insert(name.to_string(), Value::String(v.to_str().unwrap_or("").to_string()));
        }
    }
    (!m.is_empty()).then(|| Value::Object(m).to_string())
}

fn content_type(h: &HeaderMap) -> String {
    hdr(h, "content-type").unwrap_or("application/octet-stream").to_string()
}

async fn list_buckets(st: &Storage, s: &Signer) -> R<Response> {
    let rows = st.rows(&s.who, &format!("select {} from storage.buckets order by id", crate::buckets::COLS), &[]).await?;
    let mut inner = String::from("<Owner><ID>forkbase</ID><DisplayName>forkbase</DisplayName></Owner><Buckets>");
    for b in rows {
        inner.push_str(&format!(
            "<Bucket>{}{}</Bucket>",
            el("Name", b["id"].as_str().unwrap_or("")),
            el("CreationDate", &crate::dates::iso_ms(b["created_at"].as_i64().unwrap_or(0)))
        ));
    }
    inner.push_str("</Buckets>");
    Ok(xml_ok(doc("ListAllMyBucketsResult", &inner)))
}

async fn create_bucket(st: &Storage, s: &Signer, bucket: &str) -> R<Response> {
    let at = now_ms().to_string();
    let made = st
        .rows(
            &s.who,
            "insert into storage.buckets (id, name, owner, public, created_at, updated_at) values ($1::text, $1::text, \
             nullif($2::text, ''), false, cast($3::text as bigint), cast($3::text as bigint)) returning id",
            &[bucket.into(), s.owner(), at],
        )
        .await
        .map_err(|e| {
            if e.status == StatusCode::CONFLICT {
                S3Error::new(StatusCode::CONFLICT, "BucketAlreadyOwnedByYou", "Your previous request to create the named bucket succeeded and you already own it.")
            } else {
                e.into()
            }
        })?;
    if made.is_empty() {
        return Err(S3Error::new(StatusCode::FORBIDDEN, "AccessDenied", "not allowed to make this bucket"));
    }
    let mut r = StatusCode::OK.into_response();
    put_header(r.headers_mut(), "location", &format!("/{bucket}"));
    Ok(r)
}

async fn delete_bucket(st: &Storage, s: &Signer, bucket: &str) -> R<Response> {
    st.bucket(bucket).await?;
    let any = st.admin_rows("select 1 as one from storage.objects where bucket_id = $1::text limit 1", &[bucket.into()]).await?;
    if !any.is_empty() {
        return Err(S3Error::new(StatusCode::CONFLICT, "BucketNotEmpty", "The bucket you tried to delete is not empty"));
    }
    if st.rows(&s.who, "delete from storage.buckets where id = $1::text returning id", &[bucket.into()]).await?.is_empty() {
        return Err(S3Error::new(StatusCode::FORBIDDEN, "AccessDenied", "not allowed to delete this bucket"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn head_bucket(st: &Storage, s: &Signer, bucket: &str) -> R<Response> {
    st.bucket(bucket).await?;
    let seen = st.rows(&s.who, "select id from storage.buckets where id = $1::text", &[bucket.into()]).await?;
    if seen.is_empty() && s.who.role != Role::Service {
        // there, but not the caller's to see
        return Err(S3Error::new(StatusCode::FORBIDDEN, "AccessDenied", "Access Denied"));
    }
    Ok(StatusCode::OK.into_response())
}

/// The smallest text after every text that starts with `p` (in byte order): `p` with its last character
/// raised by one. None when that can't be made.
fn after_prefix(p: &str) -> Option<String> {
    let mut chars: Vec<char> = p.chars().collect();
    let last = chars.pop()?;
    let mut n = last as u32 + 1;
    if (0xD800..0xE000).contains(&n) {
        n = 0xE000;
    }
    chars.push(char::from_u32(n)?);
    Some(chars.into_iter().collect())
}

/// A listing's position: list names after `key` (or from it, when `inclusive`).
#[derive(Debug, Clone, PartialEq)]
struct Bound {
    key: String,
    inclusive: bool,
}

fn token_of(b: &Bound) -> String {
    hex::encode(format!("{}{}", if b.inclusive { 'i' } else { 'x' }, b.key))
}

fn bound_of_token(t: &str) -> R<Bound> {
    let bad = || S3Error::bad("InvalidArgument", "The continuation token provided is incorrect");
    let raw = String::from_utf8(hex::decode(t.trim()).map_err(|_| bad())?).map_err(|_| bad())?;
    let mut c = raw.chars();
    match c.next() {
        Some('i') => Ok(Bound { key: c.collect(), inclusive: true }),
        Some('x') => Ok(Bound { key: c.collect(), inclusive: false }),
        _ => Err(bad()),
    }
}

enum Entry {
    Key(Value),
    Prefix(String),
}

/// ListObjects (v1) and ListObjectsV2 (`list-type=2`), names in byte order (`collate "C"`, as S3 orders them).
async fn list_objects(st: &Storage, s: &Signer, bucket: &str, q: &HashMap<String, String>) -> R<Response> {
    st.bucket(bucket).await?;
    let v2 = q.get("list-type").map(String::as_str) == Some("2");
    let prefix = q.get("prefix").cloned().unwrap_or_default();
    let delim = q.get("delimiter").cloned().filter(|d| !d.is_empty());
    let max = match q.get("max-keys") {
        None => MAX_KEYS,
        Some(v) => v.trim().parse::<usize>().map_err(|_| S3Error::bad("InvalidArgument", "max-keys: a number"))?.min(MAX_KEYS),
    };
    let url = q.get("encoding-type").map(String::as_str) == Some("url");
    let shown = |s: &str| if url { sigv4::encode(s.as_bytes(), true) } else { s.to_string() };
    let mut bound = if v2 {
        match q.get("continuation-token") {
            Some(t) => Some(bound_of_token(t)?),
            None => q.get("start-after").filter(|s| !s.is_empty()).map(|s| Bound { key: s.clone(), inclusive: false }),
        }
    } else {
        q.get("marker").filter(|s| !s.is_empty()).map(|s| Bound { key: s.clone(), inclusive: false })
    };
    let pattern = format!("{}%", like_escape(&prefix));
    let mut entries: Vec<Entry> = vec![];
    let mut truncated = false;
    let mut next: Option<Bound> = None;
    'scan: loop {
        let (cond, params) = match &bound {
            None => (String::new(), vec![bucket.to_string(), pattern.clone()]),
            Some(b) => (
                format!(" and name collate \"C\" {} $3::text", if b.inclusive { ">=" } else { ">" }),
                vec![bucket.to_string(), pattern.clone(), b.key.clone()],
            ),
        };
        let rows = st
            .rows(
                &s.who,
                &format!(
                    "select name, size, etag, updated_at from storage.objects where bucket_id = $1::text \
                     and name like $2::text escape '\\'{cond} order by name collate \"C\" limit {}",
                    MAX_KEYS + 1
                ),
                &params,
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        let batch = rows.len();
        let mut last_name = String::new();
        for r in rows {
            let name = r["name"].as_str().unwrap_or("").to_string();
            last_name = name.clone();
            let rest = name.strip_prefix(prefix.as_str()).unwrap_or(&name);
            let cp = delim.as_ref().and_then(|d| rest.find(d.as_str()).map(|i| format!("{prefix}{}", &rest[..i + d.len()])));
            if let Some(cp) = cp {
                if matches!(entries.last(), Some(Entry::Prefix(p)) if *p == cp) {
                    continue;
                }
                if entries.len() == max {
                    truncated = true;
                    break 'scan;
                }
                entries.push(Entry::Prefix(cp.clone()));
                next = Some(match after_prefix(&cp) {
                    Some(k) => Bound { key: k, inclusive: true },
                    None => Bound { key: cp.clone(), inclusive: false },
                });
                if let Some(k) = after_prefix(&cp) {
                    // skip the rest of this prefix in the database
                    bound = Some(Bound { key: k, inclusive: true });
                    continue 'scan;
                }
            } else {
                if entries.len() == max {
                    truncated = true;
                    break 'scan;
                }
                next = Some(Bound { key: name.clone(), inclusive: false });
                entries.push(Entry::Key(r));
            }
        }
        if batch <= MAX_KEYS {
            break;
        }
        bound = Some(Bound { key: last_name, inclusive: false });
    }
    let mut inner = String::new();
    inner.push_str(&el("Name", bucket));
    inner.push_str(&el("Prefix", &shown(&prefix)));
    if let Some(d) = &delim {
        inner.push_str(&el("Delimiter", &shown(d)));
    }
    inner.push_str(&el("MaxKeys", &max.to_string()));
    if url {
        inner.push_str(&el("EncodingType", "url"));
    }
    inner.push_str(&el("IsTruncated", if truncated { "true" } else { "false" }));
    if v2 {
        inner.push_str(&el("KeyCount", &entries.len().to_string()));
        if let Some(t) = q.get("continuation-token") {
            inner.push_str(&el("ContinuationToken", t));
        }
        if let Some(a) = q.get("start-after") {
            inner.push_str(&el("StartAfter", &shown(a)));
        }
        if truncated && let Some(n) = &next {
            inner.push_str(&el("NextContinuationToken", &token_of(n)));
        }
    } else {
        inner.push_str(&el("Marker", &shown(q.get("marker").map(String::as_str).unwrap_or(""))));
        if truncated {
            let last = entries.last().map(|e| match e {
                Entry::Key(r) => r["name"].as_str().unwrap_or("").to_string(),
                Entry::Prefix(p) => p.clone(),
            });
            if let Some(l) = last {
                inner.push_str(&el("NextMarker", &shown(&l)));
            }
        }
    }
    for e in &entries {
        match e {
            Entry::Key(r) => inner.push_str(&format!(
                "<Contents>{}{}{}{}<StorageClass>STANDARD</StorageClass></Contents>",
                el("Key", &shown(r["name"].as_str().unwrap_or(""))),
                el("LastModified", &crate::dates::iso_ms(r["updated_at"].as_i64().unwrap_or(0))),
                el("ETag", r["etag"].as_str().unwrap_or("")),
                el("Size", &r["size"].as_i64().unwrap_or(0).to_string()),
            )),
            Entry::Prefix(p) => inner.push_str(&format!("<CommonPrefixes>{}</CommonPrefixes>", el("Prefix", &shown(p)))),
        }
    }
    Ok(xml_ok(doc("ListBucketResult", &inner)))
}

/// The headers S3 sends about a file.
fn object_headers(o: &Value, hs: &mut HeaderMap) {
    if let Some(m) = o["user_metadata"].as_str().and_then(|m| serde_json::from_str::<Map<String, Value>>(m).ok()) {
        for (k, v) in m {
            let text = match v {
                Value::String(s) => s,
                v => v.to_string(),
            };
            if let (Ok(n), Ok(v)) = (axum::http::HeaderName::from_bytes(format!("x-amz-meta-{k}").as_bytes()), HeaderValue::from_str(&text)) {
                hs.insert(n, v);
            }
        }
    }
}

async fn get_object(st: &Storage, s: &Signer, bucket: &str, key: &str, q: &HashMap<String, String>, h: &HeaderMap, head: bool) -> R<Response> {
    st.bucket(bucket).await?;
    let o = st.object(&s.who, bucket, key).await?;
    let etag = o["etag"].as_str().unwrap_or("");
    let size = o["size"].as_u64().unwrap_or(0);
    let changed_s = o["updated_at"].as_i64().unwrap_or(0) / 1000;
    if let Some(m) = hdr(h, "if-match")
        && !m.split(',').any(|t| t.trim() == etag || t.trim() == "*")
    {
        return Err(S3Error::new(StatusCode::PRECONDITION_FAILED, "PreconditionFailed", "At least one of the pre-conditions you specified did not hold"));
    }
    if let Some(d) = hdr(h, "if-unmodified-since").and_then(crate::dates::parse_http_date)
        && changed_s > d
    {
        return Err(S3Error::new(StatusCode::PRECONDITION_FAILED, "PreconditionFailed", "At least one of the pre-conditions you specified did not hold"));
    }
    let range = hdr(h, "range").map(|r| byte_range(r, size));
    if range == Some(Ranged::Unsatisfiable) {
        return Err(S3Error::new(StatusCode::RANGE_NOT_SATISFIABLE, "InvalidRange", "The requested range is not satisfiable"));
    }
    let mut r = if head {
        let mut r = if not_modified(h, etag, changed_s) { StatusCode::NOT_MODIFIED.into_response() } else { StatusCode::OK.into_response() };
        let hs = r.headers_mut();
        hs.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        put_header(hs, "content-type", o["mime_type"].as_str().unwrap_or("application/octet-stream"));
        put_header(hs, "etag", etag);
        put_header(hs, "cache-control", o["cache_control"].as_str().unwrap_or("no-cache"));
        put_header(hs, "last-modified", &crate::dates::http_date(changed_s));
        hs.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        r
    } else {
        st.serve(&o, h, &HashMap::new()).await?
    };
    let hs = r.headers_mut();
    object_headers(&o, hs);
    for (param, name) in [
        ("response-content-type", "content-type"),
        ("response-content-disposition", "content-disposition"),
        ("response-cache-control", "cache-control"),
        ("response-content-language", "content-language"),
        ("response-content-encoding", "content-encoding"),
        ("response-expires", "expires"),
    ] {
        if let Some(v) = q.get(param) {
            put_header(hs, name, v);
        }
    }
    Ok(r)
}

async fn put_object(st: &Storage, s: &Signer, bucket: &str, key: &str, h: &HeaderMap, body: Body) -> R<Response> {
    st.bucket(bucket).await?;
    let data = read_body(body, s, h, st.limit()).await?;
    let etag = etag_of(&Sha256::digest(&data));
    let mode = if hdr(h, "if-none-match") == Some("*") { Mode::New } else { Mode::Upsert };
    let up = Upload { bytes: data.into(), mime: content_type(h), cache: hdr(h, "cache-control").and_then(cache_control), user: user_metadata(h) };
    st.put(&s.who, bucket, key, up, mode, &s.owner()).await.map_err(|e| {
        if e.status == StatusCode::CONFLICT && mode == Mode::New {
            S3Error::new(StatusCode::PRECONDITION_FAILED, "PreconditionFailed", "At least one of the pre-conditions you specified did not hold")
        } else {
            e.into()
        }
    })?;
    let mut r = StatusCode::OK.into_response();
    put_header(r.headers_mut(), "etag", &etag);
    Ok(r)
}

async fn copy_object(st: &Storage, s: &Signer, bucket: &str, key: &str, source: &str, h: &HeaderMap) -> R<Response> {
    let src = String::from_utf8(sigv4::decode(source.split('?').next().unwrap_or(""))).map_err(|_| S3Error::bad("InvalidArgument", "x-amz-copy-source is not UTF-8"))?;
    let (sb, sk) = src.trim_start_matches('/').split_once('/').ok_or_else(|| S3Error::bad("InvalidArgument", "x-amz-copy-source: bucket/key"))?;
    st.bucket(sb).await?;
    st.bucket(bucket).await?;
    let o = st.object(&s.who, sb, sk).await?;
    if let Some(m) = hdr(h, "x-amz-copy-source-if-match")
        && m != o["etag"].as_str().unwrap_or("")
    {
        return Err(S3Error::new(StatusCode::PRECONDITION_FAILED, "PreconditionFailed", "At least one of the pre-conditions you specified did not hold"));
    }
    let size = o["size"].as_i64().unwrap_or(0);
    let replace = hdr(h, "x-amz-metadata-directive").is_some_and(|d| d.eq_ignore_ascii_case("REPLACE"));
    let f = if replace {
        Facts { size, mime: content_type(h), etag: o["etag"].as_str().unwrap_or("").into(), cache: hdr(h, "cache-control").and_then(cache_control), user: user_metadata(h) }
    } else {
        Facts {
            size,
            mime: o["mime_type"].as_str().unwrap_or("application/octet-stream").into(),
            etag: o["etag"].as_str().unwrap_or("").into(),
            cache: o["cache_control"].as_str().map(String::from),
            user: o["user_metadata"].as_str().map(String::from),
        }
    };
    st.fits(bucket, size as u64, &f.mime).await?;
    let version = fb_core::id("v");
    st.inner.store.copy(&bytes_at(o["version"].as_str().unwrap_or("")), &bytes_at(&version)).await.map_err(StorageError::internal)?;
    st.record(&s.who, bucket, key, &f, &version, Mode::Upsert, &s.owner()).await?;
    let inner = format!("{}{}", el("LastModified", &crate::dates::iso_ms(now_ms())), el("ETag", &f.etag));
    Ok(xml_ok(doc("CopyObjectResult", &inner)))
}

async fn delete_objects(st: &Storage, s: &Signer, bucket: &str, body: &[u8]) -> R<Response> {
    st.bucket(bucket).await?;
    let text = std::str::from_utf8(body).map_err(|_| S3Error::bad("MalformedXML", "the body is not UTF-8"))?;
    let quiet = xml::first(text, "Quiet").is_some_and(|q| q.eq_ignore_ascii_case("true"));
    let keys: Vec<String> = xml::all(text, "Object").iter().filter_map(|o| xml::first(o, "Key")).collect();
    if keys.is_empty() || keys.len() > MAX_KEYS {
        return Err(S3Error::bad("MalformedXML", "The XML you provided was not well-formed: 1 to 1000 <Object><Key>"));
    }
    // which exist (whoever may see them), to tell a refusal from a key that was never there
    let mut params = vec![bucket.to_string()];
    let mut marks = vec![];
    for k in &keys {
        params.push(k.clone());
        marks.push(format!("${}::text", params.len()));
    }
    let there: std::collections::HashSet<String> = st
        .admin_rows(&format!("select name from storage.objects where bucket_id = $1::text and name in ({})", marks.join(", ")), &params)
        .await?
        .iter()
        .filter_map(|r| r["name"].as_str().map(String::from))
        .collect();
    let valid: Vec<String> = keys.iter().filter(|k| check_name(k).is_ok()).cloned().collect();
    let gone: std::collections::HashSet<String> = if valid.is_empty() {
        Default::default()
    } else {
        crate::objects::delete(st, &s.who, bucket, &valid).await?.iter().filter_map(|r| r["name"].as_str().map(String::from)).collect()
    };
    let mut inner = String::new();
    for k in &keys {
        if gone.contains(k) || !there.contains(k) {
            if !quiet {
                inner.push_str(&format!("<Deleted>{}</Deleted>", el("Key", k)));
            }
        } else {
            inner.push_str(&format!("<Error>{}{}{}</Error>", el("Key", k), el("Code", "AccessDenied"), el("Message", "Access Denied")));
        }
    }
    Ok(xml_ok(doc("DeleteResult", &inner)))
}

const MP_COLS: &str = "id, bucket_id, name, owner, role, mime_type, cache_control, user_metadata, created_at, expires_at";

/// The multipart upload `id` of `bucket/key`, if it is the signer's and has not expired.
async fn multipart(st: &Storage, s: &Signer, id: &str, bucket: &str, key: &str) -> R<Value> {
    let row = st
        .admin_rows(&format!("select {MP_COLS} from storage.multipart_uploads where id = $1::text"), &[id.into()])
        .await?
        .into_iter()
        .next()
        .ok_or_else(S3Error::no_upload)?;
    let ok = row["bucket_id"] == bucket
        && row["name"] == key
        && row["role"] == s.who.role.as_str()
        && row["owner"].as_str() == Some(s.owner().as_str())
        && row["expires_at"].as_i64().unwrap_or(0) >= now_ms();
    if ok { Ok(row) } else { Err(S3Error::no_upload()) }
}

async fn create_multipart(st: &Storage, s: &Signer, bucket: &str, key: &str, h: &HeaderMap) -> R<Response> {
    let mime = content_type(h);
    st.fits(bucket, 0, &mime).await?;
    st.try_insert(&s.who, bucket, key, &mime, Mode::Upsert, &s.owner()).await?;
    let id = fb_core::id("mpu_");
    let now = now_ms();
    let expires = now + (st.inner.cfg.upload_expiry_s as i64).saturating_mul(1000);
    st.admin_rows(
        "insert into storage.multipart_uploads (id, bucket_id, name, owner, role, mime_type, cache_control, user_metadata, \
         created_at, expires_at) values ($1::text, $2::text, $3::text, $4::text, $5::text, $6::text, nullif($7::text, ''), \
         nullif($8::text, ''), cast($9::text as bigint), cast($10::text as bigint)) returning id",
        &[
            id.clone(),
            bucket.into(),
            key.into(),
            s.owner(),
            s.who.role.as_str().into(),
            mime,
            hdr(h, "cache-control").and_then(cache_control).unwrap_or_default(),
            user_metadata(h).unwrap_or_default(),
            now.to_string(),
            expires.to_string(),
        ],
    )
    .await?;
    let inner = format!("{}{}{}", el("Bucket", bucket), el("Key", key), el("UploadId", &id));
    Ok(xml_ok(doc("InitiateMultipartUploadResult", &inner)))
}

async fn upload_part(st: &Storage, s: &Signer, bucket: &str, key: &str, q: &HashMap<String, String>, h: &HeaderMap, body: Body) -> R<Response> {
    let id = q.get("uploadId").cloned().unwrap_or_default();
    let n: i64 = q
        .get("partNumber")
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=MAX_PARTS).contains(n))
        .ok_or_else(|| S3Error::bad("InvalidArgument", "Part number must be an integer between 1 and 10000, inclusive"))?;
    multipart(st, s, &id, bucket, key).await?;
    let data = read_body(body, s, h, st.limit()).await?;
    let etag = etag_of(&Sha256::digest(&data));
    let version = fb_core::id("p");
    let size = data.len();
    st.inner.store.put(&part_at(&id, &version), data.into()).await.map_err(StorageError::internal)?;
    let old = st
        .admin_rows(
            "delete from storage.multipart_parts where upload_id = $1::text and part_number = cast($2::text as integer) returning version",
            &[id.clone(), n.to_string()],
        )
        .await?;
    st.admin_rows(
        "insert into storage.multipart_parts (upload_id, part_number, version, size, etag, created_at) values ($1::text, \
         cast($2::text as integer), $3::text, cast($4::text as bigint), $5::text, cast($6::text as bigint)) returning upload_id",
        &[id.clone(), n.to_string(), version, size.to_string(), etag.clone(), now_ms().to_string()],
    )
    .await?;
    for o in old {
        if let Some(v) = o["version"].as_str() {
            let _ = st.inner.store.delete(&part_at(&id, v)).await;
        }
    }
    let mut r = StatusCode::OK.into_response();
    put_header(r.headers_mut(), "etag", &etag);
    Ok(r)
}

fn unquote(e: &str) -> &str {
    e.trim().trim_matches('"')
}

async fn complete_multipart(st: &Storage, s: &Signer, bucket: &str, key: &str, id: &str, body: &[u8]) -> R<Response> {
    let row = multipart(st, s, id, bucket, key).await?;
    let text = std::str::from_utf8(body).map_err(|_| S3Error::bad("MalformedXML", "the body is not UTF-8"))?;
    let mut listed: Vec<(i64, String)> = vec![];
    for p in xml::all(text, "Part") {
        let n = xml::first(p, "PartNumber").and_then(|n| n.parse::<i64>().ok());
        let e = xml::first(p, "ETag");
        match (n, e) {
            (Some(n), Some(e)) => listed.push((n, e)),
            _ => return Err(S3Error::bad("MalformedXML", "each <Part> needs <PartNumber> and <ETag>")),
        }
    }
    if listed.is_empty() {
        return Err(S3Error::bad("MalformedXML", "The XML you provided was not well-formed: no <Part>"));
    }
    if listed.windows(2).any(|w| w[0].0 >= w[1].0) {
        return Err(S3Error::bad("InvalidPartOrder", "The list of parts was not in ascending order. The parts list must be specified in order by part number."));
    }
    let have = st.upload_parts(id).await?;
    let by_number: HashMap<i64, &(object_store::path::Path, i64, Value)> = have.iter().map(|p| (p.2["part_number"].as_i64().unwrap_or(0), p)).collect();
    let mut paths = vec![];
    let mut total: u64 = 0;
    for (n, e) in &listed {
        let p = by_number.get(n).ok_or_else(|| S3Error::bad("InvalidPart", format!("part {n} was not uploaded")))?;
        if unquote(p.2["etag"].as_str().unwrap_or("")) != unquote(e) {
            return Err(S3Error::bad("InvalidPart", format!("part {n}'s ETag does not match")));
        }
        paths.push(p.0.clone());
        total += p.1 as u64;
    }
    let mime = row["mime_type"].as_str().unwrap_or("application/octet-stream").to_string();
    st.fits(bucket, total, &mime).await?;
    let (version, size, etag) = assemble(&st.inner.store, &paths).await?;
    let f = Facts {
        size: size as i64,
        mime,
        etag: etag.clone(),
        cache: row["cache_control"].as_str().map(String::from),
        user: row["user_metadata"].as_str().map(String::from),
    };
    st.record(&s.who, bucket, key, &f, &version, Mode::Upsert, &s.owner()).await?;
    st.drop_upload(id, "storage.multipart_uploads").await;
    let inner = format!(
        "{}{}{}{}",
        el("Location", &format!("{}{S3_PREFIX}/{bucket}/{}", st.external_base(), sigv4::encode(key.as_bytes(), true))),
        el("Bucket", bucket),
        el("Key", key),
        el("ETag", &etag)
    );
    Ok(xml_ok(doc("CompleteMultipartUploadResult", &inner)))
}

async fn list_parts(st: &Storage, s: &Signer, bucket: &str, key: &str, q: &HashMap<String, String>) -> R<Response> {
    let id = q.get("uploadId").cloned().unwrap_or_default();
    multipart(st, s, &id, bucket, key).await?;
    let marker: i64 = q.get("part-number-marker").and_then(|m| m.parse().ok()).unwrap_or(0);
    let max: usize = q.get("max-parts").and_then(|m| m.parse().ok()).unwrap_or(1000).clamp(1, 1000);
    let parts: Vec<_> = st.upload_parts(&id).await?.into_iter().filter(|p| p.2["part_number"].as_i64().unwrap_or(0) > marker).collect();
    let truncated = parts.len() > max;
    let shown: Vec<_> = parts.into_iter().take(max).collect();
    let mut inner = format!(
        "{}{}{}{}{}",
        el("Bucket", bucket),
        el("Key", key),
        el("UploadId", &id),
        el("PartNumberMarker", &marker.to_string()),
        el("MaxParts", &max.to_string())
    );
    if let Some(last) = shown.last() {
        inner.push_str(&el("NextPartNumberMarker", &last.2["part_number"].as_i64().unwrap_or(0).to_string()));
    }
    inner.push_str(&el("IsTruncated", if truncated { "true" } else { "false" }));
    inner.push_str("<StorageClass>STANDARD</StorageClass>");
    for p in &shown {
        inner.push_str(&format!(
            "<Part>{}{}{}{}</Part>",
            el("PartNumber", &p.2["part_number"].as_i64().unwrap_or(0).to_string()),
            el("LastModified", &crate::dates::iso_ms(p.2["created_at"].as_i64().unwrap_or(0))),
            el("ETag", p.2["etag"].as_str().unwrap_or("")),
            el("Size", &p.1.to_string()),
        ));
    }
    Ok(xml_ok(doc("ListPartsResult", &inner)))
}

async fn list_uploads(st: &Storage, s: &Signer, bucket: &str, q: &HashMap<String, String>) -> R<Response> {
    st.bucket(bucket).await?;
    let prefix = q.get("prefix").cloned().unwrap_or_default();
    let rows = st
        .admin_rows(
            &format!(
                "select {MP_COLS} from storage.multipart_uploads where bucket_id = $1::text and role = $2::text and owner = $3::text \
                 and name like $4::text escape '\\' and expires_at >= cast($5::text as bigint) order by name collate \"C\", created_at limit {MAX_KEYS}"
            ),
            &[bucket.into(), s.who.role.as_str().into(), s.owner(), format!("{}%", like_escape(&prefix)), now_ms().to_string()],
        )
        .await?;
    let mut inner = format!("{}{}{}", el("Bucket", bucket), el("Prefix", &prefix), el("MaxUploads", &MAX_KEYS.to_string()));
    inner.push_str(&el("IsTruncated", "false"));
    for r in rows {
        inner.push_str(&format!(
            "<Upload>{}{}{}<StorageClass>STANDARD</StorageClass></Upload>",
            el("Key", r["name"].as_str().unwrap_or("")),
            el("UploadId", r["id"].as_str().unwrap_or("")),
            el("Initiated", &crate::dates::iso_ms(r["created_at"].as_i64().unwrap_or(0))),
        ));
    }
    Ok(xml_ok(doc("ListMultipartUploadsResult", &inner)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_are_skipped_in_byte_order() {
        assert_eq!(after_prefix("photos/").as_deref(), Some("photos0"));
        assert_eq!(after_prefix("a\u{D7FF}").as_deref(), Some("a\u{E000}"));
        assert_eq!(after_prefix(""), None);
    }

    #[test]
    fn tokens_round_trip() {
        for b in [Bound { key: "a/b".into(), inclusive: true }, Bound { key: "é".into(), inclusive: false }] {
            assert_eq!(bound_of_token(&token_of(&b)).unwrap(), b);
        }
        assert!(bound_of_token("zz").is_err());
    }

    #[test]
    fn paths_split_into_bucket_and_key() {
        assert_eq!(bucket_and_key("/storage/v1/s3/docs/a%20b/c.txt").unwrap(), ("docs".into(), "a b/c.txt".into()));
        assert_eq!(bucket_and_key("/storage/v1/s3/docs").unwrap(), ("docs".into(), String::new()));
        assert_eq!(bucket_and_key("/storage/v1/s3/").unwrap(), (String::new(), String::new()));
    }

    #[test]
    fn errors_are_s3s() {
        let e: S3Error = StorageError::not_found("Bucket").into();
        assert_eq!(e.code, "NoSuchBucket");
        let e: S3Error = StorageError::not_found("Object").into();
        assert_eq!(e.code, "NoSuchKey");
    }
}
