//! Runs: a world per run, worked in as an engine agent made for that run, merged by its policy or by a person.
//!
//! ```text
//! open ──propose──> (merging) ──> merged ──undo──> undone
//!   │        └────> held ──approve──> merged
//!   │                 └──reject───> rejected
//!   ├──discard──> discarded
//!   └──(run_ttl passes; held: hold_ttl)──> expired
//! ```
//!
//! The run's engine agent has the rights to read, fork, write its own world and merge it into main, keeping to its
//! merge policy; its token is good for the run's time and its world is kept while the run may be held. Once a run
//! ends, its engine agent is dropped.

use crate::{Agents, Fail, Res, Who, notify, now_ms};
use axum::http::StatusCode;
use fb_core::DbMode;
use serde_json::{Value, json};

/// What a run's engine agent may do.
const CAN: [&str; 5] = ["read", "fork", "write_own", "merge_own", "write_main"];

pub mod status {
    pub const OPEN: &str = "open";
    pub const HELD: &str = "held";
    pub const MERGED: &str = "merged";
    pub const REJECTED: &str = "rejected";
    pub const DISCARDED: &str = "discarded";
    pub const EXPIRED: &str = "expired";
    pub const UNDONE: &str = "undone";
    /// Claimed by the one request merging it (a proposal or an approval), so no other decision runs meanwhile.
    pub const MERGING: &str = "merging";
}

/// A run, as kept.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub agent_id: Option<String>,
    pub status: String,
    pub world: String,
    pub engine_token: String,
    pub policy: Option<String>,
    pub intent: Option<String>,
    pub act_as: Option<Value>,
    pub meta: Option<Value>,
    pub outcome: Option<Value>,
    pub held_version: Option<i64>,
    pub epoch: Option<String>,
    pub decided_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: i64,
    pub thread: Option<String>,
    pub parent: Option<String>,
}

const COLUMNS: &str = "id, agent_id, status, world, engine_token, policy, intent, act_as, meta, outcome, held_version, \
                       epoch, decided_by, created_at, updated_at, expires_at, thread, parent";

fn json_of(s: Option<String>) -> Option<Value> {
    s.and_then(|s| serde_json::from_str(&s).ok())
}

fn row(r: &tokio_postgres::Row) -> Run {
    Run {
        id: r.get(0),
        agent_id: r.get(1),
        status: r.get(2),
        world: r.get(3),
        engine_token: r.get(4),
        policy: r.get(5),
        intent: r.get(6),
        act_as: json_of(r.get(7)),
        meta: json_of(r.get(8)),
        outcome: json_of(r.get(9)),
        held_version: r.get(10),
        epoch: r.get(11),
        decided_by: r.get(12),
        created_at: r.get(13),
        updated_at: r.get(14),
        expires_at: r.get(15),
        thread: r.get(16),
        parent: r.get(17),
    }
}

impl Agents {
    pub(crate) async fn run(&self, id: &str) -> Res<Run> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {COLUMNS} from agents.runs where id = $1"), &[&id]).await?;
        rows.first().map(row).ok_or_else(|| Fail::not_found(format!("no run {id}")))
    }

    /// The run `id`, if `who` may see and act on it.
    pub async fn run_for(&self, who: &Who, id: &str) -> Res<Run> {
        let run = self.run(id).await;
        let allowed = |r: &Run| match who {
            Who::Service => true,
            Who::Agent(a) => r.agent_id.as_deref() == Some(a.id.as_str()),
            Who::Run(rid) => rid == &r.id,
        };
        match run {
            Ok(r) if allowed(&r) => Ok(r),
            // another's run is reported as missing, as one that isn't there
            _ => Err(Fail::not_found(format!("no run {id}"))),
        }
    }

    pub(crate) fn engine_token(&self, run: &Run) -> Res<String> {
        let b = self.sealer().open(&run.engine_token).ok_or_else(|| Fail::internal("a run's engine token can't be opened"))?;
        String::from_utf8(b).map_err(Fail::internal)
    }

    /// A run as the API shows it.
    pub fn show(&self, r: &Run) -> Value {
        json!({
            "id": r.id, "agent_id": r.agent_id, "status": r.status, "world": r.world, "policy": r.policy,
            "intent": r.intent, "act_as": r.act_as.as_ref().map(|a| a["role"].clone()), "meta": r.meta,
            "outcome": r.outcome, "held_version": r.held_version, "decided_by": r.decided_by,
            "created_at": r.created_at, "updated_at": r.updated_at, "expires_at": r.expires_at,
            "thread": r.thread, "parent": r.parent,
        })
    }

    /// Moves a run from one of `from` to `to`; false if it wasn't in one of them (another request moved it first).
    async fn set_status(&self, id: &str, from: &[&str], to: &str, outcome: Option<&Value>, by: Option<&str>) -> Res<bool> {
        let c = self.db().conn().await?;
        let list = from.iter().map(|s| crate::lit(s)).collect::<Vec<_>>().join(", ");
        let outcome = outcome.map(|o| o.to_string());
        let n = c
            .execute(
                &format!(
                    "update agents.runs set status = $2, outcome = coalesce($3, outcome), \
                     decided_by = coalesce($4, decided_by), updated_at = $5 where id = $1 and status in ({list})"
                ),
                &[&id, &to, &outcome, &by, &now_ms()],
            )
            .await?;
        drop(c);
        if n == 1
            && let Some(comp) = self.companion()
        {
            match to {
                status::MERGED => comp.merged(id).await,
                status::REJECTED | status::DISCARDED => comp.dropped(id).await,
                _ => {}
            }
        }
        Ok(n == 1)
    }

    /// Drops a finished run's engine agent (its token stops working).
    async fn drop_engine_agent(&self, run: &Run) {
        if let Err(e) = self.engine().op("drop_agent", json!({ "name": run.id }), None).await {
            tracing::debug!(run = %run.id, "dropping the run's engine agent: {}", e.message);
        }
    }

    /// `POST /runs`.
    pub async fn create_run(&self, who: &Who, req: &Value) -> Res<Value> {
        let agent = match who {
            Who::Agent(a) => Some(a.clone()),
            Who::Service => match req["agent"].as_str() {
                Some(name) => Some(self.agent_named(name).await?),
                None => None,
            },
            Who::Run(_) => return Err(Fail::forbidden("a run can't start another run")),
        };
        let policy = match (who, req["policy"].as_str()) {
            (Who::Service, Some(p)) => p.to_string(),
            (_, Some(_)) => return Err(Fail::forbidden("only the service key chooses a run's policy")),
            _ => agent.as_ref().and_then(|a| a.policy.clone()).unwrap_or_else(|| self.cfg().default_policy.clone()),
        };
        let max = self.cfg().run_ttl_s;
        let ttl = match &req["ttl_seconds"] {
            Value::Null => max,
            v => v.as_u64().filter(|t| *t > 0 && *t <= max).ok_or_else(|| {
                Fail::bad(format!("ttl_seconds must be a number from 1 to {max} (agents.run_ttl_s)"))
            })?,
        };
        let act_as = self.act_as(who, &req["act_as"]).await?;
        let (thread, parent) = self.thread_and_parent(who, req).await?;
        let tenant = tenant_of(who, &req["tenant"])?;
        let trial = crate::trials::TrialSpec::parse(req)?;
        // a policy whose file doesn't parse has no rules anyone can trust: no run starts on it
        crate::policies::forkbase_rules(self.cfg(), &policy).usable()?;
        // a trial is a test, not work: it doesn't count toward the agent's runs an hour
        if let (Some(a), None) = (&agent, &trial) {
            self.runs_per_hour(a, &policy).await?;
        }
        // held until the run's row is written: a re-attach meanwhile would delete the folder its world is made in
        let creating = match self.ws() {
            Some(ws) => Some(ws.ensure_for_run(self).await?),
            None => None,
        };
        let epoch = creating.as_ref().map(|c| c.epoch().to_string());
        if let Some(intent) = req["intent"].as_str() {
            fb_core::fault::paused(&format!("agents.create_run:{intent}")).await;
        }
        let id = fb_core::id("run_");
        // the world is named apart from the engine agent: a Postgres login whose database is its own user name
        // gets main
        let world = format!("world_{}", &id["run_".len()..]);
        let mut spec = json!({
            "name": id,
            "can": if trial.is_some() { crate::trials::CAN.to_vec() } else { CAN.to_vec() },
            "policy": policy,
            "valid_for": ttl * 1000,
            "world_ttl": (ttl + self.cfg().hold_ttl_s) * 1000,
            // a trial's setup world, and its own world forked from it
            "max_worlds": if trial.is_some() { 2 } else { 1 },
        });
        if let Some(a) = &act_as {
            spec["pg_role"] = a["role"].clone();
            spec["pg_settings"] = a["settings"].clone();
        }
        // held to one tenant: in its world it reads and changes only the rows of tables with that column holding that
        // value (tables without the column read whole), whatever its role
        if let Some(t) = &tenant {
            spec["tenant"] = json!(t);
        }
        let made = self.engine().op("create_agent", spec, None).await?;
        let engine_token = made["token"].as_str().unwrap_or_default().to_string();
        let intent = req["intent"].as_str().filter(|s| !s.is_empty()).map(String::from);
        let fork_meta = json!({ "run": id, "intent": intent, "agent": agent.as_ref().map(|a| a.name.clone()) });
        let mut setup_world = None;
        let forked = match &trial {
            None => self.engine().op("fork", json!({ "name": world, "meta": fork_meta }), Some(&engine_token)).await.map(|_| ()).map_err(Fail::from),
            Some(t) => self.trial_worlds(t, &world, &engine_token, &fork_meta).await.map(|s| setup_world = s),
        };
        if let Err(e) = forked {
            for w in [Some(world.clone()), Some(format!("setup_{}", &world["world_".len()..]))].into_iter().flatten() {
                let _ = self.engine().op("discard", json!({ "branch": w }), None).await;
            }
            let _ = self.engine().op("drop_agent", json!({ "name": id }), None).await;
            return Err(e);
        }
        let token = fb_core::token("fbr_");
        let now = now_ms();
        let expires = now + (ttl as i64) * 1000;
        let meta = req.get("meta").filter(|m| !m.is_null()).map(|m| m.to_string());
        let sealed = self.sealer().seal(engine_token.as_bytes());
        let c = self.db().conn().await?;
        c.execute(
            "insert into agents.runs (id, agent_id, status, world, engine_token, token_hash, policy, intent, act_as, \
             meta, epoch, created_at, updated_at, expires_at, thread, parent) \
             values ($1, $2, 'open', $12, $3, $4, $5, $6, $7, $8, $9, $10, $10, $11, $13, $14)",
            &[
                &id,
                &agent.as_ref().map(|a| a.id.clone()),
                &sealed,
                &fb_core::sha256_hex(&token),
                &policy,
                &intent,
                &act_as.as_ref().map(|a| a.to_string()),
                &meta,
                &epoch,
                &now,
                &expires,
                &world,
                &thread,
                &parent,
            ],
        )
        .await?;
        drop(creating);
        if let Some(t) = &trial {
            self.keep_trial(&id, t, setup_world.as_deref()).await?;
        }
        self.emit("run.created", Some(&id), json!({ "run": id, "agent": agent.as_ref().map(|a| a.name.clone()), "intent": intent, "policy": policy }))
            .await;
        let run = self.run(&id).await?;
        let mut out = self.show(&run);
        out["mode"] = json!(trial.as_ref().map_or("live", |t| t.mode.as_str()));
        out["token"] = token.into();
        out["database_url"] =
            format!("postgres://{id}:{engine_token}@{}/{world}?sslmode=require", self.pg_host()).into();
        Ok(out)
    }

    /// A new run's `thread` (a conversation it belongs to, up to 200 characters) and `parent` (a run the caller may
    /// see, that this one was started from).
    async fn thread_and_parent(&self, who: &Who, req: &Value) -> Res<(Option<String>, Option<String>)> {
        let thread = match &req["thread"] {
            Value::Null => None,
            Value::String(t) if !t.is_empty() && t.chars().count() <= 200 => Some(t.clone()),
            _ => return Err(Fail::bad("thread: a string of 1 to 200 characters")),
        };
        let parent = match &req["parent"] {
            Value::Null => None,
            Value::String(p) => Some(self.run_for(who, p).await.map_err(|_| Fail::bad(format!("parent: no run {p}")))?.id),
            _ => return Err(Fail::bad("parent: a run id")),
        };
        Ok((thread, parent))
    }

    /// Whom a run's merge is judged as: `{"user_token": "<a person's access token>"}` (their role and claims, so
    /// row-level security judges the writes it merges as that person's; reads in the world aren't filtered), or `{"role", "settings"}` with the
    /// service key's say-so only (an agent could otherwise claim to be anyone). None when not given.
    async fn act_as(&self, who: &Who, given: &Value) -> Res<Option<Value>> {
        let a = match given {
            Value::Null => return Ok(None),
            Value::Object(a) => a,
            _ => return Err(Fail::bad("act_as is {\"user_token\": \"...\"} or {\"role\": \"...\", \"settings\": {...}}")),
        };
        if let Some(t) = a.get("user_token").and_then(Value::as_str) {
            let claims = self
                .auth()
                .keys()
                .verify(t)
                .await
                .filter(|c| c["role"] == "authenticated")
                .ok_or_else(|| Fail::bad("act_as.user_token isn't a valid access token"))?;
            return Ok(Some(json!({
                "role": "authenticated",
                "settings": { "request.jwt.claims": claims.to_string(), "request.jwt.claim.sub": claims["sub"] },
            })));
        }
        if !matches!(who, Who::Service) {
            return Err(Fail::forbidden("act_as with a role and settings needs the service key: an agent passes a person's user_token"));
        }
        let role = a.get("role").and_then(Value::as_str).filter(|r| crate::plain_name(r));
        let role = role.ok_or_else(|| Fail::bad("act_as.role: a database role's name"))?;
        let settings = match a.get("settings") {
            None | Some(Value::Null) => json!({}),
            Some(Value::Object(o)) => Value::Object(o.clone()),
            Some(_) => return Err(Fail::bad("act_as.settings: an object of settings")),
        };
        Ok(Some(json!({ "role": role, "settings": settings })))
    }

    /// `GET /runs`: the newest runs.
    pub async fn list_runs(&self, who: &Who, status: Option<&str>, limit: i64) -> Res<Value> {
        self.list_runs_before(who, status, limit, None).await
    }

    /// `GET /runs?status=&limit=&before=<run id>`: newest first. `before` pages on from a run listed last, by
    /// `(created_at, id)`, so runs made in the same millisecond are neither skipped nor listed twice.
    pub async fn list_runs_before(&self, who: &Who, status: Option<&str>, limit: i64, before: Option<&str>) -> Res<Value> {
        let c = self.db().conn().await?;
        let limit = limit.clamp(1, 500);
        // the cursor: the run's own (created_at, id); none means from the newest
        let (at, bid): (i64, String) = match before.filter(|b| !b.is_empty()) {
            None => (i64::MAX, String::new()),
            Some(b) => match c.query_opt("select created_at from agents.runs where id = $1", &[&b]).await? {
                Some(r) => (r.get(0), b.to_string()),
                None => return Err(Fail::bad(format!("before: no run {b}"))),
            },
        };
        let page = "($4::text = '' or created_at < $3 or (created_at = $3 and id < $4))";
        let rows = match who {
            Who::Service => {
                c.query(
                    &format!(
                        "select {COLUMNS} from agents.runs where ($1::text is null or status = $1) and {page} \
                         order by created_at desc, id desc limit $2"
                    ),
                    &[&status, &limit, &at, &bid],
                )
                .await?
            }
            Who::Agent(a) => {
                c.query(
                    &format!(
                        "select {COLUMNS} from agents.runs where agent_id = $5 and ($1::text is null or status = $1) and {page} \
                         order by created_at desc, id desc limit $2"
                    ),
                    &[&status, &limit, &at, &bid, &a.id],
                )
                .await?
            }
            Who::Run(id) => c.query(&format!("select {COLUMNS} from agents.runs where id = $1"), &[id]).await?,
        };
        let full = rows.len() as i64 >= limit && !matches!(who, Who::Run(_));
        let runs: Vec<Run> = rows.iter().map(row).collect();
        let modes = self.modes(&runs.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
        let mut list: Vec<Value> = runs
            .iter()
            .map(|r| {
                let mut v = self.show(r);
                v["mode"] = json!(modes.get(&r.id).map_or("live", String::as_str));
                v
            })
            .collect();
        self.put_times(&mut list).await?;
        // a full page: there may be more before its last run
        let next = if full { runs.last().map(|r| r.id.clone()) } else { None };
        Ok(json!({ "runs": list, "next": next }))
    }

    /// `POST /runs/:id/sql`: SQL in the run's world, as its engine agent.
    pub async fn run_sql(&self, who: &Who, id: &str, req: &Value) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        if run.status != status::OPEN {
            return Err(Fail::conflict("not_open", format!("run {id} is {}: its world takes no more work", run.status)));
        }
        let sql = req["sql"].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| Fail::bad("sql is required"))?;
        let params = req["params"].as_array().cloned().unwrap_or_default();
        let token = self.engine_token(&run)?;
        let n = params.len();
        let t = std::time::Instant::now();
        let v = self.engine().op("sql", json!({ "sql": sql, "params": params, "branch": run.world }), Some(&token)).await;
        match &v {
            Ok(v) => self.ledger_sql(id, who, sql, n, t.elapsed(), Ok(v)),
            Err(e) => self.ledger_sql(id, who, sql, n, t.elapsed(), Err(&e.message)),
        }
        Ok(v?)
    }

    /// `GET /runs/:id/changes`: what the run's world changes, row by row (`key`, `before`, `after`, `columns`);
    /// `?view=sql`: the SQL its merge applies; `?view=summary`: counts per table (deleted, updated, inserted) and
    /// the side effects its merge sends.
    pub async fn changes(&self, who: &Who, id: &str, limit: u64, view: Option<&str>) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        if !matches!(run.status.as_str(), status::OPEN | status::HELD) {
            // an ended run's world is gone: its snapshot, if one was kept, shows what it changed
            let snap = self.snapshot(who, id).await.ok();
            return Ok(json!({
                "status": run.status, "outcome": run.outcome, "from_snapshot": snap.is_some(),
                "changes": snap.as_ref().map_or(json!([]), |s| s["changes"].clone()),
                "effects": snap.as_ref().map(|s| s["effects"].clone()),
                "truncated": snap.as_ref().map(|s| s["truncated"].clone()),
            }));
        }
        match view {
            Some("sql") => {
                let v = self.engine().op("diff", json!({ "branch": run.world, "sql": true }), None).await?;
                Ok(json!({ "status": run.status, "sql": v["sql"], "version": v["version"] }))
            }
            Some("summary") => {
                let v = self.engine().op("diff", json!({ "branch": run.world, "count": true }), None).await?;
                Ok(json!({ "status": run.status, "total": v["total"], "tables": v["tables"], "summary": v["summary"],
                           "effects": v["effects"], "version": v["version"] }))
            }
            None | Some("rows") => {
                let v = self.engine().op("diff", json!({ "branch": run.world, "limit": limit.clamp(1, 1000) }), None).await?;
                Ok(json!({ "status": run.status, "changes": v["changes"], "version": v["version"] }))
            }
            Some(v) => Err(Fail::bad(format!("view is rows, sql or summary, not {v}"))),
        }
    }

    /// `POST /runs/:id/propose`: the run's agent merges its world, as its policy allows.
    pub async fn propose(&self, who: &Who, id: &str) -> Res<(StatusCode, Value)> {
        let run = self.run_for(who, id).await?;
        if run.status != status::OPEN {
            return Err(Fail::conflict("not_open", format!("run {id} is {}", run.status)).with(json!({ "run_status": run.status })));
        }
        if let Some(trial) = self.trial(id).await? {
            return self.finish_trial(who, &run, &trial).await;
        }
        let token = self.engine_token(&run)?;
        if !self.set_status(id, &[status::OPEN], status::MERGING, None, None).await? {
            let now = self.run(id).await.map(|r| r.status).unwrap_or_else(|_| status::MERGING.to_string());
            return Err(Fail::conflict("not_open", format!("run {id} is being decided by another request"))
                .with(json!({ "run_status": now })));
        }
        // what it changes, kept past the merge (and for a replay)
        self.snapshot_live(&run).await;
        let policy = run.policy.clone().unwrap_or_else(|| self.cfg().default_policy.clone());
        // the actions it queued: shown to whoever approves, and held here when the policy's own rules don't allow them
        let mut rules = crate::policies::forkbase_rules(self.cfg(), &policy);
        if self.inner.require_action_targets {
            // A missing allowlist must not release arbitrary requests from a hosted run.
            rules.actions.get_or_insert_with(Default::default);
            rules.hold_invalid = true;
        }
        let count = match self.engine().op("diff", json!({ "branch": run.world, "count": true }), None).await {
            Ok(v) => v,
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(e.into());
            }
        };
        // only those Forkbase will perform: with actions off (or a webhook consumer of its own) they stay events
        let effects = match self.performed(&count).await {
            Ok(e) => e,
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(e);
            }
        };
        let mut actions = crate::actions::describe(&effects, &rules);
        let mut problems = rules.problems(&effects);
        // what it does with people's own accounts: only its own person's, linked and usable
        match self.account_problems(&run, &rules, &mut actions).await {
            Ok(why) => {
                for w in why {
                    if !problems.contains(&w) {
                        problems.push(w);
                    }
                }
            }
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(e);
            }
        }
        // opened before its policy's file broke: a person decides, as no rule can
        if let Some(why) = &rules.broken {
            problems.push(why.clone());
        }
        // what it spent on models, against the policy's budget
        if rules.over_budget != crate::actions::OverBudget::Allow {
            let spent = match self.run_spend(id).await {
                Ok(s) => s,
                Err(e) => {
                    self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                    return Err(e);
                }
            };
            if let Some(why) = Agents::over_budget(&rules, &spent) {
                if rules.over_budget == crate::actions::OverBudget::Reject {
                    return self.reject_over_budget(&run, why, spent, actions).await;
                }
                problems.push(why);
            }
        }
        // what the guardrails found while it worked, and the policy's checks in its world
        match self.guardrail_verdict(&run, &policy, &rules.guardrails).await {
            Ok(GuardVerdict::Reject(why)) => return self.reject_by_guardrail(&run, why, actions).await,
            Ok(GuardVerdict::Hold(why)) => problems.extend(why),
            Ok(GuardVerdict::Pass) => {}
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(e);
            }
        }
        // what it staged for agent memory, under the policy's `[forkbase.memory]`
        if let Some(comp) = self.companion() {
            let info = crate::RunInfo {
                id: id.to_string(),
                status: run.status.clone(),
                agent: None,
                policy: policy.clone(),
                person: run.act_as.as_ref().and_then(person_of),
            };
            let info = match self.run_info(id).await {
                Ok(i) => crate::RunInfo { status: run.status.clone(), ..i },
                Err(_) => info,
            };
            match comp.check(&info, &rules).await {
                Ok(why) => problems.extend(why),
                Err(e) => {
                    self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                    return Err(Fail::internal(format!("checking the run's memory: {e}")));
                }
            }
        }
        if !problems.is_empty() {
            return self.hold_for_actions(&run, problems, actions, &count).await;
        }
        self.observe().record(
            id,
            "run.proposed",
            true,
            None,
            Some(&who.actor()),
            format!("Proposed its changes to main, under policy {policy}"),
            json!({ "policy": policy }),
        );
        let t = std::time::Instant::now();
        let merged = match self.judge_act_as(&run, None).await {
            // merged no further than the version the person's rights were checked at
            Ok(Some(v)) => self.engine().op("merge", json!({ "branch": run.world, "version": v }), Some(&token)).await,
            Ok(None) => self.engine().op("merge", json!({ "branch": run.world }), Some(&token)).await,
            Err(f) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                self.observe().record(
                    id,
                    "run.propose_failed",
                    false,
                    Some(t.elapsed()),
                    Some(&who.actor()),
                    format!("The merge was refused: {}", f.message),
                    json!({ "error": f.message, "status": f.status.as_u16() }),
                );
                return Err(f);
            }
        };
        if !matches!(&merged, Ok(_)) && !matches!(&merged, Err(e) if e.held()) {
            self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
        }
        match merged {
            Ok(v) => {
                let outcome = json!({ "merged": v["merged"], "merge": v["merge"], "by": "policy" });
                if self.set_status(id, &[status::MERGING], status::MERGED, Some(&outcome), Some("policy")).await? {
                    self.emit("run.merged", Some(id), json!({ "run": id, "rows": v["merged"], "by": "policy" })).await;
                    self.drop_engine_agent(&run).await;
                }
                Ok((StatusCode::OK, json!({ "status": status::MERGED, "merged": v["merged"] })))
            }
            Err(e) if e.held() => {
                let review = self.review_of(&run.world).await;
                let version = review.as_ref().and_then(|r| r["version"].as_i64());
                let reasons = review.as_ref().map(|r| r["reasons"].clone()).unwrap_or_else(|| e.message.clone().into());
                let mut outcome = json!({ "reasons": reasons, "changes": review.as_ref().map(|r| r["changes"].clone()) });
                if !actions.is_empty() {
                    outcome["actions"] = json!(actions);
                }
                let c = self.db().conn().await?;
                let n = c
                    .execute(
                        "update agents.runs set status = 'held', held_version = $2, outcome = $3, updated_at = $4 \
                         where id = $1 and status = 'merging'",
                        &[&id, &version, &outcome.to_string(), &now_ms()],
                    )
                    .await?;
                if n == 1 {
                    let run = self.run(id).await?;
                    notify::held(self, &run, &outcome).await;
                }
                Ok((StatusCode::ACCEPTED, json!({ "status": status::HELD, "reasons": reasons, "version": version })))
            }
            Err(e) if e.conflict() || e.stale_reads() => {
                let code = if e.stale_reads() { "stale_reads" } else { "conflict" };
                self.emit("run.conflict", Some(id), json!({ "run": id, "message": e.message })).await;
                Err(Fail::conflict(code, e.message.clone()).with(json!({ "conflicts": e.conflicts })))
            }
            Err(e) => {
                self.observe().record(
                    id,
                    "run.propose_failed",
                    false,
                    Some(t.elapsed()),
                    Some(&who.actor()),
                    format!("The merge failed: {}", e.message),
                    json!({ "error": e.message, "status": e.status }),
                );
                Err(e.into())
            }
        }
    }

    /// The guardrails' say on a run being proposed: the holds its model calls and tool results earned, and the policy's
    /// checks (queries in its world that must find nothing). A failed check is kept as a finding.
    pub(crate) async fn guardrail_verdict(&self, run: &Run, policy: &str, g: &crate::guardrails::Guardrails) -> Res<GuardVerdict> {
        let mut holds = self.guardrail_holds(&run.id).await?;
        if !g.checks.is_empty() {
            let results = self.guardrail_checks(run, &g.checks).await;
            let failed: Vec<&Value> = results.iter().filter(|c| c["ok"] != true).collect();
            if !failed.is_empty() {
                use crate::guardrails::{Act, Hit, HitCtx};
                let act = if g.reject_failed_checks { Act::Block } else { Act::Hold };
                let hits: Vec<Hit> = failed
                    .iter()
                    .map(|c| {
                        let sample = match c["error"].as_str() {
                            Some(e) => format!("failed: {e}"),
                            None => format!("{} row(s): {}", c["found"], c["rows"]),
                        };
                        Hit::new("check", c["name"].as_str().unwrap_or("check"), "merge", act, sample.chars().take(300).collect::<String>())
                    })
                    .collect();
                let ctx = HitCtx { run: Some(run.id.clone()), agent_id: run.agent_id.clone(), agent: None, policy: Some(policy.to_string()), actor: "forkbase".into() };
                // kept as a hold: a reject is the run's outcome, not a finding to hold it again on
                let kept: Vec<Hit> = hits.iter().cloned().map(|mut h| { if h.act == Act::Block { h.act = Act::Flag; } h }).collect();
                self.record_hits(&ctx, &kept).await;
                let why: Vec<String> = failed
                    .iter()
                    .map(|c| match c["error"].as_str() {
                        Some(e) => format!("guardrail: check {} failed: {e}", c["name"].as_str().unwrap_or("check")),
                        None => format!("guardrail: check {} found {} row(s)", c["name"].as_str().unwrap_or("check"), c["found"]),
                    })
                    .collect();
                if g.reject_failed_checks {
                    return Ok(GuardVerdict::Reject(why.join("; ")));
                }
                // held already by these findings: say it once
                holds.retain(|h| !h.starts_with("guardrail: check "));
                holds.extend(why);
            }
        }
        Ok(if holds.is_empty() { GuardVerdict::Pass } else { GuardVerdict::Hold(holds) })
    }

    /// Rejects a run whose guardrail checks failed (`on_check_fail = "reject"`): its world is discarded and nothing it
    /// changed or queued goes out.
    async fn reject_by_guardrail(&self, run: &Run, why: String, actions: Vec<Value>) -> Res<(StatusCode, Value)> {
        let id = run.id.as_str();
        let outcome = json!({ "reasons": why, "by": "forkbase", "rejected": { "reason": why } });
        if !self.set_status(id, &[status::MERGING], status::REJECTED, Some(&outcome), Some("forkbase")).await? {
            return Err(Fail::conflict("not_open", format!("run {id} is being decided by another request")));
        }
        self.end_world(run).await;
        if !actions.is_empty() {
            self.observe().record(
                id,
                "effect.dropped",
                true,
                None,
                Some("forkbase"),
                format!("{} queued action(s) dropped with the run: none was sent", actions.len()),
                json!({ "actions": actions }),
            );
        }
        self.emit("run.rejected", Some(id), json!({ "run": id, "by": "forkbase", "reason": why })).await;
        Err(Fail::new(StatusCode::UNPROCESSABLE_ENTITY, "guardrail_rejected", format!("run {id}: {why}: rejected, as its policy says")))
    }

    /// The effects in a world's diff count that Forkbase will perform when it merges.
    async fn performed(&self, count: &Value) -> Res<Vec<Value>> {
        let mut out = vec![];
        for e in count["effects"].as_array().into_iter().flatten() {
            if self.performs(e["channel"].as_str().unwrap_or_default(), now_ms()).await? {
                out.push(e.clone());
            }
        }
        Ok(out)
    }

    /// Holds a run whose queued actions its policy's `[forkbase]` rules don't allow, at the world's version now: an
    /// approval merges no more than that. Forkbase holds it, not the engine (whose policy may let it merge).
    async fn hold_for_actions(&self, run: &Run, problems: Vec<String>, actions: Vec<Value>, count: &Value) -> Res<(StatusCode, Value)> {
        let id = run.id.as_str();
        let version = match self.engine().op("diff", json!({ "branch": run.world, "limit": 1 }), None).await {
            Ok(v) if v["version"].as_i64().is_some() => v["version"].as_i64(),
            Ok(_) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(Fail::internal("the engine's diff gave no version"));
            }
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::OPEN, None, None).await?;
                return Err(e.into());
            }
        };
        let reasons = problems.join("; ");
        let outcome = json!({
            "reasons": reasons, "by": "forkbase", "actions": actions,
            "changes": { "total": count["total"], "tables": count["tables"], "summary": count["summary"] },
        });
        let c = self.db().conn().await?;
        let n = c
            .execute(
                "update agents.runs set status = 'held', held_version = $2, outcome = $3, updated_at = $4 \
                 where id = $1 and status = 'merging'",
                &[&id, &version, &outcome.to_string(), &now_ms()],
            )
            .await?;
        if n == 1 {
            let run = self.run(id).await?;
            notify::held(self, &run, &outcome).await;
        }
        Ok((StatusCode::ACCEPTED, json!({ "status": status::HELD, "reasons": reasons, "version": version })))
    }

    /// Rejects a run that spent past its policy's budget (`over_budget = "reject"`): its world is discarded and
    /// nothing it changed or queued goes out.
    async fn reject_over_budget(&self, run: &Run, why: String, spent: crate::usage::Spend, actions: Vec<Value>) -> Res<(StatusCode, Value)> {
        let id = run.id.as_str();
        let outcome = json!({ "reasons": why, "by": "forkbase", "usage": spent.json(), "rejected": { "reason": why } });
        if !self.set_status(id, &[status::MERGING], status::REJECTED, Some(&outcome), Some("forkbase")).await? {
            return Err(Fail::conflict("not_open", format!("run {id} is being decided by another request")));
        }
        self.end_world(run).await;
        if !actions.is_empty() {
            self.observe().record(
                id,
                "effect.dropped",
                true,
                None,
                Some("forkbase"),
                format!("{} queued action(s) dropped with the run: none was sent", actions.len()),
                json!({ "actions": actions }),
            );
        }
        self.emit("run.rejected", Some(id), json!({ "run": id, "by": "forkbase", "reason": why })).await;
        Err(Fail::new(StatusCode::PAYMENT_REQUIRED, "budget_exhausted", format!("run {id} {why}: rejected, as its policy says")))
    }

    /// The engine's review of a held world: its version, reasons and changes.
    async fn review_of(&self, world: &str) -> Option<Value> {
        let rows = self.engine().sql("show reviews", vec![], None).await.ok()?;
        rows.into_iter().find(|r| r["world"] == world)
    }

    /// Chronos mode: a merge that would change Forkbase's own tables is never approved.
    async fn refuse_system_changes(&self, run: &Run) -> Res<()> {
        if self.mode() != DbMode::Chronos {
            return Ok(());
        }
        let v = self.engine().op("merge", json!({ "branch": run.world, "dry_run": true }), None).await?;
        let touched: Vec<String> = v["summary"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["table"].as_str())
            .filter(|t| crate::SYSTEM_SCHEMAS.iter().any(|s| t.starts_with(&format!("{s}."))))
            .map(String::from)
            .collect();
        if touched.is_empty() {
            Ok(())
        } else {
            Err(Fail::forbidden(format!("agents never change Forkbase's own tables ({}): reject this run", touched.join(", "))))
        }
    }

    /// Chronos mode, a run with `act_as`: whether the person may make its changes. The engine writes a world's merge
    /// into main as its own (an agent's `pg_role` is only how Postgres mode's write-back logs in), so Forkbase runs
    /// the merge's SQL on main here, as the person (their role and settings), in a transaction it rolls back: a
    /// statement row-level security or the role's grants refuse, or one that reaches no row (a row the person can't
    /// see), refuses the merge. Returns the world's version it judged, which the merge must not go past (`at`: the
    /// version a held run was held at; a world written since is refused). None: nothing to judge here (Postgres mode,
    /// where Postgres judges the write-back itself, or a run without `act_as`).
    async fn judge_act_as(&self, run: &Run, at: Option<i64>) -> Res<Option<i64>> {
        if self.mode() != DbMode::Chronos {
            return Ok(None);
        }
        let Some(a) = &run.act_as else { return Ok(None) };
        let role = a["role"].as_str().filter(|r| crate::plain_name(r)).ok_or_else(|| Fail::internal("a run's act_as has no role"))?;
        let changed = |e: fb_engine::EngineError| -> Fail {
            if e.status == 409 {
                Fail::conflict("changed", format!("run {}'s world changed while its merge was checked: {}", run.id, e.message))
            } else {
                e.into()
            }
        };
        let mut req = json!({ "branch": run.world, "sql": true });
        if let Some(v) = at {
            req["version"] = v.into();
        }
        let d = self.engine().op("diff", req, None).await.map_err(changed)?;
        let version = d["version"].as_i64().ok_or_else(|| Fail::internal("the engine's diff gave no version"))?;
        let statements: Vec<&str> = d["sql"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !statements.is_empty() {
            let settings = a["settings"].as_object().cloned().unwrap_or_default();
            let mut sql = format!("begin; set local role {}; ", crate::ident(role));
            for (k, v) in &settings {
                let v = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
                sql.push_str(&format!("select set_config({}, {}, true); ", crate::lit(k), crate::lit(&v)));
            }
            for s in &statements {
                sql.push_str(s.trim_end().trim_end_matches(';'));
                sql.push_str("; ");
            }
            sql.push_str("rollback");
            let who = match a["settings"]["request.jwt.claim.sub"].as_str() {
                Some(sub) => format!("{role} (user {sub})"),
                None => role.to_string(),
            };
            let refused = |why: String| {
                Fail::forbidden(format!("run {} acts as {who}, who may not make its changes: {why}", run.id))
                    .with(json!({ "act_as": role }))
            };
            let v = match self.engine().op("sql", json!({ "sql": sql }), None).await {
                Ok(v) => v,
                Err(e) if e.status >= 500 || e.status == 0 => return Err(e.into()),
                Err(e) => return Err(refused(e.to_string())),
            };
            // the results: begin, set role, a set_config per setting, then a statement each, then rollback
            let results = v["results"].as_array().cloned().unwrap_or_default();
            let first = 2 + settings.len();
            if results.len() != first + statements.len() + 1 {
                return Err(Fail::internal(format!("judging act_as: {} results for {} statements", results.len(), statements.len())));
            }
            for (s, r) in statements.iter().zip(&results[first..]) {
                let reached = r["command"].as_str().and_then(|c| c.rsplit(' ').next()).and_then(|n| n.parse::<u64>().ok());
                if reached == Some(0) {
                    return Err(refused(format!("row-level security keeps it from the row in `{}`", s.trim())));
                }
            }
        }
        // the world mustn't have changed while it was read (its diff could hold writes past `version`)
        self.engine().op("diff", json!({ "branch": run.world, "count": true, "version": version }), None).await.map_err(changed)?;
        Ok(Some(version))
    }

    /// `POST /runs/:id/approve`: a person merges the held run, no more than the version it was held at.
    pub async fn approve(&self, id: &str, by: &str) -> Res<Value> {
        let run = self.run(id).await?;
        if run.status != status::HELD {
            return Err(Fail::conflict("not_held", format!("run {id} is {}, not held for approval", run.status)));
        }
        // an approval merges what was held, never more: without the version it was held at, nothing merges
        let version = run.held_version.ok_or_else(|| {
            Fail::conflict("no_version", "the version this run was held at wasn't recorded: reject it and run it again")
        })?;
        self.refuse_system_changes(&run).await?;
        self.judge_act_as(&run, Some(version)).await?;
        if !self.set_status(id, &[status::HELD], status::MERGING, None, None).await? {
            return Err(Fail::conflict("not_held", format!("run {id} is being decided by another request")));
        }
        let v = match self.engine().op("merge", json!({ "branch": run.world, "version": version }), None).await {
            Ok(v) => v,
            Err(e) => {
                self.set_status(id, &[status::MERGING], status::HELD, None, None).await?;
                self.observe().record(
                    id,
                    "run.approve_refused",
                    false,
                    None,
                    Some(by),
                    format!("Approval by {by} refused: {}", e.message),
                    json!({ "by": by, "error": e.message }),
                );
                if e.status == 409 || e.code.as_deref() == Some("55000") {
                    return Err(Fail::conflict("changed", e.message.clone()).with(json!({ "conflicts": e.conflicts })));
                }
                return Err(e.into());
            }
        };
        let mut outcome = run.outcome.clone().unwrap_or_else(|| json!({}));
        outcome["merged"] = v["merged"].clone();
        outcome["merge"] = v["merge"].clone();
        outcome["by"] = "person".into();
        if !self.set_status(id, &[status::MERGING], status::MERGED, Some(&outcome), Some(by)).await? {
            return Err(Fail::conflict("not_held", format!("run {id} was decided meanwhile")));
        }
        self.emit("run.merged", Some(id), json!({ "run": id, "rows": v["merged"], "by": by })).await;
        self.drop_engine_agent(&run).await;
        Ok(json!({ "status": status::MERGED, "merged": v["merged"] }))
    }

    /// `POST /runs/:id/reject`: a person drops the held (or open) run's world.
    pub async fn reject(&self, id: &str, by: &str, reason: Option<&str>) -> Res<Value> {
        let run = self.run(id).await?;
        if !matches!(run.status.as_str(), status::HELD | status::OPEN) {
            return Err(Fail::conflict("decided", format!("run {id} is {}", run.status)));
        }
        let mut outcome = run.outcome.clone().unwrap_or_else(|| json!({}));
        outcome["rejected"] = json!({ "reason": reason });
        if !self.set_status(id, &[status::HELD, status::OPEN], status::REJECTED, Some(&outcome), Some(by)).await? {
            return Err(Fail::conflict("decided", format!("run {id} was decided meanwhile")));
        }
        self.end_world(&run).await;
        if let Some(actions) = run.outcome.as_ref().and_then(|o| o["actions"].as_array()).filter(|a| !a.is_empty()) {
            self.observe().record(
                id,
                "effect.dropped",
                true,
                None,
                Some(by),
                format!("{} queued action(s) dropped with the run: none was sent", actions.len()),
                json!({ "actions": actions }),
            );
        }
        self.emit("run.rejected", Some(id), json!({ "run": id, "by": by, "reason": reason })).await;
        Ok(json!({ "status": status::REJECTED }))
    }

    /// `POST /runs/:id/discard`: the run (or its agent, or the service) gives up its world.
    pub async fn discard(&self, who: &Who, id: &str) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        let by = match who {
            Who::Service => "service",
            _ => "agent",
        };
        if !self.set_status(id, &[status::OPEN, status::HELD], status::DISCARDED, None, Some(by)).await? {
            return Err(Fail::conflict("decided", format!("run {id} is {}", run.status)));
        }
        self.end_world(&run).await;
        self.emit("run.discarded", Some(id), json!({ "run": id, "by": by })).await;
        Ok(json!({ "status": status::DISCARDED }))
    }

    pub(crate) async fn end_world(&self, run: &Run) {
        if let Err(e) = self.engine().op("discard", json!({ "branch": run.world }), None).await {
            tracing::debug!(run = %run.id, "discarding the run's world: {}", e.message);
        }
        if let Ok(Some(t)) = self.trial(&run.id).await
            && let Some(setup) = t.setup_world
            && let Err(e) = self.engine().op("discard", json!({ "branch": setup }), None).await
        {
            tracing::debug!(run = %run.id, "discarding the trial's setup world: {}", e.message);
        }
        self.drop_engine_agent(run).await;
    }

    /// `POST /runs/:id/undo`: puts back every row the run's merge changed (none that changed again since, unless
    /// `skip_changed`).
    pub(crate) async fn undo(&self, id: &str, skip_changed: bool, by: &str) -> Res<Value> {
        let run = self.run(id).await?;
        if run.status != status::MERGED {
            return Err(Fail::conflict("not_merged", format!("run {id} is {}: only a merged run is undone", run.status)));
        }
        if let (Some(ws), Some(epoch)) = (self.ws(), &run.epoch)
            && ws.current().await.is_some_and(|(now, _)| &now != epoch)
        {
            return Err(Fail::conflict(
                "reattached",
                "the engine was attached again since this run merged (the app's tables changed): its merge can't be undone here",
            ));
        }
        // memories it wrote that changed since stop the undo, as rows do
        if !skip_changed && let Some(comp) = self.companion() {
            let changed = comp.changed_since(id).await.map_err(Fail::internal)?;
            if !changed.is_empty() {
                return Err(Fail::conflict(
                    "changed_since",
                    format!("{} memor{} the run wrote changed since: undo with skip_changed to leave them", changed.len(), if changed.len() == 1 { "y" } else { "ies" }),
                )
                .with(json!({ "memories": changed })));
            }
        }
        let mut body = json!({ "branch": run.world });
        if skip_changed {
            body["skip_changed"] = true.into();
        }
        let v = match self.engine().op("undo_merge", body, None).await {
            Ok(v) => v,
            Err(e) if e.status == 409 || e.status == 400 => {
                return Err(Fail::conflict("changed_since", e.message.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        // actions not sent yet never are; those already sent stay sent (the undo can't take a message back)
        let (cancelled, sent) = self.cancel_actions(id).await?;
        let memory = match self.companion() {
            Some(comp) => comp.undo(id, skip_changed).await.map_err(Fail::internal)?,
            None => Value::Null,
        };
        let mut outcome = run.outcome.clone().unwrap_or_else(|| json!({}));
        outcome["undo"] = json!({ "undone": v["undone"], "skipped": v["skipped"], "by": by,
                                  "actions_cancelled": cancelled, "actions_sent": sent, "memory": memory });
        if !self.set_status(id, &[status::MERGED], status::UNDONE, Some(&outcome), None).await? {
            return Err(Fail::conflict("not_merged", format!("run {id} was undone meanwhile")));
        }
        self.emit("run.undone", Some(id), json!({ "run": id, "undone": v["undone"], "skipped": v["skipped"], "by": by }))
            .await;
        Ok(json!({ "status": status::UNDONE, "undone": v["undone"], "skipped": v["skipped"],
                   "actions_cancelled": cancelled, "actions_sent": sent, "memory": memory }))
    }

    /// Cancels a run's actions that weren't sent; returns how many, and the ids of those that were (or may have been).
    async fn cancel_actions(&self, run: &str) -> Res<(u64, Vec<String>)> {
        let c = self.db().conn().await?;
        let n = c
            .execute(
                "update gateway.actions set status = 'cancelled', updated_at = $2 where run_id = $1 and status = 'pending'",
                &[&run, &now_ms()],
            )
            .await?;
        let sent = c
            .query(
                "select effect_id from gateway.actions where run_id = $1 and status in ('done', 'running', 'failed') order by created_at",
                &[&run],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if n > 0 {
            self.observe().record(
                run,
                "action.cancelled",
                true,
                None,
                None,
                format!("{n} action(s) not sent yet cancelled by the undo"),
                json!({ "cancelled": n }),
            );
        }
        Ok((n, sent))
    }

    /// The actions a merged run released, as `GET /runs/:id` shows them.
    pub(crate) async fn actions_of(&self, run: &str) -> Res<Vec<Value>> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select effect_id, channel, payload, status, attempts, result, last_error, next_at, updated_at \
                 from gateway.actions where run_id = $1 order by created_at, effect_id",
                &[&run],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                let channel: String = r.get(1);
                let payload: Value = serde_json::from_str(&r.get::<_, String>(2)).unwrap_or(Value::Null);
                let summary = crate::actions::Action::parse(&channel, &payload).ok().map(|a| a.summary());
                json!({
                    "id": r.get::<_, String>(0), "channel": channel, "summary": summary, "status": r.get::<_, String>(3),
                    "attempts": r.get::<_, i32>(4),
                    "result": r.get::<_, Option<String>>(5).and_then(|x| serde_json::from_str::<Value>(&x).ok()),
                    "error": r.get::<_, Option<String>>(6), "next_at": r.get::<_, i64>(7), "updated_at": r.get::<_, i64>(8),
                })
            })
            .collect())
    }

    /// Ends runs past their time: open ones after `expires_at`, held ones `hold_ttl_s` after they were held.
    /// (The expiry task calls it every 30 s; tests call it directly.)
    pub async fn expire(&self) -> Res<usize> {
        let c = self.db().conn().await?;
        let now = now_ms();
        let hold = (self.cfg().hold_ttl_s as i64) * 1000;
        let rows = c
            .query(
                &format!(
                    "select {COLUMNS} from agents.runs where (status = 'open' and expires_at < $1) \
                     or (status = 'held' and updated_at < $2) limit 100"
                ),
                &[&now, &(now - hold)],
            )
            .await?;
        drop(c);
        let mut n = self.recover_merging().await?;
        if let Err(e) = self.sweep_snapshots().await {
            tracing::debug!("deleting old snapshots: {}", e.message);
        }
        for r in rows.iter().map(row) {
            fb_core::fault::paused(&format!("agents.expire:{}", r.id)).await;
            // only as it was selected: a run that moved on since (open to merging to held, say) isn't past its time
            if self.expire_one(&r).await? {
                self.end_world(&r).await;
                self.emit("run.expired", Some(&r.id), json!({ "run": r.id, "was": r.status })).await;
                n += 1;
            }
        }
        Ok(n)
    }
}

impl Agents {
    /// Moves run `r` to expired if it is still in the status, and at the time, it was selected with.
    async fn expire_one(&self, r: &Run) -> Res<bool> {
        let c = self.db().conn().await?;
        let n = c
            .execute(
                "update agents.runs set status = $2, decided_by = coalesce($3, decided_by), updated_at = $4 \
                 where id = $1 and status = $5 and updated_at = $6 and expires_at = $7",
                &[&r.id, &status::EXPIRED, &"time", &now_ms(), &r.status, &r.updated_at, &r.expires_at],
            )
            .await?;
        drop(c);
        if n == 1
            && let Some(comp) = self.companion()
        {
            comp.dropped(&r.id).await;
        }
        Ok(n == 1)
    }

    /// Runs left `merging` by a request that stopped (Forkbase restarted mid-merge): a world still there didn't
    /// merge, and goes back to held (or open); a world gone did.
    async fn recover_merging(&self) -> Res<usize> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                &format!("select {COLUMNS} from agents.runs where status = 'merging' and updated_at < $1 limit 100"),
                &[&(now_ms() - 10 * 60 * 1000)],
            )
            .await?;
        drop(c);
        for r in rows.iter().map(row) {
            match self.engine().op("world", json!({ "branch": r.world }), None).await {
                Ok(_) => {
                    let back = if r.outcome.is_some() { status::HELD } else { status::OPEN };
                    self.set_status(&r.id, &[status::MERGING], back, None, None).await?;
                }
                Err(e) if e.status == 404 && self.is_trial(&r.id).await => {
                    // a trial never merges: its world went with its end
                    self.set_status(&r.id, &[status::MERGING], status::DISCARDED, None, Some("trial")).await?;
                    self.drop_engine_agent(&r).await;
                }
                Err(e) if e.status == 404 => {
                    let mut outcome = r.outcome.clone().unwrap_or_else(|| json!({}));
                    outcome["recovered"] = true.into();
                    if self.set_status(&r.id, &[status::MERGING], status::MERGED, Some(&outcome), None).await? {
                        self.emit("run.merged", Some(&r.id), json!({ "run": r.id, "recovered": true })).await;
                        self.drop_engine_agent(&r).await;
                    }
                }
                Err(e) => tracing::debug!(run = %r.id, "checking a merging run's world: {}", e.message),
            }
        }
        Ok(rows.len())
    }
}

/// Expires runs every 30 s.
pub fn start_expiry(a: Agents) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if let Err(e) = a.expire().await {
                tracing::warn!("expiring runs: {}", e.message);
            }
            if let Some(comp) = a.companion() {
                comp.sweep().await;
            }
        }
    })
}

/// `{"column": "user_id", "value": "..."}` as the engine's tenant condition (`user_id = '...'`); the service key's
/// say-so only, as it decides whose rows a run sees.
pub(crate) fn tenant_of(who: &Who, given: &Value) -> Res<Option<String>> {
    if given.is_null() {
        return Ok(None);
    }
    if !matches!(who, Who::Service) {
        return Err(Fail::forbidden("only the service key holds a run to a tenant"));
    }
    let col = given["column"].as_str().filter(|c| crate::plain_name(c) && !c.starts_with(|x: char| x.is_ascii_digit()));
    let col = col.ok_or_else(|| Fail::bad("tenant.column: a column's name (letters, digits and _)"))?;
    let value = match &given["value"] {
        Value::String(v) if !v.is_empty() && v.len() <= 200 => v.clone(),
        Value::Number(n) => n.to_string(),
        _ => return Err(Fail::bad("tenant.value: the tenant's id, a string or a number")),
    };
    Ok(Some(format!("{col} = {}", crate::lit(&value))))
}


/// What the guardrails say of a run being proposed.
pub(crate) enum GuardVerdict {
    Pass,
    /// Held for a person, for these reasons.
    Hold(Vec<String>),
    /// Rejected (a failed check, with `on_check_fail = "reject"`).
    Reject(String),
}

/// The person a run's `act_as` names (one made from their access token), by user id.
pub fn person_of(act_as: &Value) -> Option<String> {
    (act_as["role"] == "authenticated").then(|| act_as["settings"]["request.jwt.claim.sub"].as_str().map(String::from)).flatten()
}
