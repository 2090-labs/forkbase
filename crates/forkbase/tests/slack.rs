//! The Slack app end to end in both database modes, against a local stand-in for Slack's Web API and its Socket Mode
//! WebSocket: a held run posted once with Approve and Reject; a click from an unlinked account opens the link modal,
//! and a member's one-time code links it and approves as that member; a viewer, another workspace and a guest are
//! refused; a replayed envelope is handled once; Reject asks why; a decision made in the dashboard updates the message.

use crate::common::*;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::HeaderMap;
use fb_core::DbMode;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method as M;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const BOT: &str = "xoxb-test-BOTSECRET-1111";
const APP: &str = "xapp-test-APPSECRET-2222";

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    seen: Mutex<Vec<String>>,
}

impl T {
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", key).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        self.seen.lock().unwrap().push(t.clone());
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let k = self.service.clone();
        self.call(m, path, &k, body).await
    }
    async fn rows(&self, q: &str) {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
    }
    /// A run of `clerk` that changes two rows, which its policy holds.
    async fn held(&self, ids: &str) -> String {
        let (s, run) = self.svc(M::POST, "/agents/v1/runs", Some(json!({ "agent": "clerk", "intent": format!("Approve claims {ids}") }))).await;
        assert_eq!(s, 201, "{run}");
        let id = run["id"].as_str().unwrap().to_string();
        let token = run["token"].as_str().unwrap().to_string();
        let sql = format!("update public.claims set status = 'approved' where id in ({ids})");
        let (s, v) = self.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), &token, Some(json!({ "sql": sql }))).await;
        assert_eq!(s, 200, "{v}");
        let (s, v) = self.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), &token, None).await;
        assert_eq!((s, v["status"].as_str()), (202, Some("held")), "{v}");
        id
    }
    async fn run(&self, id: &str) -> Value {
        let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
        assert_eq!(s, 200, "{v}");
        v
    }
    /// The run once its status is `status`.
    async fn run_is(&self, id: &str, status: &str) -> Value {
        for _ in 0..100 {
            let v = self.run(id).await;
            if v["status"] == status {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("run {id} isn't {status}: {}", self.run(id).await);
    }
}

/// The stand-in for Slack: what each Web API method was sent, and the Socket Mode connection.
#[derive(Default)]
struct Slack {
    calls: Vec<(String, String, Value)>,
    ts: u64,
}

struct Mock {
    api: String,
    state: Arc<Mutex<Slack>>,
    /// Sends an envelope down the open Socket Mode connection.
    to_server: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    acks: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
    connects: Arc<Mutex<usize>>,
}

impl Mock {
    fn calls(&self, method: &str) -> Vec<Value> {
        self.state.lock().unwrap().calls.iter().filter(|c| c.0 == method).map(|c| c.2.clone()).collect()
    }
    async fn wait<F: Fn(&Value) -> bool>(&self, method: &str, f: F) -> Value {
        for _ in 0..150 {
            if let Some(v) = self.calls(method).into_iter().find(|v| f(v)) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("Slack's {method} wasn't called as expected: {:?}", self.calls(method));
    }
    /// Sends `payload` as an interactive envelope `id`; returns the acknowledgement.
    async fn send(&self, id: &str, payload: Value) -> Value {
        let env = json!({ "envelope_id": id, "type": "interactive", "accepts_response_payload": true, "payload": payload });
        for _ in 0..100 {
            if let Some(tx) = self.to_server.lock().unwrap().as_ref() {
                tx.send(env.to_string()).unwrap();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut acks = self.acks.lock().await;
        let ack = tokio::time::timeout(Duration::from_secs(10), acks.recv()).await.expect("no acknowledgement").unwrap();
        assert_eq!(ack["envelope_id"], id, "{ack}");
        ack
    }
}

fn user(id: &str, team: &str) -> Value {
    json!({ "id": id, "team_id": team })
}

fn click(user_id: &str, team: &str, action: &str, run: &str) -> Value {
    json!({
        "type": "block_actions", "user": user(user_id, team), "team": { "id": team }, "channel": { "id": "C1" },
        "trigger_id": format!("trig-{user_id}-{run}"), "actions": [{ "action_id": action, "value": run }],
    })
}

fn submit(user_id: &str, callback: &str, meta: Value, block: &str, value: &str) -> Value {
    json!({
        "type": "view_submission", "user": user(user_id, "T1"), "team": { "id": "T1" },
        "view": { "callback_id": callback, "private_metadata": meta.to_string(),
                  "state": { "values": { block: { block: { "type": "plain_text_input", "value": value } } } } },
    })
}

async fn mock() -> Mock {
    let ws = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws.local_addr().unwrap();
    let state: Arc<Mutex<Slack>> = Arc::default();
    let st = state.clone();
    let app = axum::Router::new().route(
        "/api/{method}",
        axum::routing::post(move |Path(method): Path<String>, h: HeaderMap, Query(q): Query<HashMap<String, String>>, b: Bytes| {
            let st = st.clone();
            async move {
                let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                let body: Value = if b.is_empty() { json!(q) } else { serde_json::from_slice(&b).unwrap_or(Value::Null) };
                let mut s = st.lock().unwrap();
                s.calls.push((method.clone(), auth.clone(), body.clone()));
                let want = if method == "apps.connections.open" { APP } else { BOT };
                if auth != format!("Bearer {want}") {
                    return axum::Json(json!({ "ok": false, "error": "invalid_auth" }));
                }
                axum::Json(match method.as_str() {
                    "apps.connections.open" => json!({ "ok": true, "url": format!("ws://{ws_addr}/link") }),
                    "auth.test" => json!({ "ok": true, "team_id": "T1", "user": "forkbot" }),
                    "chat.postMessage" => {
                        s.ts += 1;
                        json!({ "ok": true, "channel": "C1", "ts": format!("1700000000.{:06}", s.ts) })
                    }
                    "users.info" => {
                        let id = body["user"].as_str().unwrap_or_default();
                        json!({ "ok": true, "user": { "id": id, "is_restricted": id == "UGUEST" } })
                    }
                    _ => json!({ "ok": true }),
                })
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let to_server: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>> = Arc::default();
    let (ack_tx, ack_rx) = mpsc::unbounded_channel();
    let connects: Arc<Mutex<usize>> = Arc::default();
    let (ts, cs) = (to_server.clone(), connects.clone());
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = ws.accept().await else { return };
            let Ok(ws) = tokio_tungstenite::accept_async(sock).await else { continue };
            *cs.lock().unwrap() += 1;
            let (mut tx, mut rx) = ws.split();
            let (etx, mut erx) = mpsc::unbounded_channel::<String>();
            *ts.lock().unwrap() = Some(etx);
            tx.send(Message::Text(json!({ "type": "hello", "num_connections": 1 }).to_string().into())).await.unwrap();
            let ack_tx = ack_tx.clone();
            tokio::spawn(async move {
                while let Some(e) = erx.recv().await {
                    if tx.send(Message::Text(e.into())).await.is_err() {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                while let Some(Ok(m)) = rx.next().await {
                    if let Message::Text(t) = m
                        && let Ok(v) = serde_json::from_str::<Value>(&t)
                    {
                        let _ = ack_tx.send(v);
                    }
                }
            });
        }
    });
    Mock { api: format!("http://{addr}/api"), state, to_server, acks: tokio::sync::Mutex::new(ack_rx), connects }
}

fn texts(v: &Value) -> String {
    v.to_string()
}

async fn flow(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return;
    }
    let slack = mock().await;
    let data = temp_dir("slack");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 1\n").unwrap();
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), seen: Mutex::default() };

    t.rows("create table public.claims (id text primary key, status text not null)").await;
    t.rows("insert into public.claims values ('c1', 'new'), ('c2', 'new'), ('c3', 'new'), ('c4', 'new'), ('c5', 'new'), ('c6', 'new'), ('c7', 'new'), ('c8', 'new'), ('c9', 'new'), ('c10', 'new')").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "clerk", "policy": "careful" }))).await;
    assert_eq!(s, 201, "{v}");
    let (s, op) = t.svc(M::POST, "/platform/v1/members", Some(json!({ "email": "op@ourco.com", "role": "operator" }))).await;
    assert_eq!(s, 201, "{op}");
    let op = op["key"].as_str().unwrap().to_string();
    let (_, viewer) = t.svc(M::POST, "/platform/v1/members", Some(json!({ "email": "view@ourco.com", "role": "viewer" }))).await;
    let viewer = viewer["key"].as_str().unwrap().to_string();

    // the manifest, and the app set up with Socket Mode
    let (s, m) = t.svc(M::GET, "/gateway/v1/slack/manifest?name=Ops%20Forkbase", None).await;
    assert_eq!((s, m["settings"]["socket_mode_enabled"].as_bool()), (200, Some(true)), "{m}");
    assert_eq!(m["display_information"]["name"], "Ops Forkbase");
    assert_eq!(t.call(M::GET, "/gateway/v1/slack", &op, None).await.0, 403, "the app's settings are for admins");
    let (s, v) = t
        .svc(
            M::POST,
            "/gateway/v1/connections",
            Some(json!({ "name": "slack", "kind": "slack", "secret": { "bot_token": BOT, "app_token": APP },
                         "meta": { "base_url": slack.api, "allow_private": true, "approvals_channel": "#approvals" } })),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let mut status = json!({});
    for _ in 0..100 {
        status = t.svc(M::GET, "/gateway/v1/slack", None).await.1;
        if status["connected"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!((status["connected"].as_bool(), status["channel"].as_str()), (Some(true), Some("#approvals")), "{status}");
    let (s, v) = t.svc(M::POST, "/gateway/v1/slack/test", None).await;
    assert_eq!((s, v["sent"].as_bool()), (200, Some(true)), "{v}");

    // 1. a held run is posted once, with Approve and Reject
    let run1 = t.held("'c1', 'c2'").await;
    let post = slack.wait("chat.postMessage", |v| texts(v).contains(&run1)).await;
    assert_eq!(post["channel"], "#approvals");
    let s1 = texts(&post);
    assert!(s1.contains("fb_approve") && s1.contains("fb_reject") && s1.contains("Approve claims"), "{s1}");
    assert!(s1.contains("2 updated") && s1.contains("/dashboard/agents/approvals/?id="), "{s1}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(slack.calls("chat.postMessage").iter().filter(|v| texts(v).contains(&run1)).count(), 1, "posted once");

    // 2. an unlinked account's click opens the link modal
    let ack = slack.send("e1", click("UOP", "T1", "fb_approve", &run1)).await;
    assert!(ack.get("payload").is_none(), "{ack}");
    let open = slack.wait("views.open", |v| v["view"]["callback_id"] == "fb_link").await;
    assert_eq!(open["trigger_id"], format!("trig-UOP-{run1}"));
    let meta: Value = serde_json::from_str(open["view"]["private_metadata"].as_str().unwrap()).unwrap();
    assert_eq!((meta["run"].as_str(), meta["action"].as_str()), (Some(run1.as_str()), Some("fb_approve")), "{meta}");
    assert_eq!(t.run(&run1).await["status"], "held");

    // 3. a member's code links the account, then approves as them
    let (s, v) = t.svc(M::POST, "/gateway/v1/slack/link", None).await;
    assert_eq!(s, 400, "the service key is nobody: {v}");
    let (s, code) = t.call(M::POST, "/gateway/v1/slack/link", &op, None).await;
    assert_eq!((s, code["decides"].as_bool()), (200, Some(true)), "{code}");
    let code = code["code"].as_str().unwrap().to_string();
    assert!(code.starts_with("FB-") && code.len() == 12, "{code}");
    let ack = slack.send("e2", submit("UOP", "fb_link", meta.clone(), "code", "FB-NOPE-NOPE")).await;
    assert_eq!(ack["payload"]["response_action"], "errors", "{ack}");
    let ack = slack.send("e3", submit("UOP", "fb_link", meta.clone(), "code", &format!(" {} ", code.to_lowercase()))).await;
    assert_eq!(ack["payload"]["response_action"], "clear", "{ack}");
    let done = t.run_is(&run1, "merged").await;
    assert_eq!(done["decided_by"], "op@ourco.com", "{done}");
    let upd = slack.wait("chat.update", |v| texts(v).contains(&run1)).await;
    assert_eq!(upd["channel"], "C1", "{upd}");
    assert!(upd["ts"].as_str().is_some_and(|ts| ts.starts_with("1700000000.")), "{upd}");
    let su = texts(&upd);
    assert!(su.contains("Approved and merged by op@ourco.com") && !su.contains("fb_approve"), "{su}");
    // a code works once
    let ack = slack.send("e4", submit("UOTHER", "fb_link", json!({}), "code", &code)).await;
    assert_eq!(ack["payload"]["response_action"], "errors", "{ack}");

    // 4. a linked operator approves in one click; the envelope sent again is handled once
    let run2 = t.held("'c3', 'c4'").await;
    slack.wait("chat.postMessage", |v| texts(v).contains(&run2)).await;
    slack.send("e5", click("UOP", "T1", "fb_approve", &run2)).await;
    t.run_is(&run2, "merged").await;
    let ephemerals = slack.calls("chat.postEphemeral").len();
    let ack = slack.send("e5", click("UOP", "T1", "fb_approve", &run2)).await;
    assert!(ack.get("payload").is_none(), "{ack}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(slack.calls("chat.postEphemeral").len(), ephemerals, "a replayed envelope does nothing");

    // 5. a viewer, another workspace and a guest decide nothing
    let run3 = t.held("'c5', 'c6'").await;
    slack.wait("chat.postMessage", |v| texts(v).contains(&run3)).await;
    let (_, vcode) = t.call(M::POST, "/gateway/v1/slack/link", &viewer, None).await;
    assert_eq!(vcode["decides"], false, "{vcode}");
    let ack = slack.send("e6", submit("UVIEW", "fb_link", json!({}), "code", vcode["code"].as_str().unwrap())).await;
    assert_eq!(ack["payload"]["response_action"], "clear", "{ack}");
    slack.send("e7", click("UVIEW", "T1", "fb_approve", &run3)).await;
    slack.wait("chat.postEphemeral", |v| v["user"] == "UVIEW" && texts(v).contains("can't approve")).await;
    slack.send("e8", click("UOP", "T2", "fb_approve", &run3)).await;
    slack.wait("chat.postEphemeral", |v| v["user"] == "UOP" && texts(v).contains("Only members of this workspace")).await;
    let (_, gcode) = t.call(M::POST, "/gateway/v1/slack/link", &op, None).await;
    let ack = slack.send("e9", submit("UGUEST", "fb_link", json!({}), "code", gcode["code"].as_str().unwrap())).await;
    assert_eq!(ack["payload"]["response_action"], "errors", "{ack}");
    assert!(texts(&ack).contains("Guest"), "{ack}");
    assert_eq!(t.run(&run3).await["status"], "held");

    // 6. Reject asks why, then rejects as the member
    slack.send("e10", click("UOP", "T1", "fb_reject", &run3)).await;
    let open = slack.wait("views.open", |v| v["view"]["callback_id"] == "fb_reject").await;
    let rmeta: Value = serde_json::from_str(open["view"]["private_metadata"].as_str().unwrap()).unwrap();
    assert_eq!(rmeta["run"], run3.as_str());
    let ack = slack.send("e11", submit("UOP", "fb_reject", rmeta.clone(), "reason", "  ")).await;
    assert_eq!(ack["payload"]["response_action"], "errors", "{ack}");
    let ack = slack.send("e12", submit("UOP", "fb_reject", rmeta, "reason", "c6 is a duplicate")).await;
    assert_eq!(ack["payload"]["response_action"], "clear", "{ack}");
    let done = t.run_is(&run3, "rejected").await;
    assert_eq!(done["decided_by"], "op@ourco.com", "{done}");
    let upd = slack.wait("chat.update", |v| texts(v).contains(&run3)).await;
    assert!(texts(&upd).contains("Rejected by op@ourco.com"), "{upd}");

    // 7. a decision made in the dashboard updates the message too
    let run4 = t.held("'c7', 'c8'").await;
    slack.wait("chat.postMessage", |v| texts(v).contains(&run4)).await;
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run4}/approve"), &op, None).await;
    assert_eq!(s, 200, "{v}");
    let upd = slack.wait("chat.update", |v| texts(v).contains(&run4)).await;
    assert!(texts(&upd).contains("Approved and merged by op@ourco.com"), "{upd}");

    // the linked accounts, the audit log, unlinking
    let (_, status) = t.svc(M::GET, "/gateway/v1/slack", None).await;
    let users = status["users"].as_array().unwrap();
    assert_eq!(users.len(), 2, "{status}");
    assert!(users.iter().any(|u| u["slack_user"] == "UOP" && u["email"] == "op@ourco.com"), "{status}");
    assert!(status["messages"].as_array().unwrap().iter().any(|m| m["run"] == run1.as_str() && m["status"] == "final"), "{status}");
    let (s, audit) = t.svc(M::GET, "/platform/v1/audit?limit=200", None).await;
    if s == 200 {
        let a = texts(&audit);
        assert!(a.contains("SLACK") && a.contains(&format!("/agents/v1/runs/{run1}/approve")), "{a}");
    }
    assert_eq!(t.svc(M::DELETE, "/gateway/v1/slack/users/UOP", None).await.0, 200);
    assert_eq!(t.svc(M::DELETE, "/gateway/v1/slack/users/UOP", None).await.0, 404);
    let run5 = t.held("'c9', 'c10'").await;
    slack.wait("chat.postMessage", |v| texts(v).contains(&run5)).await;
    slack.send("e13", click("UOP", "T1", "fb_approve", &run5)).await;
    slack.wait("views.open", |v| v["trigger_id"] == format!("trig-UOP-{run5}")).await;
    assert_eq!(t.run(&run5).await["status"], "held", "an unlinked account links again first");
    assert!(*slack.connects.lock().unwrap() >= 1);

    // no response held a secret
    for body in t.seen.lock().unwrap().iter() {
        for secret in [BOT, APP] {
            assert!(!body.contains(secret), "a response held {secret}: {body}");
        }
    }
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slack_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slack_on_chronos() {
    flow(DbMode::Chronos).await;
}
