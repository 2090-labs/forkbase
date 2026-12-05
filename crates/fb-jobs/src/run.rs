//! The worker: claims due jobs (no more than `jobs.workers` at once, nor a function's `concurrency`), runs each
//! attempt as a process, and decides what comes next: done, tried again after a backoff, asleep until later, failed,
//! or canceled.

use crate::store::{Function, MAX_JSON};
use crate::{Fail, Jobs, Res, now_ms};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;

const NODE_RUNNER: &str = include_str!("shim/runner.mjs");
const NODE_SDK: &str = include_str!("../../../sdk/typescript/index.mjs");
const NODE_TYPES: &str = include_str!("../../../sdk/typescript/index.d.ts");
const PY_RUNNER: &str = include_str!("shim/runner.py");
const PY_SDK: &str = include_str!("../../../sdk/python/forkbase/__init__.py");

/// The longest a failed job waits before its next attempt.
const MAX_BACKOFF_MS: i64 = 3_600_000;

/// The wait before attempt `n + 1`, after `n` failed: 10 s, 20 s, 40 s, ... up to an hour.
pub fn backoff_ms(n: i32) -> i64 {
    (10_000i64 << (n.max(1) - 1).min(20)).min(MAX_BACKOFF_MS)
}

/// The end of a process's output, no more than `cap` bytes.
struct Tail {
    buf: Vec<u8>,
    cap: usize,
    dropped: bool,
}

impl Tail {
    fn push(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
        if self.buf.len() > self.cap {
            let cut = self.buf.len() - self.cap;
            self.buf.drain(..cut);
            self.dropped = true;
        }
    }
    fn text(&self) -> String {
        let s = String::from_utf8_lossy(&self.buf).into_owned();
        if self.dropped { format!("[earlier output not kept]\n{s}") } else { s }
    }
}

/// How an attempt ended.
#[derive(Debug)]
pub(crate) enum Ended {
    Ok(Value),
    Sleep(i64),
    Failed { error: String, timed_out: bool },
    /// Failed, and trying again would fail the same way (a declared agent past its limits): no more attempts.
    Fatal(String),
    Canceled,
}

pub fn start_worker(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match j.claim_due().await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => tracing::warn!("jobs: {}", e.message),
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), j.inner.wake.notified()).await;
        }
    })
}

impl Jobs {
    /// Starts the due jobs there are slots for; returns how many started. Only jobs whose runtime this server has
    /// are read, and the queue is paged through, so jobs this server can't start (another runtime, a function at its
    /// concurrency) never hold back the ones after them.
    async fn claim_due(&self) -> Res<usize> {
        if self.inner.slots.available_permits() == 0 && self.inner.trial_slots.available_permits() == 0 {
            return Ok(0);
        }
        // declared agents run in this process: any server with agents runs them
        let runtimes: Vec<&str> = ["node", "python", "agent"]
            .into_iter()
            .filter(|r| if *r == "agent" { self.agents().is_some() } else { self.runtime(r).is_some() })
            .collect();
        if runtimes.is_empty() {
            return Ok(0);
        }
        let only = runtimes.iter().map(|r| format!("'{r}'")).collect::<Vec<_>>().join(", ");
        let now = now_ms();
        let c = self.db().conn().await?;
        // trials hold no function's concurrency
        let running = c
            .query(
                "select j.function_id, count(*) from jobs.jobs j left join jobs.trials t on t.job_id = j.id \
                 where j.status = 'running' and t.job_id is null group by j.function_id",
                &[],
            )
            .await?;
        drop(c);
        let mut busy: HashMap<String, i64> = running.iter().map(|r| (r.get(0), r.get(1))).collect();
        let mut started = 0;
        const PAGE: i64 = 50;
        for page in 0..20i64 {
            let c = self.db().conn().await?;
            let due = c
                .query(
                    &format!(
                        "select j.id, j.function_id, f.concurrency, t.job_id from jobs.jobs j join jobs.functions f on f.id = j.function_id \
                         left join jobs.trials t on t.job_id = j.id where j.status = 'queued' and j.run_at <= $1 and not f.disabled and f.runtime in ({only}) \
                         order by j.run_at, j.created_at, j.id limit {PAGE} offset {}",
                        page * PAGE
                    ),
                    &[&now],
                )
                .await?;
            drop(c);
            for r in &due {
                let (id, fid, limit, trial): (String, String, i32, bool) = (r.get(0), r.get(1), r.get(2), r.get::<_, Option<String>>(3).is_some());
                let limit = if trial { 0 } else { limit };
                let n = busy.entry(fid.clone()).or_default();
                if limit > 0 && *n >= limit as i64 {
                    continue;
                }
                let pool = if trial { &self.inner.trial_slots } else { &self.inner.slots };
                // this pool is full: the other's jobs further on may still start
                let Ok(permit) = pool.clone().try_acquire_owned() else { continue };
                let token = fb_core::token("fbj_");
                let Some(attempt) = self.claim(&id, &fid, limit, &token).await? else { continue };
                if !trial {
                    *n += 1;
                }
                started += 1;
                let me = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(e) = me.attempt(&id, attempt, &token).await {
                        tracing::warn!(job = %id, "jobs: an attempt: {}", e.message);
                        me.fail_or_retry(&id, attempt, &e).await;
                    }
                    me.release_slot(&id).await;
                    me.wake();
                });
            }
            if (due.len() as i64) < PAGE {
                break;
            }
        }
        Ok(started)
    }

    /// Takes one of a function's `limit` slots for job `id` (always, without a limit); false when all are held.
    async fn take_slot(&self, id: &str, fid: &str, limit: i32) -> Res<bool> {
        if limit <= 0 {
            return Ok(true);
        }
        let c = self.db().conn().await?;
        let held = c.query("select slot, job_id from jobs.slots where function_id = $1", &[&fid]).await?;
        let taken: Vec<i32> = held.iter().map(|r| r.get(0)).collect();
        if held.iter().any(|r| r.get::<_, String>(1) == id) {
            return Ok(true);
        }
        for slot in (0..limit).filter(|s| !taken.contains(s)) {
            match c.execute("insert into jobs.slots (function_id, slot, job_id) values ($1, $2, $3)", &[&fid, &slot, &id]).await {
                Ok(_) => return Ok(true),
                Err(e) if e.as_db_error().map(|d| d.code().code()) == Some("23505") => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(false)
    }

    /// Gives back the concurrency slot a job held, if any.
    pub(crate) async fn release_slot(&self, id: &str) {
        if let Ok(c) = self.db().conn().await {
            let _ = c.execute("delete from jobs.slots where job_id = $1", &[&id]).await;
        }
    }

    /// Takes a queued job for this process: its attempt number, or None when another got it first.
    async fn claim(&self, id: &str, fid: &str, limit: i32, token: &str) -> Res<Option<i32>> {
        if !self.take_slot(id, fid, limit).await? {
            return Ok(None);
        }
        let now = now_ms();
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select f.timeout_s from jobs.jobs j join jobs.functions f on f.id = j.function_id where j.id = $1",
                &[&id],
            )
            .await?;
        let timeout: i32 = rows.first().map(|r| r.get(0)).unwrap_or(self.cfg().max_timeout_s as i32);
        let lease = now + (timeout as i64 + 120) * 1000;
        let n = c
            .execute(
                "update jobs.jobs set status = 'running', attempts = attempts + 1, runs = runs + 1, lease_until = $2, worker = $3, \
                 token_hash = $4, updated_at = $5 where id = $1 and status = 'queued' and run_at <= $5",
                &[&id, &lease, &self.inner.worker, &fb_core::sha256_hex(token), &now],
            )
            .await?;
        if n == 0 {
            drop(c);
            self.release_slot(id).await;
            return Ok(None);
        }
        let rows = c.query("select attempts, runs from jobs.jobs where id = $1", &[&id]).await?;
        let (attempt, run): (i32, i32) = rows.first().map(|r| (r.get(0), r.get(1))).unwrap_or((1, 1));
        c.execute(
            "insert into jobs.attempts (job_id, n, status, started_at) values ($1, $2, 'running', $3)",
            &[&id, &run, &now],
        )
        .await?;
        Ok(Some(attempt))
    }

    /// Runs attempt `n` of job `id` and records how it ended.
    async fn attempt(&self, id: &str, n: i32, token: &str) -> Res<()> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select function_id, version, payload, max_attempts, agent_run, world, depth, function, parent_job from jobs.jobs where id = $1",
                &[&id],
            )
            .await?;
        drop(c);
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no job {id}")))?;
        let (fid, version, payload, max_attempts): (String, i32, String, i32) = (r.get(0), r.get(1), r.get(2), r.get(3));
        let (agent_run, world, depth, fname): (Option<String>, Option<String>, i32, String) = (r.get(4), r.get(5), r.get(6), r.get(7));
        let parent: Option<String> = r.get(8);
        let f = self.function_by_id(&fid).await?.ok_or_else(|| Fail::conflict("gone", format!("function {fname} was deleted")))?;
        let (files, entry, _) = self.files(&f, Some(version)).await?;
        // the version's entry decides the runtime: a job keeps the code, and the language, it was started with
        let mut f = f;
        if let Some(rt) = crate::store::runtime_of(&entry) {
            f.runtime = rt.to_string();
        }
        let trial = self.trial_of(id).await?;
        if f.runtime == "agent" && parent.is_none() && agent_run.is_none() {
            self.prepare_declared(&files).await;
        }
        let world = match &parent {
            // a job a declared agent called as a tool works in that agent's world, or not at all
            Some(p) => Some(self.parent_world(p, agent_run, world).await?),
            None => self.world_for(id, &f, agent_run, world, trial.as_ref()).await?,
        };
        let started = std::time::Instant::now();
        let mode = trial.as_ref().and_then(|t| t["mode"].as_str()).unwrap_or("live");
        let (ended, exit, logs) = if f.runtime == "agent" {
            let (ended, logs) = self.run_declared(id, n, &f, &files, &payload, world.as_ref(), mode).await;
            (ended, None, logs)
        } else {
            let dir = self.inner.work.join(format!("{id}-{n}"));
            // a call over HTTP: its request, taken (the caller's token lives only as long as this attempt)
            let request = self.take_request(id).await?;
            let out = match self.prepare(&dir, &f, &files, &entry) {
                Ok(entry_path) => self.spawn(id, n, token, &f, &dir, &entry_path, &payload, world.as_ref(), mode, request.as_ref()).await?,
                Err(e) => (Ended::Failed { error: format!("preparing its folder: {e}"), timed_out: false }, None, String::new()),
            };
            let _ = std::fs::remove_dir_all(&dir);
            out
        };
        tracing::debug!(job = %id, attempt = n, ms = started.elapsed().as_millis() as u64, ?ended, "jobs: attempt ended");
        match ended {
            Ended::Ok(result) => {
                // a trial always ends by proposing: that is what keeps its snapshot and asks its policy, never a merge
                // a job called by a declared agent leaves its changes in the agent's world: the agent proposes them
                let merge = match (&world, parent.is_none() && (f.propose || trial.is_some())) {
                    (Some(w), true) => {
                        // an error (the engine or database away) is tried again for a while before the job fails
                        let mut m = self.propose_world(w).await;
                        for wait in [2u64, 5, 15] {
                            if m["status"] != "error" {
                                break;
                            }
                            tokio::time::sleep(Duration::from_secs(wait)).await;
                            m = self.propose_world(w).await;
                        }
                        Some(m)
                    }
                    _ => None,
                };
                if let Some(m) = merge.as_ref().filter(|m| m["status"] == "error") {
                    let msg = format!("proposing its changes failed: {}", m["message"].as_str().unwrap_or("error"));
                    self.finish_failed(id, n, &msg, exit, Some(&logs)).await;
                    self.set_merge(id, m).await;
                    return Ok(());
                }
                let conflict = merge.as_ref().and_then(|m| m["status"].as_str().filter(|s| *s == "conflict").map(|_| m.clone()));
                match conflict {
                    // its world can't merge: trying again changes nothing, so the job fails here
                    Some(m) => {
                        let msg = format!("its changes conflict with the data: {}", m["message"].as_str().unwrap_or("conflict"));
                        self.finish_failed(id, n, &msg, exit, Some(&logs)).await;
                        self.set_merge(id, &m).await;
                    }
                    None => self.finish_ok(id, n, &result, merge.as_ref(), exit, &logs, &f, depth).await?,
                }
            }
            Ended::Sleep(until) => {
                self.end_attempt(id, n, "slept", None, exit, &logs).await;
                let c = self.db().conn().await?;
                let now = now_ms();
                c.execute(
                    "update jobs.jobs set status = 'queued', attempts = attempts - 1, run_at = $2, token_hash = null, \
                     lease_until = null, updated_at = $3 where id = $1 and status = 'running'",
                    &[&id, &until, &now],
                )
                .await?;
            }
            Ended::Canceled => {
                self.end_attempt(id, n, "canceled", Some("canceled"), exit, &logs).await;
                let c = self.db().conn().await?;
                let now = now_ms();
                c.execute(
                    "update jobs.jobs set status = 'canceled', error = 'canceled', token_hash = null, lease_until = null, \
                     finished_at = $2, updated_at = $2 where id = $1",
                    &[&id, &now],
                )
                .await?;
                self.end_world(id, "canceled").await;
            }
            Ended::Fatal(error) => self.finish_failed(id, n, &error, exit, Some(&logs)).await,
            Ended::Failed { error, timed_out } => {
                let status = if timed_out { "timed_out" } else { "failed" };
                self.end_attempt(id, n, status, Some(&error), exit, &logs).await;
                if n < max_attempts {
                    let c = self.db().conn().await?;
                    let now = now_ms();
                    c.execute(
                        "update jobs.jobs set status = 'queued', run_at = $2, error = $3, token_hash = null, lease_until = null, \
                         updated_at = $4 where id = $1 and status = 'running'",
                        &[&id, &(now + backoff_ms(n)), &error, &now],
                    )
                    .await?;
                } else {
                    self.finish_failed(id, n, &error, exit, Some(&logs)).await;
                }
            }
        }
        Ok(())
    }

    /// The world a job of an agent's function works in: the one it had (still open), else a new one.
    async fn world_for(&self, id: &str, f: &Function, run: Option<String>, sealed: Option<String>, trial: Option<&Value>) -> Res<Option<Value>> {
        let Some(agent) = &f.agent else { return Ok(None) };
        let agents = self.agents().ok_or_else(|| Fail::conflict("no_agents", "agents are off on this server"))?;
        if let (Some(run), Some(sealed)) = (&run, &sealed)
            && agents.run_status(run).await.ok().as_deref() == Some("open")
            && let Some(w) = self.sealer().open(sealed).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            return Ok(Some(w));
        }
        // its world is gone (it expired while the job slept, or was discarded): steps it finished may have written to
        // that world, so going on in a new one would lose those writes while the steps say they were done
        if run.is_some() {
            let c = self.db().conn().await?;
            let steps = c.query("select name from jobs.steps where job_id = $1 limit 1", &[&id]).await?;
            if !steps.is_empty() {
                return Err(Fail::conflict(
                    "gone",
                    "its world is gone (it expired, see agents.run_ttl_s, or was discarded) after steps ran in it; run the job again",
                ));
            }
        }
        let intent = format!("job {} ({id})", f.name);
        let meta = json!({ "job": id, "function": f.name });
        let made = match trial {
            Some(spec) => agents.open_trial(agent, &intent, meta, spec).await?,
            None => match self.run_with_of(id).await? {
                Some(with) => agents.open_run_with(agent, &intent, meta, &with).await?,
                None => agents.open_run(agent, &intent, meta).await?,
            },
        };
        let w = json!({ "id": made["id"], "token": made["token"], "database_url": made["database_url"] });
        let c = self.db().conn().await?;
        c.execute(
            "update jobs.jobs set agent_run = $2, world = $3 where id = $1",
            &[&id, &w["id"].as_str(), &self.sealer().seal(w.to_string().as_bytes())],
        )
        .await?;
        Ok(Some(w))
    }

    /// The world of a declared agent's job, for a job it called as a tool: the one the parent works in, while it is
    /// open.
    async fn parent_world(&self, parent: &str, run: Option<String>, sealed: Option<String>) -> Res<Value> {
        let agents = self.agents().ok_or_else(|| Fail::conflict("gone", "agents are off on this server"))?;
        let (Some(run), Some(sealed)) = (run, sealed) else {
            return Err(Fail::conflict("gone", format!("job {parent}, which called it, has no world")));
        };
        if agents.run_status(&run).await.ok().as_deref() != Some("open") {
            return Err(Fail::conflict("gone", format!("the world of job {parent}, which called it, has ended")));
        }
        self.sealer()
            .open(&sealed)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .ok_or_else(|| Fail::conflict("gone", "its world's details can't be read"))
    }

    /// Proposes a world's changes: `{"status": "merged" | "held" | "conflict" | "error", ...}`.
    async fn propose_world(&self, w: &Value) -> Value {
        let Some(agents) = self.agents() else { return json!({ "status": "error", "message": "agents are off" }) };
        let run = w["id"].as_str().unwrap_or_default();
        match agents.propose_run(run).await {
            Ok((_, mut v)) => {
                v["run"] = json!(run);
                // a trial's rows are in its snapshot (GET /agents/v1/runs/:id/snapshot), not copied into the job
                if let Some(o) = v.as_object_mut() {
                    o.remove("changes");
                }
                v
            }
            Err(e) if e.status.as_u16() == 409 => {
                json!({ "status": "conflict", "run": run, "message": e.message, "detail": e.extra })
            }
            Err(e) => json!({ "status": "error", "run": run, "message": e.message }),
        }
    }

    /// An attempt that couldn't run (its world couldn't be made, the database was away): tried again later, unless
    /// its function is gone or it was the last attempt.
    async fn fail_or_retry(&self, id: &str, n: i32, e: &Fail) {
        let Ok(c) = self.db().conn().await else { return };
        let max: i32 = match c.query("select max_attempts from jobs.jobs where id = $1", &[&id]).await {
            Ok(rows) => rows.first().map(|r| r.get(0)).unwrap_or(1),
            Err(_) => return,
        };
        if e.code == "gone" || n >= max {
            self.finish_failed(id, n, &e.message, None, None).await;
            return;
        }
        self.end_attempt(id, n, "failed", Some(&e.message), None, "").await;
        let now = now_ms();
        let _ = c
            .execute(
                "update jobs.jobs set status = 'queued', run_at = $2, error = $3, token_hash = null, lease_until = null, \
                 updated_at = $4 where id = $1 and status = 'running'",
                &[&id, &(now + backoff_ms(n)), &e.message, &now],
            )
            .await;
    }

    async fn set_merge(&self, id: &str, m: &Value) {
        if let Ok(c) = self.db().conn().await {
            let _ = c.execute("update jobs.jobs set merge = $2 where id = $1", &[&id, &m.to_string()]).await;
        }
    }

    /// A finished job's world, if it is still open, is discarded.
    pub(crate) async fn end_world(&self, id: &str, why: &str) {
        let Some(agents) = self.agents() else { return };
        let Ok(c) = self.db().conn().await else { return };
        let Ok(rows) = c.query("select agent_run, parent_job from jobs.jobs where id = $1", &[&id]).await else { return };
        // a job a declared agent called works in that agent's world, which isn't its to end
        if rows.first().and_then(|r| r.get::<_, Option<String>>(1)).is_some() {
            return;
        }
        let Some(run) = rows.first().and_then(|r| r.get::<_, Option<String>>(0)) else { return };
        if agents.run_status(&run).await.ok().as_deref() == Some("open")
            && let Err(e) = agents.discard_run(&run).await
        {
            tracing::debug!(job = %id, %run, "discarding a {why} job's world: {}", e.message);
        }
    }

    async fn end_attempt(&self, id: &str, n: i32, status: &str, error: Option<&str>, exit: Option<i32>, logs: &str) {
        let Ok(c) = self.db().conn().await else { return };
        let _ = c
            .execute(
                "update jobs.attempts set status = $2, error = $3, exit_code = $4, logs = $5, ended_at = $6 \
                 where job_id = $1 and status = 'running'",
                &[&id, &status, &error, &exit, &logs, &now_ms()],
            )
            .await;
        if let Some(o) = self.observe() {
            let level = match status {
                "succeeded" | "slept" => "info",
                _ => "error",
            };
            let function = c
                .query_opt("select function from jobs.jobs where id = $1", &[&id])
                .await
                .ok()
                .flatten()
                .map(|r| r.get::<_, String>(0))
                .unwrap_or_default();
            let message = match error {
                Some(e) => format!("job {id} ({function}) attempt {n} {status}: {e}"),
                None => format!("job {id} ({function}) attempt {n} {status}"),
            };
            o.log("functions", level, message, serde_json::json!({ "job": id, "function": function, "attempt": n, "status": status, "error": error, "exit_code": exit }));
        }
        self.ledger_attempt(&c, id, n, status, error).await;
    }

    /// An attempt of a job that works in an agent run's world, into that run's ledger.
    async fn ledger_attempt(&self, c: &fb_db::Conn, id: &str, n: i32, status: &str, error: Option<&str>) {
        let Some(a) = self.agents() else { return };
        let Ok(rows) = c
            .query(
                "select j.agent_run, j.function, t.started_at, t.ended_at from jobs.jobs j \
                 join jobs.attempts t on t.job_id = j.id where j.id = $1 and t.n = $2",
                &[&id, &n],
            )
            .await
        else {
            return;
        };
        let Some(r) = rows.first() else { return };
        let Some(run) = r.get::<_, Option<String>>(0) else { return };
        let (f, start, end): (String, i64, Option<i64>) = (r.get(1), r.get(2), r.get(3));
        let took = end.map(|e| std::time::Duration::from_millis((e - start).max(0) as u64));
        let ok = matches!(status, "succeeded" | "slept");
        let summary = match error {
            Some(e) => format!("Job {f}, attempt {n}: {status}: {e}"),
            None => format!("Job {f}, attempt {n}: {status}"),
        };
        let detail = serde_json::json!({ "job": id, "function": f, "attempt": n, "status": status, "error": error });
        a.observe().record(&run, "job.attempt", ok, took, Some(&format!("job:{f}")), summary, detail);
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_ok(&self, id: &str, n: i32, result: &Value, merge: Option<&Value>, exit: Option<i32>, logs: &str, f: &Function, depth: i32) -> Res<()> {
        let mut text = result.to_string();
        if text.len() > MAX_JSON {
            text = json!({ "truncated": true, "bytes": text.len() }).to_string();
        }
        // the attempt's output is written before the job shows as ended
        self.end_attempt(id, n, "succeeded", None, exit, logs).await;
        let now = now_ms();
        let c = self.db().conn().await?;
        c.execute(
            "update jobs.jobs set status = 'succeeded', result = $2, merge = $3, error = null, token_hash = null, \
             lease_until = null, finished_at = $4, updated_at = $4 where id = $1",
            &[&id, &text, &merge.map(|m| m.to_string()), &now],
        )
        .await?;
        if let Some(a) = self.agents()
            && !self.is_trial(id).await
        {
            a.emit_event(
                "job.succeeded",
                merge.and_then(|m| m["run"].as_str()),
                json!({ "job": id, "function": f.name, "attempts": n, "merge": merge.map(|m| m["status"].clone()), "depth": depth }),
            )
            .await;
        }
        Ok(())
    }

    pub(crate) async fn finish_failed(&self, id: &str, n: i32, error: &str, exit: Option<i32>, logs: Option<&str>) {
        self.end_attempt(id, n, "failed", Some(error), exit, logs.unwrap_or("")).await;
        let now = now_ms();
        if let Ok(c) = self.db().conn().await {
            let _ = c
                .execute(
                    "update jobs.jobs set status = 'failed', error = $2, token_hash = null, lease_until = null, \
                     finished_at = $3, updated_at = $3 where id = $1 and status = 'running'",
                    &[&id, &error, &now],
                )
                .await;
        }
        self.end_world(id, "failed").await;
        if let Some(a) = self.agents()
            && !self.is_trial(id).await
            && let Ok(c) = self.db().conn().await
            && let Ok(rows) = c.query("select function, depth from jobs.jobs where id = $1", &[&id]).await
            && let Some(r) = rows.first()
        {
            let (f, depth): (String, i32) = (r.get(0), r.get(1));
            a.emit_event("job.failed", None, json!({ "job": id, "function": f, "attempts": n, "error": error, "depth": depth })).await;
        }
    }

    /// Writes the function's files, the runner and the `forkbase` module into `dir`; returns the entry's path.
    fn prepare(&self, dir: &Path, f: &Function, files: &serde_json::Map<String, Value>, entry: &str) -> std::io::Result<PathBuf> {
        let code = dir.join("fn");
        std::fs::create_dir_all(&code)?;
        std::fs::create_dir_all(dir.join("tmp"))?;
        for (name, text) in files {
            let p = code.join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&p, text.as_str().unwrap_or_default())?;
        }
        match f.runtime.as_str() {
            "node" => {
                // The SDK lives once, as `forkbase` (the runner imports it there). `@chronosdb/forkbase`, the name it is
                // published under, re-exports that same module: two copies would make two `Suspend` classes, and a
                // `sleep` from one would not be recognised by the runner as a suspension.
                let m = dir.join("node_modules").join("forkbase");
                std::fs::create_dir_all(&m)?;
                std::fs::write(m.join("index.mjs"), NODE_SDK)?;
                std::fs::write(m.join("index.d.ts"), NODE_TYPES)?;
                std::fs::write(
                    m.join("package.json"),
                    r#"{"name":"forkbase","type":"module","exports":{".":{"types":"./index.d.ts","default":"./index.mjs"}}}"#,
                )?;
                let scoped = dir.join("node_modules").join("@chronosdb").join("forkbase");
                std::fs::create_dir_all(&scoped)?;
                std::fs::write(scoped.join("index.mjs"), "export * from \"../../forkbase/index.mjs\";\n")?;
                std::fs::write(scoped.join("index.d.ts"), NODE_TYPES)?;
                std::fs::write(
                    scoped.join("package.json"),
                    r#"{"name":"@chronosdb/forkbase","type":"module","exports":{".":{"types":"./index.d.ts","default":"./index.mjs"}}}"#,
                )?;
                std::fs::write(dir.join("runner.mjs"), NODE_RUNNER)?;
                // .js files are ES modules unless the deploy says otherwise
                if !files.contains_key("package.json") {
                    std::fs::write(code.join("package.json"), r#"{"type":"module"}"#)?;
                }
            }
            _ => {
                std::fs::write(dir.join("runner.py"), PY_RUNNER)?;
                std::fs::write(dir.join("forkbase.py"), PY_SDK)?;
            }
        }
        Ok(code.join(entry))
    }

    /// Runs the attempt's process to its end, its time limit, or a cancel.
    #[allow(clippy::too_many_arguments)]
    async fn spawn(
        &self,
        id: &str,
        n: i32,
        token: &str,
        f: &Function,
        dir: &Path,
        entry: &Path,
        payload: &str,
        world: Option<&Value>,
        mode: &str,
        request: Option<&Value>,
    ) -> Res<(Ended, Option<i32>, String)> {
        let rt = self.runtime(&f.runtime).ok_or_else(|| Fail::conflict("no_runtime", format!("{} is not installed here", f.runtime)))?;
        // the payload goes in a file: one environment variable is limited (128 KiB on Linux), a payload up to 1 MiB
        std::fs::write(dir.join("payload.json"), payload).map_err(|e| Fail::internal(format!("writing the payload: {e}")))?;
        let mut cmd = tokio::process::Command::new(&rt.bin);
        match f.runtime.as_str() {
            "node" => {
                let ts = entry.extension().is_some_and(|e| e == "ts" || e == "mts");
                if ts && (rt.major, rt.minor) < (22, 6) {
                    return Ok((Ended::Failed { error: format!("TypeScript needs Node 22.6 or later; this server has {}", rt.version), timed_out: false }, None, String::new()));
                }
                if ts && (rt.major, rt.minor) < (23, 6) {
                    cmd.arg("--experimental-strip-types");
                }
                if (rt.major, rt.minor) >= (21, 3) || (rt.major == 20 && rt.minor >= 11) {
                    cmd.arg("--disable-warning=ExperimentalWarning");
                }
                cmd.arg(format!("--max-old-space-size={}", f.memory_mb)).arg(dir.join("runner.mjs"));
            }
            _ => {
                cmd.arg("-u").arg("-B").arg(dir.join("runner.py"));
            }
        }
        let result_file = dir.join("result.json");
        cmd.current_dir(entry.parent().unwrap_or(dir))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("TMPDIR", dir.join("tmp"))
            .env("LANG", "C.UTF-8")
            .env("PYTHONIOENCODING", "utf-8")
            .env("FORKBASE_URL", &self.inner.base_url)
            .env("FORKBASE_JOB_TOKEN", token)
            .env("FORKBASE_JOB_ID", id)
            .env("FORKBASE_ATTEMPT", n.to_string())
            .env("FORKBASE_FUNCTION", &f.name)
            .env("FORKBASE_PAYLOAD_FILE", dir.join("payload.json"))
            .env("FORKBASE_ENTRY", entry)
            .env("FORKBASE_RESULT_FILE", &result_file)
            .env("FORKBASE_MEMORY_MB", f.memory_mb.to_string())
            .env("FORKBASE_RUN_MODE", mode);
        if let Some(w) = world {
            cmd.env("FORKBASE_RUN_ID", w["id"].as_str().unwrap_or_default())
                .env("FORKBASE_RUN_TOKEN", w["token"].as_str().unwrap_or_default())
                .env("DATABASE_URL", w["database_url"].as_str().unwrap_or_default());
        }
        if let Some(r) = request {
            // the request without the caller's credentials goes in a file; those go in the process's own variables
            let mut shown = r.clone();
            if let Some(o) = shown.as_object_mut() {
                o.remove("apikey");
                o.remove("token");
            }
            let file = dir.join("request.json");
            std::fs::write(&file, shown.to_string()).map_err(|e| Fail::internal(format!("writing the request: {e}")))?;
            cmd.env("FORKBASE_REQUEST_FILE", file);
            if let Some(k) = r["apikey"].as_str() {
                cmd.env("FORKBASE_CALLER_APIKEY", k);
            }
            if let Some(t) = r["token"].as_str() {
                cmd.env("FORKBASE_CALLER_TOKEN", t);
            }
        }
        for (k, v) in self.env_of(f) {
            if let Some(v) = v.as_str() {
                cmd.env(k, v);
            }
        }
        // the connections it is bound to, read now: a rotated key reaches the next attempt
        match self.connections().env_for(&f.name).await {
            Ok(vars) => {
                for (k, v) in vars {
                    cmd.env(k, v);
                }
            }
            Err(e) => tracing::warn!(function = %f.name, "reading its connections: {}", e.message),
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(unix)]
        {
            cmd.process_group(0);
            let cpu = f.timeout_s as libc::rlim_t + 10;
            // SAFETY: setrlimit is async-signal-safe; nothing else runs between fork and exec here
            unsafe {
                cmd.pre_exec(move || {
                    let lim = libc::rlimit { rlim_cur: cpu, rlim_max: cpu };
                    libc::setrlimit(libc::RLIMIT_CPU, &lim);
                    Ok(())
                });
            }
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Ok((Ended::Failed { error: format!("starting {}: {e}", rt.bin.display()), timed_out: false }, None, String::new())),
        };
        let pid = child.id();
        let tail = Arc::new(Mutex::new(Tail { buf: vec![], cap: self.cfg().log_bytes, dropped: false }));
        let mut readers = vec![];
        for mut pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let tail = tail.clone();
            readers.push(tokio::spawn(async move {
                let mut b = [0u8; 8192];
                while let Ok(k) = pipe.read(&mut b).await {
                    if k == 0 {
                        break;
                    }
                    tail.lock().unwrap().push(&b[..k]);
                }
            }));
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(f.timeout_s as u64);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let (mut ticks, mut shown) = (0u64, 0usize);
        let stop = |pid: Option<u32>| {
            #[cfg(unix)]
            if let Some(p) = pid {
                // SAFETY: a plain kill of the attempt's own process group
                unsafe {
                    libc::kill(-(p as i32), libc::SIGKILL);
                }
            }
        };
        let status = loop {
            tokio::select! {
                s = child.wait() => break Some(s),
                _ = tokio::time::sleep_until(deadline) => {
                    stop(pid);
                    let _ = child.wait().await;
                    break None;
                }
                _ = tick.tick() => {
                    // the output so far, for the dashboard while the attempt runs (every 2 s, when it grew)
                    ticks += 1;
                    if ticks % 2 == 0 {
                        let (len, text) = { let t = tail.lock().unwrap(); (t.buf.len() + t.dropped as usize, t.text()) };
                        if len != shown {
                            shown = len;
                            self.live_logs(id, n, &text).await;
                        }
                    }
                    if self.canceled(id).await {
                        stop(pid);
                        let _ = child.wait().await;
                        for r in readers { let _ = tokio::time::timeout(Duration::from_secs(2), r).await; }
                        return Ok((Ended::Canceled, None, tail.lock().unwrap().text()));
                    }
                }
            }
        };
        // the group may have children still holding the pipes
        stop(pid);
        for r in readers {
            let _ = tokio::time::timeout(Duration::from_secs(2), r).await;
        }
        let logs = tail.lock().unwrap().text();
        let Some(status) = status else {
            return Ok((Ended::Failed { error: format!("timed out after {} s", f.timeout_s), timed_out: true }, None, logs));
        };
        let status = status.map_err(Fail::internal)?;
        let code = status.code();
        let written = std::fs::read(&result_file).ok().filter(|b| b.len() <= 4 * MAX_JSON).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let ended = match (&written, status.success()) {
            (Some(v), _) if v["sleep_until"].is_i64() => Ended::Sleep(v["sleep_until"].as_i64().unwrap_or(0)),
            (Some(v), true) if v["ok"] == true => Ended::Ok(v["result"].clone()),
            (Some(v), _) if v["ok"] == false => Ended::Failed { error: v["error"].as_str().unwrap_or("it failed").to_string(), timed_out: false },
            _ => {
                #[cfg(unix)]
                let sig = std::os::unix::process::ExitStatusExt::signal(&status);
                #[cfg(not(unix))]
                let sig: Option<i32> = None;
                let error = match (code, sig) {
                    (_, Some(9)) => "killed (out of memory?)".to_string(),
                    (_, Some(24)) | (_, Some(30)) => "out of CPU time".to_string(),
                    (_, Some(s)) => format!("ended by signal {s}"),
                    (Some(c), _) => format!("exited with code {c}"),
                    _ => "ended without a result".to_string(),
                };
                Ended::Failed { error, timed_out: false }
            }
        };
        Ok((ended, code, logs))
    }

    /// A running attempt's output so far (the attempt's end writes the whole tail again).
    async fn live_logs(&self, id: &str, n: i32, logs: &str) {
        let Ok(c) = self.db().conn().await else { return };
        let _ = c
            .execute("update jobs.attempts set logs = $3 where job_id = $1 and n = $2 and status = 'running'", &[&id, &n, &logs])
            .await;
    }

    async fn canceled(&self, id: &str) -> bool {
        let Ok(c) = self.db().conn().await else { return false };
        c.query("select cancel from jobs.jobs where id = $1", &[&id])
            .await
            .ok()
            .and_then(|r| r.first().map(|r| r.get::<_, bool>(0)))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_to_an_hour() {
        assert_eq!(backoff_ms(1), 10_000);
        assert_eq!(backoff_ms(2), 20_000);
        assert_eq!(backoff_ms(3), 40_000);
        assert_eq!(backoff_ms(30), MAX_BACKOFF_MS);
    }

    #[test]
    fn tails_keep_the_end() {
        let mut t = Tail { buf: vec![], cap: 4, dropped: false };
        t.push(b"ab");
        assert_eq!(t.text(), "ab");
        t.push(b"cdef");
        assert_eq!(t.text(), "[earlier output not kept]\ncdef");
    }
}
