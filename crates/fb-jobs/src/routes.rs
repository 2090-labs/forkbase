//! The `/jobs/v1` routes. Everything takes the service key, but `/self`, which takes a running job's `fbj_` token.

use crate::{Fail, Jobs, Res, now_ms};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

pub fn router(j: Jobs) -> Router {
    let p = crate::PREFIX;
    Router::new()
        .route(&format!("{p}/runtimes"), get(runtimes))
        .route(&format!("{p}/functions"), post(deploy).get(list_functions))
        .route(&format!("{p}/functions/{{name}}"), get(get_function).patch(patch_function).delete(delete_function))
        .route(&format!("{p}/functions/{{name}}/invoke"), post(invoke))
        .route(&format!("{p}/jobs"), get(list_jobs))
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
/// answers once the job has ended, or with it as it is then.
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
        let (is_new, mut job) = self.enqueue(&f, &payload, run_at, "api", 0, key).await?;
        let wait = wait_s.min(60);
        let id = job["id"].as_str().unwrap_or_default().to_string();
        if wait > 0 {
            let until = tokio::time::Instant::now() + Duration::from_secs(wait);
            while tokio::time::Instant::now() < until && !matches!(job["status"].as_str(), Some("succeeded" | "failed" | "canceled")) {
                tokio::time::sleep(Duration::from_millis(200)).await;
                job = self.job(&id).await?;
            }
        }
        Ok((is_new, job))
    }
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
