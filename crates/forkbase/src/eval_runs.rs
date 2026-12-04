//! Eval suites kept on the server and run there, for the dashboard's Evals pages (`/evals/v1`, service key or a
//! member's key: see `team`).
//!
//! - A **suite** is the same TOML file `forkbase eval` reads, saved by name (`PUT /suites/:name`, or `forkbase eval
//!   --push`) and checked when saved.
//! - A **run** of a suite (`POST /suites/:name/runs {version?}`) runs its cases one at a time on this server, through
//!   its own API with the service key, exactly as `forkbase eval` does: each case's repeats are trials in worlds of
//!   their own that never merge or send anything. Every case's result is kept: its status, what failed, the trials it
//!   made and what their model calls cost. A suite's `max_cost_usd` stops it starting more cases; `POST
//!   /runs/:id/stop` stops it after the case in progress. A run whose server stopped is shown `interrupted`.
//! - **Compare** (`GET /compare?a=&b=`) puts two runs side by side, case by case: each one's status, and whether the
//!   first trials of the two changed the same rows, queued the same effects and got the same verdict
//!   (`/agents/v1/compare`), with the cost and time each took.

use crate::App;
use crate::evals::{self, Server, Suite};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

const PREFIX: &str = "/evals/v1";
/// How often a running run says it is alive, and how long after the last time it counts as cut short.
const BEAT: Duration = Duration::from_secs(15);
const STALE_MS: i64 = 90_000;
/// The longest one run of a case may take.
const CASE_TIMEOUT: Duration = Duration::from_secs(300);
/// The most of a suite's file kept.
const BODY_MAX: usize = 256 * 1024;

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/suites"), get(suites))
        .route(&format!("{PREFIX}/suites/{{name}}"), get(suite).put(save).delete(remove))
        .route(&format!("{PREFIX}/suites/{{name}}/runs"), post(start))
        .route(&format!("{PREFIX}/runs"), get(runs))
        .route(&format!("{PREFIX}/runs/{{id}}"), get(one_run))
        .route(&format!("{PREFIX}/runs/{{id}}/stop"), post(stop))
        .route(&format!("{PREFIX}/compare"), get(compare))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

async fn service(app: &App, h: &HeaderMap) -> Res<()> {
    match app.auth.caller(h).await?.role {
        Role::Service => Ok(()),
        _ => Err(Fail::forbidden("evals need the service_role key or a member key")),
    }
}

fn member_email(h: &HeaderMap) -> Option<String> {
    h.get(fb_core::MEMBER_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|m| m["email"].as_str().map(String::from))
}

fn body(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body is not JSON: {e}")))
}

fn valid_name(n: &str) -> Res<()> {
    if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(Fail::bad("a suite's name is 1 to 64 letters, digits, _ and -"));
    }
    Ok(())
}

fn parse(name: &str, text: &str) -> Res<Suite> {
    Suite::parse(std::path::Path::new(&format!("{name}.toml")), text).map_err(Fail::bad)
}

fn usd(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}

fn micros(usd: f64) -> i64 {
    (usd * 1_000_000.0).round() as i64
}

/// A run's status as shown: `interrupted` when it says running but its server stopped working on it.
fn shown_status(status: &str, alive_at: i64) -> &str {
    if matches!(status, "running" | "stopping") && alive_at < now_ms() - STALE_MS { "interrupted" } else { status }
}

const RUN_COLS: &str =
    "id, suite, function, version, status, total, passed, failed, skipped, cost_micros, error, started_by, started_at, alive_at, ended_at";

fn run_json(r: &fb_db::tokio_postgres::Row) -> Value {
    let status: String = r.get(4);
    let alive: i64 = r.get(13);
    json!({
        "id": r.get::<_, String>(0),
        "suite": r.get::<_, String>(1),
        "function": r.get::<_, String>(2),
        "version": r.get::<_, Option<i32>>(3),
        "status": shown_status(&status, alive),
        "total": r.get::<_, i32>(5),
        "passed": r.get::<_, i32>(6),
        "failed": r.get::<_, i32>(7),
        "skipped": r.get::<_, i32>(8),
        "cost_usd": usd(r.get(9)),
        "error": r.get::<_, Option<String>>(10),
        "started_by": r.get::<_, Option<String>>(11),
        "started_at": r.get::<_, i64>(12),
        "ended_at": r.get::<_, Option<i64>>(14),
    })
}

fn result_json(r: &fb_db::tokio_postgres::Row) -> Value {
    let list = |i: usize| serde_json::from_str::<Value>(&r.get::<_, String>(i)).unwrap_or(json!([]));
    json!({
        "idx": r.get::<_, i32>(0),
        "name": r.get::<_, String>(1),
        "status": r.get::<_, String>(2),
        "passed": r.get::<_, i32>(3),
        "repeats": r.get::<_, i32>(4),
        "failures": list(5),
        "jobs": list(6),
        "runs": list(7),
        "cost_usd": usd(r.get(8)),
        "seconds": r.get::<_, i64>(9) as f64 / 1000.0,
    })
}

const RESULT_COLS: &str = "idx, name, status, passed, repeats, failures, jobs, runs, cost_micros, millis";

async fn suites(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    let mut out = vec![];
    for r in c.query("select name, function, cases, updated_by, updated_at from evals.suites order by name", &[]).await? {
        let name: String = r.get(0);
        let recent: Vec<Value> = c
            .query(&format!("select {RUN_COLS} from evals.runs where suite = $1 order by started_at desc, id desc limit 12"), &[&name])
            .await?
            .iter()
            .map(run_json)
            .collect();
        out.push(json!({
            "name": name,
            "function": r.get::<_, String>(1),
            "cases": r.get::<_, i32>(2),
            "updated_by": r.get::<_, Option<String>>(3),
            "updated_at": r.get::<_, i64>(4),
            "runs": recent,
        }));
    }
    Ok(Json(json!({ "suites": out })))
}

async fn load(app: &App, name: &str) -> Res<(Value, String)> {
    let c = app.db.conn().await?;
    let rows = c.query("select name, function, cases, body, updated_by, created_at, updated_at from evals.suites where name = $1", &[&name]).await?;
    let r = rows.first().ok_or_else(|| Fail::not_found(format!("no eval suite {name}")))?;
    let text: String = r.get(3);
    Ok((
        json!({
            "name": r.get::<_, String>(0),
            "function": r.get::<_, String>(1),
            "cases": r.get::<_, i32>(2),
            "body": text,
            "updated_by": r.get::<_, Option<String>>(4),
            "created_at": r.get::<_, i64>(5),
            "updated_at": r.get::<_, i64>(6),
        }),
        text,
    ))
}

async fn suite(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let (mut v, text) = load(&app, &name).await?;
    if let Ok(s) = parse(&name, &text) {
        v["max_cost_usd"] = json!(s.max_cost_usd);
        v["case_list"] = Value::Array(
            s.cases
                .iter()
                .map(|c| json!({ "name": c.name, "repeat": c.repeat, "payload": c.payload, "expect": c.expect }))
                .collect(),
        );
    }
    let c = app.db.conn().await?;
    let runs: Vec<Value> = c
        .query(&format!("select {RUN_COLS} from evals.runs where suite = $1 order by started_at desc, id desc limit 100"), &[&name])
        .await?
        .iter()
        .map(run_json)
        .collect();
    v["runs"] = Value::Array(runs);
    Ok(Json(v))
}

/// `PUT /suites/:name {body}`: saves a suite (its TOML), checked first.
async fn save(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    valid_name(&name)?;
    let req = body(&b)?;
    let text = req["body"].as_str().ok_or_else(|| Fail::bad("body: the suite's TOML"))?;
    if text.len() > BODY_MAX {
        return Err(Fail::bad(format!("a suite is at most {} KB", BODY_MAX / 1024)));
    }
    let s = parse(&name, text)?;
    let by = member_email(&h);
    let now = now_ms();
    let c = app.db.conn().await?;
    let n = c
        .execute(
            "update evals.suites set function = $2, body = $3, cases = $4, updated_by = $5, updated_at = $6 where name = $1",
            &[&name, &s.function, &text, &(s.cases.len() as i32), &by, &now],
        )
        .await?;
    let created = n == 0;
    if created {
        c.execute(
            "insert into evals.suites (name, function, body, cases, updated_by, created_at, updated_at) values ($1, $2, $3, $4, $5, $6, $6)",
            &[&name, &s.function, &text, &(s.cases.len() as i32), &by, &now],
        )
        .await?;
    }
    let out = json!({ "name": name, "function": s.function, "cases": s.cases.len(), "created": created });
    Ok((if created { StatusCode::CREATED } else { StatusCode::OK }, Json(out)).into_response())
}

/// `DELETE /suites/:name`: the suite and its runs.
async fn remove(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    if c.execute("delete from evals.suites where name = $1", &[&name]).await? == 0 {
        return Err(Fail::not_found(format!("no eval suite {name}")));
    }
    let ids: Vec<String> = c.query("select id from evals.runs where suite = $1", &[&name]).await?.iter().map(|r| r.get(0)).collect();
    for id in ids {
        c.execute("delete from evals.results where eval_run = $1", &[&id]).await?;
    }
    c.execute("delete from evals.runs where suite = $1", &[&name]).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /suites/:name/runs {version?}`: starts a run of the suite; answers at once with it (status `running`).
async fn start(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    if app.agents.is_none() {
        return Err(Fail::conflict("evals run agents' trials: turn agents on (a Chronos engine) first"));
    }
    let req = body(&b)?;
    let version = match &req["version"] {
        Value::Null => None,
        v => Some(v.as_i64().filter(|v| (1..=i32::MAX as i64).contains(v)).ok_or_else(|| Fail::bad("version: a version number of the function"))?),
    };
    let (_, text) = load(&app, &name).await?;
    let s = parse(&name, &text)?;
    let id = fb_core::id("ev_");
    let now = now_ms();
    let by = member_email(&h);
    let c = app.db.conn().await?;
    c.execute(
        "insert into evals.runs (id, suite, function, version, body, status, total, passed, failed, skipped, cost_micros, started_by, started_at, alive_at) \
         values ($1, $2, $3, $4, $5, 'running', $6, 0, 0, 0, 0, $7, $8, $8)",
        &[&id, &name, &s.function, &version.map(|v| v as i32), &text, &(s.cases.len() as i32), &by, &now],
    )
    .await?;
    for (i, case) in s.cases.iter().enumerate() {
        c.execute(
            "insert into evals.results (eval_run, idx, name, status, passed, repeats, failures, jobs, runs, cost_micros, millis) \
             values ($1, $2, $3, 'pending', 0, $4, '[]', '[]', '[]', 0, 0)",
            &[&id, &(i as i32), &case.name, &(case.repeat as i32)],
        )
        .await?;
    }
    drop(c);
    let runner = app.clone();
    let rid = id.clone();
    tokio::spawn(async move {
        if let Err(e) = work(&runner, &rid, s, version).await {
            tracing::warn!(eval_run = %rid, "an eval run: {}", e.message);
            if let Ok(c) = runner.db.conn().await {
                let _ = c
                    .execute(
                        "update evals.runs set status = 'error', error = $2, ended_at = $3 where id = $1 and status in ('running', 'stopping')",
                        &[&rid, &e.message, &now_ms()],
                    )
                    .await;
            }
        }
    });
    let c = app.db.conn().await?;
    let row = c.query_one(&format!("select {RUN_COLS} from evals.runs where id = $1"), &[&id]).await?;
    Ok((StatusCode::ACCEPTED, Json(run_json(&row))).into_response())
}

/// Runs a suite's cases in order, keeping each one's result as it ends.
async fn work(app: &App, id: &str, suite: Suite, version: Option<i64>) -> Res<()> {
    let server = Server::new(&app.self_url, &app.service_key);
    // say it is alive while it works
    let beat = {
        let db = app.db.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(BEAT).await;
                if let Ok(c) = db.conn().await {
                    let _ = c.execute("update evals.runs set alive_at = $2 where id = $1", &[&id, &now_ms()]).await;
                }
            }
        })
    };
    let out = cases(app, id, &server, &suite, version).await;
    beat.abort();
    out
}

async fn cases(app: &App, id: &str, server: &Server, suite: &Suite, version: Option<i64>) -> Res<()> {
    let mut spent = 0.0;
    let (mut passed, mut failed, mut skipped) = (0i32, 0i32, 0i32);
    let mut stopped: Option<String> = None;
    for (i, case) in suite.cases.iter().enumerate() {
        let c = app.db.conn().await?;
        if stopped.is_none() {
            let st: String = c.query_one("select status from evals.runs where id = $1", &[&id]).await?.get(0);
            if st == "stopping" {
                stopped = Some("stopped".into());
            } else if suite.max_cost_usd.is_some_and(|m| spent >= m) {
                stopped = Some(format!("its max_cost_usd (${}) was spent", suite.max_cost_usd.unwrap_or_default()));
            }
        }
        if stopped.is_some() {
            skipped += 1;
            c.execute("update evals.results set status = 'skipped' where eval_run = $1 and idx = $2", &[&id, &(i as i32)]).await?;
            c.execute("update evals.runs set skipped = $2 where id = $1", &[&id, &skipped]).await?;
            continue;
        }
        c.execute("update evals.results set status = 'running' where eval_run = $1 and idx = $2", &[&id, &(i as i32)]).await?;
        drop(c);
        let o = evals::run_case(server, suite, case, CASE_TIMEOUT, version).await;
        spent += o.cost_usd;
        let ok = o.ok();
        if ok {
            passed += 1;
        } else {
            failed += 1;
        }
        let c = app.db.conn().await?;
        c.execute(
            "update evals.results set status = $3, passed = $4, failures = $5, jobs = $6, runs = $7, cost_micros = $8, millis = $9 \
             where eval_run = $1 and idx = $2",
            &[
                &id,
                &(i as i32),
                &if ok { "passed" } else { "failed" },
                &(o.passed as i32),
                &json!(o.failures).to_string(),
                &json!(o.jobs).to_string(),
                &json!(o.run_ids).to_string(),
                &micros(o.cost_usd),
                &((o.seconds * 1000.0) as i64),
            ],
        )
        .await?;
        c.execute(
            "update evals.runs set passed = $2, failed = $3, cost_micros = $4, alive_at = $5 where id = $1",
            &[&id, &passed, &failed, &micros(spent), &now_ms()],
        )
        .await?;
    }
    let status = if stopped.is_some() {
        "stopped"
    } else if failed == 0 {
        "passed"
    } else {
        "failed"
    };
    let c = app.db.conn().await?;
    c.execute(
        "update evals.runs set status = $2, error = $3, ended_at = $4 where id = $1",
        &[&id, &status, &stopped.filter(|s| s != "stopped"), &now_ms()],
    )
    .await?;
    Ok(())
}

async fn runs(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let limit = q.get("limit").and_then(|l| l.parse::<i64>().ok()).unwrap_or(50).clamp(1, 500);
    let c = app.db.conn().await?;
    let rows = match q.get("suite") {
        Some(s) => {
            c.query(&format!("select {RUN_COLS} from evals.runs where suite = $1 order by started_at desc, id desc limit {limit}"), &[s]).await?
        }
        None => c.query(&format!("select {RUN_COLS} from evals.runs order by started_at desc, id desc limit {limit}"), &[]).await?,
    };
    Ok(Json(json!({ "runs": rows.iter().map(run_json).collect::<Vec<_>>() })))
}

async fn run_with_results(app: &App, id: &str) -> Res<Value> {
    let c = app.db.conn().await?;
    let rows = c.query(&format!("select {RUN_COLS} from evals.runs where id = $1"), &[&id]).await?;
    let r = rows.first().ok_or_else(|| Fail::not_found(format!("no eval run {id}")))?;
    let mut v = run_json(r);
    let results: Vec<Value> =
        c.query(&format!("select {RESULT_COLS} from evals.results where eval_run = $1 order by idx"), &[&id]).await?.iter().map(result_json).collect();
    v["results"] = Value::Array(results);
    Ok(v)
}

async fn one_run(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(run_with_results(&app, &id).await?))
}

/// `POST /runs/:id/stop`: no more cases start; the one in progress ends first.
async fn stop(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    let n = c.execute("update evals.runs set status = 'stopping' where id = $1 and status = 'running' and alive_at >= $2", &[&id, &(now_ms() - STALE_MS)]).await?;
    if n == 0 {
        let rows = c.query("select status, alive_at from evals.runs where id = $1", &[&id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no eval run {id}")))?;
        let st: String = r.get(0);
        return Err(Fail::conflict(format!("eval run {id} is {}", shown_status(&st, r.get(1)))));
    }
    Ok(Json(json!({ "id": id, "status": "stopping" })))
}

/// One side of a compared case.
fn side(r: Option<&Value>) -> Value {
    match r {
        None => Value::Null,
        Some(r) => json!({
            "status": r["status"], "passed": r["passed"], "repeats": r["repeats"], "failures": r["failures"],
            "cost_usd": r["cost_usd"], "seconds": r["seconds"], "runs": r["runs"],
        }),
    }
}

/// `GET /compare?a=&b=&ignore=`: two eval runs, case by case (matched by name).
async fn compare(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let (Some(a_id), Some(b_id)) = (q.get("a"), q.get("b")) else {
        return Err(Fail::bad("a and b: the two eval runs"));
    };
    let a = run_with_results(&app, a_id).await?;
    let b = run_with_results(&app, b_id).await?;
    // columns left out: the query's, else the suite's own (as of run b)
    let mut ignore: Vec<String> = q.get("ignore").map(|s| s.split(',').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default();
    if ignore.is_empty() {
        let c = app.db.conn().await?;
        if let Some(r) = c.query("select suite, body from evals.runs where id = $1", &[b_id]).await?.first()
            && let Ok(s) = parse(&r.get::<_, String>(0), &r.get::<_, String>(1))
        {
            ignore = s.ignore_columns;
        }
    }
    let empty = vec![];
    let ra = a["results"].as_array().unwrap_or(&empty);
    let rb = b["results"].as_array().unwrap_or(&empty);
    let mut names: Vec<String> = rb.iter().filter_map(|r| r["name"].as_str().map(String::from)).collect();
    for r in ra {
        if let Some(n) = r["name"].as_str()
            && !names.iter().any(|x| x == n)
        {
            names.push(n.to_string());
        }
    }
    let server = Server::new(&app.self_url, &app.service_key);
    let (mut fixed, mut broken, mut changed) = (0, 0, 0);
    let mut cases = vec![];
    for n in &names {
        let x = ra.iter().find(|r| r["name"] == n.as_str());
        let y = rb.iter().find(|r| r["name"] == n.as_str());
        let (sa, sb) = (x.and_then(|r| r["status"].as_str()), y.and_then(|r| r["status"].as_str()));
        if sa == Some("failed") && sb == Some("passed") {
            fixed += 1;
        }
        if sa == Some("passed") && sb == Some("failed") {
            broken += 1;
        }
        // the first trial of each, compared: rows, effects, verdict
        let first = |r: Option<&Value>| r.and_then(|r| r["runs"][0].as_str()).map(String::from);
        let outcome = match (first(x), first(y)) {
            (Some(ra), Some(rb)) => {
                let path = format!("/agents/v1/compare?a={ra}&b={rb}&ignore={}", ignore.join(","));
                server.call(reqwest::Method::GET, &path, None).await.unwrap_or_else(|e| json!({ "error": e }))
            }
            _ => Value::Null,
        };
        let same = outcome["same"].as_bool();
        if same == Some(false) {
            changed += 1;
        }
        let num = |r: Option<&Value>, k: &str| r.and_then(|r| r[k].as_f64());
        let delta = |k: &str| match (num(x, k), num(y, k)) {
            (Some(p), Some(q)) => json!(q - p),
            _ => Value::Null,
        };
        cases.push(json!({
            "name": n,
            "a": side(x),
            "b": side(y),
            "same_status": sa == sb,
            "same_outcome": same,
            "outcome": outcome,
            "cost_delta_usd": delta("cost_usd"),
            "seconds_delta": delta("seconds"),
        }));
    }
    let strip = |mut v: Value| {
        if let Value::Object(m) = &mut v {
            m.remove("results");
        }
        v
    };
    Ok(Json(json!({
        "a": strip(a),
        "b": strip(b),
        "ignore": ignore,
        "summary": { "cases": names.len(), "fixed": fixed, "broken": broken, "changed_outcomes": changed },
        "cases": cases,
    })))
}
