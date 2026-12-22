//! What happened, and who hears of it.
//!
//! - **Events** (`agents.events`): `run.created`, `run.held`, `run.merged`, `run.rejected`, `run.conflict`,
//!   `run.discarded`, `run.expired`, `run.undone`, and `effect.<channel>` for each side effect a merge queued.
//! - **Webhooks:** each event goes to every webhook whose `events` match it (`*`, a type, or a prefix `run.*`), as
//!   `POST {id, type, run, created_at, data}` signed with the webhook's secret: header `forkbase-signature:
//!   t=<unix s>,v1=<hex HMAC-SHA256 of "<t>.<body>">`. A delivery that fails is tried again after 2, 4, 8 ... s
//!   (at most an hour apart), 12 times in all.
//! - **Held runs** are also sent to Slack (`agents.slack_webhook_url`) and emailed to `agents.approver_emails`, each
//!   with a signed link to the approval page (`GET /agents/v1/approvals/<token>`), good while the run may be held.
//! - **Effects:** the engine queues a merge's `NOTIFY ON MERGE` effects in main's outbox; a worker claims them, makes
//!   each an `effect.<channel>` event, and acknowledges them (at least once: the effect's id is its event's id, for
//!   receivers that must not act twice).

use crate::runs::Run;
use crate::{Agents, Fail, Res, now_ms};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use std::time::Duration;

/// The longest a delivery waits before its next try, and how many tries it gets.
const MAX_WAIT_S: i64 = 3600;
const TRIES: i32 = 12;
/// How long a claim on the engine's outbox lasts: what a process that stopped mid-batch delays its effects by. Keeping
/// a batch takes well under a second (a pool wait at most 30 s); the claim is idempotent: one that runs out is claimed
/// again and kept once.
const CLAIM_LEASE: &str = "1 minute";

/// Whether a webhook listening for `filter` hears `event`.
pub fn matches(filter: &str, event: &str) -> bool {
    filter == "*" || filter == event || filter.strip_suffix(".*").is_some_and(|p| event.starts_with(&format!("{p}.")))
}

/// `t=<ts>,v1=<hex>`: the signature of `body` sent at `ts`.
pub fn signature(secret: &str, ts: i64, body: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(format!("{ts}.{body}").as_bytes());
    format!("t={ts},v1={}", hex::encode(mac.finalize().into_bytes()))
}

impl Agents {
    /// Records an event and queues it for every webhook that listens for it. Never fails the caller: an event that
    /// can't be recorded is logged.
    pub(crate) async fn emit(&self, kind: &str, run: Option<&str>, payload: Value) {
        // a trial (dry run, eval case, replay) records no events: no webhook hears of it, no trigger starts from it
        if let Some(r) = run
            && self.is_trial(r).await
        {
            return;
        }
        if let Err(e) = self.try_emit(&fb_core::id("evt_"), kind, run, &payload).await {
            tracing::warn!(kind, "recording an event: {}", e.message);
        }
    }

    /// The event and its queued deliveries are written in one transaction: an effect is acknowledged only once both
    /// are kept.
    async fn try_emit(&self, id: &str, kind: &str, run: Option<&str>, payload: &Value) -> Res<bool> {
        let mut conn = self.db().conn().await?;
        let c = conn.transaction().await?;
        let now = now_ms();
        let n = c
            .execute(
                "insert into agents.events (id, type, run_id, payload, created_at) values ($1, $2, $3, $4, $5) \
                 on conflict (id) do nothing",
                &[&id, &kind, &run, &payload.to_string(), &now],
            )
            .await?;
        if n == 0 {
            return Ok(false);
        }
        for h in c.query("select id, events from agents.webhooks", &[]).await? {
            let (hid, events): (String, String) = (h.get(0), h.get(1));
            let filters: Vec<String> = serde_json::from_str(&events).unwrap_or_default();
            if filters.iter().any(|f| matches(f, kind)) {
                c.execute(
                    "insert into agents.deliveries (webhook_id, event_id, next_at) values ($1, $2, $3) on conflict do nothing",
                    &[&hid, &id, &now],
                )
                .await?;
            }
        }
        c.commit().await?;
        if let Some(r) = run {
            self.ledger_event(kind, r, payload).await;
        }
        Ok(true)
    }

    /// Delivers what is due; returns how many were tried.
    async fn deliver_due(&self) -> Res<usize> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select d.webhook_id, d.event_id, d.attempts, w.url, w.secret, e.type, e.run_id, e.payload, e.created_at \
                 from agents.deliveries d join agents.webhooks w on w.id = d.webhook_id \
                 join agents.events e on e.id = d.event_id \
                 where not d.done and d.next_at <= $1 order by d.next_at limit 20",
                &[&now_ms()],
            )
            .await?;
        drop(c);
        for r in &rows {
            let (hid, eid, attempts, url, sealed): (String, String, i32, String, String) =
                (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let (kind, run, payload, at): (String, Option<String>, String, i64) = (r.get(5), r.get(6), r.get(7), r.get(8));
            let secret = self.sealer().open(&sealed).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
            let data: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            let body = json!({ "id": eid, "type": kind, "run": run, "created_at": at, "data": data }).to_string();
            let ts = now_ms() / 1000;
            let sent = self
                .http()
                .post(&url)
                .header("content-type", "application/json")
                .header("forkbase-signature", signature(&secret, ts, &body))
                .header("forkbase-event", &kind)
                .header("forkbase-delivery", &eid)
                .body(body)
                .send()
                .await;
            let error = match sent {
                Ok(res) if res.status().is_success() => None,
                Ok(res) => Some(format!("HTTP {}", res.status().as_u16())),
                Err(e) => Some(e.to_string()),
            };
            let c = self.db().conn().await?;
            match error {
                None => {
                    c.execute(
                        "update agents.deliveries set done = true, attempts = attempts + 1, last_error = null \
                         where webhook_id = $1 and event_id = $2",
                        &[&hid, &eid],
                    )
                    .await?;
                }
                Some(err) => {
                    let tries = attempts + 1;
                    let wait = (1i64 << tries.min(12)).min(MAX_WAIT_S) * 1000;
                    c.execute(
                        "update agents.deliveries set attempts = $3, next_at = $4, done = $5, last_error = $6 \
                         where webhook_id = $1 and event_id = $2",
                        &[&hid, &eid, &tries, &(now_ms() + wait), &(tries >= TRIES), &err],
                    )
                    .await?;
                    tracing::debug!(%url, tries, "webhook delivery failed: {err}");
                }
            }
        }
        Ok(rows.len())
    }

    /// A signed link to the approval page of `run`, for `who` (an email, or "slack").
    pub(crate) async fn approval_link(&self, run: &Run, who: &str) -> Res<String> {
        let exp = now_ms() / 1000 + self.cfg().hold_ttl_s as i64;
        let token = self
            .auth()
            .keys()
            .sign(json!({ "aud": "forkbase:approval", "run": run.id, "for": who, "exp": exp }))
            .await
            .map_err(|e| Fail::internal(e.message))?;
        Ok(format!("{}{}/approvals/{token}", self.external(), crate::PREFIX))
    }

    /// The run an approval link is for, and for whom it was sent.
    pub(crate) async fn approval_claims(&self, token: &str) -> Res<(String, String)> {
        let c = self.auth().keys().verify(token).await.filter(|c| c["aud"] == "forkbase:approval");
        let c = c.ok_or_else(|| Fail::forbidden("this approval link isn't valid, or has expired"))?;
        Ok((c["run"].as_str().unwrap_or_default().to_string(), c["for"].as_str().unwrap_or("link").to_string()))
    }

    /// Effects the engine queued: claims them, records each as an event, acknowledges them. An effect that can't be
    /// kept (the database busy or away) goes back to the outbox at once, to be claimed again on the next pass; the
    /// others in its batch go on. A claim that is never answered (this process stopped) runs out after `CLAIM_LEASE`.
    async fn take_effects(&self) -> Res<usize> {
        if self.engine().url().is_none() {
            return Ok(0);
        }
        let rows = self.engine().sql(&format!("claim outbox limit 20 lease '{CLAIM_LEASE}' idempotent"), vec![], None).await?;
        let (mut done, mut again) = (vec![], vec![]);
        for r in &rows {
            let Some(id) = r["id"].as_str().map(String::from) else { continue };
            match self.take_effect(&id, r).await {
                Ok(()) => done.push(crate::lit(&id)),
                Err(e) => {
                    tracing::warn!(effect = %id, "keeping an effect the engine released (claimed again shortly): {}", e.message);
                    again.push(format!("{} attempt {}", crate::lit(&id), r["attempts"].as_i64().unwrap_or(1)));
                }
            }
        }
        if !done.is_empty() {
            self.engine().sql(&format!("ack outbox {}", done.join(", ")), vec![], None).await?;
        }
        if !again.is_empty() {
            // queued again now rather than when the lease runs out; if this fails too, the lease still does it
            if let Err(e) = self.engine().sql(&format!("retry outbox {}", again.join(", ")), vec![], None).await {
                tracing::warn!("handing effects back to the engine's outbox: {}", e.message);
            }
            return Err(Fail::internal(format!("{} of {} effects weren't kept", again.len(), rows.len())));
        }
        Ok(rows.len())
    }

    /// One claimed effect: kept as an action if Forkbase performs it, and recorded as an event (both once, by its id).
    async fn take_effect(&self, id: &str, r: &Value) -> Res<()> {
        let channel = r["channel"].as_str().unwrap_or("effect");
        let world = r["merged_from"].as_str();
        let run = run_of_world(world);
        let payload: Value = match &r["payload"] {
            Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone())),
            v => v.clone(),
        };
        let data = json!({ "id": id, "channel": channel, "payload": payload, "world": world, "approved": r["approved"] });
        // the built-in channels: kept as an action for the gateway to send (once: the effect's id is its key)
        if self.performs(channel, queued_at(id)).await? {
            self.keep_action(id, run.clone(), channel, &payload).await?;
        }
        // the effect's id is its event's id: claimed twice, it is recorded once
        self.try_emit(&format!("eff_{id}"), &format!("effect.{channel}"), run.as_deref(), &data).await?;
        Ok(())
    }

    /// Effects' events and ledger entries kept under their world's name (`world_<x>`, up to 1.0.1) are put under their
    /// run's id, once per database. Not a migration: an older Forkbase refuses a database with a newer one's, and
    /// going back to it would be cut off for this.
    async fn name_effect_runs(&self) -> Res<()> {
        let mut conn = self.db().conn().await?;
        let c = conn.transaction().await?;
        if !c.query("select 1 from gateway.settings where key = 'effect_runs_named'", &[]).await?.is_empty() {
            return Ok(());
        }
        let mut n = 0;
        for (table, kind) in [("agents.events", "type"), ("observe.ledger", "kind")] {
            let q = format!(
                "update {table} set run_id = 'run_' || substr(run_id, 7) where {kind} like 'effect.%' and substr(run_id, 1, 6) = 'world_'"
            );
            n += c.execute(&q, &[]).await?;
        }
        c.execute(
            "insert into gateway.settings (key, value) values ('effect_runs_named', $1) on conflict (key) do nothing",
            &[&now_ms().to_string()],
        )
        .await?;
        c.commit().await?;
        if n > 0 {
            tracing::info!(rows = n, "effects' events and ledger entries now name their run");
        }
        Ok(())
    }
}

impl Agents {
    /// Keeps a released effect as a pending action, sent by the gateway's executor.
    async fn keep_action(&self, id: &str, run: Option<String>, channel: &str, payload: &Value) -> Res<()> {
        let c = self.db().conn().await?;
        let now = now_ms();
        let n = c
            .execute(
                "insert into gateway.actions (effect_id, run_id, channel, payload, status, attempts, next_at, created_at, updated_at) \
                 values ($1, $2, $3, $4, 'pending', 0, $5, $5, $5) on conflict (effect_id) do nothing",
                &[&id, &run, &channel, &payload.to_string(), &now],
            )
            .await?;
        if n == 1
            && let Some(r) = &run
        {
            let summary = crate::actions::Action::parse(channel, payload).map(|a| a.summary()).unwrap_or_else(|e| format!("{channel}: {e}"));
            self.observe().record(r, "action.queued", true, None, None, format!("Released by the merge: {summary}"), json!({ "effect": id, "channel": channel }));
        }
        Ok(())
    }
}

/// When an outbox entry was queued: its id is `<unix ms>-<hex>`.
fn queued_at(id: &str) -> i64 {
    id.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0)
}

/// The run whose world an effect came from: run `run_<x>` works in world `world_<x>`.
fn run_of_world(world: Option<&str>) -> Option<String> {
    world.and_then(|w| w.strip_prefix("world_")).map(|x| format!("run_{x}"))
}

/// Announces a held run: the event, Slack, and emails to the approvers.
pub async fn held(a: &Agents, run: &Run, outcome: &Value) {
    let link = a.approval_link(run, "webhook").await.ok();
    a.emit(
        "run.held",
        Some(&run.id),
        json!({ "run": run.id, "intent": run.intent, "reasons": outcome["reasons"], "changes": outcome["changes"],
                "approval_url": link }),
    )
    .await;
    let what = run.intent.clone().unwrap_or_else(|| format!("run {}", run.id));
    let why = outcome["reasons"].as_str().unwrap_or("its merge policy asks for a person").to_string();
    // the Slack app (a `slack` connection with an approvals channel) posts it instead, with buttons
    if let Some(hook) = a.cfg().slack_webhook_url.clone().filter(|h| !h.is_empty())
        && !slack_app_on(a).await
        && let Ok(link) = a.approval_link(run, "slack").await
    {
        let text = format!("An agent's change needs approval: *{what}*\n{why}\n<{link}|Review it>");
        if let Err(e) = a.http().post(hook.as_str()).json(&json!({ "text": text })).send().await {
            tracing::warn!("announcing a held run to Slack: {e}");
        }
    }
    for to in a.cfg().approver_emails.clone() {
        let Ok(link) = a.approval_link(run, &to).await else { continue };
        let body = format!("{what}\n\nWhy it waits for you: {why}");
        if let Err(e) = a.auth().mailer().notice(&to, "approval", "An agent's change needs your approval", &body, "Review it", &link).await {
            tracing::warn!(%to, "emailing an approver: {}", e.message);
        }
    }
}

/// Whether a `slack` connection posts held runs to an approvals channel (the gateway's Slack app).
async fn slack_app_on(a: &Agents) -> bool {
    let Ok(c) = a.db().conn().await else { return false };
    c.query("select 1 from gateway.connections where kind = 'slack' and meta like '%\"approvals_channel\"%' limit 1", &[])
        .await
        .is_ok_and(|r| !r.is_empty())
}

pub fn start_deliveries(a: Agents) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match a.deliver_due().await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => tracing::warn!("webhook deliveries: {}", e.message),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

pub fn start_effects(a: Agents) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = a.name_effect_runs().await {
            tracing::warn!("putting older effects' events under their run (tried again at the next start): {}", e.message);
        }
        loop {
            match a.take_effects().await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => tracing::debug!("the engine's outbox: {}", e.message),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_match_events() {
        assert!(matches("*", "run.held"));
        assert!(matches("run.held", "run.held"));
        assert!(matches("run.*", "run.merged"));
        assert!(matches("effect.*", "effect.payments"));
        assert!(!matches("run.*", "effect.payments"));
        assert!(!matches("run", "run.held"));
    }

    #[test]
    fn effects_name_their_time_and_run() {
        assert_eq!(queued_at("1790590000000-9f2c41d07e6a13b5"), 1790590000000);
        assert_eq!(queued_at("x"), 0);
        assert_eq!(run_of_world(Some("world_abc")).as_deref(), Some("run_abc"));
        assert_eq!(run_of_world(Some("fix")), None);
    }

    #[test]
    fn signatures_are_hmac_sha256() {
        // HMAC-SHA256("key", "1.{}")
        let s = signature("key", 1, "{}");
        assert!(s.starts_with("t=1,v1="));
        assert_eq!(s.len(), "t=1,v1=".len() + 64);
        assert_ne!(s, signature("other", 1, "{}"));
    }
}
