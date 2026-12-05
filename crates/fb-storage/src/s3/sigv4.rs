//! AWS Signature Version 4, as S3 checks it: in the `Authorization` header or in the URL (presigned), with the
//! payload's SHA-256, `UNSIGNED-PAYLOAD`, or signed chunks (`aws-chunked`, see `chunked`).

use super::S3Error;
use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub(crate) const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// How far a request's time may be from the server's.
const SKEW_S: i64 = 15 * 60;
/// The longest a presigned URL may work (as S3: 7 days).
const MAX_PRESIGNED_S: i64 = 7 * 86_400;

type HmacSha256 = Hmac<Sha256>;

pub(crate) fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes a key of any length");
    m.update(data);
    m.finalize().into_bytes().into()
}

pub(crate) fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// The key a scope's signatures are made with.
pub(crate) fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> [u8; 32] {
    let k = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    hmac(&k, b"aws4_request")
}

/// What a request's signature says about itself.
#[derive(Debug, Clone)]
pub(crate) struct Signed {
    pub access_key: String,
    /// `yyyymmdd/region/service/aws4_request`
    pub scope: String,
    pub date: String,
    pub region: String,
    pub service: String,
    /// `20130524T000000Z`
    pub amz_date: String,
    pub signed_headers: Vec<String>,
    pub signature: String,
    /// The payload's hash as signed: hex SHA-256, `UNSIGNED-PAYLOAD`, or a `STREAMING-...` mode.
    pub payload: String,
    pub presigned: bool,
    pub session_token: Option<String>,
}

fn denied(code: &'static str, msg: impl Into<String>) -> S3Error {
    S3Error::new(axum::http::StatusCode::FORBIDDEN, code, msg)
}

fn header<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::trim)
}

/// `%XX` decoded (a `+` stays a `+`, as AWS signs it).
pub(crate) fn decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hexv = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hexv(b[i + 1]) * 16 + hexv(b[i + 2]));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// AWS's URI encoding: unreserved characters kept, the rest `%XX` (upper case); `/` kept when `slash`.
pub(crate) fn encode(b: &[u8], slash: bool) -> String {
    let mut out = String::with_capacity(b.len());
    for &c in b {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~') || (slash && c == b'/') {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// The query's pairs, decoded, in order.
pub(crate) fn query_pairs(raw: &str) -> Vec<(String, String)> {
    raw.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (String::from_utf8_lossy(&decode(k)).into_owned(), String::from_utf8_lossy(&decode(v)).into_owned())
        })
        .collect()
}

fn credential(c: &str) -> Result<(String, String, String, String), S3Error> {
    let p: Vec<&str> = c.trim().split('/').collect();
    if p.len() != 5 || p[4] != "aws4_request" || p[1].len() != 8 {
        return Err(S3Error::new(axum::http::StatusCode::BAD_REQUEST, "AuthorizationHeaderMalformed", "the Credential is not AKID/yyyymmdd/region/service/aws4_request"));
    }
    Ok((p[0].to_string(), p[1].to_string(), p[2].to_string(), p[3].to_string()))
}

/// The signature of a request, from its `Authorization` header or its URL; `now` is Unix seconds.
pub(crate) fn parse(h: &HeaderMap, raw_query: &str, now: i64) -> Result<Signed, S3Error> {
    let q = query_pairs(raw_query);
    let qget = |k: &str| q.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    if let Some(auth) = header(h, "authorization") {
        let rest = auth
            .strip_prefix(ALGORITHM)
            .ok_or_else(|| S3Error::new(axum::http::StatusCode::BAD_REQUEST, "InvalidRequest", format!("sign requests with {ALGORITHM} (Signature Version 4)")))?;
        let mut cred = None;
        let mut signed = None;
        let mut sig = None;
        for part in rest.split(',') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("Credential=") {
                cred = Some(v);
            } else if let Some(v) = part.strip_prefix("SignedHeaders=") {
                signed = Some(v);
            } else if let Some(v) = part.strip_prefix("Signature=") {
                sig = Some(v);
            }
        }
        let (Some(cred), Some(signed), Some(sig)) = (cred, signed, sig) else {
            return Err(S3Error::new(axum::http::StatusCode::BAD_REQUEST, "AuthorizationHeaderMalformed", "Credential, SignedHeaders and Signature are needed"));
        };
        let (access_key, date, region, service) = credential(cred)?;
        let amz_date = header(h, "x-amz-date")
            .map(String::from)
            .ok_or_else(|| denied("AccessDenied", "x-amz-date is needed"))?;
        let t = crate::dates::parse_amz_date(&amz_date).ok_or_else(|| denied("AccessDenied", "x-amz-date is not yyyymmddThhmmssZ"))?;
        if (now - t).abs() > SKEW_S {
            return Err(denied("RequestTimeTooSkewed", "the difference between the request time and the server's time is too large"));
        }
        let payload = header(h, "x-amz-content-sha256").unwrap_or("UNSIGNED-PAYLOAD").to_string();
        return Ok(Signed {
            scope: format!("{date}/{region}/{service}/aws4_request"),
            access_key,
            date,
            region,
            service,
            amz_date,
            signed_headers: signed.split(';').map(|s| s.trim().to_ascii_lowercase()).collect(),
            signature: sig.trim().to_string(),
            payload,
            presigned: false,
            session_token: header(h, "x-amz-security-token").map(String::from),
        });
    }
    let Some(alg) = qget("X-Amz-Algorithm") else {
        return Err(denied("AccessDenied", "sign requests with AWS Signature Version 4 (an S3 access key, or a session token)"));
    };
    if alg != ALGORITHM {
        return Err(S3Error::new(axum::http::StatusCode::BAD_REQUEST, "InvalidRequest", format!("X-Amz-Algorithm: {ALGORITHM}")));
    }
    let need = |k: &str| qget(k).ok_or_else(|| S3Error::new(axum::http::StatusCode::BAD_REQUEST, "AuthorizationQueryParametersError", format!("{k} is needed")));
    let (access_key, date, region, service) = credential(&need("X-Amz-Credential")?)?;
    let amz_date = need("X-Amz-Date")?;
    let t = crate::dates::parse_amz_date(&amz_date).ok_or_else(|| denied("AccessDenied", "X-Amz-Date is not yyyymmddThhmmssZ"))?;
    let expires: i64 = need("X-Amz-Expires")?
        .parse()
        .ok()
        .filter(|e| (1..=MAX_PRESIGNED_S).contains(e))
        .ok_or_else(|| S3Error::new(axum::http::StatusCode::BAD_REQUEST, "AuthorizationQueryParametersError", "X-Amz-Expires: 1 to 604800 seconds"))?;
    if t - now > SKEW_S {
        return Err(denied("AccessDenied", "the request is signed for a time in the future"));
    }
    if now > t + expires {
        return Err(denied("AccessDenied", "Request has expired"));
    }
    Ok(Signed {
        scope: format!("{date}/{region}/{service}/aws4_request"),
        access_key,
        date,
        region,
        service,
        amz_date,
        signed_headers: need("X-Amz-SignedHeaders")?.split(';').map(|s| s.trim().to_ascii_lowercase()).collect(),
        signature: need("X-Amz-Signature")?,
        payload: qget("X-Amz-Content-Sha256").unwrap_or_else(|| "UNSIGNED-PAYLOAD".into()),
        presigned: true,
        session_token: qget("X-Amz-Security-Token"),
    })
}

/// The canonical query: pairs encoded, sorted, the signature itself left out of a presigned URL.
fn canonical_query(raw: &str, presigned: bool) -> String {
    let mut pairs: Vec<(String, String)> = raw
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (encode(&decode(k), false), encode(&decode(v), false))
        })
        .filter(|(k, _)| !(presigned && k == "X-Amz-Signature"))
        .collect();
    pairs.sort();
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// A header's value as signed: trimmed, runs of spaces made one, several values joined by commas.
fn header_value(h: &HeaderMap, name: &str) -> String {
    h.get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join(",")
}

/// The string a request's signature signs, for one candidate path (as the client saw it) and host.
pub(crate) fn string_to_sign(s: &Signed, method: &str, path: &str, raw_query: &str, h: &HeaderMap, host: &str) -> String {
    let uri = encode(&decode(path), true);
    let mut headers = String::new();
    for name in &s.signed_headers {
        let v = if name == "host" { host.to_string() } else { header_value(h, name) };
        headers.push_str(&format!("{name}:{v}\n"));
    }
    let canonical = format!(
        "{method}\n{uri}\n{}\n{headers}\n{}\n{}",
        canonical_query(raw_query, s.presigned),
        s.signed_headers.join(";"),
        s.payload
    );
    format!("{ALGORITHM}\n{}\n{}\n{}", s.amz_date, s.scope, sha256_hex(canonical.as_bytes()))
}

/// Whether the signature is right for `secret` with any of the candidate paths and hosts (a proxy in front may
/// have changed them: the client signed what it sent).
pub(crate) fn verify(s: &Signed, secret: &str, method: &str, paths: &[String], raw_query: &str, h: &HeaderMap, hosts: &[String]) -> bool {
    let key = signing_key(secret, &s.date, &s.region, &s.service);
    let want = s.signature.to_ascii_lowercase();
    paths.iter().any(|p| {
        hosts.iter().any(|host| {
            let sts = string_to_sign(s, method, p, raw_query, h, host);
            fb_auth::keys::same(hex::encode(hmac(&key, sts.as_bytes())).as_bytes(), want.as_bytes())
        })
    })
}

/// A signed chunk's signature (`STREAMING-AWS4-HMAC-SHA256-PAYLOAD`), chained from the one before.
pub(crate) fn chunk_signature(key: &[u8; 32], s: &Signed, prev: &str, chunk: &[u8]) -> String {
    let sts = format!(
        "AWS4-HMAC-SHA256-PAYLOAD\n{}\n{}\n{prev}\n{}\n{}",
        s.amz_date,
        s.scope,
        sha256_hex(b""),
        sha256_hex(chunk)
    );
    hex::encode(hmac(key, sts.as_bytes()))
}

/// The signature of a signed upload's trailing headers (`...-PAYLOAD-TRAILER`).
pub(crate) fn trailer_signature(key: &[u8; 32], s: &Signed, prev: &str, trailers: &str) -> String {
    let sts = format!("AWS4-HMAC-SHA256-TRAILER\n{}\n{}\n{prev}\n{}", s.amz_date, s.scope, sha256_hex(trailers.as_bytes()));
    hex::encode(hmac(key, sts.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    /// AWS's own example: "GET Object" from the S3 Signature Version 4 documentation.
    #[test]
    fn aws_example_get_object() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("examplebucket.s3.amazonaws.com"));
        h.insert("range", HeaderValue::from_static("bytes=0-9"));
        h.insert("x-amz-content-sha256", HeaderValue::from_static("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
        h.insert("x-amz-date", HeaderValue::from_static("20130524T000000Z"));
        h.insert(
            "authorization",
            HeaderValue::from_static(
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            ),
        );
        let now = crate::dates::parse_amz_date("20130524T000000Z").unwrap();
        let s = parse(&h, "", now).unwrap();
        assert_eq!((s.access_key.as_str(), s.region.as_str()), ("AKIAIOSFODNN7EXAMPLE", "us-east-1"));
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        let hosts = ["examplebucket.s3.amazonaws.com".to_string()];
        assert!(verify(&s, secret, "GET", &["/test.txt".into()], "", &h, &hosts));
        assert!(!verify(&s, secret, "GET", &["/other.txt".into()], "", &h, &hosts));
        assert!(!verify(&s, "wrong", "GET", &["/test.txt".into()], "", &h, &hosts));
        assert!(parse(&h, "", now + 3600).is_err(), "too far from the server's time");
    }

    /// AWS's example of a presigned URL.
    #[test]
    fn aws_example_presigned() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("examplebucket.s3.amazonaws.com"));
        let q = "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404";
        let now = crate::dates::parse_amz_date("20130524T010000Z").unwrap();
        let s = parse(&h, q, now).unwrap();
        assert!(s.presigned);
        let hosts = ["examplebucket.s3.amazonaws.com".to_string()];
        assert!(verify(&s, "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "GET", &["/test.txt".into()], q, &h, &hosts));
        assert!(parse(&h, q, now + 86_400).is_err(), "expired");
    }

    /// AWS's example of signed chunks: the seed signature and the first chunk's.
    #[test]
    fn aws_example_chunk_signature() {
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        let s = Signed {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            scope: "20130524/us-east-1/s3/aws4_request".into(),
            date: "20130524".into(),
            region: "us-east-1".into(),
            service: "s3".into(),
            amz_date: "20130524T000000Z".into(),
            signed_headers: vec![],
            signature: String::new(),
            payload: "STREAMING-AWS4-HMAC-SHA256-PAYLOAD".into(),
            presigned: false,
            session_token: None,
        };
        let key = signing_key(secret, &s.date, &s.region, &s.service);
        let seed = "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9";
        let chunk = vec![b'a'; 65_536];
        assert_eq!(chunk_signature(&key, &s, seed, &chunk), "ad80c730a21e5b8d04586a2213dd63b9a0e99e0e2307b0ade35a65485a288648");
    }

    #[test]
    fn encoding_follows_aws() {
        assert_eq!(encode(b"a b/c~d", true), "a%20b/c~d");
        assert_eq!(encode(b"a/b", false), "a%2Fb");
        assert_eq!(decode("a%20b+c"), b"a b+c");
        assert_eq!(canonical_query("b=2&a=1&list-type=2&prefix=x%2Fy", false), "a=1&b=2&list-type=2&prefix=x%2Fy");
        assert_eq!(canonical_query("uploads", false), "uploads=");
    }
}
