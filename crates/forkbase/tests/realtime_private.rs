//! Realtime presence, private channels and broadcasts from the database and over HTTP, end to end in both database
//! modes: three people joining a private channel under policies on `realtime.messages`, presence state and diffs
//! (and their end when a socket closes), `realtime.send`, `POST /realtime/v1/api/broadcast`, the presence limit and
//! the private-only setting.

use crate::common::*;
use fb_core::DbMode;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method as M;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    async fn call(&self, method: M, path: &str, key: &str, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, format!("{}{path}", self.base)).header("apikey", key);
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) })
    }

    async fn person(&self, email: &str) -> (String, String) {
        let (s, b) = self
            .call(M::POST, "/auth/v1/signup", &self.anon, None, Some(json!({"email": email, "password": "correct horse"})))
            .await;
        assert_eq!(s, 201, "{b}");
        (b["access_token"].as_str().unwrap().to_string(), b["user"]["id"].as_str().unwrap().to_string())
    }

    async fn rest_broadcast(&self, key: &str, bearer: Option<&str>, topic: &str, private: bool, n: i64) -> (u16, Value) {
        let m = json!({"messages": [{"topic": topic, "event": "rest", "payload": {"n": n}, "private": private}]});
        self.call(M::POST, "/realtime/v1/api/broadcast", key, bearer, Some(m)).await
    }
}

async fn ws(addr: std::net::SocketAddr, key: &str) -> Ws {
    let (s, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/realtime/v1/websocket?apikey={key}&vsn=1.0.0"))
        .await
        .expect("websocket");
    s
}

async fn send(s: &mut Ws, v: Value) {
    s.send(Message::Text(v.to_string().into())).await.unwrap();
}

/// The next message for which `want` holds (others are skipped), within 10 s.
async fn wait(s: &mut Ws, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let m = tokio::time::timeout_at(deadline, s.next()).await.unwrap_or_else(|_| panic!("no {what} within 10 s"));
        let Some(Ok(Message::Text(t))) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        if want(&v) {
            return v;
        }
    }
}

/// No message for which `want` holds arrives within `ms`.
async fn quiet(s: &mut Ws, ms: u64, want: impl Fn(&Value) -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
    while let Ok(m) = tokio::time::timeout_at(deadline, s.next()).await {
        if let Some(Ok(Message::Text(t))) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            assert!(!want(&v), "unexpected: {v}");
        }
    }
}

/// Joins `topic` (`realtime:<name>`) with `config` and, if any, a person's token: the reply.
async fn join(s: &mut Ws, topic: &str, config: Value, token: Option<&str>) -> Value {
    let mut p = json!({"config": config});
    if let Some(t) = token {
        p["access_token"] = json!(t);
    }
    send(s, json!({"topic": topic, "event": "phx_join", "payload": p, "ref": "j", "join_ref": "j"})).await;
    let t = topic.to_string();
    wait(s, "join reply", move |v| v["event"] == "phx_reply" && v["topic"] == t.as_str() && v["ref"] == "j").await
}

fn private(key: &str) -> Value {
    json!({"private": true, "broadcast": {"self": false, "ack": true}, "presence": {"key": key}})
}

fn public(key: &str) -> Value {
    json!({"broadcast": {"self": false, "ack": true}, "presence": {"key": key}})
}

/// Sends a presence event (`track` with `state`, or `untrack`): the reply.
async fn presence(s: &mut Ws, topic: &str, event: &str, state: Value, r: &str) -> Value {
    send(s, json!({"topic": topic, "event": "presence", "payload": {"type": "presence", "event": event, "payload": state}, "ref": r, "join_ref": "j"})).await;
    let r = r.to_string();
    wait(s, "presence reply", move |v| v["event"] == "phx_reply" && v["ref"] == r.as_str()).await
}

async fn shout(s: &mut Ws, topic: &str, event: &str, payload: Value, r: &str) -> Value {
    send(s, json!({"topic": topic, "event": "broadcast", "payload": {"type": "broadcast", "event": event, "payload": payload}, "ref": r, "join_ref": "j"})).await;
    let r = r.to_string();
    wait(s, "broadcast ack", move |v| v["event"] == "phx_reply" && v["ref"] == r.as_str()).await
}

fn is(event: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["event"] == event
}

fn cast(name: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["event"] == "broadcast" && v["payload"]["event"] == name
}

const TEAM: &str = "realtime:team:1";

async fn flow(r: &forkbase::Running) {
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (anon, service) = (t.anon.clone(), t.service.clone());
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, bob_id) = t.person("bob@example.com").await;
    let (carl, _) = t.person("carl@example.com").await;

    // ann may receive and send everything on team:1; bob may receive its broadcasts, nothing else; carl nothing
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(&format!(
        "create policy \"team reads\" on realtime.messages for select to authenticated
           using (realtime.topic() = 'team:1' and (auth.uid() = '{ann_id}' or (auth.uid() = '{bob_id}' and extension = 'broadcast')));
         create policy \"ann writes\" on realtime.messages for insert to authenticated
           with check (realtime.topic() = 'team:1' and auth.uid() = '{ann_id}');"
    ))
    .await
    .unwrap();

    // ---- who may join the private channel ----
    let mut nobody = ws(r.addr, &anon).await;
    let res = join(&mut nobody, TEAM, private(""), None).await;
    assert_eq!(res["payload"]["status"], "error", "a private channel takes a person: {res}");
    let mut c3 = ws(r.addr, &anon).await;
    let res = join(&mut c3, TEAM, private("carl"), Some(&carl)).await;
    assert_eq!(res["payload"]["status"], "error", "carl's policies show him nothing: {res}");
    assert!(res["payload"]["response"]["reason"].as_str().unwrap().contains("Unauthorized"), "{res}");
    let mut a = ws(r.addr, &anon).await;
    let res = join(&mut a, TEAM, private("ann"), Some(&ann)).await;
    assert_eq!(res["payload"]["status"], "ok", "{res}");
    let st = wait(&mut a, "presence_state", is("presence_state")).await;
    assert_eq!(st["payload"], json!({}), "no one is here yet");
    let mut b = ws(r.addr, &anon).await;
    assert_eq!(join(&mut b, TEAM, private("bob"), Some(&bob)).await["payload"]["status"], "ok");

    // ---- presence: ann tracks; bob may not see presence, nor track ----
    assert_eq!(presence(&mut a, TEAM, "track", json!({"status": "online"}), "p1").await["payload"]["status"], "ok");
    let d = wait(&mut a, "ann's own join diff", is("presence_diff")).await;
    assert_eq!(d["payload"]["joins"]["ann"]["metas"][0]["status"], "online", "{d}");
    assert!(d["payload"]["joins"]["ann"]["metas"][0]["phx_ref"].is_string());
    let res = presence(&mut b, TEAM, "track", json!({"status": "here"}), "p2").await;
    assert_eq!(res["payload"]["status"], "error", "bob has no insert policy: {res}");
    quiet(&mut b, 300, |v| v["event"] == "presence_diff" || v["event"] == "presence_state").await;

    // ---- broadcast: ann sends, bob receives; bob's own is refused ----
    assert_eq!(shout(&mut a, TEAM, "hello", json!({"x": 1}), "b1").await["payload"]["status"], "ok");
    let got = wait(&mut b, "ann's broadcast", cast("hello")).await;
    assert_eq!(got["payload"]["payload"], json!({"x": 1}));
    let res = shout(&mut b, TEAM, "nope", json!({}), "b2").await;
    assert_eq!(res["payload"]["status"], "error", "bob may not send: {res}");
    quiet(&mut a, 300, cast("nope")).await;

    // the public channel of the same name is another channel
    let mut p = ws(r.addr, &anon).await;
    assert_eq!(join(&mut p, TEAM, public(""), None).await["payload"]["status"], "ok");
    assert_eq!(shout(&mut a, TEAM, "inside", json!({}), "b3").await["payload"]["status"], "ok");
    wait(&mut b, "the private broadcast", cast("inside")).await;
    quiet(&mut p, 300, cast("inside")).await;

    // ---- broadcasts from the database ----
    c.batch_execute("select realtime.send('{\"n\": 1}'::jsonb, 'from_db', 'team:1', true)").await.unwrap();
    let got = wait(&mut a, "realtime.send", cast("from_db")).await;
    assert_eq!(got["payload"]["payload"], json!({"n": 1}));
    wait(&mut b, "realtime.send", cast("from_db")).await;
    quiet(&mut p, 300, cast("from_db")).await;
    c.batch_execute("select realtime.send('{\"n\": 2}'::jsonb, 'public_db', 'team:1', false)").await.unwrap();
    let got = wait(&mut p, "a public realtime.send", cast("public_db")).await;
    assert_eq!(got["payload"]["payload"], json!({"n": 2}));
    quiet(&mut a, 300, cast("public_db")).await;
    // a payload too big for a notification is read back
    let big = "y".repeat(10_000);
    c.batch_execute(&format!("select realtime.send(jsonb_build_object('big', '{big}'), 'big', 'team:1', true)")).await.unwrap();
    let got = wait(&mut a, "the big broadcast", cast("big")).await;
    assert_eq!(got["payload"]["payload"]["big"].as_str().map(str::len), Some(10_000));

    // ---- broadcasts over HTTP ----
    let (s, body) = t.rest_broadcast(&service, None, "team:1", true, 3).await;
    assert_eq!(s, 202, "{body}");
    assert_eq!(wait(&mut b, "the service key's broadcast", cast("rest")).await["payload"]["payload"], json!({"n": 3}));
    let (s, body) = t.rest_broadcast(&anon, Some(&ann), "team:1", true, 4).await;
    assert_eq!(s, 202, "{body}");
    assert_eq!(wait(&mut b, "ann's HTTP broadcast", cast("rest")).await["payload"]["payload"], json!({"n": 4}));
    let (s, body) = t.rest_broadcast(&anon, Some(&bob), "team:1", true, 5).await;
    assert_eq!(s, 403, "bob may not send: {body}");
    let (s, _) = t.rest_broadcast(&anon, None, "team:1", true, 6).await;
    assert_eq!(s, 403, "anon may not send privately");
    let (s, body) = t.rest_broadcast(&anon, None, "team:1", false, 7).await;
    assert_eq!(s, 202, "{body}");
    assert_eq!(wait(&mut p, "the public HTTP broadcast", cast("rest")).await["payload"]["payload"], json!({"n": 7}));
    quiet(&mut a, 300, |v| cast("rest")(v) && matches!(v["payload"]["payload"]["n"].as_i64(), Some(5..=7))).await;
    let (s, _) = t.call(M::POST, "/realtime/v1/api/broadcast", &anon, None, Some(json!({"messages": []}))).await;
    assert_eq!(s, 400);

    // ---- presence on a public channel: state on join, diffs, leaving on untrack and on close ----
    let mut x = ws(r.addr, &anon).await;
    let mut y = ws(r.addr, &anon).await;
    assert_eq!(join(&mut x, "realtime:lobby", public("x"), None).await["payload"]["status"], "ok");
    assert_eq!(presence(&mut x, "realtime:lobby", "track", json!({"name": "X"}), "t1").await["payload"]["status"], "ok");
    assert_eq!(join(&mut y, "realtime:lobby", public(""), None).await["payload"]["status"], "ok");
    let st = wait(&mut y, "presence_state", is("presence_state")).await;
    assert_eq!(st["payload"]["x"]["metas"][0]["name"], "X", "{st}");
    assert_eq!(presence(&mut y, "realtime:lobby", "track", json!({"name": "Y"}), "t2").await["payload"]["status"], "ok");
    // x first gets its own join diff (Phoenix sends a tracker its own diffs too): wait for y's
    let d = wait(&mut x, "y's join", |v| {
        is("presence_diff")(v)
            && v["payload"]["joins"].as_object().is_some_and(|j| j.values().any(|e| e["metas"][0]["name"] == "Y"))
    })
    .await;
    let ykey = d["payload"]["joins"].as_object().unwrap().keys().next().unwrap().clone();
    assert!(!ykey.is_empty(), "an empty key is given one");
    assert_eq!(presence(&mut y, "realtime:lobby", "untrack", json!({}), "t3").await["payload"]["status"], "ok");
    let d = wait(&mut x, "y's leave", |v| is("presence_diff")(v) && v["payload"]["leaves"].as_object().is_some_and(|l| !l.is_empty())).await;
    assert!(d["payload"]["leaves"][&ykey].is_object(), "{d}");

    // the inspector shows the private channel and who is present
    let (s, ins) = t.call(M::GET, "/realtime/v1/inspect", &service, None, None).await;
    assert_eq!(s, 200, "{ins}");
    let chans = ins["channels"].as_array().unwrap();
    let team = chans.iter().find(|c| c["name"] == TEAM && c["private"] == true).expect("the private channel");
    assert_eq!(team["presence"], 1, "{ins}");
    assert_eq!(team["sockets"], 2);
    assert!(chans.iter().any(|c| c["name"] == TEAM && c["private"] == false), "and the public one apart");
    assert_eq!(ins["private_only"], false);

    drop(x);
    let d = wait(&mut y, "x's leave on close", |v| is("presence_diff")(v) && v["payload"]["leaves"]["x"].is_object()).await;
    assert_eq!(d["payload"]["leaves"]["x"]["metas"][0]["name"], "X");

    // ---- the presence limit (2 here) ----
    let mut z = ws(r.addr, &anon).await;
    assert_eq!(presence(&mut y, "realtime:lobby", "track", json!({}), "t4").await["payload"]["status"], "ok");
    let mut w = ws(r.addr, &anon).await;
    assert_eq!(join(&mut w, "realtime:lobby", public("w"), None).await["payload"]["status"], "ok");
    assert_eq!(presence(&mut w, "realtime:lobby", "track", json!({}), "t5").await["payload"]["status"], "ok");
    assert_eq!(join(&mut z, "realtime:lobby", public("z"), None).await["payload"]["status"], "ok");
    let res = presence(&mut z, "realtime:lobby", "track", json!({}), "t6").await;
    assert_eq!(res["payload"]["status"], "error", "{res}");
    assert!(res["payload"]["response"]["reason"].as_str().unwrap().contains("presence_limit"));

    // ---- private channels only ----
    let (s, body) = t.call(M::GET, "/realtime/v1/settings", &service, None, None).await;
    assert_eq!((s, &body["private_only"], &body["private_only_source"]), (200, &json!(false), &json!("file")), "{body}");
    let (s, _) = t.call(M::PATCH, "/realtime/v1/settings", &anon, None, Some(json!({"private_only": true}))).await;
    assert_eq!(s, 403, "the service key only");
    let (s, body) = t.call(M::PATCH, "/realtime/v1/settings", &service, None, Some(json!({"private_only": true}))).await;
    assert_eq!((s, &body["private_only"], &body["private_only_source"]), (200, &json!(true), &json!("dashboard")), "{body}");
    let mut q = ws(r.addr, &anon).await;
    let res = join(&mut q, "realtime:open", public(""), None).await;
    assert_eq!(res["payload"]["status"], "error", "public channels are off: {res}");
    assert_eq!(join(&mut q, TEAM, private("ann"), Some(&ann)).await["payload"]["status"], "ok", "private ones still work");
    let (s, _) = t.rest_broadcast(&anon, None, "open", false, 8).await;
    assert_eq!(s, 403);
    let (s, _) = t.call(M::PATCH, "/realtime/v1/settings", &service, None, Some(json!({"nope": 1}))).await;
    assert_eq!(s, 400);
    let (s, body) = t.call(M::PATCH, "/realtime/v1/settings", &service, None, Some(json!({"private_only": null}))).await;
    assert_eq!((s, &body["private_only"]), (200, &json!(false)), "back to the file's: {body}");
    assert_eq!(join(&mut q, "realtime:open", public(""), None).await["payload"]["status"], "ok");
    drop(c);
}

fn extra() -> [(&'static str, &'static str); 1] {
    [("FORKBASE_REALTIME_PRESENCE_LIMIT", "2")]
}

#[tokio::test]
async fn realtime_private_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("rtp-pg");
    let r = forkbase::start(config_with(DbMode::Postgres, data.clone(), Some(pg.url.clone()), None, &extra()))
        .await
        .expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn realtime_private_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("rtp-chronos");
    let r = forkbase::start(config_with(DbMode::Chronos, data.clone(), None, None, &extra())).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
