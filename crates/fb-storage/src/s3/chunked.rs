//! A request body as S3 receives it: plain (its SHA-256 checked when signed), or `aws-chunked` (signed chunks,
//! unsigned chunks with trailing checksums, or both), and the checksums AWS SDKs send (`x-amz-checksum-*`, in a
//! header or a trailer). CRC32, CRC32C and SHA-256 are checked; SHA-1 and CRC64NVME are accepted as sent.

use super::S3Error;
use super::sigv4::{Signed, chunk_signature, sha256_hex, signing_key, trailer_signature};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use sha2::{Digest, Sha256};

fn bad(code: &'static str, msg: impl Into<String>) -> S3Error {
    S3Error::new(StatusCode::BAD_REQUEST, code, msg)
}

const fn crc_table(poly: u32) -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { poly ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32: [u32; 256] = crc_table(0xEDB8_8320);
static CRC32C: [u32; 256] = crc_table(0x82F6_3B78);

fn crc(table: &[u32; 256], b: &[u8]) -> u32 {
    let mut c = !0u32;
    for &x in b {
        c = table[((c ^ u32::from(x)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

pub(crate) fn crc32(b: &[u8]) -> u32 {
    crc(&CRC32, b)
}

pub(crate) fn crc32c(b: &[u8]) -> u32 {
    crc(&CRC32C, b)
}

/// Checks `x-amz-checksum-<algorithm>: <base64>` against the body.
fn check_sum(name: &str, value: &str, body: &[u8]) -> Result<(), S3Error> {
    let b64 = |raw: &[u8]| base64::engine::general_purpose::STANDARD.encode(raw);
    let want = value.trim();
    let got = match name {
        "x-amz-checksum-crc32" => b64(&crc32(body).to_be_bytes()),
        "x-amz-checksum-crc32c" => b64(&crc32c(body).to_be_bytes()),
        "x-amz-checksum-sha256" => b64(&Sha256::digest(body)),
        // accepted as sent
        "x-amz-checksum-sha1" | "x-amz-checksum-crc64nvme" => return Ok(()),
        _ => return Ok(()),
    };
    if got == want {
        Ok(())
    } else {
        Err(bad("BadDigest", format!("the {} you specified did not match the calculated checksum", name.trim_start_matches("x-amz-checksum-"))))
    }
}

/// How the payload was sent.
#[derive(Debug, PartialEq)]
enum Mode {
    /// Plain, with this SHA-256 (hex) to check, or none.
    Plain(Option<String>),
    /// aws-chunked: chunk signatures checked or not; trailers or not (and signed with the chunks).
    Chunked { signed: bool, trailer: bool },
}

fn mode(payload: &str) -> Result<Mode, S3Error> {
    Ok(match payload {
        "UNSIGNED-PAYLOAD" => Mode::Plain(None),
        "STREAMING-UNSIGNED-PAYLOAD-TRAILER" => Mode::Chunked { signed: false, trailer: true },
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD" => Mode::Chunked { signed: true, trailer: false },
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER" => Mode::Chunked { signed: true, trailer: true },
        h if h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()) => Mode::Plain(Some(h.to_ascii_lowercase())),
        other => return Err(bad("InvalidArgument", format!("x-amz-content-sha256 {other:?} is not served"))),
    })
}

fn line(b: &[u8], at: usize) -> Result<(&[u8], usize), S3Error> {
    let rest = &b[at.min(b.len())..];
    let end = rest.windows(2).position(|w| w == b"\r\n").ok_or_else(|| bad("IncompleteBody", "a chunk's header line is cut off"))?;
    Ok((&rest[..end], at + end + 2))
}

/// The bytes of a body as sent with the signature `s` (the request's own), and its checksums checked. `secret`
/// is the signing secret (to check chunk signatures).
pub(crate) fn decode(body: &[u8], s: &Signed, secret: &str, h: &HeaderMap) -> Result<Vec<u8>, S3Error> {
    let m = mode(&s.payload)?;
    let (data, trailers) = match m {
        Mode::Plain(want) => {
            if let Some(w) = want
                && sha256_hex(body) != w
            {
                return Err(bad("XAmzContentSHA256Mismatch", "the provided x-amz-content-sha256 header does not match what was computed"));
            }
            (body.to_vec(), vec![])
        }
        Mode::Chunked { signed, trailer } => {
            let key = signing_key(secret, &s.date, &s.region, &s.service);
            let mut prev = s.signature.to_ascii_lowercase();
            let mut out = Vec::with_capacity(body.len());
            let mut at = 0;
            loop {
                let (head, next) = line(body, at)?;
                let head = std::str::from_utf8(head).map_err(|_| bad("IncompleteBody", "a chunk header is not text"))?;
                let (size, ext) = match head.split_once(';') {
                    Some((a, b)) => (a, Some(b)),
                    None => (head, None),
                };
                let size = usize::from_str_radix(size.trim(), 16).map_err(|_| bad("IncompleteBody", "a chunk size is not hex"))?;
                if next + size > body.len() {
                    return Err(bad("IncompleteBody", "the body is shorter than its chunks say"));
                }
                let chunk = &body[next..next + size];
                if signed {
                    let sig = ext
                        .and_then(|e| e.trim().strip_prefix("chunk-signature="))
                        .ok_or_else(|| bad("IncompleteBody", "a chunk has no chunk-signature"))?;
                    let want = chunk_signature(&key, s, &prev, chunk);
                    if !fb_auth::keys::same(want.as_bytes(), sig.trim().to_ascii_lowercase().as_bytes()) {
                        return Err(S3Error::new(StatusCode::FORBIDDEN, "SignatureDoesNotMatch", "a chunk's signature does not match"));
                    }
                    prev = want;
                }
                out.extend_from_slice(chunk);
                at = next + size;
                if size == 0 {
                    break;
                }
                if body.get(at..at + 2) != Some(b"\r\n") {
                    return Err(bad("IncompleteBody", "a chunk does not end with CRLF"));
                }
                at += 2;
            }
            let mut trailers = vec![];
            if trailer {
                let mut text = String::new();
                let mut trailer_sig = None;
                loop {
                    let (l, next) = line(body, at)?;
                    at = next;
                    if l.is_empty() {
                        break;
                    }
                    let l = std::str::from_utf8(l).map_err(|_| bad("IncompleteBody", "a trailer is not text"))?;
                    let (k, v) = l.split_once(':').ok_or_else(|| bad("IncompleteBody", "a trailer is not name:value"))?;
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                    if k == "x-amz-trailer-signature" {
                        trailer_sig = Some(v);
                    } else {
                        text.push_str(&format!("{k}:{v}\n"));
                        trailers.push((k, v));
                    }
                }
                if signed {
                    let sig = trailer_sig.ok_or_else(|| bad("IncompleteBody", "the trailer signature is missing"))?;
                    let want = trailer_signature(&key, s, &prev, &text);
                    if !fb_auth::keys::same(want.as_bytes(), sig.to_ascii_lowercase().as_bytes()) {
                        return Err(S3Error::new(StatusCode::FORBIDDEN, "SignatureDoesNotMatch", "the trailer's signature does not match"));
                    }
                }
            }
            if let Some(n) = h.get("x-amz-decoded-content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<usize>().ok())
                && n != out.len()
            {
                return Err(bad("IncompleteBody", format!("x-amz-decoded-content-length is {n}, the chunks hold {}", out.len())));
            }
            (out, trailers)
        }
    };
    for (k, v) in h.iter() {
        if k.as_str().starts_with("x-amz-checksum-") && k.as_str() != "x-amz-checksum-algorithm" && k.as_str() != "x-amz-checksum-type" {
            check_sum(k.as_str(), v.to_str().unwrap_or(""), &data)?;
        }
    }
    for (k, v) in &trailers {
        check_sum(k, v, &data)?;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn crcs_match_their_check_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    fn signed(payload: &str) -> Signed {
        Signed {
            access_key: "k".into(),
            scope: "20130524/us-east-1/s3/aws4_request".into(),
            date: "20130524".into(),
            region: "us-east-1".into(),
            service: "s3".into(),
            amz_date: "20130524T000000Z".into(),
            signed_headers: vec![],
            signature: "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9".into(),
            payload: payload.into(),
            presigned: false,
            session_token: None,
        }
    }

    #[test]
    fn unsigned_chunks_with_a_trailing_checksum() {
        let sum = base64::engine::general_purpose::STANDARD.encode(crc32(b"hello world").to_be_bytes());
        let body = format!("6\r\nhello \r\n5\r\nworld\r\n0\r\nx-amz-checksum-crc32:{sum}\r\n\r\n");
        let mut h = HeaderMap::new();
        h.insert("x-amz-decoded-content-length", HeaderValue::from_static("11"));
        let s = signed("STREAMING-UNSIGNED-PAYLOAD-TRAILER");
        assert_eq!(decode(body.as_bytes(), &s, "x", &h).unwrap(), b"hello world");
        let wrong = body.replace(&sum, "AAAAAA==");
        assert_eq!(decode(wrong.as_bytes(), &s, "x", &h).unwrap_err().code, "BadDigest");
        assert!(decode(b"6\r\nhel", &s, "x", &h).is_err(), "cut off");
    }

    #[test]
    fn signed_chunks_are_checked() {
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        let s = signed("STREAMING-AWS4-HMAC-SHA256-PAYLOAD");
        let key = signing_key(secret, &s.date, &s.region, &s.service);
        let c1 = chunk_signature(&key, &s, &s.signature, b"abc");
        let c2 = chunk_signature(&key, &s, &c1, b"");
        let body = format!("3;chunk-signature={c1}\r\nabc\r\n0;chunk-signature={c2}\r\n\r\n");
        let h = HeaderMap::new();
        assert_eq!(decode(body.as_bytes(), &s, secret, &h).unwrap(), b"abc");
        let forged = body.replace("abc", "abd");
        assert_eq!(decode(forged.as_bytes(), &s, secret, &h).unwrap_err().code, "SignatureDoesNotMatch");
    }

    #[test]
    fn plain_bodies_check_their_hash() {
        let h = HeaderMap::new();
        let s = signed(&sha256_hex(b"abc"));
        assert_eq!(decode(b"abc", &s, "x", &h).unwrap(), b"abc");
        assert_eq!(decode(b"abd", &s, "x", &h).unwrap_err().code, "XAmzContentSHA256Mismatch");
        assert_eq!(decode(b"any", &signed("UNSIGNED-PAYLOAD"), "x", &h).unwrap(), b"any");
    }
}
