//! The run ledger and its OpenTelemetry export end to end, in both database modes: a run's steps (its start, its
//! SQL, its proposal, the hold, the approval, the undo) read back from `GET /runs/:id/ledger`, as JSON and as JSON
//! lines, a page at a time; who may read it; the counters on `/metrics`; and the same steps sent to an OTLP/HTTP
//! receiver as spans of one trace under the run's own `invoke_agent` span, with metrics beside them.

use crate::common::*;
use axum::body::Bytes;
use axum::http::HeaderMap;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Got = Arc<Mutex<Vec<(String, HeaderMap, Value)>>>;

/// An OTLP/HTTP receiver: every request's path, headers and JSON body.
async fn collector() -> (String, Got) {
    let got: Got = Arc::default();
    let g = got.clone();
    let take = move |path: &'static str| {
        let g = g.clone();
        axum::routing::post(move |h: HeaderMap, b: Bytes| {
            let g = g.clone();
            async move {
                g.lock().unwrap().push((path.to_string(), h, serde_json::from_slice(&b).unwrap_or(Value::Null)));
                "{}"
            }
        })
    };
    let app = axum::Router::new().route("/v1/traces", take("traces")).route("/v1/metrics", take("metrics"));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), got)
}

fn spans(got: &Got) -> Vec<Value> {
    got.lock()
        .unwrap()
        .iter()
        .filter(|(p, _, _)| p == "traces")
        .flat_map(|(_, _, b)| {
            b["resourceSpans"].as_array().cloned().unwrap_or_default().into_iter().flat_map(|r| {
                r["scopeSpans"].as_array().cloned().unwrap_or_default().into_iter().flat_map(|s| s["spans"].as_array().cloned().unwrap_or_default())
            })
        })
        .collect()
}

fn attr<'a>(span: &'a Value, key: &str) -> Option<&'a Value> {
    span["attributes"].as_array()?.iter().find(|a| a["key"] == key).map(|a| &a["value"])
}

async fn wait_for<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("waited 10 s for {what}");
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
    let data = temp_dir("observe");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 2\nmax_deletes = 0\n").unwrap();
    let (otlp, got) = collector().await;
    let cfg = config_with(
        mode,
        data.clone(),
        pg.as_ref().map(|p| p.url.clone()),
        Some("[observe]\nmetrics_every_s = 1\nservice_name = \"fb-test\"\n"),
        &[("FORKBASE_OTLP_ENDPOINT", &otlp), ("OTEL_EXPORTER_OTLP_HEADERS", "x-collector-key=k1")],
    );
    let r = forkbase::start(cfg).await.unwrap();
    let base = format!("http://{}/agents/v1", r.addr);
    let http = reqwest::Client::new();
    let svc = r.keys.service_role.clone();
    let call = |m: M, path: String, bearer: String, body: Option<Value>| {
        let (http, base, svc) = (http.clone(), base.clone(), svc.clone());
        async move {
            let mut q = http.request(m, format!("{base}{path}")).bearer_auth(&bearer);
            if bearer == svc {
                q = q.header("apikey", &svc);
            }
            if let Some(b) = body {
                q = q.json(&b);
            }
            let res = q.send().await.unwrap();
            let s = res.status().as_u16();
            let t = res.text().await.unwrap();
            (s, serde_json::from_str::<Value>(&t).unwrap_or(Value::String(t)))
        }
    };
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create table public.claims (id int primary key, status text not null, amount int not null); \
         insert into public.claims values (1, 'new', 100), (2, 'new', 9000)",
    )
    .await
    .unwrap();

    let (s, ag) = call(M::POST, "/agents".into(), svc.clone(), Some(json!({"name": "adjuster", "policy": "careful"}))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();

    // a run: its SQL (one fails), a held proposal, approved, undone
    let (s, run) = call(M::POST, "/runs".into(), cba.clone(), Some(json!({"intent": "close claim 2"}))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let cbr = run["token"].as_str().unwrap().to_string();
    let sql = |q: &str| json!({"sql": q});
    assert_eq!(call(M::POST, format!("/runs/{id}/sql"), cbr.clone(), Some(sql("select count(*) from claims"))).await.0, 200);
    assert_ne!(call(M::POST, format!("/runs/{id}/sql"), cbr.clone(), Some(sql("select nope from claims"))).await.0, 200);
    let (s, q) = call(M::POST, format!("/runs/{id}/sql"), cbr.clone(), Some(json!({"sql": "delete from claims where id = $1", "params": [2]}))).await;
    assert_eq!(s, 200, "{q}");
    let (s, pr) = call(M::POST, format!("/runs/{id}/propose"), cbr.clone(), None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    let (s, ap) = call(M::POST, format!("/runs/{id}/approve"), svc.clone(), None).await;
    assert_eq!((s, ap["status"].as_str()), (200, Some("merged")), "{ap}");
    let (s, u) = call(M::POST, format!("/runs/{id}/undo"), svc.clone(), None).await;
    assert_eq!((s, u["status"].as_str()), (200, Some("undone")), "{u}");

    // the ledger: every step, oldest first, each with a line a person reads
    let (s, l) = call(M::GET, format!("/runs/{id}/ledger"), cba.clone(), None).await;
    assert_eq!(s, 200, "{l}");
    let entries = l["entries"].as_array().unwrap().clone();
    let kinds: Vec<&str> = entries.iter().filter_map(|e| e["kind"].as_str()).collect();
    assert_eq!(kinds, ["run.created", "sql", "sql", "sql", "run.proposed", "run.held", "run.merged", "run.undone"], "{l}");
    assert!(l["next"].is_null(), "{l}");
    let first_sql = &entries[1];
    assert_eq!((first_sql["status"].as_str(), first_sql["detail"]["sql"].as_str()), (Some("ok"), Some("select count(*) from claims")));
    assert_eq!(first_sql["actor"], format!("run:{id}"));
    assert!(first_sql["duration_ms"].is_number(), "{first_sql}");
    assert_eq!(entries[2]["status"], "error", "{}", entries[2]);
    assert!(entries[2]["detail"]["error"].as_str().unwrap().contains("nope"), "{}", entries[2]);
    assert_eq!(entries[3]["detail"]["rows"], 1, "{}", entries[3]);
    assert!(entries[5]["summary"].as_str().unwrap().starts_with("Held for a person"), "{}", entries[5]);
    assert_eq!(entries[6]["summary"], "Merged 1 rows, approved by service");
    for e in &entries {
        assert_eq!(e["run_id"], id.as_str());
    }

    // a page at a time
    let (s, p1) = call(M::GET, format!("/runs/{id}/ledger?limit=3"), cba.clone(), None).await;
    assert_eq!((s, p1["entries"].as_array().unwrap().len()), (200, 3), "{p1}");
    let after = p1["next"].as_str().unwrap().to_string();
    assert_eq!(after, entries[2]["id"].as_str().unwrap());
    let (_, p2) = call(M::GET, format!("/runs/{id}/ledger?after={after}"), cba.clone(), None).await;
    let rest: Vec<&str> = p2["entries"].as_array().unwrap().iter().filter_map(|e| e["kind"].as_str()).collect();
    assert_eq!(rest, &kinds[3..], "{p2}");
    assert_eq!(call(M::GET, format!("/runs/{id}/ledger?after=nope"), cba.clone(), None).await.0, 400);

    // as JSON lines
    let res = http
        .get(format!("{base}/runs/{id}/ledger?format=jsonl"))
        .header("apikey", &svc)
        .bearer_auth(&svc)
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "application/x-ndjson");
    let text = res.text().await.unwrap();
    let lines: Vec<Value> = text.lines().map(|x| serde_json::from_str(x).unwrap()).collect();
    assert_eq!(lines.len(), entries.len());

    // who may read it: the run itself and its agent, not another agent
    assert_eq!(call(M::GET, format!("/runs/{id}/ledger"), cbr.clone(), None).await.0, 200);
    let (_, other) = call(M::POST, "/agents".into(), svc.clone(), Some(json!({"name": "other"}))).await;
    assert_eq!(call(M::GET, format!("/runs/{id}/ledger"), other["token"].as_str().unwrap().to_string(), None).await.0, 404);

    // the counters
    let m = http.get(format!("http://{}/metrics", r.addr)).send().await.unwrap().text().await.unwrap();
    assert!(m.contains("forkbase_ledger_entries_total{kind=\"sql\",status=\"ok\"} 2"), "{m}");
    assert!(m.contains("forkbase_ledger_entries_total{kind=\"sql\",status=\"error\"} 1"), "{m}");
    assert!(m.contains("forkbase_runs_total{outcome=\"merged\"} 1"), "{m}");
    assert!(m.contains("forkbase_agent_tool_duration_seconds_count{tool=\"run_sql\"} 3"), "{m}");
    assert!(m.contains("forkbase_ledger_dropped_total 0"), "{m}");

    // OpenTelemetry: the steps as spans of one trace, under the run's own span, sent once it merged
    wait_for("the run's invoke_agent span", || spans(&got).iter().any(|s| s["name"] == "invoke_agent adjuster")).await;
    wait_for("the metrics export", || got.lock().unwrap().iter().any(|(p, _, _)| p == "metrics")).await;
    let all = spans(&got);
    let root = all.iter().find(|s| s["name"] == "invoke_agent adjuster").unwrap();
    let trace = root["traceId"].as_str().unwrap();
    assert_eq!((trace.len(), root["spanId"].as_str().unwrap().len()), (32, 16));
    assert_eq!(attr(root, "gen_ai.operation.name").unwrap()["stringValue"], "invoke_agent");
    assert_eq!(attr(root, "forkbase.run.outcome").unwrap()["stringValue"], "merged");
    assert_eq!(attr(root, "forkbase.run.intent").unwrap()["stringValue"], "close claim 2");
    let tools: Vec<&Value> = all.iter().filter(|s| s["name"] == "execute_tool run_sql").collect();
    assert_eq!(tools.len(), 3, "{all:?}");
    for s in &tools {
        assert_eq!((s["traceId"].as_str(), s["parentSpanId"].as_str()), (Some(trace), root["spanId"].as_str()));
        assert_eq!(attr(s, "gen_ai.tool.name").unwrap()["stringValue"], "run_sql");
        assert!(attr(s, "db.query.text").is_some(), "{s}");
    }
    assert_eq!(tools.iter().filter(|s| s["status"]["code"] == 2).count(), 1);
    let (_, h, b) = got.lock().unwrap().iter().find(|(p, _, _)| p == "traces").cloned().unwrap();
    assert_eq!(h["x-collector-key"], "k1");
    let service = b["resourceSpans"][0]["resource"]["attributes"].as_array().unwrap().iter().find(|a| a["key"] == "service.name").cloned().unwrap();
    assert_eq!(service["value"]["stringValue"], "fb-test");
    let (_, _, mb) = got.lock().unwrap().iter().find(|(p, _, _)| p == "metrics").cloned().unwrap();
    let names: Vec<&str> =
        mb["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
    assert!(names.contains(&"forkbase.ledger.entries") && names.contains(&"forkbase.agent.tool.duration"), "{names:?}");

    // the ledger outlives a restart
    r.stop().await;
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let (_, l2) = {
        let res = reqwest::Client::new()
            .get(format!("http://{}/agents/v1/runs/{id}/ledger", r.addr))
            .header("apikey", &r.keys.service_role)
            .bearer_auth(&r.keys.service_role)
            .send()
            .await
            .unwrap();
        (res.status().as_u16(), res.json::<Value>().await.unwrap())
    };
    assert_eq!(l2["entries"].as_array().unwrap().len(), entries.len(), "{l2}");
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observe_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observe_on_chronos() {
    flow(DbMode::Chronos).await;
}
