//! Presence, as Phoenix keeps it and supabase-js reads it: each channel's state is `{key: {"metas": [meta, ...]}}`,
//! one meta per client tracked under that key (a client tracks once per channel; tracking again replaces its meta).
//! Changes go out as `presence_diff` `{"joins": {...}, "leaves": {...}}` in the same shape. A public and a private
//! channel of the same name are separate. Kept in this server's memory: a client's entries end when it untracks,
//! leaves the channel, or its socket closes or falls silent.

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

/// The largest meta a client may track, in bytes of JSON.
pub(crate) const META_BYTES: usize = 16 * 1024;

/// A channel: its topic (`realtime:<name>`) and whether it is the private one.
pub(crate) type Channel = (String, bool);

struct Entry {
    socket: u64,
    key: String,
    /// The meta as sent: the client's state with `phx_ref`.
    meta: Value,
}

#[derive(Default)]
pub(crate) struct Presences {
    channels: Mutex<HashMap<Channel, Vec<Entry>>>,
    next: std::sync::atomic::AtomicU64,
}

/// What changed in a channel, to send as `presence_diff`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Diff {
    pub joins: Vec<(String, Value)>,
    pub leaves: Vec<(String, Value)>,
}

impl Diff {
    /// `{"joins": {key: {"metas": [...]}}, "leaves": {...}}`.
    pub fn payload(&self) -> Value {
        json!({ "joins": grouped(self.joins.iter().map(|(k, m)| (k.as_str(), m))),
                "leaves": grouped(self.leaves.iter().map(|(k, m)| (k.as_str(), m))) })
    }
}

fn grouped<'a>(items: impl Iterator<Item = (&'a str, &'a Value)>) -> Value {
    let mut out = Map::new();
    for (k, m) in items {
        let e = out.entry(k.to_string()).or_insert_with(|| json!({ "metas": [] }));
        if let Some(a) = e["metas"].as_array_mut() {
            a.push(m.clone());
        }
    }
    Value::Object(out)
}

impl Presences {
    fn phx_ref(&self) -> String {
        let n = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // unique across restarts too (a client may hold a ref from before): a random part and a counter
        format!("{}{n:x}", &fb_core::id("")[..8])
    }

    /// `socket` tracks `state` under `key` in `ch` (replacing what it tracked there), within `limit` clients.
    pub fn track(&self, ch: &Channel, socket: u64, key: &str, state: &Value, limit: usize) -> Result<Diff, String> {
        let Value::Object(state) = state else { return Err("presence: track an object".into()) };
        let size = Value::Object(state.clone()).to_string().len();
        if size > META_BYTES {
            return Err(format!("presence: the state is {size} bytes; at most {META_BYTES}"));
        }
        let mut all = self.channels.lock().unwrap();
        let entries = all.entry(ch.clone()).or_default();
        let had = entries.iter().position(|e| e.socket == socket);
        if had.is_none() && entries.len() >= limit {
            return Err(format!("presence: this channel already tracks {limit} clients (realtime.presence_limit)"));
        }
        let mut meta = state.clone();
        meta.remove("phx_ref");
        meta.remove("phx_ref_prev");
        meta.insert("phx_ref".into(), json!(self.phx_ref()));
        let mut diff = Diff { joins: vec![], leaves: vec![] };
        if let Some(i) = had {
            let old = entries.remove(i);
            if let Some(r) = old.meta.get("phx_ref").cloned()
                && old.key == key
            {
                meta.insert("phx_ref_prev".into(), r);
            }
            diff.leaves.push((old.key, old.meta));
        }
        let meta = Value::Object(meta);
        diff.joins.push((key.to_string(), meta.clone()));
        entries.push(Entry { socket, key: key.to_string(), meta });
        Ok(diff)
    }

    /// `socket` stops being tracked in `ch`: the diff, if it was.
    pub fn untrack(&self, ch: &Channel, socket: u64) -> Option<Diff> {
        let mut all = self.channels.lock().unwrap();
        let entries = all.get_mut(ch)?;
        let i = entries.iter().position(|e| e.socket == socket)?;
        let old = entries.remove(i);
        if entries.is_empty() {
            all.remove(ch);
        }
        Some(Diff { joins: vec![], leaves: vec![(old.key, old.meta)] })
    }

    /// Everything `socket` tracked, in every channel, ends (its socket closed).
    pub fn forget(&self, socket: u64) -> Vec<(Channel, Diff)> {
        let mut all = self.channels.lock().unwrap();
        let mut out = vec![];
        all.retain(|ch, entries| {
            if let Some(i) = entries.iter().position(|e| e.socket == socket) {
                let old = entries.remove(i);
                out.push((ch.clone(), Diff { joins: vec![], leaves: vec![(old.key, old.meta)] }));
            }
            !entries.is_empty()
        });
        out
    }

    /// A channel's whole state, as `presence_state` sends it.
    pub fn state(&self, ch: &Channel) -> Value {
        let all = self.channels.lock().unwrap();
        match all.get(ch) {
            Some(e) => grouped(e.iter().map(|e| (e.key.as_str(), &e.meta))),
            None => json!({}),
        }
    }

    /// How many clients each channel tracks, for the inspector.
    pub fn counts(&self) -> HashMap<Channel, usize> {
        self.channels.lock().unwrap().iter().map(|(c, e)| (c.clone(), e.len())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(n: &str) -> Channel {
        (format!("realtime:{n}"), false)
    }

    #[test]
    fn tracking_joins_and_tracking_again_replaces() {
        let p = Presences::default();
        let d = p.track(&ch("room"), 1, "ann", &json!({"status": "online"}), 10).unwrap();
        assert!(d.leaves.is_empty());
        assert_eq!(d.joins[0].0, "ann");
        assert_eq!(d.joins[0].1["status"], "online");
        let first = d.joins[0].1["phx_ref"].clone();
        assert!(first.is_string());
        let d = p.track(&ch("room"), 1, "ann", &json!({"status": "away"}), 10).unwrap();
        assert_eq!(d.leaves.len(), 1);
        assert_eq!(d.joins[0].1["phx_ref_prev"], first);
        let s = p.state(&ch("room"));
        assert_eq!(s["ann"]["metas"].as_array().unwrap().len(), 1);
        assert_eq!(s["ann"]["metas"][0]["status"], "away");
        // the diff as supabase-js reads it
        let pl = d.payload();
        assert_eq!(pl["joins"]["ann"]["metas"][0]["status"], "away");
        assert_eq!(pl["leaves"]["ann"]["metas"][0]["status"], "online");
    }

    #[test]
    fn one_key_can_hold_several_clients_and_channels_are_apart() {
        let p = Presences::default();
        p.track(&ch("room"), 1, "ann", &json!({}), 10).unwrap();
        p.track(&ch("room"), 2, "ann", &json!({}), 10).unwrap();
        p.track(&("realtime:room".into(), true), 3, "bob", &json!({}), 10).unwrap();
        assert_eq!(p.state(&ch("room"))["ann"]["metas"].as_array().unwrap().len(), 2);
        assert_eq!(p.state(&ch("room")).get("bob"), None, "the private channel is another channel");
        assert_eq!(p.counts()[&ch("room")], 2);
    }

    #[test]
    fn untrack_and_closing_leave() {
        let p = Presences::default();
        p.track(&ch("a"), 1, "ann", &json!({"x": 1}), 10).unwrap();
        p.track(&ch("b"), 1, "ann", &json!({"x": 2}), 10).unwrap();
        p.track(&ch("b"), 2, "bob", &json!({}), 10).unwrap();
        let d = p.untrack(&ch("a"), 1).unwrap();
        assert_eq!(d.leaves[0].1["x"], 1);
        assert!(p.untrack(&ch("a"), 1).is_none(), "nothing left to untrack");
        assert_eq!(p.state(&ch("a")), json!({}));
        let gone = p.forget(1);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].0, ch("b"));
        assert_eq!(p.state(&ch("b"))["bob"]["metas"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn limits_hold() {
        let p = Presences::default();
        p.track(&ch("r"), 1, "a", &json!({}), 2).unwrap();
        p.track(&ch("r"), 2, "b", &json!({}), 2).unwrap();
        assert!(p.track(&ch("r"), 3, "c", &json!({}), 2).unwrap_err().contains("presence_limit"));
        assert!(p.track(&ch("r"), 2, "b", &json!({"again": true}), 2).is_ok(), "tracking again is not one more");
        let big = json!({"x": "y".repeat(META_BYTES)});
        assert!(p.track(&ch("s"), 1, "a", &big, 10).unwrap_err().contains("bytes"));
        assert!(p.track(&ch("s"), 1, "a", &json!("text"), 10).is_err());
    }
}
