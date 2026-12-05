//! The `/jobs/v1` routes. Everything takes the service key, but `/self`, which takes a running job's `fbj_` token.

use crate::{Fail, Jobs, Res, now_ms};
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

/// The largest deploy body read: room for 5 MB of files escaped as JSON. Past it, 413.
const DEPLOY_BODY_MAX: usize = 8 * 1024 * 1024;

pub fn router(j: Jobs) -> Router {
    let p = crate::PREFIX;
    Router::new()
        .route(&format!("{p}/runtimes"), get(runtimes))
        // a deploy's files may be 5 MB (checked in `deploy`, with its own error), more as JSON: past axum's 2 MB
        .route(&format!("{p}/functions"), post(deploy).layer(DefaultBodyLimit::max(DEPLOY_BODY_MAX)).get(list_functions))
        .route(&format!("{p}/functions/{{name}}"), get(get_function).patch(patch_function).delete(delete_function))
        .route(&format!("{p}/functions/{{name}}/invoke"), post(invoke))
        .route(&format!("{p}/jobs"), get(list_jobs))
        .route(&format!("{p}/replay"), post(replay))
        .route(&format!("{p}/jobs/{{id}}"), get(get_job))
        .route(&format!("{p}/jobs/{{id}}/cancel"), post(cancel))
        .route(&format!("{p}/jobs/{{id}}/retry"), post(retry))
        .route(&format!("{p}/schedules"), post(create_schedule).get(list_schedules))
        .route(&format!("{p}/schedules/{{id}}"), get(get_schedule).patch(patch_schedule).delete(delete_schedule))
        .route(&format!("{p}/schedules/{{id}}/run"), post(run_schedule))
        .route(&format!("{p}/triggers"), post(create_trigger).get(list_triggers))
        .route(&format!("{p}/triggers/{{id}}"), axum::routing::patch(patch_trigger).delete(delete_trigger))
        .route(&format!("{p}/self"), get(me))
        .route(&format!("{p}/self/steps/{{name}}"), get(get_step).put(put_step))
        .with_state(j)
}

type Out = Result<Response, Fail>;

fn ok(v: Value) -> Out {
    Ok(Json(v).into_response())
}

fn made(v: Value) -> Out {
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

fn body(b: &axum::body::Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))
}

async fn runtimes(State(j): State<Jobs>, h: HeaderMap) -> Out {
    j.service(&h).await?;
    let show = |name: &str| match j.runtime(name) {
        Some(r) => json!({ "bin": r.bin.display().to_string(), "version": r.version }),
        None => Value::Null,
    };
    ok(json!({ "node": show("node"), "python": show("python"), "worker": j.cfg().enabled, "workers": j.cfg().workers }))
}

async fn deploy(State(j): State<Jobs>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    let (is_new, v) = j.deploy(&body(&b)?).await?;
    if is_new { made(v) } else { ok(v) }
}

async fn list_functions(State(j): State<Jobs>, h: HeaderMap) -> Out {
    j.service(&h).await?;
    ok(j.list_functions().await?)
}

async fn get_function(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    j.service(&h).await?;
    let f = j.function(&name).await?;
    let version = match q.get("version") {
        Some(v) => Some(v.parse::<i32>().map_err(|_| Fail::bad("version: a number"))?),
        None => None,
    };
    let (files, entry, v) = j.files(&f, version).await?;
    let mut out = j.show_function(&f);
    out["connections"] = json!(j.connections().bindings(&f.name).await?);
    out["files"] = Value::Object(files);
    out["shown_version"] = json!(v);
    out["shown_entry"] = json!(entry);
    ok(out)
}

async fn patch_function(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    let mut req = body(&b)?;
    if !req["files"].is_null() || !req["source"].is_null() {
        return Err(Fail::bad("code changes are a deploy: POST /functions"));
    }
    req["name"] = json!(name);
    j.function(&name).await?;
    let (_, v) = j.deploy(&req).await?;
    ok(v)
}

async fn delete_function(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.delete_function(&name).await?)
}

/// `POST /functions/:name/invoke` `{payload, delay_s | run_at, idempotency_key}`; `?wait=<seconds>` (up to 60)
/// answers once the job has ended, or with it as it is then. With `mode` dry or eval (`setup`, `checks`, `version`),
/// the job is a trial: it works in a world that never merges (see `fb_agents::trials`).
async fn invoke(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>, Query(q): Query<HashMap<String, String>>, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    let req = body(&b)?;
    let wait = q.get("wait").and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
    let (is_new, job) = j.invoke(&name, &req, wait).await?;
    let status = if is_new { StatusCode::ACCEPTED } else { StatusCode::OK };
    Ok((status, Json(job)).into_response())
}

impl Jobs {
    /// Starts a job of function `name`: `req` is `{payload, delay_s | run_at, idempotency_key}`. Waits up to `wait_s`
    /// (at most 60) for it to end. Whether the job is new (not an earlier one with the same key), and the job.
    pub async fn invoke(&self, name: &str, req: &Value, wait_s: u64) -> Res<(bool, Value)> {
        let f = self.function(name).await?;
        if f.disabled {
            return Err(Fail::conflict("disabled", format!("function {name} is disabled")));
        }
        if let Some(spec) = fb_agents::TrialSpec::parse(req).map_err(|e| Fail::bad(e.message))? {
            if spec.mode == "replay" {
                return Err(Fail::bad("a replay starts from a past run: POST /jobs/v1/replay {run}"));
            }
            if !req["delay_s"].is_null() || !req["run_at"].is_null() || !req["idempotency_key"].is_null() {
                return Err(Fail::bad("a trial runs now, once: no delay_s, run_at or idempotency_key"));
            }
            let version = self.trial_version(&f, &req["version"]).await?;
            let payload = req.get("payload").cloned().unwrap_or(Value::Null);
            let job = self.enqueue_trial(&f, version, &payload, &spec.to_json(), "try").await?;
            return Ok((true, self.wait_for(job, wait_s).await?));
        }
        if !req["version"].is_null() {
            return Err(Fail::bad("version is for trials (mode dry or eval): a live job runs the deployed version"));
        }
        let now = now_ms();
        let run_at = match (&req["delay_s"], &req["run_at"]) {
            (Value::Null, Value::Null) => now,
            (d, Value::Null) => now + d.as_u64().filter(|d| *d <= 366 * 86_400).ok_or_else(|| Fail::bad("delay_s: seconds, up to a year"))? as i64 * 1000,
            (Value::Null, t) => t.as_i64().filter(|t| *t > 0).ok_or_else(|| Fail::bad("run_at: Unix milliseconds"))?,
            _ => return Err(Fail::bad("delay_s or run_at, not both")),
        };
        let key = match &req["idempotency_key"] {
            Value::Null => None,
            Value::String(k) if !k.is_empty() && k.len() <= 200 => Some(format!("key:{}:{k}", f.id)),
            _ => return Err(Fail::bad("idempotency_key: a string of up to 200 characters")),
        };
        let payload = req.get("payload").cloned().unwrap_or(Value::Null);
        let (is_new, job) = self.enqueue(&f, &payload, run_at, "api", 0, key).await?;
        Ok((is_new, self.wait_for(job, wait_s).await?))
    }

    /// The job once it has ended, or as it is after `wait_s` seconds (at most 60).
    async fn wait_for(&self, mut job: Value, wait_s: u64) -> Res<Value> {
        let wait = wait_s.min(60);
        let id = job["id"].as_str().unwrap_or_default().to_string();
        if wait > 0 {
            let until = tokio::time::Instant::now() + Duration::from_secs(wait);
            while tokio::time::Instant::now() < until && !matches!(job["status"].as_str(), Some("succeeded" | "failed" | "canceled")) {
                tokio::time::sleep(Duration::from_millis(200)).await;
                job = self.job(&id).await?;
            }
        }
        Ok(job)
    }

    /// The version a trial runs: the one asked for (it must exist), else the deployed one. Only an agent's function
    /// can be tried: a trial is a run, and a function without an agent has no world.
    async fn trial_version(&self, f: &crate::store::Function, v: &Value) -> Res<i32> {
        if f.agent.is_none() {
            return Err(Fail::bad(format!("function {} works without an agent: only an agent's function can be tried (deploy it with agent)", f.name)));
        }
        let version = match v {
            Value::Null => f.version,
            v => v.as_i64().filter(|v| *v > 0 && *v <= i32::MAX as i64).ok_or_else(|| Fail::bad("version: a number"))? as i32,
        };
        self.files(f, Some(version)).await?;
        Ok(version)
    }

    /// `POST /replay {run, function?, version?, checks?, wait?}`: runs a past run's job again as a trial. The rows the
    /// run changed are put back as they were before it (from its snapshot) in the trial's setup world, and the job
    /// runs with the same payload, at `version` of its function (default: the deployed one). Compare the two with
    /// `GET /agents/v1/compare?a=<run>&b=<the replay's run>`.
    pub async fn replay(&self, req: &Value, wait_s: u64) -> Res<Value> {
        let run = req["run"].as_str().filter(|r| !r.is_empty()).ok_or_else(|| Fail::bad("run: the id of the run to replay"))?;
        let agents = self.agents().ok_or_else(|| Fail::conflict("no_agents", "agents are off on this server"))?;
        let c = self.db().conn().await?;
        let rows = c.query("select function, payload from jobs.jobs where agent_run = $1 limit 1", &[&run]).await?;
        drop(c);
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no job worked in run {run}: only a job's run is replayed")))?;
        let (fname, payload): (String, String) = (r.get(0), r.get(1));
        let fname = req["function"].as_str().map(String::from).unwrap_or(fname);
        let f = self.function(&fname).await?;
        let version = self.trial_version(&f, &req["version"]).await?;
        let snap = agents.run_snapshot(run).await.map_err(|e| Fail::conflict("no_snapshot", e.message))?;
        if snap["truncated"] == true {
            return Err(Fail::conflict(
                "truncated",
                format!("run {run} changed more rows than its snapshot keeps (agents.snapshot_rows): it can't be put back to replay"),
            ));
        }
        let spec = fb_agents::TrialSpec::parse(&json!({
            "mode": "replay",
            "setup": { "rows": fb_agents::restore_rows(&snap) },
            "checks": req["checks"],
            "replay_of": run,
        }))
        .map_err(|e| Fail::bad(e.message))?
        .ok_or_else(|| Fail::internal("a replay's spec"))?;
        let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        let job = self.enqueue_trial(&f, version, &payload, &spec.to_json(), &format!("replay:{run}")).await?;
        self.wait_for(job, wait_s).await
    }
}

async fn replay(State(j): State<Jobs>, h: HeaderMap, Query(q): Query<HashMap<String, String>>, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    let wait = q.get("wait").and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
    Ok((StatusCode::ACCEPTED, Json(j.replay(&body(&b)?, wait).await?)).into_response())
}

async fn list_jobs(State(j): State<Jobs>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    j.service(&h).await?;
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
    let before = q.get("before").and_then(|b| b.parse().ok());
    ok(j.list_jobs(q.get("function").map(String::as_str), q.get("status").map(String::as_str), before, limit).await?)
}

async fn get_job(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.job(&id).await?)
}

async fn cancel(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.cancel(&id).await?)
}

async fn retry(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    Ok((StatusCode::ACCEPTED, Json(j.retry(&id).await?)).into_response())
}

async fn create_schedule(State(j): State<Jobs>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    made(j.create_schedule(&body(&b)?).await?)
}

async fn list_schedules(State(j): State<Jobs>, h: HeaderMap) -> Out {
    j.service(&h).await?;
    ok(j.list_schedules().await?)
}

async fn get_schedule(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.schedule(&id).await?)
}

async fn patch_schedule(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    ok(j.update_schedule(&id, &body(&b)?).await?)
}

async fn delete_schedule(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.delete_schedule(&id).await?)
}

async fn run_schedule(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    Ok((StatusCode::ACCEPTED, Json(j.run_schedule_now(&id).await?)).into_response())
}

async fn create_trigger(State(j): State<Jobs>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    made(j.create_trigger(&body(&b)?).await?)
}

async fn list_triggers(State(j): State<Jobs>, h: HeaderMap) -> Out {
    j.service(&h).await?;
    j.load_triggers().await?;
    let list: Vec<Value> = j.triggers().await.iter().map(Jobs::show_trigger).collect();
    ok(json!({ "triggers": list }))
}

async fn patch_trigger(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    j.service(&h).await?;
    ok(j.update_trigger(&id, &body(&b)?).await?)
}

async fn delete_trigger(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>) -> Out {
    j.service(&h).await?;
    ok(j.delete_trigger(&id).await?)
}

async fn me(State(j): State<Jobs>, h: HeaderMap) -> Out {
    let (id, attempt) = j.job_of_token(&h).await?;
    let mut v = j.job(&id).await?;
    v["attempt"] = json!(attempt);
    ok(v)
}

async fn get_step(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>) -> Out {
    let (id, _) = j.job_of_token(&h).await?;
    match j.get_step(&id, &name).await? {
        Some(result) => ok(json!({ "name": name, "result": result })),
        None => Err(Fail::not_found(format!("step {name} hasn't finished"))),
    }
}

async fn put_step(State(j): State<Jobs>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    let (id, attempt) = j.job_of_token(&h).await?;
    let req = body(&b)?;
    let result = j.put_step(&id, attempt, &name, &req["result"]).await?;
    ok(json!({ "name": name, "result": result }))
}
