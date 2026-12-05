//! What starts jobs without a call: schedules (cron, UTC), table triggers (a table's changes, as realtime hears them),
//! event triggers (Forkbase's events: runs, effects, jobs); and the sweeps that take back jobs whose server went
//! away and delete old finished jobs.
//!
//! Each start is keyed (`dedupe`), so several Forkbase processes on one database start each job once.

use crate::{Jobs, Res, now_ms};
use serde_json::{Value, json};
use std::time::Duration;

/// Jobs that triggered jobs that triggered jobs ... stop at this depth: a trigger on `job.failed` whose job fails
/// doesn't loop forever.
const MAX_DEPTH: i32 = 3;

pub fn start_schedules(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = j.due_schedules().await {
                tracing::warn!("jobs: schedules: {}", e.message);
            }
            // table triggers changed through another server sharing the database
            if let Err(e) = j.load_triggers().await {
                tracing::warn!("jobs: reading triggers: {}", e.message);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    })
}

pub fn start_table_triggers(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut rx = j.inner.realtime.subscribe();
        loop {
            match rx.recv().await {
                Ok(change) => {
                    if let Err(e) = j.on_change(&change).await {
                        tracing::warn!("jobs: a table trigger: {}", e.message);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("jobs: {n} table changes came faster than triggers could start jobs and were missed")
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}

pub fn start_event_triggers(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match j.read_events().await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => tracing::warn!("jobs: event triggers: {}", e.message),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

pub fn start_sweeps(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = j.sweep().await {
                tracing::warn!("jobs: sweeping: {}", e.message);
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    })
}

/// Whether event type `event` matches a trigger's filter: `*`, the type, or a prefix ending in `.*`.
pub fn matches(filter: &str, event: &str) -> bool {
    filter == "*" || filter == event || filter.strip_suffix(".*").is_some_and(|p| event.starts_with(&format!("{p}.")))
}

impl Jobs {
    /// Starts the schedules that are due. Moving a schedule's `next_at` on and queueing its job are one transaction:
    /// a server that stops (or a database error) between them loses neither, and the move, conditional on the
    /// `next_at` read, lets only one of several servers start each occurrence.
    async fn due_schedules(&self) -> Res<()> {
        let now = now_ms();
        let c = self.db().conn().await?;
        let rows = c
            .query("select id, function_id, cron, payload, next_at from jobs.schedules where enabled and next_at <= $1", &[&now])
            .await?;
        drop(c);
        let mut queued = false;
        for r in &rows {
            let (id, fid, text, payload, due): (String, String, String, String, i64) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let next = crate::Cron::parse(&text).ok().and_then(|c| c.next_after(now));
            let f = self.function_by_id(&fid).await?;
            let mut c = self.db().conn().await?;
            let tx = c.transaction().await?;
            // whoever moves next_at on starts this one
            let taken = match next {
                Some(n) => tx.execute("update jobs.schedules set next_at = $3, last_at = $2 where id = $1 and next_at = $2", &[&id, &due, &n]).await?,
                None => tx.execute("update jobs.schedules set enabled = false, last_at = $2 where id = $1 and next_at = $2", &[&id, &due]).await?,
            };
            if taken == 0 {
                continue; // (dropping `tx` rolls it back)
            }
            if fb_core::fault::failed(&format!("jobs.schedule:{id}")) {
                return Err(crate::Fail::internal("stopped between moving a schedule on and queueing its job (a test's fault)"));
            }
            if let Some(f) = f.filter(|f| !f.disabled) {
                let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                let body = payload.to_string();
                if body.len() > crate::store::MAX_JSON {
                    tracing::warn!(schedule = %id, "jobs: a schedule's payload is over {} KB; not started", crate::store::MAX_JSON / 1024);
                } else {
                    // the occurrence's key makes a second start of it (by any server) a no-op
                    let source = format!("schedule:{id}");
                    let dedupe = format!("schedule:{id}:{due}");
                    let made = tx
                        .execute(
                            "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, \
                             source, depth, dedupe, created_at, updated_at) \
                             values ($1, $2, $3, $4, 'queued', $5, $6, $7, $8, 0, $9, $10, $10) on conflict do nothing",
                            &[&fb_core::id("job_"), &f.id, &f.name, &f.version, &body, &f.max_attempts, &now, &source, &dedupe, &now_ms()],
                        )
                        .await?;
                    queued |= made > 0;
                }
            }
            tx.commit().await?;
        }
        if queued {
            self.wake();
        }
        Ok(())
    }

    async fn on_change(&self, ch: &fb_realtime::Change) -> Res<()> {
        let name = format!("{}.{}", ch.schema, ch.table);
        let op = ch.op.to_ascii_lowercase();
        let hits: Vec<_> = self
            .triggers()
            .await
            .into_iter()
            .filter(|t| t.enabled && t.kind == "table" && t.target == name && t.ops.iter().any(|o| *o == op))
            .collect();
        if hits.is_empty() {
            return Ok(());
        }
        // as Supabase's database webhooks send it
        let payload = json!({
            "type": ch.op, "schema": ch.schema, "table": ch.table, "at": ch.at,
            "record": ch.new, "old_record": ch.old, "too_big": ch.too_big,
        });
        let key = fb_core::sha256_hex(&payload.to_string());
        for t in hits {
            let Some(f) = self.function_by_id(&t.function_id).await? else { continue };
            if f.disabled {
                continue;
            }
            self.enqueue(&f, &payload, now_ms(), &format!("trigger:{}", t.id), 0, Some(format!("trigger:{}:{key}", t.id))).await?;
        }
        Ok(())
    }

    /// Reads Forkbase's events past the cursor and starts the jobs their triggers ask for; returns how many it read.
    async fn read_events(&self) -> Res<usize> {
        // triggers made, changed or deleted through another server sharing the database are seen within a pass
        self.load_triggers().await?;
        let hits: Vec<_> = self.triggers().await.into_iter().filter(|t| t.enabled && t.kind == "event").collect();
        if hits.is_empty() {
            return Ok(0);
        }
        let (at, last) = match self.cursor("events").await? {
            Some(c) => c,
            None => {
                self.set_cursor("events", now_ms(), "").await?;
                return Ok(0);
            }
        };
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select id, type, run_id, payload, created_at from agents.events \
                 where created_at > $1 or (created_at = $1 and id > $2) order by created_at, id limit 200",
                &[&at, &last],
            )
            .await?;
        drop(c);
        for r in &rows {
            let (id, kind, run, payload, created): (String, String, Option<String>, String, i64) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let data: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            // a job's events say how deep it is; a run's events take the depth of the job that opened the run, so a
            // trigger on run.created (or *) for an agent function doesn't start jobs forever
            let mut depth = data["depth"].as_i64().map(|d| d as i32 + 1);
            if depth.is_none()
                && let Some(run) = &run
            {
                let c = self.db().conn().await?;
                let rows = c.query("select depth from jobs.jobs where agent_run = $1", &[run]).await?;
                depth = rows.first().map(|r| r.get::<_, i32>(0) + 1);
            }
            let depth = depth.unwrap_or(0);
            for t in hits.iter().filter(|t| matches(&t.target, &kind)) {
                if depth >= MAX_DEPTH {
                    tracing::warn!(trigger = %t.id, event = %id, "jobs: not starting a job {MAX_DEPTH} triggers deep");
                    continue;
                }
                let Some(f) = self.function_by_id(&t.function_id).await? else { continue };
                if f.disabled {
                    continue;
                }
                let payload = json!({ "id": id, "type": kind, "run": run, "data": data, "created_at": created });
                self.enqueue(&f, &payload, now_ms(), &format!("trigger:{}", t.id), depth, Some(format!("trigger:{}:{id}", t.id))).await?;
            }
            self.set_cursor("events", created, &id).await?;
        }
        Ok(rows.len())
    }

    /// Jobs whose lease ran out (their server stopped) go back in line, or fail on their last attempt; finished jobs
    /// older than `jobs.keep_days` are deleted.
    async fn sweep(&self) -> Res<()> {
        let now = now_ms();
        let c = self.db().conn().await?;
        let lost = c
            .query("select id, attempts, max_attempts from jobs.jobs where status = 'running' and lease_until < $1", &[&now])
            .await?;
        drop(c);
        for r in &lost {
            let (id, n, max): (String, i32, i32) = (r.get(0), r.get(1), r.get(2));
            let msg = "lost: the server running it stopped";
            if n >= max {
                self.finish_failed(&id, n, msg, None, None).await;
            } else {
                let c = self.db().conn().await?;
                c.execute(
                    "update jobs.jobs set status = 'queued', run_at = $2, error = $3, token_hash = null, lease_until = null, \
                     updated_at = $2 where id = $1 and status = 'running' and lease_until < $2",
                    &[&id, &now, &msg],
                )
                .await?;
                c.execute(
                    "update jobs.attempts set status = 'failed', error = $2, ended_at = $3 where job_id = $1 and status = 'running'",
                    &[&id, &msg, &now],
                )
                .await?;
            }
        }
        // slots of jobs that aren't running any more (their server stopped before giving them back)
        let c = self.db().conn().await?;
        let held = c.query("select s.job_id from jobs.slots s left join jobs.jobs j on j.id = s.job_id where j.status is null or j.status <> 'running'", &[]).await?;
        for r in &held {
            let id: String = r.get(0);
            c.execute("delete from jobs.slots where job_id = $1", &[&id]).await?;
        }
        // the requests (and callers' tokens) of HTTP calls whose jobs have ended
        let ended = c
            .query(
                "select r.job_id from jobs.requests r left join jobs.jobs j on j.id = r.job_id \
                 where j.status is null or j.status not in ('queued', 'running')",
                &[],
            )
            .await?;
        for r in &ended {
            let id: String = r.get(0);
            c.execute("delete from jobs.requests where job_id = $1", &[&id]).await?;
        }
        drop(c);
        if self.cfg().keep_days > 0 {
            let before = now - self.cfg().keep_days as i64 * 86_400_000;
            let c = self.db().conn().await?;
            let old = c
                .query(
                    "select id from jobs.jobs where status in ('succeeded', 'failed', 'canceled') and finished_at < $1 limit 500",
                    &[&before],
                )
                .await?;
            for r in &old {
                let id: String = r.get(0);
                c.execute("delete from jobs.steps where job_id = $1", &[&id]).await?;
                c.execute("delete from jobs.slots where job_id = $1", &[&id]).await?;
                c.execute("delete from jobs.attempts where job_id = $1", &[&id]).await?;
                c.execute("delete from jobs.jobs where id = $1", &[&id]).await?;
            }
        }
        if !lost.is_empty() {
            self.wake();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn event_filters() {
        assert!(matches("*", "run.held"));
        assert!(matches("run.held", "run.held"));
        assert!(matches("effect.*", "effect.email"));
        assert!(!matches("effect.*", "effects.x"));
        assert!(!matches("run.held", "run.merged"));
    }
}
