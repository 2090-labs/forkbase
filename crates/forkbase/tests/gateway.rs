//! The gateway (M10) end to end in both database modes, against local stand-ins for Slack, an SMTP server and an
//! HTTP API: connections kept sealed (no response ever holds a secret), tested, bound to a function and deleted only
//! with force while used; actions sent once their run merges, never when it is rejected, held when the policy's
//! `[forkbase.actions]` doesn't allow them, retried after a server error, failed and dismissed when refused, and
//! cancelled by an undo before they were sent.

use crate::common::*;
use axum::body::Bytes;
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SLACK_TOKEN: &str = "xoxb-test-SLACKSECRET-4242";
const BILLING_KEY: &str = "Bearer BILLINGSECRET-9999";
const SMTP_PASSWORD: &str = "smtp-SECRET-pass-7777";

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    /// Every body a response held: none may hold a secret.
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
    async fn rows(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v["results"][0]["rows"].clone()
    }
    /// A run of `agent` that runs `sql` in its world, then proposes it: (run id, propose's status and answer).
    async fn run(&self, agent: &str, sql: &str) -> (String, u16, Value) {
        let (s, run) = self.svc(M::POST, "/agents/v1/runs", Some(json!({ "agent": agent }))).await;
        assert_eq!(s, 201, "{run}");
        let id = run["id"].as_str().unwrap().to_string();
        let token = run["token"].as_str().unwrap().to_string();
        let (s, v) = self.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), &token, Some(json!({ "sql": sql }))).await;
        assert_eq!(s, 200, "{sql}: {v}");
        let (s, v) = self.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), &token, None).await;
        (id, s, v)
    }
    /// The run's actions once there are `n` and none is pending or running.
    async fn settled(&self, run: &str, n: usize) -> Vec<Value> {
        // up to 180 s: on a busy machine (the whole suite at once, a 4-connection pool) keeping a claimed effect can
        // wait on the pool until its 60 s outbox claim runs out and it is claimed again, and then a try can outlive its
        // 60 s lease and be tried again. A lost effect still fails this: it never shows up at all.
        let mut last = Value::Null;
        for _ in 0..900 {
            let (s, v) = self.svc(M::GET, &format!("/gateway/v1/actions?run={run}"), None).await;
            assert_eq!(s, 200, "{v}");
            let list = v["actions"].as_array().cloned().unwrap_or_default();
            last = v.clone();
            if list.len() >= n && list.iter().all(|a| !matches!(a["status"].as_str(), Some("pending" | "running"))) {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("run {run}'s actions didn't settle: {last}");
    }
    /// The run's actions once there are `n` (up to 180 s, as `settled`: keeping a claimed effect can wait out its lease).
    async fn queued(&self, run: &str, n: usize) -> Vec<Value> {
        for _ in 0..900 {
            let (_, v) = self.svc(M::GET, &format!("/gateway/v1/actions?run={run}"), None).await;
            let list = v["actions"].as_array().cloned().unwrap_or_default();
            if list.len() >= n {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("run {run} didn't queue {n} actions");
    }
}

/// What the stand-ins were sent.
#[derive(Default)]
struct Got {
    slack: Vec<(String, Value)>,
    billing: Vec<(HashMap<String, String>, String, Value)>,
    mail: Vec<String>,
    flaky: usize,
}

/// Slack's API and an HTTP API on one local server.
async fn upstream() -> (String, Arc<Mutex<Got>>) {
    let got: Arc<Mutex<Got>> = Arc::default();
    let (g1, g2, g3) = (got.clone(), got.clone(), got.clone());
    let app = axum::Router::new()
        .route(
            "/slack/api/chat.postMessage",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g1.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    g.lock().unwrap().slack.push((auth, v.clone()));
                    if v["channel"] == "#gone" {
                        return axum::Json(json!({ "ok": false, "error": "channel_not_found" }));
                    }
                    axum::Json(json!({ "ok": true, "ts": "1700000000.000100", "channel": "C123" }))
                }
            }),
        )
        .route(
            "/slack/api/auth.test",
            axum::routing::post(|h: HeaderMap| async move {
                let ok = h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {SLACK_TOKEN}"));
                axum::Json(if ok { json!({ "ok": true, "user": "forkbot" }) } else { json!({ "ok": false, "error": "invalid_auth" }) })
            }),
        )
        .route(
            "/billing/{*rest}",
            axum::routing::any(move |h: HeaderMap, Query(q): Query<HashMap<String, String>>, uri: axum::http::Uri, b: Bytes| {
                let g = g2.clone();
                async move {
                    let headers: HashMap<String, String> =
                        h.iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string())).collect();
                    let body: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    let mut g = g.lock().unwrap();
                    g.billing.push((headers, uri.path().to_string(), body));
                    if q.contains_key("flaky") {
                        g.flaky += 1;
                        if g.flaky == 1 {
                            return (StatusCode::INTERNAL_SERVER_ERROR, HeaderMap::new(), "down".to_string());
                        }
                    }
                    if q.contains_key("later") {
                        let mut h = HeaderMap::new();
                        h.insert("retry-after", "3600".parse().unwrap());
                        return (StatusCode::TOO_MANY_REQUESTS, h, "slow down".to_string());
                    }
                    if q.contains_key("refuse") {
                        return (StatusCode::UNPROCESSABLE_ENTITY, HeaderMap::new(), "no".to_string());
                    }
                    (StatusCode::OK, HeaderMap::new(), json!({ "refund": "r_1" }).to_string())
                }
            }),
        )
        .route("/billing", axum::routing::head(|| async { StatusCode::OK }));
    let _ = g3;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), got)
}

/// A small SMTP server: takes every message, keeps its text.
async fn smtp(got: Arc<Mutex<Got>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = l.accept().await else { return };
            let got = got.clone();
            tokio::spawn(async move {
                let (r, mut w) = sock.into_split();
                let mut r = BufReader::new(r);
                let _ = w.write_all(b"220 test ESMTP\r\n").await;
                let mut line = String::new();
                let mut data: Option<String> = None;
                loop {
                    line.clear();
                    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if let Some(d) = data.as_mut() {
                        if line == ".\r\n" {
                            got.lock().unwrap().mail.push(std::mem::take(d));
                            data = None;
                            let _ = w.write_all(b"250 OK queued\r\n").await;
                        } else {
                            d.push_str(&line);
                        }
                        continue;
                    }
                    let cmd = line.to_ascii_uppercase();
                    let answer: &[u8] = if cmd.starts_with("EHLO") {
                        b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 8BITMIME\r\n"
                    } else if cmd.starts_with("HELO") || cmd.starts_with("MAIL") || cmd.starts_with("RCPT") || cmd.starts_with("RSET") || cmd.starts_with("NOOP") {
                        b"250 OK\r\n"
                    } else if cmd.starts_with("AUTH") {
                        b"235 OK\r\n"
                    } else if cmd.starts_with("DATA") {
                        data = Some(String::new());
                        b"354 go on\r\n"
                    } else if cmd.starts_with("QUIT") {
                        let _ = w.write_all(b"221 bye\r\n").await;
                        return;
                    } else {
                        b"502 no\r\n"
                    };
                    let _ = w.write_all(answer).await;
                }
            });
        }
    });
    port
}

const POLICY: &str = "max_rows = 100\n\
    [forkbase.actions]\n\
    \"slack.post\" = [\"#claims\", \"#gone\"]\n\
    \"email.send\" = [\"*@ourco.com\"]\n\
    \"http.request\" = [\"billing:POST /refunds\", \"billing:POST /refunds/*\"]\n";

const BOUND: &str = "export default async () => ({\n\
      billing: JSON.parse(process.env.FORKBASE_CONNECTION_BILLING || 'null'),\n\
      slack: process.env.FORKBASE_CONNECTION_SLACK ?? null,\n\
    });\n";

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
    let (up, got) = upstream().await;
    let smtp_port = smtp(got.clone()).await;
    let data = temp_dir("gateway");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), POLICY).unwrap();
    let toml = "[gateway]\nretry_waits_s = [1, 1]\n";
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), Some(toml), &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), seen: Mutex::default() };

    // connections: checked, sealed, never shown
    for (body, code) in [
        (json!({ "name": "Bad", "kind": "slack", "secret": { "bot_token": "x" } }), 400),
        (json!({ "name": "s1", "kind": "nope" }), 400),
        (json!({ "name": "s1", "kind": "slack", "secret": { "bot_token": "x", "api_key": "y" } }), 400),
        (json!({ "name": "s1", "kind": "http", "secret": { "header_value": "x" }, "meta": { "base_url": "https://u:p@x.com" } }), 400),
        (json!({ "name": "s1", "kind": "smtp", "meta": { "host": "h", "port": 25 } }), 400),
    ] {
        let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body.clone())).await;
        assert_eq!(s, code, "{body}: {v}");
    }
    let (s, v) = t
        .svc(
            M::POST,
            "/gateway/v1/connections",
            Some(json!({ "name": "slack", "kind": "slack", "secret": { "bot_token": SLACK_TOKEN },
                         "meta": { "base_url": format!("{up}/slack/api"), "allow_private": true } })),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["secret_hint"]["bot_token"], "••••4242", "{v}");
    assert_eq!(t.svc(M::POST, "/gateway/v1/connections", Some(json!({ "name": "slack", "kind": "slack", "secret": { "bot_token": "x" } }))).await.0, 409);
    let (s, v) = t
        .svc(
            M::POST,
            "/gateway/v1/connections",
            Some(json!({ "name": "billing", "kind": "http", "secret": { "header_value": BILLING_KEY },
                         "meta": { "base_url": format!("{up}/billing"), "allow_private": true } })),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let (s, v) = t
        .svc(
            M::POST,
            "/gateway/v1/connections",
            Some(json!({ "name": "mail", "kind": "smtp", "secret": { "password": SMTP_PASSWORD },
                         "meta": { "host": "127.0.0.1", "port": smtp_port, "tls": "none", "from": "Ops <ops@ourco.com>", "username": "ops" } })),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    // a private address is refused unless the connection allows it
    let (s, v) = t
        .svc(
            M::POST,
            "/gateway/v1/connections",
            Some(json!({ "name": "meta", "kind": "http", "secret": { "header_value": "x" }, "meta": { "base_url": "http://169.254.169.254" } })),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let (s, v) = t.svc(M::POST, "/gateway/v1/connections/meta/test", None).await;
    assert_eq!((s, v["ok"].as_bool()), (200, Some(false)), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("private address"), "{v}");
    assert_eq!(t.svc(M::DELETE, "/gateway/v1/connections/meta", None).await.0, 204);
    for name in ["slack", "billing", "mail"] {
        let (s, v) = t.svc(M::POST, &format!("/gateway/v1/connections/{name}/test"), None).await;
        assert_eq!((s, v["ok"].as_bool()), (200, Some(true)), "{name}: {v}");
    }
    let (s, v) = t.svc(M::PATCH, "/gateway/v1/connections/slack", Some(json!({ "meta": { "default_channel": "#claims" } }))).await;
    assert_eq!((s, v["meta"]["default_channel"].as_str()), (200, Some("#claims")), "{v}");
    assert_eq!(t.svc(M::PATCH, "/gateway/v1/connections/slack", Some(json!({ "kind": "http" }))).await.0, 400);
    let (s, v) = t.svc(M::GET, "/gateway/v1/connections", None).await;
    assert_eq!((s, v["connections"].as_array().map(Vec::len)), (200, Some(3)), "{v}");

    // the data and an agent keeping to the policy
    t.rows("create table public.claims (id text primary key, status text not null)").await;
    t.rows("insert into public.claims values ('c1', 'new'), ('c2', 'new'), ('c3', 'new'), ('c4', 'new'), ('c5', 'new')").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "clerk", "policy": "careful" }))).await;
    assert_eq!(s, 201, "{v}");

    // 1. a run that merges: its Slack post, email and refund go out once it has merged, each once
    let (run1, s, v) = t
        .run(
            "clerk",
            "update public.claims set status = 'approved' where id = 'c1'; \
             notify on merge \"slack.post\", '{\"channel\": \"#claims\", \"text\": \"Claim c1 approved\"}'; \
             notify on merge \"email.send\", '{\"to\": [\"ada@ourco.com\"], \"subject\": \"Claim c1\", \"text\": \"Approved.\"}'; \
             notify on merge \"http.request\", '{\"connection\": \"billing\", \"method\": \"POST\", \"path\": \"/refunds\", \"body\": {\"claim\": \"c1\"}}'",
        )
        .await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");
    let acts = t.settled(&run1, 3).await;
    assert_eq!(acts.len(), 3, "{acts:?}");
    assert!(acts.iter().all(|a| a["status"] == "done" && a["attempts"] == 1), "{acts:?}");
    {
        let g = got.lock().unwrap();
        assert_eq!(g.slack.len(), 1, "one post");
        assert_eq!(g.slack[0].0, format!("Bearer {SLACK_TOKEN}"));
        assert_eq!((g.slack[0].1["channel"].as_str(), g.slack[0].1["text"].as_str()), (Some("#claims"), Some("Claim c1 approved")));
        assert_eq!(g.billing.len(), 1, "one refund");
        let (h, path, body) = &g.billing[0];
        assert_eq!((path.as_str(), body["claim"].as_str()), ("/billing/refunds", Some("c1")));
        assert_eq!(h.get("authorization").map(String::as_str), Some(BILLING_KEY));
        let http_id = acts.iter().find(|a| a["channel"] == "http.request").unwrap()["id"].as_str().unwrap().to_string();
        assert_eq!(h.get("idempotency-key"), Some(&http_id), "the effect's id is its idempotency key");
        assert_eq!(g.mail.len(), 1, "one email");
        assert!(g.mail[0].contains("ada@ourco.com") && g.mail[0].contains("Subject: Claim c1"), "{}", g.mail[0]);
    }
    let slack = acts.iter().find(|a| a["channel"] == "slack.post").unwrap();
    assert_eq!(slack["result"]["ts"], "1700000000.000100", "{slack}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{run1}"), None).await;
    assert_eq!(v["actions"].as_array().map(Vec::len), Some(3), "{v}");
    assert!(v["actions"].as_array().unwrap().iter().any(|a| a["summary"] == "post to #claims: Claim c1 approved"), "{v}");

    // 2. a channel the policy doesn't allow holds the run; rejected, nothing is sent
    let posts = got.lock().unwrap().slack.len();
    let (run2, s, v) = t
        .run("clerk", "update public.claims set status = 'approved' where id = 'c2'; notify on merge \"slack.post\", '{\"channel\": \"#ops\", \"text\": \"psst\"}'")
        .await;
    assert_eq!((s, v["status"].as_str()), (202, Some("held")), "{v}");
    assert!(v["reasons"].as_str().unwrap().contains("slack.post to #ops isn't in the policy's actions"), "{v}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{run2}"), None).await;
    assert_eq!(v["actions"][0]["summary"], "post to #ops: psst", "{v}");
    assert!(v["actions"][0]["problem"].as_str().is_some_and(|p| p.contains("#ops")), "{v}");
    let (s, v) = t.svc(M::POST, &format!("/agents/v1/runs/{run2}/reject"), Some(json!({ "reason": "not that channel" }))).await;
    assert_eq!(s, 200, "{v}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(got.lock().unwrap().slack.len(), posts, "a rejected run sends nothing");
    assert_eq!(t.rows("select status from public.claims where id = 'c2'").await, json!([["new"]]));
    let (_, v) = t.svc(M::GET, &format!("/gateway/v1/actions?run={run2}"), None).await;
    assert_eq!(v["actions"].as_array().map(Vec::len), Some(0), "{v}");
    // an invalid payload holds too
    let (_, s, v) = t
        .run("clerk", "update public.claims set status = 'approved' where id = 'c2'; notify on merge \"email.send\", '{\"to\": \"Ada <ada@ourco.com>\", \"subject\": \"x\", \"text\": \"x\"}'")
        .await;
    assert_eq!((s, v["status"].as_str()), (202, Some("held")), "{v}");
    assert!(v["reasons"].as_str().unwrap().contains("isn't valid"), "{v}");

    // 3. held, then approved: it merges at the version held, and its action goes out
    let (run3, s, v) = t
        .run("clerk", "update public.claims set status = 'approved' where id = 'c3'; notify on merge \"slack.post\", '{\"channel\": \"#ops\", \"text\": \"approved by a person\"}'")
        .await;
    assert_eq!((s, v["status"].as_str()), (202, Some("held")), "{v}");
    let (s, v) = t.svc(M::POST, &format!("/agents/v1/runs/{run3}/approve"), None).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");
    let acts = t.settled(&run3, 1).await;
    assert_eq!(acts[0]["status"], "done", "{acts:?}");
    assert_eq!(t.rows("select status from public.claims where id = 'c3'").await, json!([["approved"]]));

    // 4. a server error, then success: done after 2 tries; a refusal fails it for good
    let (run4, s, v) = t
        .run(
            "clerk",
            "update public.claims set status = 'approved' where id = 'c4'; \
             notify on merge \"http.request\", '{\"connection\": \"billing\", \"path\": \"/refunds/c4?flaky=1\"}'; \
             notify on merge \"slack.post\", '{\"channel\": \"#gone\", \"text\": \"nobody hears\"}'",
        )
        .await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");
    let acts = t.settled(&run4, 2).await;
    let flaky = acts.iter().find(|a| a["channel"] == "http.request").unwrap();
    assert_eq!((flaky["status"].as_str(), flaky["attempts"].as_i64()), (Some("done"), Some(2)), "{flaky}");
    let gone = acts.iter().find(|a| a["channel"] == "slack.post").unwrap().clone();
    assert_eq!(gone["status"], "failed", "{gone}");
    assert!(gone["error"].as_str().unwrap().contains("channel_not_found"), "{gone}");
    let gid = gone["id"].as_str().unwrap();
    let (s, v) = t.svc(M::POST, &format!("/gateway/v1/actions/{gid}/retry"), None).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("pending")), "{v}");
    let acts = t.settled(&run4, 2).await;
    assert_eq!(acts.iter().find(|a| a["id"] == gid).unwrap()["status"], "failed");
    let (s, v) = t.svc(M::POST, &format!("/gateway/v1/actions/{gid}/dismiss"), None).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("dismissed")), "{v}");
    assert_eq!(t.svc(M::POST, &format!("/gateway/v1/actions/{gid}/retry"), None).await.0, 409);
    assert_eq!(t.svc(M::POST, "/gateway/v1/actions/nope/retry", None).await.0, 404);

    // 5. an undo before an action was sent: it never is
    let (run5, s, v) = t
        .run("clerk", "update public.claims set status = 'approved' where id = 'c5'; notify on merge \"http.request\", '{\"connection\": \"billing\", \"path\": \"/refunds/c5?later=1\"}'")
        .await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");
    // its first try is told to wait an hour
    for _ in 0..100 {
        let acts = t.queued(&run5, 1).await;
        if acts[0]["attempts"] == 1 && acts[0]["status"] == "pending" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (s, v) = t.svc(M::POST, &format!("/agents/v1/runs/{run5}/undo"), None).await;
    assert_eq!((s, v["actions_cancelled"].as_i64()), (200, Some(1)), "{v}");
    let acts = t.queued(&run5, 1).await;
    assert_eq!(acts[0]["status"], "cancelled", "{acts:?}");

    // 6. an effect that can't be kept when the engine releases it (the database failing): handed back to the outbox
    // and kept on a later pass, within seconds, not once its claim's lease runs out; sent once
    let posts = got.lock().unwrap().slack.len();
    t.rows("alter table gateway.actions rename to actions_away").await;
    let (run6, s, v) = t
        .run("clerk", "update public.claims set status = 'paid' where id = 'c1'; notify on merge \"slack.post\", '{\"channel\": \"#claims\", \"text\": \"Claim c1 paid\"}'")
        .await;
    // the worker claims it every 2 s and can't keep it
    tokio::time::sleep(Duration::from_secs(5)).await;
    t.rows("alter table gateway.actions_away rename to actions").await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");
    let back = std::time::Instant::now();
    let mut acts = vec![];
    while back.elapsed() < Duration::from_secs(20) {
        let (_, v) = t.svc(M::GET, &format!("/gateway/v1/actions?run={run6}"), None).await;
        acts = v["actions"].as_array().cloned().unwrap_or_default();
        if acts.first().is_some_and(|a| a["status"] == "done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(acts.first().map(|a| a["status"].clone()), Some(json!("done")), "kept and sent within 20 s: {acts:?}");
    assert_eq!(got.lock().unwrap().slack.len(), posts + 1, "sent once");

    // a function sees only the connections it is bound to
    let node = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "bound", "source": BOUND, "connections": ["nope"] }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "bound", "source": BOUND, "connections": ["billing"] }))).await;
    assert!(s == 200 || s == 201, "{v}");
    assert_eq!(v["connections"], json!(["billing"]), "{v}");
    if node {
        let (s, j) = t.svc(M::POST, "/jobs/v1/functions/bound/invoke?wait=30", Some(json!({}))).await;
        assert!(s == 200 || s == 202, "{j}");
        let id = j["id"].as_str().unwrap().to_string();
        let mut j = j;
        for _ in 0..150 {
            if matches!(j["status"].as_str(), Some("succeeded" | "failed")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            j = t.svc(M::GET, &format!("/jobs/v1/jobs/{id}"), None).await.1;
        }
        assert_eq!(j["status"], "succeeded", "{j}");
        assert_eq!(j["result"]["billing"]["header_value"], BILLING_KEY, "{j}");
        assert!(j["result"]["slack"].is_null(), "an unbound connection isn't there: {j}");
        // the job's result is the function's own: drop it from the scan below
        t.seen.lock().unwrap().retain(|b| !b.contains("BILLINGSECRET") || !b.contains("header_value"));
    } else {
        skip("node is not installed: the binding's environment isn't checked");
    }
    // deleting a used connection needs force
    let (s, v) = t.svc(M::DELETE, "/gateway/v1/connections/billing", None).await;
    assert_eq!(s, 409, "{v}");
    assert!(v["used_by"].as_array().unwrap().iter().any(|u| u == "functions.bound"), "{v}");
    assert!(v["used_by"].as_array().unwrap().iter().any(|u| u == "policies.careful"), "{v}");
    assert_eq!(t.svc(M::DELETE, "/gateway/v1/connections/billing?force=true", None).await.0, 204);
    let (_, v) = t.svc(M::GET, "/jobs/v1/functions/bound", None).await;
    assert_eq!(v["connections"], json!([]), "{v}");

    // no response held a secret
    for body in t.seen.lock().unwrap().iter() {
        for secret in [SLACK_TOKEN, "BILLINGSECRET", SMTP_PASSWORD] {
            assert!(!body.contains(secret), "a response held {secret}: {body}");
        }
    }

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gateway_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gateway_on_chronos() {
    flow(DbMode::Chronos).await;
}
