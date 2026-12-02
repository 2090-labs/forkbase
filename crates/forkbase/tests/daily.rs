//! What the dashboard's daily-use screens need from the server, end to end in both database modes: the overview's
//! stats (requests, errors and latency by time, sizes, runs by outcome), the request log's detail, the table
//! editor's filters (several at once), and merge policies edited from the dashboard: saved as files and applied at
//! once, refused when bad, tried against a run's world without merging it, and deleted.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    anon: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
        if let Some(k) = key {
            r = r.header("apikey", k).bearer_auth(k);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, path, Some(&self.service.clone()), body).await
    }
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|r| r["id"].as_i64().unwrap()).collect()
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
    let data = temp_dir("daily");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_deletes = 0\n").unwrap();
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_REFRESH_EVERY_S", "1")]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), anon: r.keys.anon.clone() };
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create table public.orders (id int primary key, status text not null, total int not null); \
         insert into public.orders values (1, 'new', 10), (2, 'new', 20), (3, 'paid', 30)",
    )
    .await
    .unwrap();
    drop(c);
    let (s, _) = t.svc(M::POST, "/platform/v1/sql", Some(json!({"query": "select 1"}))).await;
    assert_eq!(s, 200, "the REST schema reloads after SQL");

    // ---- the table editor's filters: several at once, ANDed ----
    let (s, v) = t.svc(M::GET, "/rest/v1/orders?select=id&total=gt.10&total=lt.30", None).await;
    assert_eq!((s, ids(&v)), (200, vec![2]), "{v}");
    let (s, v) = t.svc(M::GET, "/rest/v1/orders?select=id&status=eq.%22new%22&total=gt.10&order=id.asc", None).await;
    assert_eq!((s, ids(&v)), (200, vec![2]), "{v}");

    // ---- the request log keeps the user agent and size ----
    let res = t
        .http
        .get(format!("{}/rest/v1/orders?select=*", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .header("user-agent", "daily-test/1.0")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let (s, _) = t.svc(M::GET, "/rest/v1/no_such_table", None).await;
    assert!(s == 404 || s == 400, "{s}");
    let (s, logs) = t.svc(M::GET, "/platform/v1/logs?limit=50", None).await;
    assert_eq!(s, 200);
    let mine = logs["requests"].as_array().unwrap().iter().find(|x| x["ua"] == "daily-test/1.0").cloned().expect("the request with its user agent");
    assert_eq!(mine["path"], "/rest/v1/orders");
    // the size is the answer's content-length, when it has one
    assert!(mine.get("bytes").is_some(), "{mine}");

    // ---- the overview's stats ----
    assert!(matches!(t.call(M::GET, "/platform/v1/stats", Some(&t.anon.clone()), None).await.0, 401 | 403));
    assert_eq!(t.svc(M::GET, "/platform/v1/stats?range=2d", None).await.0, 400);
    let (s, st) = t.svc(M::GET, "/platform/v1/stats?range=1h", None).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["series"].as_array().unwrap().len(), 60);
    assert_eq!(st["runs"].as_array().unwrap().len(), 60);
    assert_eq!(st["step_ms"], 60_000);
    assert!(st["total"]["requests"].as_u64().unwrap() >= 4, "{st}");
    assert!(st["total"]["refused"].as_u64().unwrap() >= 1, "the 404: {st}");
    assert!(st["total"]["p95"].as_u64().is_some(), "{st}");
    let summed: u64 = st["series"].as_array().unwrap().iter().map(|x| x["requests"].as_u64().unwrap()).sum();
    assert_eq!(summed, st["total"]["requests"].as_u64().unwrap(), "the buckets add up to the total");
    assert!(st["storage"]["objects"].as_i64().is_some(), "{st}");
    let (s, st) = t.svc(M::GET, "/platform/v1/stats?range=7d", None).await;
    assert_eq!((s, st["series"].as_array().unwrap().len()), (200, 168));

    // ---- merge policies from the dashboard ----
    let (s, p) = t.svc(M::GET, "/agents/v1/policies", None).await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["files"]["careful"], "max_deletes = 0\n");
    let default = p["default"].as_str().unwrap().to_string();
    // refused: a bad name, a file that isn't TOML rules, a rule the engine doesn't have (and then no file is left)
    assert_eq!(t.svc(M::PUT, "/agents/v1/policies/bad-name", Some(json!({"toml": "max_rows = 1"}))).await.0, 400);
    assert_eq!(t.svc(M::PUT, "/agents/v1/policies/x", Some(json!({"toml": "max_rows = { a = 1 }"}))).await.0, 400);
    assert_eq!(t.svc(M::PUT, "/agents/v1/policies/x", None).await.0, 400);
    let (s, e) = t.svc(M::PUT, "/agents/v1/policies/weird", Some(json!({"toml": "no_such_rule = 1\n"}))).await;
    assert_eq!(s, 400, "{e}");
    assert!(!data.join("policies/weird.toml").exists(), "a refused file is taken back");
    assert!(matches!(t.call(M::PUT, "/agents/v1/policies/lenient", Some(&t.anon.clone()), Some(json!({"toml": "max_rows = 1"}))).await.0, 401 | 403));
    // saved and applied at once
    let (s, v) = t.svc(M::PUT, "/agents/v1/policies/lenient", Some(json!({"toml": "max_rows = 100\n"}))).await;
    assert_eq!((s, v["created"].as_bool()), (200, Some(true)), "{v}");
    assert_eq!(std::fs::read_to_string(data.join("policies/lenient.toml")).unwrap(), "max_rows = 100\n");
    let (_, p) = t.svc(M::GET, "/agents/v1/policies", None).await;
    let lenient = p["policies"].as_array().unwrap().iter().find(|x| x["name"] == "lenient").cloned().expect("applied");
    assert_eq!(lenient["max_rows"].as_i64(), Some(100));

    // a run that deletes, not proposed: tried against policies, nothing merges
    let (s, ag) = t.svc(M::POST, "/agents/v1/agents", Some(json!({"name": "fixer", "policy": "careful"}))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();
    let (s, run) = t.call(M::POST, "/agents/v1/runs", Some(&cba), Some(json!({"intent": "remove order 3"}))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let rtok = run["token"].as_str().unwrap().to_string();
    let (s, q) = t.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), Some(&rtok), Some(json!({"sql": "delete from orders where id = 3"}))).await;
    assert_eq!(s, 200, "{q}");
    let (s, v) = t.svc(M::POST, "/agents/v1/policies/check", Some(json!({"run": id, "toml": "max_deletes = 0\n"}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["merges"], false, "{v}");
    assert!(v["broken"].as_array().unwrap().iter().any(|b| b.as_str().unwrap_or_default().contains("delet")), "{v}");
    let (s, v) = t.svc(M::POST, "/agents/v1/policies/check", Some(json!({"run": id, "toml": "max_rows = 100\n"}))).await;
    assert_eq!((s, v["merges"].as_bool()), (200, Some(true)), "{v}");
    let (s, v) = t.svc(M::POST, "/agents/v1/policies/check", Some(json!({"run": id, "name": "careful"}))).await;
    assert_eq!((s, v["merges"].as_bool()), (200, Some(false)), "{v}");
    assert_eq!(t.svc(M::POST, "/agents/v1/policies/check", Some(json!({"run": id}))).await.0, 400);
    assert_eq!(t.svc(M::POST, "/agents/v1/policies/check", Some(json!({"run": "run_nope", "name": "careful"}))).await.0, 404);
    let c = r.app.db.conn().await.unwrap();
    let left: i64 = c.query_one("select count(*)::bigint from public.orders where id = 3", &[]).await.unwrap().get(0);
    assert_eq!(left, 1, "trying a policy merges nothing");
    drop(c);

    // deleted: not one an agent keeps to, not the default; then gone from the engine and the folder
    let (s, v) = t.svc(M::DELETE, "/agents/v1/policies/careful", None).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(t.svc(M::DELETE, &format!("/agents/v1/policies/{default}"), None).await.0, 400);
    assert_eq!(t.svc(M::DELETE, "/agents/v1/policies/never_made", None).await.0, 404);
    let (s, v) = t.svc(M::DELETE, "/agents/v1/policies/lenient", None).await;
    assert_eq!(s, 200, "{v}");
    assert!(!data.join("policies/lenient.toml").exists());
    let (_, p) = t.svc(M::GET, "/agents/v1/policies", None).await;
    assert!(!p["policies"].as_array().unwrap().iter().any(|x| x["name"] == "lenient"), "{p}");

    // the held run shows in the stats' runs
    let (s, pr) = t.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), Some(&rtok), None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    let (_, st) = t.svc(M::GET, "/platform/v1/stats?range=1h", None).await;
    let held: u64 = st["runs"].as_array().unwrap().iter().map(|x| x["held"].as_u64().unwrap()).sum();
    assert_eq!(held, 1, "{st}");

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daily_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daily_on_chronos() {
    flow(DbMode::Chronos).await;
}
