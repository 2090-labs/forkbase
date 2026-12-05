//! What the dashboard's version graph reads from the server instead of guessing, in both database modes: a project's
//! `created_at`, and each run's `mode` and `held_at`, `merged_at` and `undone_at` (from its events), in the list of runs
//! and on one run. A branch's `merged_at`, a merged migration's `merged_from` and `applied_by`, and deleted branches
//! are covered by `ops_more::branches`.

use crate::common::*;
use fb_core::DbMode;
use serde_json::Value;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn ok(&self, path: &str) -> Value {
        let res = self.http.get(format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service).send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        let v = serde_json::from_str(&t).unwrap_or(Value::String(t));
        assert_eq!(s, 200, "{path}: {v}");
        v
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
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
    let before = now_ms();
    let data = temp_dir("vgraph");
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let c = r.app.db.conn().await.unwrap();

    // the project: made just now (Postgres's clock and ours may differ a little)
    let p = t.ok("/platform/v1/project").await;
    let made = p["created_at"].as_i64().unwrap_or_else(|| panic!("no created_at: {p}"));
    assert!((before - 60_000..=now_ms() + 60_000).contains(&made), "created_at {made}, started at {before}");

    // four runs: merged, then merged again and undone (the last of each counts), held twice (the first counts), open;
    // the held one is a trial
    let at = 1_700_000_000_000i64;
    let runs = [("run_vg_merged", "merged"), ("run_vg_undone", "undone"), ("run_vg_held", "held"), ("run_vg_open", "open")];
    for (i, (id, status)) in runs.iter().enumerate() {
        c.execute(
            "insert into agents.runs (id, status, world, engine_token, token_hash, created_at, updated_at, expires_at) \
             values ($1, $2, $3, 'tok', $4, $5, $5, $6)",
            &[id, status, &format!("w{i}"), &format!("hash{i}"), &at, &(at + 3_600_000)],
        )
        .await
        .unwrap();
    }
    c.execute("insert into agents.trials (run_id, mode, created_at) values ('run_vg_held', 'dry', $1)", &[&at]).await.unwrap();
    let events = [
        ("run_vg_merged", "run.created", 0),
        ("run_vg_merged", "run.merged", 500),
        ("run_vg_undone", "run.merged", 100),
        ("run_vg_undone", "run.merged", 200),
        ("run_vg_undone", "run.undone", 900),
        ("run_vg_held", "run.held", 300),
        ("run_vg_held", "run.held", 400),
        ("run_vg_open", "run.created", 0),
    ];
    for (i, (run, ty, dt)) in events.iter().enumerate() {
        c.execute(
            "insert into agents.events (id, type, run_id, payload, created_at) values ($1, $2, $3, '{}', $4)",
            &[&format!("ev_vg{i}"), ty, run, &(at + dt)],
        )
        .await
        .unwrap();
    }

    let want = |id: &str| -> (&str, Option<i64>, Option<i64>, Option<i64>) {
        match id {
            "run_vg_merged" => ("live", None, Some(at + 500), None),
            "run_vg_undone" => ("live", None, Some(at + 200), Some(at + 900)),
            "run_vg_held" => ("dry", Some(at + 300), None, None),
            _ => ("live", None, None, None),
        }
    };
    let got = |v: &Value| (v["mode"].as_str().unwrap_or("?").to_string(), v["held_at"].as_i64(), v["merged_at"].as_i64(), v["undone_at"].as_i64());
    let list = t.ok("/agents/v1/runs?limit=10").await;
    let listed = list["runs"].as_array().unwrap();
    assert_eq!(listed.len(), 4, "{list}");
    for v in listed {
        let id = v["id"].as_str().unwrap();
        let (m, h, g, u) = want(id);
        assert_eq!(got(v), (m.to_string(), h, g, u), "{id} in the list: {v}");
        for k in ["held_at", "merged_at", "undone_at"] {
            assert!(v.get(k).is_some(), "{id}: {k} is there, null when unknown");
        }
        let one = t.ok(&format!("/agents/v1/runs/{id}")).await;
        assert_eq!(got(&one), (m.to_string(), h, g, u), "{id} alone: {one}");
    }

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn version_graph_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn version_graph_on_chronos() {
    flow(DbMode::Chronos).await;
}
