//! Realtime protocol 2.0.0 (supabase-js 2.120 and later, by default) beside 1.0.0, in both database modes:
//!
//! - raw sockets: 2.0.0's array-framed text and binary broadcast frames, a 1.0.0 and a 2.0.0 client on one channel
//!   (a JSON broadcast reaches both, one whose payload is bytes only 2.0.0), a database broadcast with its meta, and
//!   versions not spoken;
//! - supabase-js with its default options: postgres_changes, broadcast (JSON and bytes, with an ack) and presence.

use crate::common::*;
use fb_core::DbMode;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn ws(&self, vsn: &str) -> Result<Ws, String> {
        let url = format!("{}/realtime/v1/websocket?apikey={}&vsn={vsn}", self.base.replacen("http://", "ws://", 1), self.anon);
        tokio_tungstenite::connect_async(url).await.map(|(s, _)| s).map_err(|e| e.to_string())
    }
}

/// A frame as the test reads it: text as JSON (a 2.0.0 array made an object), a user broadcast as its fields.
#[derive(Debug)]
enum Got {
    Text(Value),
    /// topic, event, meta, encoding, data
    Broadcast(String, String, Option<Value>, u8, Vec<u8>),
}

fn object(v: Value) -> Value {
    match v {
        Value::Array(a) if a.len() == 5 => {
            json!({"join_ref": a[0], "ref": a[1], "topic": a[2], "event": a[3], "payload": a[4]})
        }
        other => other,
    }
}

/// A user broadcast (kind 4) as realtime-js reads it.
fn user_broadcast(b: &[u8]) -> Got {
    assert_eq!(b[0], 4, "realtime-js reads no other binary kind: {b:?}");
    let (ts, es, ms, enc) = (b[1] as usize, b[2] as usize, b[3] as usize, b[4]);
    let mut at = 5;
    let mut take = |n: usize| {
        let s = b[at..at + n].to_vec();
        at += n;
        s
    };
    let topic = String::from_utf8(take(ts)).unwrap();
    let event = String::from_utf8(take(es)).unwrap();
    let meta = take(ms);
    let meta = (!meta.is_empty()).then(|| serde_json::from_slice(&meta).unwrap());
    Got::Broadcast(topic, event, meta, enc, b[at..].to_vec())
}

async fn next(s: &mut Ws, deadline: tokio::time::Instant) -> Option<Got> {
    loop {
        let m = tokio::time::timeout_at(deadline, s.next()).await.ok()??.ok()?;
        match m {
            Message::Text(t) => return Some(Got::Text(object(serde_json::from_str(&t).unwrap()))),
            Message::Binary(b) => return Some(user_broadcast(&b)),
            _ => continue,
        }
    }
}

/// The next frame for which `want` holds (others are skipped), within 10 s.
async fn wait(s: &mut Ws, what: &str, want: impl Fn(&Got) -> bool) -> Got {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let g = next(s, deadline).await.unwrap_or_else(|| panic!("no {what} within 10 s"));
        if want(&g) {
            return g;
        }
    }
}

/// No frame for which `want` holds arrives within `ms`.
async fn quiet(s: &mut Ws, ms: u64, want: impl Fn(&Got) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    while let Some(g) = next(s, deadline).await {
        assert!(!want(&g), "unexpected: {g:?}");
    }
}

fn reply(r: &'static str) -> impl Fn(&Got) -> bool {
    move |g| matches!(g, Got::Text(v) if v["event"] == "phx_reply" && v["ref"] == r)
}

fn text(g: Got) -> Value {
    match g {
        Got::Text(v) => v,
        other => panic!("not text: {other:?}"),
    }
}

/// A user broadcast push (kind 3), as realtime-js's serializer writes it.
fn push(join_ref: &str, r: &str, topic: &str, event: &str, encoding: u8, data: &[u8]) -> Message {
    let mut b = vec![3, join_ref.len() as u8, r.len() as u8, topic.len() as u8, event.len() as u8, 0, encoding];
    for s in [join_ref, r, topic, event] {
        b.extend_from_slice(s.as_bytes());
    }
    b.extend_from_slice(data);
    Message::Binary(b.into())
}

const ROOM: &str = "realtime:mix";

async fn raw(t: &T) {
    let err = t.ws("3.0.0").await.expect_err("3.0.0 is not spoken");
    assert!(err.contains("400"), "{err}");

    let mut two = t.ws("2.0.0").await.expect("a 2.0.0 socket");
    let mut also = t.ws("2.0.0").await.expect("a second 2.0.0 socket");
    let mut one = t.ws("1.0.0").await.expect("a 1.0.0 socket");

    // 2.0.0 text is arrays, both ways
    two.send(Message::Text(r#"[null,"h","phoenix","heartbeat",{}]"#.into())).await.unwrap();
    let Some(Ok(Message::Text(hb))) = two.next().await else { panic!("no heartbeat reply") };
    let hb: Value = serde_json::from_str(&hb).unwrap();
    assert_eq!(hb, json!([null, "h", "phoenix", "phx_reply", {"status": "ok", "response": {}}]));

    let config = json!({"config": {"broadcast": {"self": false, "ack": true}}});
    for s in [&mut two, &mut also] {
        s.send(Message::Text(json!(["1", "j", ROOM, "phx_join", config]).to_string().into())).await.unwrap();
        let v = text(wait(s, "a 2.0.0 join reply", reply("j")).await);
        assert_eq!((&v["join_ref"], &v["payload"]["status"]), (&json!("1"), &json!("ok")), "{v}");
    }
    one.send(Message::Text(json!({"topic": ROOM, "event": "phx_join", "payload": config, "ref": "j", "join_ref": "1"}).to_string().into())).await.unwrap();
    assert_eq!(text(wait(&mut one, "a 1.0.0 join reply", reply("j")).await)["payload"]["status"], "ok");

    // a JSON broadcast from 2.0.0, as a binary push: acked, as bytes to 2.0.0 and as JSON to 1.0.0
    two.send(push("1", "b1", ROOM, "hi", 1, r#"{"x":1,"s":"hé"}"#.as_bytes())).await.unwrap();
    assert_eq!(text(wait(&mut two, "the ack", reply("b1")).await)["payload"]["status"], "ok");
    let Got::Broadcast(topic, event, meta, enc, data) = wait(&mut also, "the broadcast on 2.0.0", |g| matches!(g, Got::Broadcast(..))).await else { unreachable!() };
    assert_eq!((topic.as_str(), event.as_str(), meta, enc), (ROOM, "hi", None, 1));
    assert_eq!(serde_json::from_slice::<Value>(&data).unwrap(), json!({"x": 1, "s": "hé"}));
    let v = text(wait(&mut one, "the broadcast on 1.0.0", |g| matches!(g, Got::Text(v) if v["event"] == "broadcast")).await);
    assert_eq!(v["payload"], json!({"type": "broadcast", "event": "hi", "payload": {"x": 1, "s": "hé"}}));
    assert_eq!(v["join_ref"], "1");

    // a payload of bytes: as they were to 2.0.0, not at all to 1.0.0
    two.send(push("1", "b2", ROOM, "raw", 0, &[0, 1, 2, 255])).await.unwrap();
    assert_eq!(text(wait(&mut two, "the ack", reply("b2")).await)["payload"]["status"], "ok");
    let Got::Broadcast(_, event, _, enc, data) = wait(&mut also, "the bytes", |g| matches!(g, Got::Broadcast(..))).await else { unreachable!() };
    assert_eq!((event.as_str(), enc, data), ("raw", 0, vec![0, 1, 2, 255]));
    quiet(&mut one, 500, |g| matches!(g, Got::Text(v) if v["event"] == "broadcast")).await;

    // a broadcast from 1.0.0 reaches 2.0.0 as a user broadcast
    one.send(Message::Text(json!({"topic": ROOM, "event": "broadcast", "payload": {"type": "broadcast", "event": "back", "payload": {"y": 2}}, "ref": "b3", "join_ref": "1"}).to_string().into())).await.unwrap();
    let Got::Broadcast(_, event, _, enc, data) = wait(&mut two, "the 1.0.0 broadcast", |g| matches!(g, Got::Broadcast(..))).await else { unreachable!() };
    assert_eq!((event.as_str(), enc, serde_json::from_slice::<Value>(&data).unwrap()), ("back", 1, json!({"y": 2})));

    // from the database (POST /realtime/v1/api/broadcast): its meta comes along
    let m = json!({"messages": [{"topic": "mix", "event": "rest", "payload": {"n": 7}}]});
    let (s, v) = t.svc(M::POST, "/realtime/v1/api/broadcast", Some(m)).await;
    assert_eq!(s, 202, "{v}");
    let Got::Broadcast(_, _, meta, enc, data) = wait(&mut two, "the database broadcast", |g| matches!(g, Got::Broadcast(_, e, ..) if e == "rest")).await else { unreachable!() };
    assert!(meta.as_ref().is_some_and(|m| m["id"].is_string()), "{meta:?}");
    assert_eq!((enc, serde_json::from_slice::<Value>(&data).unwrap()), (1, json!({"n": 7})));
    let v = text(wait(&mut one, "the database broadcast on 1.0.0", |g| matches!(g, Got::Text(v) if v["payload"]["event"] == "rest")).await);
    assert_eq!(v["payload"]["payload"], json!({"n": 7}));

    // only broadcasts carry bytes
    let mut p = vec![0u8, 1, 2, ROOM.len() as u8, 8];
    p.extend_from_slice(format!("1p1{ROOM}presence").as_bytes());
    p.extend_from_slice(&[1, 2]);
    two.send(Message::Binary(p.into())).await.unwrap();
    assert_eq!(text(wait(&mut two, "the refusal", reply("p1")).await)["payload"]["status"], "error");

    // presence on 2.0.0: arrays
    two.send(Message::Text(json!(["1", "t1", ROOM, "presence", {"type": "presence", "event": "track", "payload": {"on": true}}]).to_string().into())).await.unwrap();
    assert_eq!(text(wait(&mut two, "the track reply", reply("t1")).await)["payload"]["status"], "ok");
    let v = text(wait(&mut also, "the presence diff", |g| matches!(g, Got::Text(v) if v["event"] == "presence_diff")).await);
    let joins = v["payload"]["joins"].as_object().unwrap();
    assert_eq!(joins.len(), 1, "{v}");
    let _ = (two.close(None).await, also.close(None).await, one.close(None).await);
}

/// supabase-js with its default options (protocol 2.0.0): the service key listens to inserts into `v2items`; `a` and
/// `b` (anon) join `room` with presence keys, `a` sends a JSON broadcast with an ack and one of bytes, `b` tracks
/// presence. Answers what arrived.
async fn supabase_js_v2(dir: &std::path::Path, t: &T) -> Value {
    use tokio::io::{AsyncBufReadExt, BufReader};
    const SCRIPT: &str = r#"
import { createClient } from "@supabase/supabase-js";
const [url, service, anon] = process.argv.slice(2);
const out = (o) => console.log(JSON.stringify(o));
const opts = { auth: { persistSession: false, autoRefreshToken: false } };
const sb = createClient(url, service, opts), a = createClient(url, anon, opts), b = createClient(url, anon, opts);
const got = { vsn: sb.realtime.vsn };
const timer = setTimeout(() => { out({ error: "timeout", got }); process.exit(2); }, 30000);
const done = () => {
  if (got.change && got.broadcast && got.binary && got.presence && got.ack) { clearTimeout(timer); out({ got }); process.exit(0); }
};
const items = sb.channel("items").on("postgres_changes", { event: "INSERT", schema: "public", table: "v2items" }, (p) => { got.change = p.new; done(); });
const ra = a.channel("room", { config: { broadcast: { self: false, ack: true }, presence: { key: "alice" } } })
  .on("presence", { event: "join" }, (e) => { if (e.key === "bob") { got.presence = e.newPresences[0]?.online ?? null; done(); } });
const rb = b.channel("room", { config: { broadcast: { self: false }, presence: { key: "bob" } } })
  .on("broadcast", { event: "cursor" }, (p) => { got.broadcast = p.payload; done(); })
  .on("broadcast", { event: "blob" }, (p) => { got.binary = Array.from(new Uint8Array(p.payload)); done(); });
const sub = (c) => new Promise((ok, no) => c.subscribe((s, err) => {
  if (s === "SUBSCRIBED") ok();
  else if (s !== "JOINING") no(new Error(`${s}: ${err?.message ?? ""}`));
}));
try { await Promise.all([sub(items), sub(ra), sub(rb)]); } catch (e) { out({ error: String(e) }); process.exit(3); }
out({ ready: true });
got.ack = await ra.send({ type: "broadcast", event: "cursor", payload: { x: 3, s: "héllo" } });
await ra.send({ type: "broadcast", event: "blob", payload: new Uint8Array([0, 1, 2, 255]).buffer });
await rb.track({ online: true });
done();
"#;
    let script = dir.join(format!("realtime-v2-{}.mjs", std::process::id()));
    std::fs::write(&script, SCRIPT).unwrap();
    let mut child = tokio::process::Command::new("node")
        .arg(&script)
        .args([&t.base, &t.service, &t.anon])
        .current_dir(dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let out = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(l) = lines.next_line().await.unwrap() {
            let v: Value = serde_json::from_str(&l).unwrap_or(Value::String(l));
            if v["ready"] == true {
                let (s, v) = t.svc(M::POST, "/rest/v1/v2items", Some(json!({"id": 1, "label": "live"}))).await;
                assert_eq!(s, 201, "{v}");
                continue;
            }
            return v;
        }
        Value::Null
    })
    .await
    .expect("supabase-js took over a minute");
    let _ = child.wait().await;
    let _ = std::fs::remove_file(&script);
    out
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), anon: r.keys.anon.clone(), service: r.keys.service_role.clone() };
    raw(&t).await;

    let Some(js) = supabase_js() else { return };
    let (s, v) = t.svc(M::POST, "/platform/v1/sql", Some(json!({"query": "create table v2items (id int primary key, label text)"}))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.svc(M::POST, "/realtime/v1/tables", Some(json!({"table": "v2items"}))).await;
    assert_eq!(s, 201, "{v}");
    let got = supabase_js_v2(&js, &t).await;
    let g = &got["got"];
    assert_eq!(g["vsn"], "2.0.0", "supabase-js's default: {got}");
    assert_eq!(g["change"]["label"], "live", "postgres_changes: {got}");
    assert_eq!(g["broadcast"], json!({"x": 3, "s": "héllo"}), "a JSON broadcast: {got}");
    assert_eq!(g["ack"], "ok", "the ack: {got}");
    assert_eq!(g["binary"], json!([0, 1, 2, 255]), "a broadcast of bytes: {got}");
    assert_eq!(g["presence"], true, "presence: {got}");
}

#[tokio::test]
async fn realtime_v2_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("rtv2-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn realtime_v2_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("rtv2-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
