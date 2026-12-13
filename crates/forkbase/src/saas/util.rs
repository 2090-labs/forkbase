//! Small things the console and the hooks share: randomness, hex and base64, forms, HTML escaping, hashing.

use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// `n` bytes from the system's random source.
pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .expect("reading /dev/urandom");
    b
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A random token: 32 bytes, as 64 hex digits.
pub fn token() -> String {
    hex(&random_bytes(32))
}

pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64, with padding.
pub fn b64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= c.len() {
                B64[((n >> shift) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Standard base64 (padding optional); None for anything else.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = B64.iter().position(|&x| x == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Percent-decoding (and `+` as a space). A `%` not followed by two hex digits stays as it is.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hexd = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match (hexd(b[i + 1]), hexd(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encoding of everything but unreserved characters, for a query value.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// An `application/x-www-form-urlencoded` body (or a query string): the first value of each name.
pub fn form(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for kv in body.split('&').filter(|kv| !kv.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        out.entry(decode(k)).or_insert_with(|| decode(v));
    }
    out
}

/// Text for HTML, in an element or a quoted attribute.
pub fn html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Equal, in time that doesn't depend on where they differ.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// How many times each key was hit in its window: sign-in tries, sign-ups, emails sent.
#[derive(Default)]
pub struct Limits {
    hits: std::sync::Mutex<HashMap<String, Vec<u64>>>,
}

impl Limits {
    /// Counts a hit on `key` at `now` (seconds) if fewer than `max` fall within the last `window` seconds: whether
    /// it was allowed.
    pub fn allow(&self, key: &str, max: usize, window: u64, now: u64) -> bool {
        let mut m = self.hits.lock().unwrap();
        if m.len() > 100_000 {
            m.retain(|_, v| v.last().is_some_and(|t| now.saturating_sub(*t) < 86400));
        }
        let v = m.entry(key.to_string()).or_default();
        v.retain(|t| now.saturating_sub(*t) < window);
        if v.len() >= max {
            return false;
        }
        v.push(now);
        true
    }

    /// Forgets `key` (a sign-in that succeeded).
    pub fn clear(&self, key: &str) {
        self.hits.lock().unwrap().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_both_ways() {
        for s in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            assert_eq!(b64_decode(&b64_encode(s.as_bytes())).unwrap(), s.as_bytes());
        }
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert!(b64_decode("not base64!").is_none());
    }

    #[test]
    fn forms_and_escaping() {
        let f = form("email=a%40b.c&name=My+app&x=1&x=2");
        assert_eq!(f["email"], "a@b.c");
        assert_eq!(f["name"], "My app");
        assert_eq!(f["x"], "1");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(html("<a href=\"x\">'&"), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;");
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn limits_count_within_their_window() {
        let l = Limits::default();
        assert!(l.allow("k", 2, 60, 100));
        assert!(l.allow("k", 2, 60, 101));
        assert!(!l.allow("k", 2, 60, 102));
        assert!(l.allow("k", 2, 60, 161));
        l.clear("k");
        assert!(l.allow("k", 1, 60, 162));
    }
}
