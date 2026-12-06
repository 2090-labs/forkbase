//! How messages travel on a socket, by the protocol version the client asked for (`vsn`).
//!
//! - **1.0.0**: text frames, each a JSON object `{"join_ref", "ref", "topic", "event", "payload"}`.
//! - **2.0.0** (supabase-js 2.120 and later, by default): text frames, each a JSON array
//!   `[join_ref, ref, topic, event, payload]`, and binary frames for broadcasts, as Supabase Realtime's
//!   `V2Serializer` and realtime-js's `serializer.ts` write them:
//!   - from the client, a *user broadcast push* (kind 3): `kind, join_ref_size, ref_size, topic_size,
//!     user_event_size, metadata_size, encoding` (one byte each), then `join_ref, ref, topic, user_event, metadata`,
//!     then the payload: JSON text (encoding 1) or raw bytes (encoding 0). A Phoenix push (kind 0:
//!     `kind, join_ref_size, ref_size, topic_size, event_size`, the four strings, then raw bytes) is read too.
//!   - to the client, a *user broadcast* (kind 4): `kind, topic_size, user_event_size, metadata_size, encoding`, then
//!     `topic, user_event, metadata` (JSON, or empty), then the payload. realtime-js decodes no other binary kind.
//!
//! A broadcast whose payload is bytes reaches 2.0.0 clients only: 1.0.0 has no way to carry it (Supabase Realtime
//! skips it there too).

use axum::body::Bytes;
use axum::extract::ws::Message;
use serde_json::{Value, json};

const PUSH: u8 = 0;
const USER_BROADCAST_PUSH: u8 = 3;
const USER_BROADCAST: u8 = 4;
const BINARY: u8 = 0;
const JSON: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Vsn {
    V1,
    V2,
}

impl Vsn {
    /// The version a `vsn` query parameter asks for: none is 1.0.0 (as before 2.0.0 was spoken).
    pub(crate) fn parse(v: Option<&str>) -> Result<Vsn, String> {
        match v {
            None => Ok(Vsn::V1),
            Some(v) if v.starts_with("1.") => Ok(Vsn::V1),
            Some(v) if v.starts_with("2.") => Ok(Vsn::V2),
            Some(v) => Err(format!("protocol version {v} is not spoken here: use vsn=1.0.0 or vsn=2.0.0")),
        }
    }
}

/// A message from the client.
#[derive(Debug, PartialEq)]
pub(crate) struct In {
    pub topic: String,
    pub event: String,
    pub payload: Value,
    pub r: Value,
    pub join_ref: Value,
    /// A broadcast's payload when it came as bytes (`payload.payload` is then null).
    pub binary: Option<Bytes>,
}

/// A frame's text as a message (1.0.0 objects; 2.0.0 arrays, objects read too).
pub(crate) fn decode_text(s: &str) -> Option<In> {
    let v: Value = serde_json::from_str(s).ok()?;
    let (join_ref, r, topic, event, payload) = match v {
        Value::Array(mut a) if a.len() >= 5 => {
            let mut it = a.drain(..5);
            (it.next()?, it.next()?, it.next()?, it.next()?, it.next()?)
        }
        Value::Object(mut o) => (
            o.remove("join_ref").unwrap_or(Value::Null),
            o.remove("ref").unwrap_or(Value::Null),
            o.remove("topic").unwrap_or(Value::Null),
            o.remove("event").unwrap_or(Value::Null),
            o.remove("payload").unwrap_or(Value::Null),
        ),
        _ => return None,
    };
    Some(In {
        topic: topic.as_str().unwrap_or("").to_string(),
        event: event.as_str().unwrap_or("").to_string(),
        payload,
        r,
        join_ref,
        binary: None,
    })
}

/// Reads `sizes.len()` length-prefixed fields from `b` starting at `at`, returning them and where they end.
fn fields<'a>(b: &'a [u8], sizes: &[u8], mut at: usize) -> Option<(Vec<&'a [u8]>, usize)> {
    let mut out = Vec::with_capacity(sizes.len());
    for &n in sizes {
        let end = at.checked_add(n as usize)?;
        out.push(b.get(at..end)?);
        at = end;
    }
    Some((out, at))
}

fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(String::from)
}

/// A string ref as JSON: empty is null (realtime-js writes a missing ref as "").
fn ref_value(s: String) -> Value {
    if s.is_empty() { Value::Null } else { Value::String(s) }
}

/// A binary frame (2.0.0) as a message: a user broadcast push, or a Phoenix push.
pub(crate) fn decode_binary(b: &[u8]) -> Option<In> {
    match *b.first()? {
        USER_BROADCAST_PUSH => {
            let h = b.get(1..7)?;
            let (f, at) = fields(b, &h[..5], 7)?;
            let encoding = h[5];
            let data = &b[at..];
            let event = utf8(f[3])?;
            let (inner, binary) = match encoding {
                BINARY => (Value::Null, Some(Bytes::copy_from_slice(data))),
                _ => (serde_json::from_slice(data).ok()?, None),
            };
            Some(In {
                join_ref: ref_value(utf8(f[0])?),
                r: ref_value(utf8(f[1])?),
                topic: utf8(f[2])?,
                event: "broadcast".into(),
                payload: json!({"type": "broadcast", "event": event, "payload": inner}),
                binary,
            })
        }
        PUSH => {
            let h = b.get(1..5)?;
            let (f, at) = fields(b, h, 5)?;
            Some(In {
                join_ref: ref_value(utf8(f[0])?),
                r: ref_value(utf8(f[1])?),
                topic: utf8(f[2])?,
                event: utf8(f[3])?,
                payload: Value::Null,
                binary: Some(Bytes::copy_from_slice(&b[at..])),
            })
        }
        _ => None,
    }
}

/// A message to the client, framed for `vsn`.
pub(crate) fn encode(vsn: Vsn, topic: &str, event: &str, payload: &Value, r: &Value, join_ref: &Value) -> Message {
    let s = match vsn {
        Vsn::V1 => json!({"topic": topic, "event": event, "payload": payload, "ref": r, "join_ref": join_ref}),
        Vsn::V2 => json!([join_ref, r, topic, event, payload]),
    };
    Message::Text(s.to_string().into())
}

/// A broadcast (`payload` is `{"type": "broadcast", "event", "payload", "meta"?}`, `binary` its bytes if it came as
/// bytes) to a client: on 2.0.0 a user-broadcast frame, on 1.0.0 JSON. None: it can't be sent on this version.
pub(crate) fn encode_broadcast(vsn: Vsn, topic: &str, payload: &Value, binary: Option<&Bytes>, join_ref: &Value) -> Option<Message> {
    if vsn == Vsn::V1 {
        return binary.is_none().then(|| encode(vsn, topic, "broadcast", payload, &Value::Null, join_ref));
    }
    let user_event = payload["event"].as_str();
    let meta = match &payload["meta"] {
        Value::Null => String::new(),
        m => m.to_string(),
    };
    let fits = |s: &str| s.len() <= 255;
    let Some(user_event) = user_event.filter(|e| fits(e) && fits(topic) && fits(&meta)) else {
        // not a user broadcast realtime-js can read as bytes: JSON, unless its payload is bytes
        return binary.is_none().then(|| encode(vsn, topic, "broadcast", payload, &Value::Null, join_ref));
    };
    let (encoding, data): (u8, Vec<u8>) = match binary {
        Some(b) => (BINARY, b.to_vec()),
        None => (JSON, payload["payload"].to_string().into_bytes()),
    };
    let mut out = Vec::with_capacity(5 + topic.len() + user_event.len() + meta.len() + data.len());
    out.extend_from_slice(&[USER_BROADCAST, topic.len() as u8, user_event.len() as u8, meta.len() as u8, encoding]);
    out.extend_from_slice(topic.as_bytes());
    out.extend_from_slice(user_event.as_bytes());
    out.extend_from_slice(meta.as_bytes());
    out.extend_from_slice(&data);
    Some(Message::Binary(out.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(m: Message) -> Value {
        let Message::Text(t) = m else { panic!("not text: {m:?}") };
        serde_json::from_str(&t).unwrap()
    }

    #[test]
    fn versions() {
        assert_eq!(Vsn::parse(None), Ok(Vsn::V1));
        assert_eq!(Vsn::parse(Some("1.0.0")), Ok(Vsn::V1));
        assert_eq!(Vsn::parse(Some("2.0.0")), Ok(Vsn::V2));
        assert!(Vsn::parse(Some("3.0.0")).is_err());
    }

    #[test]
    fn text_frames_in_both_shapes() {
        let a = decode_text(r#"["1","2","realtime:room","phx_join",{"config":{}}]"#).unwrap();
        let o = decode_text(r#"{"join_ref":"1","ref":"2","topic":"realtime:room","event":"phx_join","payload":{"config":{}}}"#).unwrap();
        assert_eq!(a, o);
        assert_eq!(a.topic, "realtime:room");
        let hb = decode_text(r#"[null,"5","phoenix","heartbeat",{}]"#).unwrap();
        assert_eq!((hb.join_ref, hb.r), (Value::Null, json!("5")));
        assert!(decode_text("[1,2]").is_none());
        assert_eq!(text(encode(Vsn::V2, "phoenix", "phx_reply", &json!({"status": "ok"}), &json!("5"), &Value::Null)), json!([null, "5", "phoenix", "phx_reply", {"status": "ok"}]));
        assert_eq!(text(encode(Vsn::V1, "t", "e", &json!({}), &Value::Null, &json!("1")))["join_ref"], "1");
    }

    /// A user broadcast push as realtime-js's `_encodeUserBroadcastPush` writes it.
    fn push(join_ref: &str, r: &str, topic: &str, event: &str, meta: &str, encoding: u8, data: &[u8]) -> Vec<u8> {
        let mut b = vec![3, join_ref.len() as u8, r.len() as u8, topic.len() as u8, event.len() as u8, meta.len() as u8, encoding];
        for s in [join_ref, r, topic, event, meta] {
            b.extend_from_slice(s.as_bytes());
        }
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn user_broadcast_pushes() {
        let m = decode_binary(&push("1", "3", "realtime:röom", "cürsor", "", JSON, br#"{"x":3}"#)).unwrap();
        assert_eq!(m.event, "broadcast");
        assert_eq!(m.topic, "realtime:röom");
        assert_eq!((m.join_ref, m.r), (json!("1"), json!("3")));
        assert_eq!(m.payload, json!({"type": "broadcast", "event": "cürsor", "payload": {"x": 3}}));
        assert!(m.binary.is_none());

        let m = decode_binary(&push("1", "", "realtime:room", "blob", r#"{"persist":true}"#, BINARY, &[0, 1, 255])).unwrap();
        assert_eq!(m.r, Value::Null);
        assert_eq!(m.binary.as_deref(), Some(&[0u8, 1, 255][..]));
        assert_eq!(m.payload["event"], "blob");

        // lengths past the end, unknown kinds, bad JSON
        assert!(decode_binary(&[3, 9, 0, 0, 0, 0, 1]).is_none());
        assert!(decode_binary(&[7]).is_none());
        assert!(decode_binary(&push("1", "2", "t", "e", "", JSON, b"{nope")).is_none());

        let mut p = vec![0, 1, 1, 1, 1];
        p.extend_from_slice(b"12te");
        p.extend_from_slice(&[9, 9]);
        let m = decode_binary(&p).unwrap();
        assert_eq!((m.topic.as_str(), m.event.as_str(), m.binary.as_deref()), ("t", "e", Some(&[9u8, 9][..])));
    }

    /// A user broadcast as realtime-js's `_decodeUserBroadcast` reads it.
    fn read(m: Message) -> (String, String, Option<Value>, u8, Vec<u8>) {
        let Message::Binary(b) = m else { panic!("not binary: {m:?}") };
        assert_eq!(b[0], 4);
        let (ts, es, ms, enc) = (b[1] as usize, b[2] as usize, b[3] as usize, b[4]);
        let mut at = 5;
        let topic = String::from_utf8(b[at..at + ts].to_vec()).unwrap();
        at += ts;
        let event = String::from_utf8(b[at..at + es].to_vec()).unwrap();
        at += es;
        let meta = (ms > 0).then(|| serde_json::from_slice(&b[at..at + ms]).unwrap());
        at += ms;
        (topic, event, meta, enc, b[at..].to_vec())
    }

    #[test]
    fn broadcasts_out() {
        let p = json!({"type": "broadcast", "event": "cursor", "payload": {"x": 3}});
        let (topic, event, meta, enc, data) = read(encode_broadcast(Vsn::V2, "realtime:room", &p, None, &Value::Null).unwrap());
        assert_eq!((topic.as_str(), event.as_str(), meta, enc), ("realtime:room", "cursor", None, JSON));
        assert_eq!(serde_json::from_slice::<Value>(&data).unwrap(), json!({"x": 3}));

        let p = json!({"type": "broadcast", "event": "row", "payload": null, "meta": {"id": "m1"}});
        let bytes = Bytes::from_static(&[1, 2, 3]);
        let (_, _, meta, enc, data) = read(encode_broadcast(Vsn::V2, "realtime:room", &p, Some(&bytes), &Value::Null).unwrap());
        assert_eq!((meta, enc, data), (Some(json!({"id": "m1"})), BINARY, vec![1, 2, 3]));

        // 1.0.0: JSON, and no bytes
        assert_eq!(text(encode_broadcast(Vsn::V1, "realtime:room", &p, None, &json!("1")).unwrap())["payload"]["meta"]["id"], "m1");
        assert!(encode_broadcast(Vsn::V1, "realtime:room", &p, Some(&bytes), &json!("1")).is_none());

        // a topic too long for the header goes as JSON
        let long = format!("realtime:{}", "a".repeat(300));
        let m = text(encode_broadcast(Vsn::V2, &long, &p, None, &json!("1")).unwrap());
        assert_eq!(m[3], "broadcast");
        assert!(encode_broadcast(Vsn::V2, &long, &p, Some(&bytes), &json!("1")).is_none());
    }
}
