//! Storage beyond plain uploads, end to end, the same flow in both database modes: byte ranges and conditional
//! downloads (as the caller, public, signed); resumable TUS uploads (in pieces, in one request, with the length
//! told late, ended, expired, refused by policies and limits); image transformations (public, authenticated,
//! signed with the transformation in the token, cached); and the S3-compatible endpoint with access keys and with
//! a person's session token, requests signed here by hand with AWS Signature Version 4 (an independent signer, so
//! the server's checker is tested against it, beside its unit tests on AWS's own examples).

use crate::common::*;
use base64::Engine;
use fb_core::DbMode;
use hmac::{Hmac, Mac};
use reqwest::Method as M;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Res {
    status: u16,
    headers: reqwest::header::HeaderMap,
    bytes: Vec<u8>,
}

impl Res {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or_else(|_| Value::String(self.text()))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
    fn header(&self, k: &str) -> &str {
        self.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

struct T {
    base: String,
    host: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    /// A request to `url` (absolute, or a path under `/storage/v1`).
    async fn req(&self, m: M, url: &str, headers: &[(&str, &str)], body: Option<Vec<u8>>) -> Res {
        let url = if url.starts_with("http") { url.to_string() } else { format!("{}/storage/v1{url}", self.base) };
        let mut r = self.http.request(m, url);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(b) = body {
            r = r.body(b);
        }
        let res = r.send().await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.bytes().await.unwrap().to_vec();
        Res { status, headers, bytes }
    }

    /// As a person (`who`: their token) or the service key (None).
    async fn as_(&self, m: M, url: &str, who: Option<&str>, extra: &[(&str, &str)], body: Option<Vec<u8>>) -> Res {
        let (key, bearer) = match who {
            Some(t) => (self.anon.clone(), format!("Bearer {t}")),
            None => (self.service.clone(), format!("Bearer {}", self.service)),
        };
        let mut h = vec![("apikey", key.as_str()), ("authorization", bearer.as_str())];
        h.extend_from_slice(extra);
        self.req(m, url, &h, body).await
    }

    async fn person(&self, email: &str) -> (String, String) {
        let r = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 201);
        let b: Value = r.json().await.unwrap();
        (b["access_token"].as_str().unwrap().to_string(), b["user"]["id"].as_str().unwrap().to_string())
    }

    /// An S3 request signed with AWS Signature Version 4 (header form), `payload` the x-amz-content-sha256 value
    /// (None: the body's SHA-256).
    #[allow(clippy::too_many_arguments)]
    async fn s3(&self, m: M, path: &str, query: &str, key: &str, secret: &str, token: Option<&str>, extra: &[(&str, &str)], body: Vec<u8>, payload: Option<&str>) -> Res {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let amz = amz_date(now);
        let hash = payload.map(String::from).unwrap_or_else(|| hex::encode(Sha256::digest(&body)));
        let mut hs: Vec<(String, String)> = vec![
            ("host".into(), self.host.clone()),
            ("x-amz-date".into(), amz.clone()),
            ("x-amz-content-sha256".into(), hash.clone()),
        ];
        if let Some(t) = token {
            hs.push(("x-amz-security-token".into(), t.into()));
        }
        for (k, v) in extra {
            hs.push((k.to_ascii_lowercase(), v.to_string()));
        }
        hs.sort();
        let full = format!("/storage/v1/s3{path}");
        let sig = sign(m.as_str(), &full, query, &hs, &hash, secret, &amz);
        let names: Vec<&str> = hs.iter().map(|(k, _)| k.as_str()).collect();
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={key}/{}/us-east-1/s3/aws4_request, SignedHeaders={}, Signature={sig}",
            &amz[..8],
            names.join(";")
        );
        let url = if query.is_empty() { format!("{}{full}", self.base) } else { format!("{}{full}?{query}", self.base) };
        let mut r = self.http.request(m, url).header("authorization", auth);
        for (k, v) in &hs {
            if k != "host" {
                r = r.header(k.as_str(), v.as_str());
            }
        }
        let res = r.body(body).send().await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.bytes().await.unwrap().to_vec();
        Res { status, headers, bytes }
    }
}

fn amz_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}{mo:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn mac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).unwrap();
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn enc(s: &str, slash: bool) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (slash && b == b'/') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The signature of a request; `path` and `query` as sent (`query` already encoded, pairs `k=v`).
fn sign(method: &str, path: &str, query: &str, headers: &[(String, String)], hash: &str, secret: &str, amz: &str) -> String {
    let mut q: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| if p.contains('=') { p.to_string() } else { format!("{p}=") })
        .collect();
    q.sort();
    let canon_headers: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
    let canonical = format!("{method}\n{path}\n{}\n{canon_headers}\n{}\n{hash}", q.join("&"), names.join(";"));
    let scope = format!("{}/us-east-1/s3/aws4_request", &amz[..8]);
    let sts = format!("AWS4-HMAC-SHA256\n{amz}\n{scope}\n{}", hex::encode(Sha256::digest(canonical.as_bytes())));
    let k = mac(format!("AWS4{secret}").as_bytes(), &amz[..8]);
    let k = mac(&k, "us-east-1");
    let k = mac(&k, "s3");
    let k = mac(&k, "aws4_request");
    hex::encode(mac(&k, &sts))
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 5) as u8, (y * 5) as u8, 90, 255]));
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png).unwrap();
    buf
}

fn dims(b: &[u8]) -> (u32, u32) {
    let i = image::load_from_memory(b).unwrap_or_else(|e| panic!("not an image ({e}): {}", String::from_utf8_lossy(&b[..b.len().min(200)])));
    (i.width(), i.height())
}

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

fn files_under(dir: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten().map(|e| if e.path().is_dir() { files_under(&e.path()) } else { 1 }).sum()
}

/// Text between `<tag>` and `</tag>` (the first).
fn tag(x: &str, t: &str) -> String {
    let open = format!("<{t}>");
    let Some(i) = x.find(&open) else { return String::new() };
    let rest = &x[i + open.len()..];
    rest[..rest.find(&format!("</{t}>")).unwrap_or(0)].to_string()
}

async fn flow(r: &forkbase::Running, data: &std::path::Path) {
    let t = T {
        base: format!("http://{}", r.addr),
        host: r.addr.to_string(),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, bob_id) = t.person("bob@example.com").await;
    let json_h = [("content-type", "application/json")];
    for b in [
        json!({"id": "files"}),
        json!({"id": "imgs", "public": true, "allowed_mime_types": ["image/*"]}),
        json!({"id": "small", "file_size_limit": 10}),
    ] {
        let res = t.as_(M::POST, "/bucket", None, &json_h, Some(b.to_string().into_bytes())).await;
        assert_eq!(res.status, 200, "{}", res.text());
    }
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create policy own_files on storage.objects for all to authenticated
           using (bucket_id in ('files', 'small') and (storage.foldername(name))[1] = auth.uid())
           with check (bucket_id in ('files', 'small') and (storage.foldername(name))[1] = auth.uid());",
    )
    .await
    .unwrap();
    drop(c);

    // ---- byte ranges and conditions ----
    let hundred: Vec<u8> = (0..100u8).collect();
    let res = t.as_(M::POST, &format!("/object/files/{ann_id}/n.bin"), Some(&ann), &[("content-type", "application/octet-stream")], Some(hundred.clone())).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let obj = format!("/object/files/{ann_id}/n.bin");
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=10-19")], None).await;
    assert_eq!((res.status, res.header("content-range"), res.bytes.as_slice()), (206, "bytes 10-19/100", &hundred[10..20]));
    assert_eq!((res.header("content-length"), res.header("accept-ranges")), ("10", "bytes"));
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=-5")], None).await;
    assert_eq!((res.status, res.bytes.as_slice()), (206, &hundred[95..]));
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=95-500")], None).await;
    assert_eq!((res.status, res.header("content-range")), (206, "bytes 95-99/100"));
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=200-")], None).await;
    assert_eq!((res.status, res.header("content-range")), (416, "bytes */100"));
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=0-1,5-6")], None).await;
    assert_eq!((res.status, res.bytes.len()), (200, 100), "several ranges: the whole file");
    let res = t.as_(M::GET, &obj, Some(&ann), &[], None).await;
    let (etag, modified) = (res.header("etag").to_string(), res.header("last-modified").to_string());
    assert!(modified.ends_with(" GMT"), "{modified}");
    let res = t.as_(M::GET, &obj, Some(&ann), &[("if-modified-since", &modified)], None).await;
    assert_eq!(res.status, 304);
    let res = t.as_(M::GET, &obj, Some(&ann), &[("if-modified-since", "Thu, 01 Jan 1970 00:00:00 GMT")], None).await;
    assert_eq!(res.status, 200);
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=0-1"), ("if-range", "\"stale\"")], None).await;
    assert_eq!(res.status, 200, "If-Range with another ETag: the whole file");
    let res = t.as_(M::GET, &obj, Some(&ann), &[("range", "bytes=0-1"), ("if-range", &etag)], None).await;
    assert_eq!(res.status, 206);
    let res = t.as_(M::HEAD, &obj, Some(&ann), &[], None).await;
    assert_eq!((res.status, res.header("content-length"), res.bytes.len()), (200, "100", 0));
    // signed URL, with a range
    let res = t.as_(M::POST, &format!("/object/sign/files/{ann_id}/n.bin"), Some(&ann), &json_h, Some(json!({"expiresIn": 60}).to_string().into_bytes())).await;
    let url = res.json()["signedURL"].as_str().unwrap().to_string();
    let res = t.req(M::GET, &url, &[("range", "bytes=0-2")], None).await;
    assert_eq!((res.status, res.bytes.as_slice()), (206, &hundred[..3]));

    // ---- resumable uploads (TUS) ----
    let tus = [("tus-resumable", "1.0.0")];
    let meta = |bucket: &str, name: &str, ct: &str| format!("bucketName {},objectName {},contentType {}", b64(bucket), b64(name), b64(ct));
    let res = t.req(M::OPTIONS, "/upload/resumable", &[], None).await;
    assert_eq!((res.status, res.header("tus-version"), res.header("tus-resumable")), (204, "1.0.0", "1.0.0"));
    assert!(res.header("tus-extension").contains("creation-with-upload"), "{}", res.header("tus-extension"));
    let m1 = meta("files", &format!("{ann_id}/big.txt"), "text/plain");
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &[("upload-length", "11"), ("upload-metadata", &m1)], None).await;
    assert_eq!(res.status, 412, "no Tus-Resumable: {}", res.text());
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &[tus[0], ("upload-length", "11"), ("upload-metadata", &m1)], None).await;
    assert_eq!(res.status, 201, "{}", res.text());
    let loc = res.header("location").to_string();
    assert!(loc.starts_with(&format!("{}/storage/v1/upload/resumable/", t.base)), "{loc}");
    assert!(res.header("upload-expires").ends_with("GMT"));
    let res = t.as_(M::HEAD, &loc, Some(&ann), &tus, None).await;
    assert_eq!((res.status, res.header("upload-offset"), res.header("upload-length")), (200, "0", "11"));
    let patch = |off: &'static str| [tus[0], ("upload-offset", off), ("content-type", "application/offset+octet-stream")];
    let res = t.as_(M::PATCH, &loc, Some(&ann), &patch("0"), Some(b"hello ".to_vec())).await;
    assert_eq!((res.status, res.header("upload-offset")), (204, "6"), "{}", res.text());
    let res = t.as_(M::PATCH, &loc, Some(&ann), &patch("0"), Some(b"again".to_vec())).await;
    assert_eq!(res.status, 409, "the offset is 6 now: {}", res.text());
    let res = t.as_(M::PATCH, &loc, Some(&bob), &patch("6"), Some(b"world".to_vec())).await;
    assert_eq!(res.status, 404, "someone else's upload: {}", res.text());
    let res = t.as_(M::PATCH, &loc, Some(&ann), &[tus[0], ("upload-offset", "6"), ("content-type", "text/plain")], Some(b"world".to_vec())).await;
    assert_eq!(res.status, 415);
    let res = t.as_(M::PATCH, &loc, Some(&ann), &patch("6"), Some(b"world and more".to_vec())).await;
    assert_eq!(res.status, 413, "past Upload-Length: {}", res.text());
    let res = t.as_(M::HEAD, &loc, Some(&ann), &tus, None).await;
    assert_eq!(res.header("upload-offset"), "6", "a refused PATCH keeps nothing");
    let res = t.as_(M::PATCH, &loc, Some(&ann), &patch("6"), Some(b"world".to_vec())).await;
    assert_eq!((res.status, res.header("upload-offset")), (204, "11"), "{}", res.text());
    let res = t.as_(M::GET, &format!("/object/files/{ann_id}/big.txt"), Some(&ann), &[], None).await;
    assert_eq!((res.status, res.text().as_str(), res.header("content-type")), (200, "hello world", "text/plain"));
    assert_eq!(t.as_(M::HEAD, &loc, Some(&ann), &tus, None).await.status, 404, "a finished upload is gone");

    // in one request (creation-with-upload); then again without x-upsert (a conflict), and with it
    let m2 = meta("files", &format!("{ann_id}/one.txt"), "text/plain");
    let one = [tus[0], ("upload-length", "3"), ("upload-metadata", m2.as_str()), ("content-type", "application/offset+octet-stream")];
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &one, Some(b"abc".to_vec())).await;
    assert_eq!((res.status, res.header("upload-offset")), (201, "3"), "{}", res.text());
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &one, Some(b"xyz".to_vec())).await;
    assert_eq!(res.status, 409, "the file is there: {}", res.text());
    let mut up = one.to_vec();
    up.push(("x-upsert", "true"));
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &up, Some(b"xyz".to_vec())).await;
    assert_eq!(res.status, 201, "{}", res.text());
    assert_eq!(t.as_(M::GET, &format!("/object/files/{ann_id}/one.txt"), Some(&ann), &[], None).await.text(), "xyz");

    // policies and limits are checked when it starts
    let m3 = meta("files", &format!("{bob_id}/x.txt"), "text/plain");
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &[tus[0], ("upload-length", "3"), ("upload-metadata", &m3)], None).await;
    assert_eq!(res.status, 403, "not Ann's folder: {}", res.text());
    let m4 = meta("small", &format!("{ann_id}/x.txt"), "text/plain");
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &[tus[0], ("upload-length", "100"), ("upload-metadata", &m4)], None).await;
    assert_eq!(res.status, 413, "over the bucket's limit: {}", res.text());
    let m5 = meta("imgs", "notes.txt", "text/plain");
    let res = t.as_(M::POST, "/upload/resumable", None, &[tus[0], ("upload-length", "3"), ("upload-metadata", &m5)], None).await;
    assert_eq!(res.status, 415, "not a type the bucket takes: {}", res.text());

    // the length told late
    let m6 = meta("files", &format!("{ann_id}/late.txt"), "text/plain");
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &[tus[0], ("upload-defer-length", "1"), ("upload-metadata", &m6)], None).await;
    assert_eq!(res.status, 201, "{}", res.text());
    let late = res.header("location").to_string();
    assert_eq!(t.as_(M::HEAD, &late, Some(&ann), &tus, None).await.header("upload-defer-length"), "1");
    assert_eq!(t.as_(M::PATCH, &late, Some(&ann), &patch("0"), Some(b"abc".to_vec())).await.status, 204);
    let mut last = patch("3").to_vec();
    last.push(("upload-length", "5"));
    let res = t.as_(M::PATCH, &late, Some(&ann), &last, Some(b"de".to_vec())).await;
    assert_eq!((res.status, res.header("upload-offset")), (204, "5"), "{}", res.text());
    assert_eq!(t.as_(M::GET, &format!("/object/files/{ann_id}/late.txt"), Some(&ann), &[], None).await.text(), "abcde");

    // ended by the client; expired
    let m7 = meta("files", &format!("{ann_id}/gone.txt"), "text/plain");
    let start = [tus[0], ("upload-length", "10"), ("upload-metadata", m7.as_str())];
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &start, None).await;
    let gone = res.header("location").to_string();
    assert_eq!(t.as_(M::PATCH, &gone, Some(&ann), &patch("0"), Some(b"12345".to_vec())).await.status, 204);
    assert_eq!(t.as_(M::DELETE, &gone, Some(&ann), &tus, None).await.status, 204);
    assert_eq!(t.as_(M::HEAD, &gone, Some(&ann), &tus, None).await.status, 404);
    let res = t.as_(M::POST, "/upload/resumable", Some(&ann), &start, None).await;
    let old = res.header("location").to_string();
    assert_eq!(t.as_(M::PATCH, &old, Some(&ann), &patch("0"), Some(b"12345".to_vec())).await.status, 204);
    let c = r.app.db.conn().await.unwrap();
    c.execute("update storage.resumable_uploads set expires_at = 1", &[]).await.unwrap();
    drop(c);
    assert_eq!(t.as_(M::HEAD, &old, Some(&ann), &tus, None).await.status, 404, "expired");
    assert!(r.app.storage.clean_expired().await >= 1);
    assert_eq!(files_under(&data.join("storage").join("uploads")), 0, "no parts left behind");

    // with a signed upload URL's token instead of a key
    let res = t.as_(M::POST, &format!("/object/upload/sign/files/{ann_id}/signed.txt"), Some(&ann), &[], None).await;
    let token = res.json()["token"].as_str().unwrap().to_string();
    let m8 = meta("files", &format!("{ann_id}/signed.txt"), "text/plain");
    let res = t
        .req(M::POST, "/upload/resumable/sign", &[tus[0], ("x-signature", &token), ("upload-length", "2"), ("upload-metadata", &m8), ("content-type", "application/offset+octet-stream")], Some(b"ok".to_vec()))
        .await;
    assert_eq!(res.status, 201, "{}", res.text());
    assert!(res.header("location").contains("/upload/resumable/sign/"));
    let i = t.as_(M::GET, &format!("/object/info/files/{ann_id}/signed.txt"), Some(&ann), &[], None).await.json();
    assert_eq!(i["owner"], ann_id.as_str());
    let res = t.req(M::POST, "/upload/resumable/sign", &[tus[0], ("x-signature", &token), ("upload-length", "2"), ("upload-metadata", &m1)], None).await;
    assert_eq!(res.status, 403, "the token is for one file: {}", res.text());

    // ---- image transformations ----
    let pic = png(40, 20);
    let res = t.as_(M::POST, "/object/imgs/pic.png", None, &[("content-type", "image/png")], Some(pic.clone())).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let res = t.req(M::GET, "/render/image/public/imgs/pic.png?width=20", &[], None).await;
    assert_eq!((res.status, res.header("content-type")), (200, "image/png"), "{}", res.text());
    assert_eq!(dims(&res.bytes), (20, 10));
    let rendered_etag = res.header("etag").to_string();
    assert_eq!(t.req(M::GET, "/render/image/public/imgs/pic.png?width=20", &[("if-none-match", &rendered_etag)], None).await.status, 304);
    let res = t.req(M::GET, "/render/image/public/imgs/pic.png?width=20", &[("accept", "image/webp,*/*")], None).await;
    assert_eq!(res.header("content-type"), "image/webp", "WebP to clients that take it");
    assert_eq!(dims(&res.bytes), (20, 10));
    let res = t.req(M::GET, "/render/image/public/imgs/pic.png?width=10&height=10&format=jpeg&quality=50", &[], None).await;
    assert_eq!((res.header("content-type"), dims(&res.bytes)), ("image/jpeg", (10, 10)));
    let res = t.req(M::GET, "/render/image/public/imgs/pic.png?width=10&height=10&resize=contain", &[], None).await;
    assert_eq!(dims(&res.bytes), (10, 5));
    assert_eq!(t.req(M::GET, "/render/image/public/imgs/pic.png?width=0", &[], None).await.status, 400);
    assert_eq!(t.req(M::GET, "/render/image/public/imgs/none.png?width=5", &[], None).await.status, 404);
    assert_eq!(t.req(M::GET, &format!("/render/image/public/files/{ann_id}/n.bin?width=5"), &[], None).await.status, 404, "a private bucket");
    assert!(files_under(&data.join("storage").join("renders")) >= 4, "variants are kept");
    // as a person: their own file, under their policies
    let res = t.as_(M::POST, &format!("/object/files/{ann_id}/me.png"), Some(&ann), &[("content-type", "image/png")], Some(pic.clone())).await;
    assert_eq!(res.status, 200);
    let res = t.as_(M::GET, &format!("/render/image/authenticated/files/{ann_id}/me.png?height=4"), Some(&ann), &[], None).await;
    assert_eq!((res.status, dims(&res.bytes)), (200, (8, 4)));
    assert_eq!(t.as_(M::GET, &format!("/render/image/authenticated/files/{ann_id}/me.png?height=4"), Some(&bob), &[], None).await.status, 404);
    let res = t.as_(M::GET, &format!("/render/image/authenticated/files/{ann_id}/n.bin?width=4"), Some(&ann), &[], None).await;
    assert_eq!(res.status, 415, "not an image: {}", res.text());
    // signed, the transformation in the token
    let body = json!({"expiresIn": 60, "transform": {"width": 5, "height": 5, "resize": "fill"}}).to_string().into_bytes();
    let res = t.as_(M::POST, &format!("/object/sign/files/{ann_id}/me.png"), Some(&ann), &json_h, Some(body)).await;
    let url = res.json()["signedURL"].as_str().unwrap().to_string();
    assert!(url.starts_with("/render/image/sign/"), "{url}");
    let res = t.req(M::GET, &url, &[], None).await;
    assert_eq!((res.status, dims(&res.bytes)), (200, (5, 5)));
    assert_eq!(t.req(M::GET, &url.replace("me.png", "n.bin"), &[], None).await.status, 400, "the token is for one file");
    // replacing the image removes its variants with its old bytes
    let before = files_under(&data.join("storage").join("renders"));
    let res = t.as_(M::POST, "/object/imgs/pic.png", None, &[("content-type", "image/png"), ("x-upsert", "true")], Some(png(10, 10))).await;
    assert_eq!(res.status, 200);
    assert!(files_under(&data.join("storage").join("renders")) < before);

    // ---- S3: access keys ----
    let res = t.as_(M::POST, "/s3-credentials", Some(&ann), &json_h, Some(json!({"description": "x"}).to_string().into_bytes())).await;
    assert_eq!(res.status, 403, "only the service key makes them");
    let res = t.as_(M::POST, "/s3-credentials", None, &json_h, Some(json!({"description": "backups"}).to_string().into_bytes())).await;
    assert_eq!(res.status, 201, "{}", res.text());
    let k = res.json();
    let (kid, ak, sk) = (k["id"].as_str().unwrap().to_string(), k["access_key"].as_str().unwrap().to_string(), k["secret_key"].as_str().unwrap().to_string());
    let list = t.as_(M::GET, "/s3-credentials", None, &[], None).await.json();
    assert_eq!(list["data"][0]["access_key"], ak.as_str());
    assert!(list["data"][0].get("secret_key").is_none(), "the secret is shown once");
    let c = r.app.db.conn().await.unwrap();
    let kept: String = c.query_one("select secret from storage.s3_credentials", &[]).await.unwrap().get(0);
    drop(c);
    assert!(!kept.contains(&sk), "kept sealed");

    let s3 = |m: M, path: &str, query: &str, extra: &[(&str, &str)], body: Vec<u8>| {
        let (m, path, query) = (m, path.to_string(), query.to_string());
        let extra: Vec<(String, String)> = extra.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let (t, ak, sk) = (&t, ak.clone(), sk.clone());
        async move {
            let e: Vec<(&str, &str)> = extra.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            t.s3(m, &path, &query, &ak, &sk, None, &e, body, None).await
        }
    };
    let res = s3(M::GET, "/", "", &[], vec![]).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(res.text().contains("<Name>files</Name>") && res.text().contains("<Name>imgs</Name>"), "{}", res.text());
    assert_eq!(s3(M::PUT, "/s3b", "", &[], vec![]).await.status, 200);
    let res = s3(M::PUT, "/s3b", "", &[], vec![]).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (409, "BucketAlreadyOwnedByYou"));
    assert_eq!(s3(M::HEAD, "/s3b", "", &[], vec![]).await.status, 200);
    assert_eq!(s3(M::HEAD, "/nope", "", &[], vec![]).await.status, 404);

    let res = s3(M::PUT, "/s3b/dir/a.txt", "", &[("content-type", "text/plain"), ("x-amz-meta-color", "blue")], b"alpha".to_vec()).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(res.header("etag").starts_with('"'));
    let res = t.s3(M::PUT, "/s3b/bad.txt", "", &ak, &sk, None, &[], b"one".to_vec(), Some(&hex::encode(Sha256::digest(b"two")))).await;
    assert_eq!(tag(&res.text(), "Code"), "XAmzContentSHA256Mismatch");
    // aws-chunked with a trailing checksum, as current AWS SDKs send
    let crc = {
        let mut c = !0u32;
        for &x in b"chunked body" {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        base64::engine::general_purpose::STANDARD.encode((!c).to_be_bytes())
    };
    let chunked = format!("8\r\nchunked \r\n4\r\nbody\r\n0\r\nx-amz-checksum-crc32:{crc}\r\n\r\n").into_bytes();
    let res = t
        .s3(M::PUT, "/s3b/root.txt", "", &ak, &sk, None, &[("content-encoding", "aws-chunked"), ("x-amz-decoded-content-length", "12"), ("x-amz-trailer", "x-amz-checksum-crc32")], chunked, Some("STREAMING-UNSIGNED-PAYLOAD-TRAILER"))
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let res = s3(M::GET, "/s3b/root.txt", "", &[], vec![]).await;
    assert_eq!(res.text(), "chunked body");
    let res = s3(M::GET, "/s3b/dir/a.txt", "", &[], vec![]).await;
    assert_eq!((res.status, res.text().as_str(), res.header("x-amz-meta-color")), (200, "alpha", "blue"));
    let res = s3(M::GET, "/s3b/dir/a.txt", "", &[("range", "bytes=1-2")], vec![]).await;
    assert_eq!((res.status, res.text().as_str()), (206, "lp"));
    let res = s3(M::HEAD, "/s3b/dir/a.txt", "", &[], vec![]).await;
    assert_eq!((res.status, res.header("content-length")), (200, "5"));
    let res = s3(M::GET, "/s3b/dir/none.txt", "", &[], vec![]).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (404, "NoSuchKey"));
    let res = s3(M::GET, "/s3b/dir/a.txt", "", &[("range", "bytes=50-")], vec![]).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (416, "InvalidRange"));

    let res = s3(M::GET, "/s3b", "delimiter=%2F&list-type=2", &[], vec![]).await;
    let x = res.text();
    assert!(x.contains("<CommonPrefixes><Prefix>dir/</Prefix></CommonPrefixes>") && x.contains("<Key>root.txt</Key>") && !x.contains("<Key>dir/a.txt</Key>"), "{x}");
    let res = s3(M::GET, "/s3b", "list-type=2&max-keys=1", &[], vec![]).await;
    let x = res.text();
    assert_eq!((tag(&x, "IsTruncated").as_str(), tag(&x, "Key").as_str()), ("true", "dir/a.txt"));
    let next = tag(&x, "NextContinuationToken");
    let res = s3(M::GET, "/s3b", &format!("continuation-token={next}&list-type=2&max-keys=1"), &[], vec![]).await;
    let x = res.text();
    assert_eq!((tag(&x, "IsTruncated").as_str(), tag(&x, "Key").as_str()), ("false", "root.txt"), "{x}");
    let res = s3(M::GET, "/s3b", "prefix=dir%2F", &[], vec![]).await;
    assert!(res.text().contains("<Key>dir/a.txt</Key>") && !res.text().contains("root.txt"), "v1 listing: {}", res.text());

    let res = s3(M::PUT, "/s3b/dir/b.txt", "", &[("x-amz-copy-source", "/s3b/dir/a.txt")], vec![]).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(res.text().contains("<CopyObjectResult"));
    assert_eq!(s3(M::GET, "/s3b/dir/b.txt", "", &[], vec![]).await.text(), "alpha");
    let del = b"<Delete><Object><Key>dir/a.txt</Key></Object><Object><Key>never.txt</Key></Object></Delete>".to_vec();
    let res = s3(M::POST, "/s3b", "delete", &[], del).await;
    let x = res.text();
    assert!(x.contains("<Deleted><Key>dir/a.txt</Key></Deleted>") && x.contains("<Deleted><Key>never.txt</Key></Deleted>"), "{x}");
    assert_eq!(s3(M::GET, "/s3b/dir/a.txt", "", &[], vec![]).await.status, 404);
    assert_eq!(s3(M::DELETE, "/s3b/dir/b.txt", "", &[], vec![]).await.status, 204);

    // multipart
    let res = s3(M::POST, "/s3b/mp.bin", "uploads", &[("content-type", "application/octet-stream")], vec![]).await;
    let id = tag(&res.text(), "UploadId");
    assert!(!id.is_empty(), "{}", res.text());
    let e1 = s3(M::PUT, "/s3b/mp.bin", &format!("partNumber=1&uploadId={id}"), &[], b"aaa".to_vec()).await.header("etag").to_string();
    let e2 = s3(M::PUT, "/s3b/mp.bin", &format!("partNumber=2&uploadId={id}"), &[], b"bb".to_vec()).await.header("etag").to_string();
    let res = s3(M::GET, "/s3b/mp.bin", &format!("uploadId={id}"), &[], vec![]).await;
    assert_eq!(res.text().matches("<Part>").count(), 2, "{}", res.text());
    let wrong = "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>\"x\"</ETag></Part></CompleteMultipartUpload>".to_string();
    let res = s3(M::POST, "/s3b/mp.bin", &format!("uploadId={id}"), &[], wrong.into_bytes()).await;
    assert_eq!(tag(&res.text(), "Code"), "InvalidPart");
    let order = format!("<CompleteMultipartUpload><Part><PartNumber>2</PartNumber><ETag>{e2}</ETag></Part><Part><PartNumber>1</PartNumber><ETag>{e1}</ETag></Part></CompleteMultipartUpload>");
    let res = s3(M::POST, "/s3b/mp.bin", &format!("uploadId={id}"), &[], order.into_bytes()).await;
    assert_eq!(tag(&res.text(), "Code"), "InvalidPartOrder");
    let done = format!("<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{e1}</ETag></Part><Part><PartNumber>2</PartNumber><ETag>{e2}</ETag></Part></CompleteMultipartUpload>");
    let res = s3(M::POST, "/s3b/mp.bin", &format!("uploadId={id}"), &[], done.into_bytes()).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(res.text().contains("<CompleteMultipartUploadResult"));
    assert_eq!(s3(M::GET, "/s3b/mp.bin", "", &[], vec![]).await.text(), "aaabb");
    let res = s3(M::POST, "/s3b/ab.bin", "uploads", &[], vec![]).await;
    let id2 = tag(&res.text(), "UploadId");
    assert_eq!(s3(M::PUT, "/s3b/ab.bin", &format!("partNumber=1&uploadId={id2}"), &[], b"zz".to_vec()).await.status, 200);
    assert!(s3(M::GET, "/s3b", "uploads", &[], vec![]).await.text().contains(&id2));
    assert_eq!(s3(M::DELETE, "/s3b/ab.bin", &format!("uploadId={id2}"), &[], vec![]).await.status, 204);
    let res = s3(M::GET, "/s3b/ab.bin", &format!("uploadId={id2}"), &[], vec![]).await;
    assert_eq!(tag(&res.text(), "Code"), "NoSuchUpload");
    assert_eq!(files_under(&data.join("storage").join("uploads")), 0, "parts are removed when done or aborted");

    // bad signatures
    let res = t.s3(M::GET, "/", "", &ak, "wrong secret", None, &[], vec![], None).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (403, "SignatureDoesNotMatch"));
    let res = t.s3(M::GET, "/", "", "unknown", &sk, None, &[], vec![], None).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (403, "InvalidAccessKeyId"));
    let res = t.req(M::GET, &format!("{}/storage/v1/s3/", t.base), &[], None).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (403, "AccessDenied"));

    // a presigned URL: no headers at all
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let amz = amz_date(now);
    let cred = enc(&format!("{ak}/{}/us-east-1/s3/aws4_request", &amz[..8]), false);
    let q = format!("X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={cred}&X-Amz-Date={amz}&X-Amz-Expires=300&X-Amz-SignedHeaders=host");
    let sig = sign("GET", "/storage/v1/s3/s3b/root.txt", &q, &[("host".into(), t.host.clone())], "UNSIGNED-PAYLOAD", &sk, &amz);
    let res = t.req(M::GET, &format!("{}/storage/v1/s3/s3b/root.txt?{q}&X-Amz-Signature={sig}", t.base), &[], None).await;
    assert_eq!((res.status, res.text().as_str()), (200, "chunked body"));

    // a person's session token: their policies decide
    let mine = format!("/files/{ann_id}/s3.txt");
    let res = t.s3(M::PUT, &mine, "", "forkbase", &t.anon, Some(&ann), &[("content-type", "text/plain")], b"mine".to_vec(), None).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let res = t.s3(M::GET, &mine, "", "forkbase", &t.anon, Some(&ann), &[], vec![], None).await;
    assert_eq!(res.text(), "mine");
    let res = t.s3(M::GET, &mine, "", "forkbase", &t.anon, Some(&bob), &[], vec![], None).await;
    assert_eq!(res.status, 404, "Bob can't read Ann's");
    let res = t.s3(M::PUT, &format!("/files/{bob_id}/x.txt"), "", "forkbase", &t.anon, Some(&ann), &[], b"x".to_vec(), None).await;
    assert_eq!((res.status, tag(&res.text(), "Code").as_str()), (403, "AccessDenied"));
    let res = t.s3(M::GET, "/files", "list-type=2", "forkbase", &t.anon, Some(&bob), &[], vec![], None).await;
    assert!(!res.text().contains("<Contents>"), "Bob lists none of Ann's: {}", res.text());

    // buckets: not deleted while files are in them
    let res = s3(M::DELETE, "/s3b", "", &[], vec![]).await;
    assert_eq!(tag(&res.text(), "Code"), "BucketNotEmpty");
    for k in ["/s3b/root.txt", "/s3b/mp.bin"] {
        assert_eq!(s3(M::DELETE, k, "", &[], vec![]).await.status, 204);
    }
    assert_eq!(s3(M::DELETE, "/s3b", "", &[], vec![]).await.status, 204);

    // a revoked key signs nothing
    assert_eq!(t.as_(M::DELETE, &format!("/s3-credentials/{kid}"), None, &[], None).await.status, 200);
    let res = s3(M::GET, "/", "", &[], vec![]).await;
    assert_eq!(tag(&res.text(), "Code"), "InvalidAccessKeyId");
}

#[tokio::test]
async fn storage_more_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("storage-more-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r, &data).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn storage_more_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("storage-more-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r, &data).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn image_transformation_can_be_off() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("storage-render-off");
    let r = forkbase::start(config_with(DbMode::Postgres, data.clone(), Some(pg.url.clone()), None, &[("FORKBASE_IMAGE_TRANSFORMATION", "false"), ("FORKBASE_S3_PROTOCOL", "false")]))
        .await
        .expect("started");
    let base = format!("http://{}", r.addr);
    let res = reqwest::get(format!("{base}/storage/v1/render/image/public/a/b.png?width=5")).await.unwrap();
    assert_eq!(res.status().as_u16(), 404);
    assert!(res.text().await.unwrap().contains("image_transformation"));
    let res = reqwest::get(format!("{base}/storage/v1/s3/")).await.unwrap();
    assert_eq!(res.status().as_u16(), 404, "the S3 endpoint is off");
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
