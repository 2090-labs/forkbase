//! Trials (M9) end to end in both database modes: a dry run started over the API with setup and checks, whose
//! snapshot holds only its own changes, its effects and its policy's verdict, while the data is untouched and no
//! event is recorded; a run's own token can't propose it; a function tried as an eval job; a live job's snapshot kept
//! past its merge; that job replayed, at the same code and at new code, and compared; and the eval runner.

use crate::common::*;
use axum::body::Bytes;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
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
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let k = self.service.clone();
        self.call(m, path, &k, body).await
    }
    /// A query's rows on main, as the platform's SQL answers them (arrays).
    async fn rows(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v["results"][0]["rows"].clone()
    }
    async fn deploy(&self, body: Value) {
        let (s, v) = self.svc(M::POST, "/jobs/v1/functions", Some(body)).await;
        assert!(s == 200 || s == 201, "{v}");
    }
    async fn ended(&self, id: &str) -> Value {
        for _ in 0..300 {
            let (_, j) = self.svc(M::GET, &format!("/jobs/v1/jobs/{id}"), None).await;
            if matches!(j["status"].as_str(), Some("succeeded" | "failed" | "canceled")) {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("job {id} didn't end");
    }
    async fn snapshot(&self, run: &str) -> Value {
        let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{run}/snapshot"), None).await;
        assert_eq!(s, 200, "{v}");
        v
    }
}

async fn receiver() -> (String, Arc<Mutex<Vec<String>>>) {
    let got: Arc<Mutex<Vec<String>>> = Arc::default();
    let g = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |b: Bytes| {
            let g = g.clone();
            async move {
                g.lock().unwrap().push(String::from_utf8_lossy(&b).into());
                "ok"
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/hook"), got)
}

const APPROVER: &str = "import { sql } from \"forkbase\";\n\
    export default async (p, ctx) => {\n\
      await sql(\"update public.claims set status = 'approved' where id = $1\", [p.id]);\n\
      await sql(\"notify on merge \\\"email.send\\\", '{\\\"claim\\\": \\\"\" + p.id + \"\\\"}'\");\n\
      return { mode: process.env.FORKBASE_RUN_MODE, run: ctx.run.id };\n\
    };\n";

async fn flow(mode: DbMode) {
    let node = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !node {
        skip("node is not installed");
        return;
    }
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
    let data = temp_dir("trials");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 1\n").unwrap();
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), Some("[agents]\nsnapshot_mask = [\"claims.note\"]\n"), &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };

    // the data, before any run (postgres mode: the engine takes the tables at the first run)
    t.rows("create table public.claims (id text primary key, amount numeric not null, status text not null, note text)").await;
    t.rows("insert into public.claims values ('c1', 40, 'new', 'secret one'), ('c2', 900, 'new', null)").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "clerk", "policy": "careful" }))).await;
    assert_eq!(s, 201, "{v}");
    let (hook, got) = receiver().await;
    let (s, v) = t.svc(M::POST, "/agents/v1/webhooks", Some(json!({ "url": hook }))).await;
    assert_eq!(s, 201, "{v}");

    // bad trial requests
    for body in [
        json!({ "agent": "clerk", "mode": "wet" }),
        json!({ "agent": "clerk", "setup": { "sql": "select 1" } }),
        json!({ "agent": "clerk", "mode": "dry", "checks": [{ "name": "no sql" }] }),
    ] {
        let (s, v) = t.svc(M::POST, "/agents/v1/runs", Some(body.clone())).await;
        assert_eq!(s, 400, "{body}: {v}");
    }

    // a dry run over the API: setup in a world of its own, its own work, then propose
    let (s, run) = t
        .svc(
            M::POST,
            "/agents/v1/runs",
            Some(json!({
                "agent": "clerk", "mode": "dry",
                "setup": { "sql": "insert into public.claims values ('c9', 10, 'new', null)" },
                "checks": [{ "name": "approved", "sql": "select count(*) as n from public.claims where status = 'approved'" },
                           { "name": "broken", "sql": "select nope from nowhere" }],
            })),
        )
        .await;
    assert_eq!(s, 201, "{run}");
    assert_eq!(run["mode"], "dry", "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let token = run["token"].as_str().unwrap().to_string();
    let (s, v) = t
        .call(
            M::POST,
            &format!("/agents/v1/runs/{id}/sql"),
            &token,
            Some(json!({ "sql": "update public.claims set status = 'approved', note = 'secret two' where id in ('c1', 'c9'); notify on merge \"email.send\", '{\"to\": \"a@example.com\"}'" })),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    // its own token can't end it as a proposal: a trial never merges
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), &token, None).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("not_live")), "{v}");
    let (s, out) = t.svc(M::POST, &format!("/agents/v1/runs/{id}/propose"), None).await;
    assert_eq!(s, 200, "{out}");
    assert_eq!(out["status"], "discarded", "{out}");
    assert_eq!(out["would"]["decision"], "hold", "2 rows, the policy allows 1: {out}");
    assert_eq!(out["checks"][0]["ok"], true, "{out}");
    assert!(matches(&out["checks"][0]["rows"][0]["n"], 2), "{out}");
    assert_eq!(out["checks"][1]["ok"], false, "{out}");
    let snap = t.snapshot(&id).await;
    let changes = snap["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "only the run's changes, not its setup's: {snap}");
    assert!(changes.iter().all(|c| !c["before"].is_null() && c["after"]["status"] == "approved"), "{snap}");
    assert!(changes.iter().all(|c| c["after"]["note"] == "•••"), "masked: {snap}");
    assert!(!snap.to_string().contains("secret"), "{snap}");
    assert_eq!(snap["effects"].as_array().map(Vec::len), Some(1), "{snap}");
    assert_eq!(snap["effects"][0]["channel"], "email.send", "{snap}");
    assert_eq!(snap["mode"], "dry", "{snap}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
    assert_eq!((v["status"].as_str(), v["mode"].as_str(), v["decided_by"].as_str()), (Some("discarded"), Some("dry"), Some("trial")), "{v}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{id}/changes"), None).await;
    assert_eq!(v["from_snapshot"], true, "{v}");
    // main is as it was
    assert_eq!(t.rows("select status from public.claims where id = 'c1'").await, json!([["new"]]));
    assert_eq!(t.rows("select count(*) from public.claims where id = 'c9'").await[0][0].to_string().trim_matches('"'), "0");
    // a run's token is spent with its run
    let (s, _) = t.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), &token, Some(json!({ "sql": "select 1" }))).await;
    assert!(s == 401 || s == 409, "{s}");

    // a function tried as an eval job: its world forked from its setup, its checks run, nothing merged
    t.deploy(json!({ "name": "approver", "agent": "clerk", "source": APPROVER })).await;
    let (s, j) = t
        .svc(
            M::POST,
            "/jobs/v1/functions/approver/invoke?wait=60",
            Some(json!({
                "mode": "eval", "payload": { "id": "c7" },
                "setup": { "rows": [{ "table": "public.claims", "id": "c7", "record": { "id": "c7", "amount": 5, "status": "new" } }] },
                "checks": [{ "sql": "select status from public.claims where id = 'c7'" }],
            })),
        )
        .await;
    assert_eq!(s, 202, "{j}");
    let j = t.ended(j["id"].as_str().unwrap()).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["mode"], "eval", "{j}");
    assert_eq!(j["result"]["mode"], "eval", "FORKBASE_RUN_MODE: {j}");
    assert_eq!(j["merge"]["status"], "discarded", "{j}");
    assert_eq!(j["merge"]["would"]["decision"], "merge", "{j}");
    assert!(j["merge"].get("changes").is_none(), "the rows stay in the snapshot: {j}");
    let snap = t.snapshot(j["run"].as_str().unwrap()).await;
    assert_eq!(snap["checks"][0]["rows"][0]["status"], "approved", "{snap}");
    assert_eq!(t.rows("select count(*) from public.claims where id = 'c7'").await[0][0].to_string().trim_matches('"'), "0");
    // bad trials of a job
    for (body, why) in [
        (json!({ "mode": "dry", "delay_s": 10 }), "delay"),
        (json!({ "mode": "dry", "version": 99 }), "no such version"),
        (json!({ "mode": "replay" }), "replay"),
        (json!({ "version": 1 }), "version on a live job"),
    ] {
        let (s, v) = t.svc(M::POST, "/jobs/v1/functions/approver/invoke", Some(body)).await;
        assert!(s == 400 || s == 404, "{why}: {s} {v}");
    }
    t.deploy(json!({ "name": "plain", "source": "export default () => 1" })).await;
    let (s, v) = t.svc(M::POST, "/jobs/v1/functions/plain/invoke", Some(json!({ "mode": "dry" }))).await;
    assert_eq!(s, 400, "only an agent's function: {v}");

    // a live job: merged, its snapshot kept past the merge
    let (_, live) = t.svc(M::POST, "/jobs/v1/functions/approver/invoke?wait=60", Some(json!({ "payload": { "id": "c1" } }))).await;
    let live = t.ended(live["id"].as_str().unwrap()).await;
    assert_eq!(live["merge"]["status"], "merged", "{live}");
    assert_eq!(live["mode"], "live", "{live}");
    let live_run = live["run"].as_str().unwrap().to_string();
    let snap = t.snapshot(&live_run).await;
    assert_eq!(snap["mode"], "live", "{snap}");
    assert_eq!(snap["changes"][0]["before"]["status"], "new", "{snap}");
    assert_eq!(snap["changes"][0]["before"]["note"], "•••", "{snap}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{live_run}/changes"), None).await;
    assert_eq!((v["status"].as_str(), v["from_snapshot"].as_bool()), (Some("merged"), Some(true)), "{v}");
    assert_eq!(t.rows("select status from public.claims where id = 'c1'").await, json!([["approved"]]));

    // replayed at the same code: c1 put back as it was, the same change again
    let (s, rj) = t.svc(M::POST, "/jobs/v1/replay?wait=60", Some(json!({ "run": live_run }))).await;
    assert_eq!(s, 202, "{rj}");
    let rj = t.ended(rj["id"].as_str().unwrap()).await;
    assert_eq!((rj["status"].as_str(), rj["mode"].as_str()), (Some("succeeded"), Some("replay")), "{rj}");
    let again = rj["run"].as_str().unwrap().to_string();
    let snap = t.snapshot(&again).await;
    assert_eq!(snap["replay_of"], live_run, "{snap}");
    assert_eq!(snap["changes"][0]["after"]["status"], "approved", "{snap}");
    let (_, cmp) = t.svc(M::GET, &format!("/agents/v1/compare?a={live_run}&b={again}&ignore=note"), None).await;
    assert_eq!(cmp["same"], true, "{cmp}");
    // at new code: it denies instead
    t.deploy(json!({ "name": "approver", "agent": "clerk", "source": APPROVER.replace("'approved'", "'denied'") })).await;
    let (_, rj) = t.svc(M::POST, "/jobs/v1/replay?wait=60", Some(json!({ "run": live_run }))).await;
    let rj = t.ended(rj["id"].as_str().unwrap()).await;
    assert_eq!(rj["status"], "succeeded", "{rj}");
    let (_, cmp) = t.svc(M::GET, &format!("/agents/v1/compare?a={live_run}&b={}&ignore=note", rj["run"].as_str().unwrap()), None).await;
    assert_eq!(cmp["same"], false, "{cmp}");
    assert_eq!(cmp["rows"][0]["columns"], json!(["status"]), "{cmp}");
    let (s, v) = t.svc(M::POST, "/jobs/v1/replay", Some(json!({ "run": id }))).await;
    assert_eq!(s, 404, "the API dry run had no job: {v}");
    assert_eq!(t.rows("select status from public.claims where id = 'c1'").await, json!([["approved"]]), "replays merge nothing");

    // the eval runner: one case passes, one fails as it should
    let dir = data.join("evals");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("approver.toml"),
        r#"function = "approver"
ignore_columns = ["note"]

[[case]]
name = "denies a new claim"
payload = { id = "c2" }
repeat = 2

  [[case.expect]]
  status = "succeeded"

  [[case.expect]]
  changes = "claims"
  count = 1
  match = { status = "denied" }

  [[case.expect]]
  action = "email.send"
  match = { claim = "c2" }

  [[case.expect]]
  would = "merge"

  [[case.expect]]
  sql = "select status from public.claims where id = 'c2'"
  rows = [{ status = "denied" }]

[[case]]
name = "expects the wrong thing"
payload = { id = "c2" }
setup.sql = "update public.claims set amount = 1 where id = 'c2'"

  [[case.expect]]
  no_changes = "claims"
"#,
    )
    .unwrap();
    let suites = forkbase::evals::Suite::load(&[dir]).unwrap();
    let server = forkbase::evals::Server::new(&t.base, &t.service);
    let outcomes = forkbase::evals::run(&server, &suites, Duration::from_secs(120), |_| {}).await;
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes[0].ok(), "{:?}", outcomes[0]);
    assert_eq!(outcomes[0].passed, 2);
    assert!(!outcomes[1].ok());
    assert!(outcomes[1].failures[0].contains("no_changes claims"), "{:?}", outcomes[1]);
    assert!(forkbase::evals::junit(&outcomes).contains("failures=\"1\""));

    // no trial was heard of: no webhook carried one of their runs, nor their jobs' events
    let (_, l) = t.svc(M::GET, "/jobs/v1/jobs?limit=500", None).await;
    let trial_runs: Vec<String> = l["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j["mode"] != "live")
        .flat_map(|j| [j["run"].as_str().unwrap_or_default().to_string(), j["id"].as_str().unwrap_or_default().to_string()])
        .chain([id.clone()])
        .filter(|s| !s.is_empty())
        .collect();
    assert!(trial_runs.len() >= 7, "{trial_runs:?}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let heard = got.lock().unwrap().clone();
    assert!(heard.iter().any(|b| b.contains(&live_run)), "the live run was heard: {heard:?}");
    for x in &trial_runs {
        assert!(!heard.iter().any(|b| b.contains(x.as_str())), "{x} was heard: {heard:?}");
    }

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

fn matches(v: &Value, n: i64) -> bool {
    v.as_i64() == Some(n) || v.as_str() == Some(&n.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trials_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trials_on_chronos() {
    flow(DbMode::Chronos).await;
}
