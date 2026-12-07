//! Trials and snapshots.
//!
//! A **trial** is a run that tries work and never merges: a dry run tried by hand, an eval case, or a past run
//! replayed. It works in its own world like any run, but:
//!
//! - its engine agent may read, fork and write its own worlds only: it has no right to merge or to write main, so
//!   nothing it does reaches the data, whatever the code holding its token tries;
//! - it may have a **setup**: SQL and rows written first, in a world of its own that the run's world is forked from,
//!   so the run's changes are the agent's alone;
//! - proposing it doesn't merge: Forkbase keeps a snapshot of what it changed and queued, asks the engine what its
//!   policy would decide (a merge dry run with the run's own token, which counts toward no hourly limit), runs its
//!   **checks** (queries in its world), and discards it;
//! - it records no events, so no webhook hears of it and no trigger starts a job from it.
//!
//! A **snapshot** is what a run's world changed: the rows with their before and after, the effects it queued
//! (`NOTIFY ON MERGE`) and the policy's verdict. Every live run's is kept when it is proposed (so its changes can be
//! shown after the merge, and replayed), and every trial's when it ends. Snapshots are deleted after
//! `agents.snapshot_days`; columns in `agents.snapshot_mask` are never kept.

use crate::runs::{Run, status};
use crate::{Agents, Fail, Res, Who, now_ms};
use axum::http::StatusCode;
use serde_json::{Map, Value, json};

/// What a trial's engine agent may do: no `merge_own`, no `write_main`.
pub(crate) const CAN: [&str; 3] = ["read", "fork", "write_own"];

/// The modes a run can have.
pub const MODES: [&str; 4] = ["live", "dry", "eval", "replay"];

/// The most checks a trial may have, and the most rows a check's answer keeps.
const MAX_CHECKS: usize = 50;
const CHECK_ROWS: usize = 200;

/// A trial run, as kept.
#[derive(Debug, Clone)]
pub struct Trial {
    pub mode: String,
    pub setup_world: Option<String>,
    pub checks: Vec<Value>,
    pub replay_of: Option<String>,
}

/// What a trial is asked to be: `mode`, `setup` (`{sql, rows}`), `checks` (`[{name, sql}]`), `replay_of`.
#[derive(Debug, Clone, Default)]
pub struct TrialSpec {
    pub mode: String,
    pub setup_sql: Vec<String>,
    pub setup_rows: Vec<Value>,
    pub checks: Vec<Value>,
    pub replay_of: Option<String>,
}

impl TrialSpec {
    /// Reads a trial's spec from a request (`mode`, `setup`, `checks`, `replay_of`); None for a live run (and an
    /// error for setup or checks given to one).
    pub fn parse(req: &Value) -> Res<Option<TrialSpec>> {
        let mode = match &req["mode"] {
            Value::Null => "live",
            Value::String(m) if MODES.contains(&m.as_str()) => m.as_str(),
            _ => return Err(Fail::bad("mode is live, dry, eval or replay")),
        };
        if mode == "live" {
            if !req["setup"].is_null() || !req["checks"].is_null() {
                return Err(Fail::bad("setup and checks are for trials: mode dry, eval or replay"));
            }
            return Ok(None);
        }
        let mut spec = TrialSpec { mode: mode.to_string(), ..Default::default() };
        let setup = &req["setup"];
        match &setup["sql"] {
            Value::Null => {}
            Value::String(s) if !s.trim().is_empty() => spec.setup_sql.push(s.clone()),
            Value::Array(a) => {
                for s in a {
                    let s = s.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| Fail::bad("setup.sql: SQL text, or a list of it"))?;
                    spec.setup_sql.push(s.to_string());
                }
            }
            _ => return Err(Fail::bad("setup.sql: SQL text, or a list of it")),
        }
        match &setup["rows"] {
            Value::Null => {}
            Value::Array(a) => {
                for r in a {
                    let ok = r["table"].as_str().is_some_and(|t| !t.is_empty())
                        && (r["id"].is_string() || r["id"].is_number())
                        && (r["record"].is_object() || r["record"].is_null());
                    if !ok {
                        return Err(Fail::bad("setup.rows: [{table, id, record}] (record null deletes the row)"));
                    }
                    spec.setup_rows.push(r.clone());
                }
            }
            _ => return Err(Fail::bad("setup.rows: [{table, id, record}]")),
        }
        if !setup.is_null() && !setup.is_object() {
            return Err(Fail::bad("setup is {sql, rows}"));
        }
        match &req["checks"] {
            Value::Null => {}
            Value::Array(a) if a.len() <= MAX_CHECKS => {
                for (i, c) in a.iter().enumerate() {
                    let sql = c["sql"].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| Fail::bad("checks: [{name, sql}]"))?;
                    let name = c["name"].as_str().map(String::from).unwrap_or_else(|| format!("check {}", i + 1));
                    spec.checks.push(json!({ "name": name, "sql": sql }));
                }
            }
            _ => return Err(Fail::bad(format!("checks: [{{name, sql}}], at most {MAX_CHECKS}"))),
        }
        spec.replay_of = req["replay_of"].as_str().map(String::from);
        Ok(Some(spec))
    }

    /// The spec as JSON, as `parse` reads it.
    pub fn to_json(&self) -> Value {
        json!({
            "mode": self.mode,
            "setup": { "sql": self.setup_sql, "rows": self.setup_rows },
            "checks": self.checks,
            "replay_of": self.replay_of,
        })
    }
}

/// A JSON value as an SQL literal (objects and arrays as JSON text).
fn sql_value(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => crate::lit(s),
        other => crate::lit(&other.to_string()),
    }
}

/// The SQL that makes a setup row so: `record` null deletes the row whose `pk` is `id`; else it is inserted, or
/// its columns updated.
fn row_sql(schema: &str, table: &str, pk: &str, r: &Value) -> Res<String> {
    let t = format!("{}.{}", crate::ident(schema), crate::ident(table));
    let id = match &r["id"] {
        Value::String(s) => crate::lit(s),
        v => v.to_string(),
    };
    match &r["record"] {
        Value::Object(rec) => {
            let mut rec = rec.clone();
            if !rec.contains_key(pk) {
                rec.insert(pk.to_string(), r["id"].clone());
            }
            let cols: Vec<String> = rec.keys().map(|c| crate::ident(c)).collect();
            let vals: Vec<String> = rec.values().map(sql_value).collect();
            let set: Vec<String> = rec.keys().filter(|c| *c != pk).map(|c| format!("{0} = excluded.{0}", crate::ident(c))).collect();
            let on = if set.is_empty() { "do nothing".to_string() } else { format!("do update set {}", set.join(", ")) };
            Ok(format!("insert into {t} ({}) values ({}) on conflict ({}) {on}", cols.join(", "), vals.join(", "), crate::ident(pk)))
        }
        _ => Ok(format!("delete from {t} where {} = {id}", crate::ident(pk))),
    }
}

/// `table/id` → (`table`, `id`).
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    key.split_once('/').filter(|(t, i)| !t.is_empty() && !i.is_empty())
}

/// Whether column `col` of `table` is masked by `mask` (`table.column`, the table with or without its schema).
fn masked(mask: &[String], table: &str, col: &str) -> bool {
    let bare = table.rsplit_once('.').map_or(table, |(_, t)| t);
    mask.iter().any(|m| {
        m.rsplit_once('.').is_some_and(|(t, c)| c == col && (t == table || t == bare || t == format!("public.{bare}")))
    })
}

/// A snapshot's rows with masked columns' values replaced.
pub(crate) fn mask_changes(changes: &mut Value, mask: &[String]) {
    if mask.is_empty() {
        return;
    }
    for ch in changes.as_array_mut().into_iter().flatten() {
        let Some((table, _)) = ch["key"].as_str().and_then(split_key).map(|(t, i)| (t.to_string(), i.to_string())) else { continue };
        for side in ["before", "after"] {
            if let Value::Object(row) = &mut ch[side] {
                for (k, v) in row.iter_mut() {
                    if masked(mask, &table, k) && !v.is_null() {
                        *v = json!("•••");
                    }
                }
            }
        }
    }
}

/// The setup rows that put back what a run's snapshot changed, as it was before: each changed row's before (null
/// for a row the run inserted, which deletes it).
pub fn restore_rows(snapshot: &Value) -> Vec<Value> {
    snapshot["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let (table, id) = split_key(c["key"].as_str()?)?;
            Some(json!({ "table": table, "id": id, "record": c["before"] }))
        })
        .collect()
}

/// Compares two snapshots row by row (by key) and effect by effect, leaving out `ignore` columns
/// (`column` or `table.column`): `{same, rows: [{key, a, b, columns}], only_a, only_b, effects: {a, b, same}}`.
pub fn compare(a: &Value, b: &Value, ignore: &[String]) -> Value {
    let rows = |s: &Value| -> Map<String, Value> {
        s["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| Some((c["key"].as_str()?.to_string(), c["after"].clone())))
            .collect()
    };
    let (ra, rb) = (rows(a), rows(b));
    let skip = |key: &str, col: &str| {
        let table = split_key(key).map_or("", |(t, _)| t);
        ignore.iter().any(|i| i == col || masked(std::slice::from_ref(i), table, col))
    };
    let mut differ = vec![];
    let (mut only_a, mut only_b) = (vec![], vec![]);
    for (k, va) in &ra {
        match rb.get(k) {
            None => only_a.push(json!(k)),
            Some(vb) => {
                let mut cols: Vec<String> = vec![];
                match (va, vb) {
                    (Value::Object(x), Value::Object(y)) => {
                        let mut names: Vec<&String> = x.keys().chain(y.keys()).collect();
                        names.sort();
                        names.dedup();
                        for c in names {
                            if !skip(k, c) && x.get(c) != y.get(c) {
                                cols.push(c.clone());
                            }
                        }
                    }
                    (x, y) if x != y => cols.push("(row)".into()),
                    _ => {}
                }
                if !cols.is_empty() {
                    differ.push(json!({ "key": k, "a": va, "b": vb, "columns": cols }));
                }
            }
        }
    }
    for k in rb.keys().filter(|k| !ra.contains_key(*k)) {
        only_b.push(json!(k));
    }
    let effects = |s: &Value| -> Vec<Value> {
        let mut v: Vec<Value> = s["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| json!({ "channel": e["channel"], "payload": e["payload"] }))
            .collect();
        v.sort_by_key(|e| e.to_string());
        v
    };
    let (ea, eb) = (effects(a), effects(b));
    let same_effects = ea == eb;
    json!({
        // a live run's snapshot has no verdict (its merge decided): verdicts are compared when both have one
        "same": differ.is_empty() && only_a.is_empty() && only_b.is_empty() && same_effects
            && (a["would"]["decision"].is_null() || b["would"]["decision"].is_null() || a["would"]["decision"] == b["would"]["decision"]),
        "rows": differ,
        "only_a": only_a,
        "only_b": only_b,
        "effects": { "a": ea, "b": eb, "same": same_effects },
        "would": { "a": a["would"], "b": b["would"] },
        "truncated": a["truncated"].as_bool().unwrap_or(false) || b["truncated"].as_bool().unwrap_or(false),
    })
}

fn trial_row(r: &tokio_postgres::Row) -> Trial {
    let checks: Option<String> = r.get(2);
    Trial {
        mode: r.get(0),
        setup_world: r.get(1),
        checks: checks.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default(),
        replay_of: r.get(3),
    }
}

impl Agents {
    /// The run's trial, if it is one.
    pub(crate) async fn trial(&self, run: &str) -> Res<Option<Trial>> {
        let c = self.db().conn().await?;
        let rows = c
            .query("select mode, setup_world, checks, replay_of from agents.trials where run_id = $1", &[&run])
            .await?;
        Ok(rows.first().map(trial_row))
    }

    /// The modes of these runs (absent: live).
    pub(crate) async fn modes(&self, runs: &[String]) -> Res<std::collections::HashMap<String, String>> {
        if runs.is_empty() {
            return Ok(Default::default());
        }
        let c = self.db().conn().await?;
        let list = runs.iter().map(|r| crate::lit(r)).collect::<Vec<_>>().join(", ");
        let rows = c.query(&format!("select run_id, mode from agents.trials where run_id in ({list})"), &[]).await?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Runs' `held_at` (the first hold), `merged_at` and `undone_at` (the last), from their events: set on each run's
    /// JSON, null where the run has no such event.
    pub(crate) async fn put_times(&self, runs: &mut [Value]) -> Res<()> {
        let ids: Vec<String> = runs.iter().filter_map(|r| r["id"].as_str().map(crate::lit)).collect();
        for r in runs.iter_mut() {
            for k in ["held_at", "merged_at", "undone_at"] {
                r[k] = Value::Null;
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let c = self.db().conn().await?;
        let rows = c
            .query(
                &format!(
                    "select run_id, type, min(created_at), max(created_at) from agents.events \
                     where run_id in ({}) and type in ('run.held', 'run.merged', 'run.undone') group by run_id, type",
                    ids.join(", ")
                ),
                &[],
            )
            .await?;
        let mut at: std::collections::HashMap<(String, String), (i64, i64)> = Default::default();
        for r in &rows {
            at.insert((r.get(0), r.get(1)), (r.get(2), r.get(3)));
        }
        for r in runs.iter_mut() {
            let id = r["id"].as_str().unwrap_or_default().to_string();
            let get = |t: &str| at.get(&(id.clone(), t.to_string())).copied();
            r["held_at"] = json!(get("run.held").map(|x| x.0));
            r["merged_at"] = json!(get("run.merged").map(|x| x.1));
            r["undone_at"] = json!(get("run.undone").map(|x| x.1));
        }
        Ok(())
    }

    /// Makes a trial's worlds: with setup, a setup world (its SQL and rows written there) and the run's world forked
    /// from it; without, the run's world alone. Returns the setup world, if any.
    pub(crate) async fn trial_worlds(&self, spec: &TrialSpec, world: &str, token: &str, meta: &Value) -> Res<Option<String>> {
        if spec.setup_sql.is_empty() && spec.setup_rows.is_empty() {
            self.engine().op("fork", json!({ "name": world, "meta": meta }), Some(token)).await?;
            return Ok(None);
        }
        let setup = format!("setup_{}", world.trim_start_matches("world_"));
        self.engine().op("fork", json!({ "name": setup, "meta": { "setup_of": world } }), Some(token)).await?;
        for sql in &spec.setup_sql {
            self.engine()
                .op("sql", json!({ "sql": sql, "branch": setup }), Some(token))
                .await
                .map_err(|e| Fail::bad(format!("setup.sql failed: {}", e.message)))?;
        }
        if !spec.setup_rows.is_empty() {
            // as SQL, not the engine's batch: in postgres mode the attached tables take no batch writes
            let mut pks: std::collections::HashMap<String, String> = Default::default();
            for r in &spec.setup_rows {
                let table = r["table"].as_str().unwrap_or_default();
                let (schema, name) = table.split_once('.').unwrap_or(("public", table));
                let key = format!("{schema}.{name}");
                if !pks.contains_key(&key) {
                    let q = format!(
                        "select kcu.column_name from information_schema.table_constraints tc \
                         join information_schema.key_column_usage kcu on tc.constraint_name = kcu.constraint_name \
                         and tc.table_name = kcu.table_name where tc.table_schema = {} and kcu.table_schema = {} \
                         and tc.table_name = {} and tc.constraint_type = 'PRIMARY KEY'",
                        crate::lit(schema),
                        crate::lit(schema),
                        crate::lit(name)
                    );
                    let v = self.engine().op("sql", json!({ "sql": q, "branch": setup }), Some(token)).await?;
                    let cols: Vec<String> = v["results"]
                        .as_array()
                        .and_then(|r| r.last())
                        .and_then(|r| r["rows"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row["column_name"].as_str().map(String::from))
                        .collect();
                    match cols.as_slice() {
                        [one] => pks.insert(key.clone(), one.clone()),
                        [] => return Err(Fail::bad(format!("setup.rows: {key} has no primary key (or isn't there)"))),
                        _ => return Err(Fail::bad(format!("setup.rows: {key} has a primary key of several columns: use setup.sql"))),
                    };
                }
                let sql = row_sql(schema, name, &pks[&key], r)?;
                self.engine()
                    .op("sql", json!({ "sql": sql, "branch": setup }), Some(token))
                    .await
                    .map_err(|e| Fail::bad(format!("setup.rows failed: {table}/{}: {}", r["id"], e.message)))?;
            }
        }
        self.engine().op("fork", json!({ "name": world, "from": setup, "meta": meta }), Some(token)).await?;
        Ok(Some(setup))
    }

    /// Records a run as a trial.
    pub(crate) async fn keep_trial(&self, run: &str, spec: &TrialSpec, setup_world: Option<&str>) -> Res<()> {
        let c = self.db().conn().await?;
        let checks = (!spec.checks.is_empty()).then(|| Value::Array(spec.checks.clone()).to_string());
        c.execute(
            "insert into agents.trials (run_id, mode, setup_world, checks, replay_of, created_at) values ($1, $2, $3, $4, $5, $6)",
            &[&run, &spec.mode, &setup_world, &checks, &spec.replay_of, &now_ms()],
        )
        .await?;
        Ok(())
    }

    /// What a world changed: up to `snapshot_rows` rows with before and after, the effects it queued, and the counts.
    pub(crate) async fn snapshot_of(&self, world: &str) -> Res<Value> {
        let cap = self.cfg().snapshot_rows.clamp(1, 10_000) as u64;
        let count = self.engine().op("diff", json!({ "branch": world, "count": true }), None).await?;
        let rows = self.engine().op("diff", json!({ "branch": world, "limit": cap }), None).await?;
        let mut changes = rows["changes"].clone();
        mask_changes(&mut changes, &self.cfg().snapshot_mask);
        let total = count["total"].as_u64().unwrap_or(0);
        Ok(json!({
            "changes": changes,
            "total": total,
            "truncated": total > cap,
            "tables": count["tables"],
            "summary": count["summary"],
            "effects": count["effects"],
            "version": rows["version"],
        }))
    }

    /// Keeps a run's snapshot (replacing one kept before).
    pub(crate) async fn keep_snapshot(&self, run: &str, snap: &Value) -> Res<()> {
        let c = self.db().conn().await?;
        c.execute("delete from agents.snapshots where run_id = $1", &[&run]).await?;
        c.execute(
            "insert into agents.snapshots (run_id, snapshot, created_at) values ($1, $2, $3)",
            &[&run, &snap.to_string(), &now_ms()],
        )
        .await?;
        Ok(())
    }

    /// A live run's snapshot, taken as it is proposed; a failure is logged, never the proposal's.
    pub(crate) async fn snapshot_live(&self, run: &Run) {
        if !self.cfg().snapshots {
            return;
        }
        match self.snapshot_of(&run.world).await {
            Ok(s) => {
                if let Err(e) = self.keep_snapshot(&run.id, &s).await {
                    tracing::debug!(run = %run.id, "keeping a snapshot: {}", e.message);
                }
            }
            Err(e) => tracing::debug!(run = %run.id, "taking a snapshot: {}", e.message),
        }
    }

    /// `GET /runs/:id/snapshot`.
    pub async fn snapshot(&self, who: &Who, id: &str) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        let c = self.db().conn().await?;
        let rows = c.query("select snapshot, created_at from agents.snapshots where run_id = $1", &[&run.id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("run {id} has no snapshot (none was kept, or it was deleted)")))?;
        let mut s: Value = serde_json::from_str(&r.get::<_, String>(0)).map_err(Fail::internal)?;
        s["run"] = json!(run.id);
        s["status"] = json!(run.status);
        s["taken_at"] = json!(r.get::<_, i64>(1));
        if let Some(t) = self.trial(&run.id).await? {
            s["mode"] = json!(t.mode);
            s["replay_of"] = json!(t.replay_of);
        } else {
            s["mode"] = json!("live");
        }
        Ok(s)
    }

    /// `GET /compare?a=&b=&ignore=`: two runs' snapshots, row by row.
    pub async fn compare_runs(&self, who: &Who, a: &str, b: &str, ignore: &[String]) -> Res<Value> {
        let (sa, sb) = (self.snapshot(who, a).await?, self.snapshot(who, b).await?);
        let mut v = compare(&sa, &sb, ignore);
        v["a"] = json!({ "run": a, "mode": sa["mode"], "total": sa["total"] });
        v["b"] = json!({ "run": b, "mode": sb["mode"], "total": sb["total"] });
        Ok(v)
    }

    /// What the run's policy would decide, asked of the engine with the run's own token (the admin token isn't held
    /// to a policy): `{decision: merge | hold | conflict | error, reasons}`. A dry run merges nothing, queues no review
    /// and counts toward no hourly limit.
    async fn verdict(&self, run: &Run) -> Value {
        let Ok(token) = self.engine_token(run) else { return json!({ "decision": "error", "reasons": "no token" }) };
        match self.engine().op("merge", json!({ "branch": run.world, "dry_run": true }), Some(&token)).await {
            Ok(v) => match v["blocked"].as_str() {
                Some(b) if b.contains("review") => json!({ "decision": "hold", "reasons": b }),
                Some(b) => json!({ "decision": "refuse", "reasons": b }),
                None if v["conflicts"].as_u64().unwrap_or(0) > 0 => json!({ "decision": "conflict", "reasons": v["conflicts"] }),
                None => json!({ "decision": "merge", "reasons": null }),
            },
            Err(e) if e.held() => json!({ "decision": "hold", "reasons": e.message }),
            Err(e) if e.conflict() => json!({ "decision": "conflict", "reasons": e.message }),
            Err(e) => json!({ "decision": "error", "reasons": e.message }),
        }
    }

    /// Runs a trial's checks in its world: `[{name, ok, columns, rows | error}]`.
    async fn checks(&self, run: &Run, checks: &[Value]) -> Vec<Value> {
        let token = self.engine_token(run).unwrap_or_default();
        let mut out = vec![];
        for c in checks {
            let (name, sql) = (c["name"].clone(), c["sql"].as_str().unwrap_or_default());
            match self.engine().op("sql", json!({ "sql": sql, "branch": run.world }), Some(&token)).await {
                Ok(v) => {
                    let last = v["results"].as_array().and_then(|r| r.last()).cloned().unwrap_or(json!({}));
                    let mut rows = last["rows"].as_array().cloned().unwrap_or_default();
                    rows.truncate(CHECK_ROWS);
                    out.push(json!({ "name": name, "ok": true, "columns": last["columns"], "rows": rows }));
                }
                Err(e) => out.push(json!({ "name": name, "ok": false, "error": e.message })),
            }
        }
        out
    }

    /// Ends a trial instead of merging it: its snapshot, the policy's verdict and its checks are kept, and its worlds
    /// discarded. `(200, {status: discarded, mode, would, checks, total, effects})`.
    pub(crate) async fn finish_trial(&self, who: &Who, run: &Run, trial: &Trial) -> Res<(StatusCode, Value)> {
        if matches!(who, Who::Run(_)) {
            return Err(Fail::conflict("not_live", format!("run {} is a {} run: it ends with its job, and never merges", run.id, trial.mode)));
        }
        if !self.set_claim(&run.id).await? {
            return Err(Fail::conflict("not_open", format!("run {} is being decided by another request", run.id)));
        }
        let t = std::time::Instant::now();
        let mut snap = match self.snapshot_of(&run.world).await {
            Ok(s) => s,
            Err(e) => {
                self.unclaim(&run.id).await;
                return Err(e);
            }
        };
        let mut would = self.verdict(run).await;
        let checks = self.checks(run, &trial.checks).await;
        // the policy's guardrails: what they found while it worked, and what they would say of the merge
        let policy = run.policy.clone().unwrap_or_else(|| self.cfg().default_policy.clone());
        let rules = crate::policies::forkbase_rules(self.cfg(), &policy);
        let gv = match self.guardrail_verdict(run, &policy, &rules.guardrails).await {
            Ok(crate::runs::GuardVerdict::Pass) => json!({ "decision": "pass" }),
            Ok(crate::runs::GuardVerdict::Hold(why)) => json!({ "decision": "hold", "reasons": why.join("; ") }),
            Ok(crate::runs::GuardVerdict::Reject(why)) => json!({ "decision": "refuse", "reasons": why }),
            Err(e) => json!({ "decision": "error", "reasons": e.message }),
        };
        if let Some(why) = &rules.broken {
            would = json!({ "decision": "hold", "reasons": why, "by": "policy" });
        } else if would["decision"] == "merge" && matches!(gv["decision"].as_str(), Some("hold" | "refuse")) {
            would = json!({ "decision": gv["decision"], "reasons": gv["reasons"], "by": "guardrails" });
        }
        snap["guardrails"] = json!({ "verdict": gv, "hits": self.run_hits(&run.id).await.unwrap_or_default() });
        snap["would"] = would.clone();
        snap["checks"] = json!(checks);
        if let Err(e) = self.keep_snapshot(&run.id, &snap).await {
            tracing::warn!(run = %run.id, "keeping a trial's snapshot: {}", e.message);
        }
        let effects = snap["effects"].as_array().map_or(0, Vec::len);
        let outcome = json!({
            "mode": trial.mode, "would": would, "total": snap["total"], "summary": snap["summary"], "effects": effects,
            "checks": checks.iter().filter(|c| c["ok"] == true).count(), "checks_failed": checks.iter().filter(|c| c["ok"] != true).count(),
        });
        self.finish_claim(&run.id, &outcome).await?;
        self.end_world(run).await;
        self.observe().record(
            &run.id,
            "run.tried",
            true,
            Some(t.elapsed()),
            Some(&who.actor()),
            format!(
                "Ended as a {} run: {} row(s) changed, {} effect(s) queued, would {}; nothing merged or sent",
                trial.mode,
                snap["total"],
                effects,
                would["decision"].as_str().unwrap_or("?")
            ),
            outcome.clone(),
        );
        let mut out = outcome;
        out["status"] = json!(status::DISCARDED);
        out["run"] = json!(run.id);
        out["checks"] = json!(checks);
        out["changes"] = snap["changes"].clone();
        out["effects"] = snap["effects"].clone();
        out["truncated"] = snap["truncated"].clone();
        Ok((StatusCode::OK, out))
    }

    async fn set_claim(&self, id: &str) -> Res<bool> {
        let c = self.db().conn().await?;
        let n = c
            .execute(
                "update agents.runs set status = 'merging', updated_at = $2 where id = $1 and status = 'open'",
                &[&id, &now_ms()],
            )
            .await?;
        Ok(n == 1)
    }

    async fn unclaim(&self, id: &str) {
        if let Ok(c) = self.db().conn().await {
            let _ = c.execute("update agents.runs set status = 'open' where id = $1 and status = 'merging'", &[&id]).await;
        }
    }

    async fn finish_claim(&self, id: &str, outcome: &Value) -> Res<()> {
        let c = self.db().conn().await?;
        c.execute(
            "update agents.runs set status = 'discarded', outcome = $2, decided_by = 'trial', updated_at = $3 \
             where id = $1 and status = 'merging'",
            &[&id, &outcome.to_string(), &now_ms()],
        )
        .await?;
        drop(c);
        if let Some(comp) = self.companion() {
            comp.dropped(id).await;
        }
        Ok(())
    }

    /// Deletes snapshots older than `agents.snapshot_days`.
    pub(crate) async fn sweep_snapshots(&self) -> Res<u64> {
        let days = self.cfg().snapshot_days;
        if days == 0 {
            return Ok(0);
        }
        let before = now_ms() - (days as i64) * 86_400_000;
        let c = self.db().conn().await?;
        Ok(c.execute("delete from agents.snapshots where created_at < $1", &[&before]).await?)
    }

    /// Whether the run is a trial (its events are never recorded).
    pub(crate) async fn is_trial(&self, run: &str) -> bool {
        match self.db().conn().await {
            Ok(c) => c
                .query("select 1 from agents.trials where run_id = $1", &[&run])
                .await
                .is_ok_and(|r| !r.is_empty()),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_are_read() {
        assert!(TrialSpec::parse(&json!({})).unwrap().is_none());
        assert!(TrialSpec::parse(&json!({ "mode": "live", "setup": { "sql": "x" } })).is_err());
        assert!(TrialSpec::parse(&json!({ "mode": "wet" })).is_err());
        let s = TrialSpec::parse(&json!({
            "mode": "eval",
            "setup": { "sql": ["insert into t values (1)", "insert into t values (2)"], "rows": [{ "table": "t", "id": 3, "record": null }] },
            "checks": [{ "sql": "select 1" }, { "name": "n", "sql": "select 2" }],
        }))
        .unwrap()
        .unwrap();
        assert_eq!(s.mode, "eval");
        assert_eq!(s.setup_sql.len(), 2);
        assert_eq!(s.setup_rows.len(), 1);
        assert_eq!(s.checks[0]["name"], "check 1");
        assert_eq!(s.checks[1]["name"], "n");
        assert!(TrialSpec::parse(&json!({ "mode": "dry", "setup": { "rows": [{ "table": "t" }] } })).is_err());
        assert!(TrialSpec::parse(&json!({ "mode": "dry", "checks": [{ "name": "x" }] })).is_err());
        let again = TrialSpec::parse(&s.to_json()).unwrap().unwrap();
        assert_eq!(again.setup_sql, s.setup_sql);
    }

    #[test]
    fn setup_rows_become_sql() {
        let up = row_sql("public", "claims", "id", &json!({ "table": "claims", "id": "c'1", "record": { "amount": 5, "ok": true, "m": { "a": 1 } } })).unwrap();
        assert_eq!(
            up,
            "insert into \"public\".\"claims\" (\"amount\", \"id\", \"m\", \"ok\") values (5, 'c''1', '{\"a\":1}', true) \
             on conflict (\"id\") do update set \"amount\" = excluded.\"amount\", \"m\" = excluded.\"m\", \"ok\" = excluded.\"ok\""
        );
        let del = row_sql("public", "claims", "id", &json!({ "table": "claims", "id": 7, "record": null })).unwrap();
        assert_eq!(del, "delete from \"public\".\"claims\" where \"id\" = 7");
    }

    #[test]
    fn masks_and_keys() {
        assert_eq!(split_key("app.orders/7/x"), Some(("app.orders", "7/x")));
        assert_eq!(split_key("nokey"), None);
        let mut ch = json!([{ "key": "users/1", "before": { "email": "a@x", "id": 1 }, "after": { "email": "b@x", "id": 1 } },
                            { "key": "app.users/2", "before": null, "after": { "email": "c@x" } }]);
        mask_changes(&mut ch, &["users.email".into()]);
        assert_eq!(ch[0]["before"]["email"], "•••");
        assert_eq!(ch[0]["after"]["id"], 1);
        assert_eq!(ch[1]["after"]["email"], "•••");
        assert!(ch[1]["before"].is_null());
    }

    #[test]
    fn restores_and_compares() {
        let a = json!({
            "changes": [
                { "key": "claims/1", "before": { "id": 1, "status": "new" }, "after": { "id": 1, "status": "approved", "at": 1 } },
                { "key": "claims/9", "before": null, "after": { "id": 9 } },
            ],
            "effects": [{ "channel": "email.send", "payload": "{}" }],
            "would": { "decision": "merge" },
        });
        let rows = restore_rows(&a);
        assert_eq!(rows[0], json!({ "table": "claims", "id": "1", "record": { "id": 1, "status": "new" } }));
        assert!(rows[1]["record"].is_null());
        let mut b = a.clone();
        b["changes"][0]["after"]["at"] = json!(2);
        assert_eq!(compare(&a, &b, &[])["same"], false);
        assert_eq!(compare(&a, &b, &["at".into()])["same"], true);
        assert_eq!(compare(&a, &b, &["claims.at".into()])["same"], true);
        b["changes"][0]["after"]["status"] = json!("denied");
        let c = compare(&a, &b, &["at".into()]);
        assert_eq!(c["same"], false);
        assert_eq!(c["rows"][0]["columns"], json!(["status"]));
        b["effects"] = json!([]);
        assert_eq!(compare(&a, &b, &[])["effects"]["same"], false);
        let mut d = a.clone();
        d["changes"].as_array_mut().unwrap().pop();
        assert_eq!(compare(&a, &d, &[])["only_a"], json!(["claims/9"]));
    }
}
