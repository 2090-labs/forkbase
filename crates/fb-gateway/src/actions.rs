//! The actions' executor and their admin routes.
//!
//! ```text
//! pending ─ leased ─▶ running ─ ok ─▶ done
//!                     running ─ server error, timeout, 429 ─▶ pending again after 1m, 5m, 30m, 2h, 6h (6 tries)
//!                     running ─ refused (4xx, bad payload, no such connection) ─▶ failed
//! failed ─ retry ─▶ pending (tries start over)        failed ─ dismiss ─▶ dismissed
//! pending ─ the run is undone ─▶ cancelled
//! ```
//! A try whose lease ran out (the server stopped mid-call) is tried again: at least once, so a Slack post or an email
//! may go twice in that window; an `http.request` carries `Idempotency-Key: <effect id>` for receivers that dedupe.

use crate::send::{Sent, send};
use crate::{Gateway, now_ms};
use fb_agents::actions::Action;
use fb_agents::{Fail, Res};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// How many actions run at once, and how many are leased at a time.
const AT_ONCE: usize = 4;
const BATCH: usize = 20;
/// How long a try holds its action before another may take it.
const LEASE_MS: i64 = 60_000;

/// When the try after `attempts` tries is due, from now, with `waits` (seconds) between tries; None after the last.
fn wait_after(waits: &[u64], attempts: i32, said: Option<Duration>) -> Option<i64> {
    if attempts < 1 || attempts as usize > waits.len() {
        return None;
    }
    let base = waits[attempts as usize - 1] as i64 * 1000;
    Some(match said {
        Some(d) => (d.as_millis() as i64).clamp(1000, 3_600_000),
        None => base,
    })
}

const DUE: &str = "(status = 'pending' and next_at <= $1) or (status = 'running' and lease_until < $1)";

pub fn start(g: Gateway) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match g.run_due().await {
                Ok(n) if n > 0 && !g.cfg().managed_tenant => continue,
                Ok(_) => {}
                Err(e) => tracing::debug!("actions: {}", e.message),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

impl Gateway {
    /// Leases the actions due and runs them, `AT_ONCE` at a time; returns how many were tried.
    pub(crate) async fn run_due(&self) -> Res<usize> {
        let now = now_ms();
        let c = self.db().conn().await?;
        // Managed workers lease at most one concurrent batch per second, including retries.
        let limit = if self.cfg().managed_tenant { AT_ONCE } else { BATCH };
        let due = c
            .query(&format!("select effect_id from gateway.actions where {DUE} order by next_at, effect_id limit {limit}"), &[&now])
            .await?;
        let mut leased = vec![];
        for r in &due {
            let id: String = r.get(0);
            let row = c
                .query_opt(
                    &format!(
                        "update gateway.actions set status = 'running', attempts = attempts + 1, lease_until = $2, updated_at = $1 \
                         where effect_id = $3 and ({DUE}) returning run_id, channel, payload, attempts"
                    ),
                    &[&now, &(now + LEASE_MS), &id],
                )
                .await?;
            if let Some(r) = row {
                leased.push((id, r.get::<_, Option<String>>(0), r.get::<_, String>(1), r.get::<_, String>(2), r.get::<_, i32>(3)));
            }
        }
        drop(c);
        let n = leased.len();
        let slots = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
        let mut tasks = vec![];
        for (id, run, channel, payload, attempts) in leased {
            let g = self.clone();
            let permit = slots.clone().acquire_owned().await.map_err(Fail::internal)?;
            tasks.push(tokio::spawn(async move {
                let _permit = permit;
                if let Err(e) = g.try_one(&id, run.as_deref(), &channel, &payload, attempts).await {
                    tracing::warn!(action = %id, "an action: {}", e.message);
                }
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        Ok(n)
    }

    /// A staged tool call's arguments, checked again against its run's policy when it is sent: a world can queue a
    /// `tool.<id>` effect with any arguments by `NOTIFY ON MERGE`, without passing through the tool gateway.
    async fn tool_guardrails(&self, run: Option<&str>, id: &str, arguments: &Value) -> Option<Sent> {
        let (Some(agents), Some(run)) = (self.agents(), run) else { return None };
        let rules = match agents.run_rules(run).await {
            Ok(r) => r,
            Err(e) => return Some(Sent::Again { error: e.message, after: None }),
        };
        // its policy's file doesn't parse: kept until it does, as its limits can't be read
        if let Some(why) = &rules.broken {
            return Some(Sent::Again { error: why.clone(), after: None });
        }
        let broken = rules.guardrails.tool_args(id, arguments);
        if broken.is_empty() {
            return None;
        }
        let ctx = fb_agents::guardrails::HitCtx { run: Some(run.to_string()), actor: "forkbase".into(), ..Default::default() };
        let hit = fb_agents::guardrails::Hit::new("tool_args", id, "tool", fb_agents::guardrails::Act::Block, broken.join("; "));
        agents.record_hits(&ctx, std::slice::from_ref(&hit)).await;
        Some(Sent::Failed(format!("the policy's guardrails refuse {id}: {}", broken.join("; "))))
    }

    async fn try_one(&self, id: &str, run: Option<&str>, channel: &str, payload: &str, attempts: i32) -> Res<()> {
        let started = std::time::Instant::now();
        let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
        let sent = match Action::parse(channel, &payload) {
            Err(why) => Sent::Failed(format!("its payload isn't valid: {why}")),
            Ok(Action::Tool { id, arguments }) => match self.tool_guardrails(run, &id, &arguments).await {
                Some(refused) => refused,
                None => match tokio::time::timeout(Duration::from_secs(70), self.tools().send(run, &id, &arguments)).await {
                    Ok(s) => s,
                    Err(_) => Sent::Again { error: "it took too long".into(), after: None },
                },
            },
            Ok(a @ (Action::Account { .. } | Action::Typed(_))) => {
                match tokio::time::timeout(crate::send::TIMEOUT + Duration::from_secs(20), self.accounts().send_action(self.agents(), run, &a)).await {
                    Ok(s) => s,
                    Err(_) => Sent::Again { error: "it took too long".into(), after: None },
                }
            }
            Ok(a) => match tokio::time::timeout(crate::send::TIMEOUT + Duration::from_secs(5), send(self.connections(), id, &a)).await {
                Ok(s) => s,
                Err(_) => Sent::Again { error: "it took too long".into(), after: None },
            },
        };
        let summary = Action::parse(channel, &payload).map(|a| a.summary()).unwrap_or_else(|_| channel.to_string());
        // what happened is written down before anything else: a write that fails (the database busy or away) is tried
        // again, since an action left `running` waits out its lease and is then sent a second time
        let mut tries = 0;
        let (kind, ok, line, detail) = loop {
            match self.record(id, &sent, attempts, &summary, channel).await {
                Ok(r) => break r,
                Err(e) if tries < 5 => {
                    tries += 1;
                    tracing::warn!(action = %id, "writing an action's outcome (try {tries}): {}", e.message);
                    tokio::time::sleep(Duration::from_millis(250 << tries)).await;
                }
                Err(e) => return Err(e),
            }
        };
        if let Some(r) = run {
            self.observe().record(r, kind, ok, Some(started.elapsed()), Some("forkbase"), line, detail);
        }
        Ok(())
    }

    /// Writes a try's outcome on the action: done, pending again (with when), or failed. What to record about it.
    async fn record(&self, id: &str, sent: &Sent, attempts: i32, summary: &str, channel: &str) -> Res<(&'static str, bool, String, Value)> {
        let c = self.db().conn().await?;
        let now = now_ms();
        Ok(match sent {
            Sent::Done(result) => {
                c.execute(
                    "update gateway.actions set status = 'done', result = $2, last_error = null, lease_until = null, updated_at = $3 \
                     where effect_id = $1 and status = 'running'",
                    &[&id, &result.to_string(), &now],
                )
                .await?;
                ("action.done", true, format!("Sent: {summary}"), json!({ "effect": id, "channel": channel, "attempt": attempts, "result": result }))
            }
            Sent::Again { error, after } => match wait_after(&self.cfg().retry_waits_s, attempts, *after) {
                Some(wait) => {
                    c.execute(
                        "update gateway.actions set status = 'pending', next_at = $2, last_error = $3, lease_until = null, updated_at = $4 \
                         where effect_id = $1 and status = 'running'",
                        &[&id, &(now + wait), error, &now],
                    )
                    .await?;
                    (
                        "action.retry",
                        false,
                        format!("Not sent ({error}): tried again in {}s", wait / 1000),
                        json!({ "effect": id, "channel": channel, "attempt": attempts, "error": error, "next_at": now + wait }),
                    )
                }
                None => {
                    self.fail(&c, id, error, now).await?;
                    ("action.failed", false, format!("Not sent after {attempts} tries: {error}"), json!({ "effect": id, "channel": channel, "attempt": attempts, "error": error }))
                }
            },
            Sent::Failed(error) => {
                self.fail(&c, id, error, now).await?;
                ("action.failed", false, format!("Not sent: {error}"), json!({ "effect": id, "channel": channel, "attempt": attempts, "error": error }))
            }
        })
    }

    async fn fail(&self, c: &fb_db::Conn, id: &str, error: &str, now: i64) -> Res<()> {
        c.execute(
            "update gateway.actions set status = 'failed', last_error = $2, lease_until = null, updated_at = $3 \
             where effect_id = $1 and status = 'running'",
            &[&id, &error, &now],
        )
        .await?;
        Ok(())
    }

    /// `GET /actions?status=&run=&limit=`: newest first.
    pub(crate) async fn list_actions(&self, status: Option<&str>, run: Option<&str>, limit: i64) -> Res<Value> {
        let c = self.db().conn().await?;
        let mut wheres = vec![];
        let mut params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = vec![];
        if let Some(s) = &status {
            params.push(s);
            wheres.push(format!("status = ${}", params.len()));
        }
        if let Some(r) = &run {
            params.push(r);
            wheres.push(format!("run_id = ${}", params.len()));
        }
        let filter = if wheres.is_empty() { String::new() } else { format!("where {}", wheres.join(" and ")) };
        let rows = c
            .query(
                &format!(
                    "select effect_id, run_id, channel, payload, status, attempts, next_at, last_error, result, created_at, updated_at \
                     from gateway.actions {filter} order by created_at desc, effect_id desc limit {}",
                    limit.clamp(1, 500)
                ),
                &params,
            )
            .await?;
        let list: Vec<Value> = rows
            .iter()
            .map(|r| {
                let channel: String = r.get(2);
                let payload: Value = serde_json::from_str(&r.get::<_, String>(3)).unwrap_or(Value::Null);
                let summary = Action::parse(&channel, &payload).ok().map(|a| a.summary());
                json!({
                    "id": r.get::<_, String>(0), "run": r.get::<_, Option<String>>(1), "channel": channel, "summary": summary,
                    "payload": payload, "status": r.get::<_, String>(4), "attempts": r.get::<_, i32>(5),
                    "next_at": r.get::<_, i64>(6), "error": r.get::<_, Option<String>>(7),
                    "result": r.get::<_, Option<String>>(8).and_then(|x| serde_json::from_str::<Value>(&x).ok()),
                    "created_at": r.get::<_, i64>(9), "updated_at": r.get::<_, i64>(10),
                })
            })
            .collect();
        Ok(json!({ "actions": list }))
    }

    /// `POST /actions/:id/retry` (a failed action goes again, its tries start over) and `/dismiss` (a failed one is
    /// set aside).
    pub(crate) async fn decide_action(&self, id: &str, what: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let now = now_ms();
        let (to, sql) = match what {
            "retry" => (
                "pending",
                "update gateway.actions set status = 'pending', attempts = 0, next_at = $2, last_error = null, updated_at = $2 \
                 where effect_id = $1 and status = 'failed' returning run_id",
            ),
            "dismiss" => ("dismissed", "update gateway.actions set status = 'dismissed', updated_at = $2 where effect_id = $1 and status = 'failed' returning run_id"),
            _ => return Err(Fail::not_found("retry or dismiss")),
        };
        let Some(row) = c.query_opt(sql, &[&id, &now]).await? else {
            let rows = c.query("select status from gateway.actions where effect_id = $1", &[&id]).await?;
            return Err(match rows.first() {
                None => Fail::not_found(format!("there is no action {id}")),
                Some(r) => Fail::conflict("not_failed", format!("action {id} is {}: only a failed action is retried or dismissed", r.get::<_, String>(0))),
            });
        };
        if let Some(run) = row.get::<_, Option<String>>(0) {
            self.observe().record(&run, &format!("action.{what}"), true, None, None, format!("Action {id} {what}"), json!({ "effect": id }));
        }
        Ok(json!({ "id": id, "status": to }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tries_back_off() {
        let w = fb_core::GatewayConfig::default().retry_waits_s;
        assert_eq!(wait_after(&w, 1, None), Some(60_000));
        assert_eq!(wait_after(&w, 2, None), Some(300_000));
        assert_eq!(wait_after(&w, 5, None), Some(21_600_000));
        assert_eq!(wait_after(&w, 6, None), None);
        assert_eq!(wait_after(&w, 1, Some(Duration::from_secs(7200))), Some(3_600_000));
        assert_eq!(wait_after(&w, 1, Some(Duration::from_secs(0))), Some(1000));
        assert_eq!(wait_after(&[], 1, None), None);
    }
}
