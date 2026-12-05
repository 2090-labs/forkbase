//! What the dashboard's fixes need from the server, in both database modes: runs paged past 500 with `before`
//! (newest first, runs that share a millisecond neither skipped nor repeated), every run counted by status in
//! `/platform/v1/project`, and generated columns marked in `/platform/v1/tables` (read on Postgres and on the Chronos
//! engine's catalog alike).

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::Value;
use std::collections::HashSet;

struct T {
    base: String,
    http: reqwest::Client,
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
}

/// Every run of a status (or all), following `next` as `before`: the ids in order and how many pages it took.
async fn all_runs(t: &T, status: Option<&str>, limit: usize) -> (Vec<String>, usize) {
    let mut ids = vec![];
    let mut before: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut q = format!("/agents/v1/runs?limit={limit}");
        if let Some(s) = status {
            q.push_str(&format!("&status={s}"));
        }
        if let Some(b) = &before {
            q.push_str(&format!("&before={b}"));
        }
        let (s, v) = t.svc(M::GET, &q, None).await;
        assert_eq!(s, 200, "{v}");
        pages += 1;
        ids.extend(v["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()));
        match v["next"].as_str() {
            Some(n) => before = Some(n.to_string()),
            None => break,
        }
        assert!(pages < 1000, "paging never ended");
    }
    (ids, pages)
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
    let data = temp_dir("dashfix");
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let c = r.app.db.conn().await.unwrap();

    // 1,203 runs, made straight in the table: 600 merged (250 by policy), 600 rejected, 3 held; seven to a millisecond
    let mut vals = vec![];
    for i in 0..1203 {
        let (status, by) = match i {
            0..=599 => ("merged", if i < 250 { "'policy'" } else { "'link:ana'" }),
            600..=1199 => ("rejected", "'forkbase'"),
            _ => ("held", "null"),
        };
        let at = 1_700_000_000_000i64 + (i / 7) as i64;
        vals.push(format!(
            "('run_dash{i:05}', '{status}', 'w{i}', 'tok', 'hash{i}', {by}, {at}, {at}, {})",
            at + 3_600_000
        ));
    }
    for chunk in vals.chunks(200) {
        c.batch_execute(&format!(
            "insert into agents.runs (id, status, world, engine_token, token_hash, decided_by, created_at, updated_at, expires_at) values {}",
            chunk.join(", ")
        ))
        .await
        .unwrap();
    }

    // every run, a page of 500 at a time: none skipped, none twice, newest first
    let (ids, pages) = all_runs(&t, None, 500).await;
    assert_eq!((ids.len(), pages), (1203, 3));
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 1203, "a run listed twice");
    let mut sorted = ids.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(ids, sorted, "newest first, then by id");
    // small pages that split a millisecond
    let (ids, _) = all_runs(&t, Some("merged"), 3).await;
    assert_eq!(ids.len(), 600);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 600);
    // a page short of the limit is the last: no `next`
    let (s, v) = t.svc(M::GET, "/agents/v1/runs?status=held&limit=500", None).await;
    assert_eq!((s, v["runs"].as_array().unwrap().len(), v["next"].is_null()), (200, 3, true), "{v}");
    // a cursor that names no run
    assert_eq!(t.svc(M::GET, "/agents/v1/runs?before=nope", None).await.0, 400);

    // the counts, over every run
    let (s, p) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert_eq!(s, 200, "{p}");
    let runs = &p["counts"]["runs"];
    assert_eq!((runs["merged"].as_i64(), runs["rejected"].as_i64(), runs["held"].as_i64()), (Some(600), Some(600), Some(3)), "{p}");
    assert_eq!(runs["by_policy"].as_i64(), Some(250), "{p}");
    assert_eq!(p["counts"]["held"].as_i64(), Some(3));

    // a generated column is marked, so the table editor keeps it read-only
    c.batch_execute("create table public.boxes (id int primary key, w int, h int, area int generated always as (w * h) stored)")
        .await
        .unwrap();
    let (s, tb) = t.svc(M::GET, "/platform/v1/tables", None).await;
    assert_eq!(s, 200, "{tb}");
    let boxes = tb["tables"].as_array().unwrap().iter().find(|x| x["name"] == "boxes").cloned().unwrap_or_else(|| panic!("{tb}"));
    let marked: Vec<(&str, bool)> = boxes["columns"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap(), c["generated"] == true)).collect();
    assert_eq!(marked, [("id", false), ("w", false), ("h", false), ("area", true)]);

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dashboard_fixes_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dashboard_fixes_on_chronos() {
    flow(DbMode::Chronos).await;
}
