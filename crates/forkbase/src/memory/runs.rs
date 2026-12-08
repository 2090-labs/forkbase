//! Memory in runs. A run's writes (its `fbr_` token) don't touch `memory.items`: each is staged in `memory.pending`
//! as an op (`add`, `update`, `forget`) with the memory's row before and after. The run reads main's memories with
//! its own ops laid over them; no one else sees them. At propose, `[forkbase.memory]` in its policy and the policy's
//! guardrails read the ops, and any that wants a person holds the run. After its merge the ops are applied in order
//! (each one once: `applied_at`), written to `memory.versions` with the run's id; a rejected, discarded or expired
//! run's ops are dropped; undoing the run puts back each memory it changed as it was before.
//!
//! fb-agents calls in through `fb_agents::Companion` (`Runs`), as it can't depend on this crate.

use super::store::{self, NewMem, Search, Store};
use super::{App, record};
use fb_agents::Companion;
use fb_agents::actions::Rules;
use fb_agents::companion::Fut;
use fb_agents::guardrails::{Act, Dir};
use fb_auth::{Fail, Res};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// The most memory ops one run may stage.
pub const MAX_OPS: i64 = 100;

fn now_ms() -> i64 {
    super::now_ms()
}

fn db_err(e: impl std::fmt::Display) -> Fail {
    Fail::internal(e.to_string())
}

/// One staged op.
#[derive(Debug, Clone)]
pub struct Op {
    pub seq: i32,
    pub op: String,
    pub id: String,
    pub payload: Value,
}

impl Op {
    /// The memory's row after the op (None: deleted for good).
    fn after(&self) -> Option<&Value> {
        Some(&self.payload["after"]).filter(|v| v.is_object())
    }
    fn before(&self) -> Option<&Value> {
        Some(&self.payload["before"]).filter(|v| v.is_object())
    }
}

/// A run's ops, in order; `waiting`: only those not applied yet.
pub async fn ops(app: &App, run: &str, waiting: bool) -> Res<Vec<Op>> {
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = if waiting {
        let sql = "select seq, op, memory_id, payload::text from memory.pending where run_id = $1 \
                   and (applied_at is null or (applied_at < 0 and applied_at > $2)) order by seq";
        c.query(sql, &[&run, &stale_claim()]).await
    } else {
        c.query("select seq, op, memory_id, payload::text from memory.pending where run_id = $1 order by seq", &[&run]).await
    }
    .map_err(db_err)?;
    Ok(rows
        .iter()
        .map(|r| Op {
            seq: r.get(0),
            op: r.get(1),
            id: r.get::<_, Option<String>>(2).unwrap_or_default(),
            payload: r.get::<_, Option<String>>(3).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null),
        })
        .collect())
}

/// An op being applied holds `applied_at = -<when it was claimed>` until it is done. A claim older than this (its
/// applier died) is claimed again by the next sweep.
const CLAIM_MS: i64 = 10 * 60 * 1000;

/// `applied_at` above this (and below 0): a claim gone stale.
fn stale_claim() -> i64 {
    CLAIM_MS - now_ms()
}

// ---- what a run sees ----

/// Main's memories as a run sees them: its own ops laid over them.
#[derive(Debug, Default)]
pub struct Overlay {
    /// Each memory the run touched, as it left it (None: deleted for good).
    rows: HashMap<String, Option<Value>>,
    /// Embeddings the run gave its adds and new contents.
    embeddings: HashMap<String, Vec<f32>>,
}

impl Overlay {
    pub async fn of(app: &App, run: &str) -> Res<Overlay> {
        let mut o = Overlay::default();
        for op in ops(app, run, true).await? {
            o.rows.insert(op.id.clone(), op.after().cloned());
            if let Some(e) = op.payload["embedding"].as_array() {
                o.embeddings.insert(op.id.clone(), e.iter().filter_map(Value::as_f64).map(|x| x as f32).collect());
            }
        }
        Ok(o)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// A memory as the run sees it.
    pub async fn get(&self, st: &Store, id: &str) -> Res<Option<Value>> {
        match self.rows.get(id) {
            Some(r) => Ok(r.clone()),
            None => st.get(id).await,
        }
    }

    /// `main` (a list from the store) with the run's changes: its forgets and deletes gone (or kept, `forgotten`),
    /// its updates applied, its adds that `keep` put in.
    pub fn lay(&self, main: Vec<Value>, forgotten: bool, keep: impl Fn(&Value) -> bool) -> Vec<Value> {
        let active = |m: &Value| forgotten || super::status(m) == "active";
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Value> = vec![];
        for m in main {
            let id = m["id"].as_str().unwrap_or("").to_string();
            seen.insert(id.clone());
            match self.rows.get(&id) {
                None => out.push(m),
                Some(Some(r)) if active(r) && keep(r) => {
                    let mut r = r.clone();
                    for k in ["score", "signals"] {
                        if let Some(v) = m.get(k) {
                            r[k] = v.clone();
                        }
                    }
                    out.push(r)
                }
                Some(_) => {}
            }
        }
        for (id, r) in &self.rows {
            if let Some(r) = r
                && !seen.contains(id)
                && active(r)
                && keep(r)
            {
                out.push(r.clone());
            }
        }
        out
    }

    /// A search as the run sees it: main's hits with its changes, and the memories it wrote scored as the store
    /// scores (ranked among themselves by words and by meaning).
    pub async fn search(&self, st: &Store, s: &Search) -> Res<Vec<Value>> {
        let mut wide = s.clone();
        wide.k = s.k + self.len();
        let main = st.search(&wide).await?;
        let found: HashSet<String> = main.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect();
        let fits = |m: &Value| {
            store::holds(m, &s.scope)
                && s.kind.as_deref().is_none_or(|k| m["meta"]["kind"].as_str() == Some(k))
                && s.tags.iter().all(|t| m["tags"].get(t).is_some())
                && s.min_importance.is_none_or(|i| m["importance"].as_f64().unwrap_or(0.5) >= i)
                && s.since_ms.is_none_or(|x| m["created_ms"].as_i64().unwrap_or(0) >= x)
                && s.until_ms.is_none_or(|x| m["created_ms"].as_i64().unwrap_or(0) <= x)
        };
        // the run's own memories that main's search didn't score
        let words = s.query.as_deref().map(store::words).unwrap_or_default();
        let q = s.embedding.as_deref().and_then(store::normalized);
        let mut by_words: Vec<(String, usize)> = vec![];
        let mut by_meaning: Vec<(String, f64)> = vec![];
        for (id, r) in &self.rows {
            let Some(r) = r else { continue };
            if found.contains(id) || !fits(r) {
                continue;
            }
            let shared = store::words(r["content"].as_str().unwrap_or("")).intersection(&words).count();
            if shared > 0 {
                by_words.push((id.clone(), shared));
            }
            if let (Some(q), Some(e)) = (&q, self.embeddings.get(id).and_then(|e| store::normalized(e)))
                && e.len() == q.len()
            {
                by_meaning.push((id.clone(), e.iter().zip(q).map(|(a, b)| (*a * *b) as f64).sum()));
            }
        }
        by_words.sort_by(|a, b| b.1.cmp(&a.1));
        by_meaning.sort_by(|a, b| b.1.total_cmp(&a.1));
        let asked: HashSet<String> = s.entities.iter().map(|e| e.trim().to_lowercase()).collect();
        let now = now_ms();
        let mut own: Vec<Value> = vec![];
        let ids: HashSet<&String> = by_words.iter().map(|x| &x.0).chain(by_meaning.iter().map(|x| &x.0)).collect();
        for id in ids {
            let Some(Some(r)) = self.rows.get(id) else { continue };
            if super::status(r) != "active" && !s.include_forgotten {
                continue;
            }
            let tr = by_words.iter().position(|x| &x.0 == id).map(|i| i + 1);
            let vr = by_meaning.iter().position(|x| &x.0 == id).map(|i| i + 1);
            let sim = by_meaning.iter().find(|x| &x.0 == id).map(|x| x.1);
            let ents = r["entities"].as_object().map_or(0, |o| o.keys().filter(|k| asked.contains(*k)).count());
            let imp = r["importance"].as_f64().unwrap_or(0.5);
            let (sc, rec) = store::score(tr, vr, now - r["updated_ms"].as_i64().unwrap_or(now), imp, ents);
            let mut r = r.clone();
            r["score"] = json!(sc);
            r["signals"] = json!({
                "text_rank": tr, "vector_rank": vr, "similarity": sim, "recency": rec, "importance": imp,
                "entities_matched": ents, "staged": true,
            });
            own.push(r);
        }
        let mut out = self.lay(main, s.include_forgotten, fits);
        out.retain(|m| !own.iter().any(|o| o["id"] == m["id"]));
        out.extend(own);
        out.sort_by(|a, b| b["score"].as_f64().unwrap_or(0.0).total_cmp(&a["score"].as_f64().unwrap_or(0.0)));
        out.truncate(s.k.max(1));
        Ok(out)
    }
}

// ---- writing in a run ----

/// Whether a run or agent may read a memory: one kept for another agent only when the policy names that agent in
/// `read_agents`.
pub fn readable(m: &Value, agent: Option<&str>, rules: &Rules) -> bool {
    match m["scope"]["agent_id"].as_str() {
        None => true,
        Some(a) => agent == Some(a) || rules.memory.read_agents.iter().any(|x| x == a),
    }
}

/// Refuses a scope a run may not write: another agent's, or an app its policy doesn't name in `allow_apps`.
pub fn writable(scope: &Map<String, Value>, agent: Option<&str>, rules: &Rules) -> Res<()> {
    if let Some(a) = scope.get("agent_id").and_then(Value::as_str)
        && agent != Some(a)
    {
        return Err(Fail::forbidden(format!("scope.agent {a:?}: a run writes only its own agent's memories")));
    }
    if let Some(a) = scope.get("app_id").and_then(Value::as_str)
        && !rules.memory.allow_apps.iter().any(|x| x == a)
    {
        return Err(Fail::forbidden(format!(
            "scope.app {a:?}: the policy's [forkbase.memory] allow_apps doesn't name it"
        )));
    }
    Ok(())
}

/// What the policy's guardrails find in memory text that holds or blocks.
fn guarded(rules: &Rules, text: &str) -> Vec<(Act, String)> {
    if !rules.memory.guardrails {
        return vec![];
    }
    rules
        .guardrails
        .scan(text, Dir::Input, true)
        .into_iter()
        .filter(|f| f.act >= Act::Hold)
        .map(|f| (f.act, format!("{} ({})", f.kind, f.what)))
        .collect()
}

/// Refuses memory text the policy's guardrails block.
pub fn screen(rules: &Rules, text: &str) -> Res<()> {
    match guarded(rules, text).into_iter().find(|(a, _)| *a == Act::Block) {
        Some((_, what)) => Err(Fail::new(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "guardrail_blocked",
            format!("the policy's guardrails block this memory: {what}"),
        )),
        None => Ok(()),
    }
}

/// Stages one op for an open run: its number in the run.
pub async fn stage(app: &App, run: &str, op: &str, id: &str, payload: Value, actor: &str) -> Res<i32> {
    let c = app.db.conn().await.map_err(db_err)?;
    for _ in 0..3 {
        let r = c
            .query_one("select count(*), coalesce(max(seq), 0) from memory.pending where run_id = $1", &[&run])
            .await
            .map_err(db_err)?;
        let (n, last): (i64, i32) = (r.get(0), r.get(1));
        if n >= MAX_OPS {
            return Err(Fail::conflict(format!("a run stages at most {MAX_OPS} memory changes")));
        }
        let seq = last + 1;
        // only while the run is open: once it is proposed (merging), what it staged is what was checked
        let r = c
            .execute(
                "insert into memory.pending (run_id, seq, op, memory_id, payload, created_at) \
                 select $1::text, $2::int, $3::text, $4::text, cast($5::text as jsonb), $6::bigint \
                 where exists (select 1 from agents.runs where id = $1 and status = 'open')",
                &[&run, &seq, &op, &id, &payload.to_string(), &now_ms()],
            )
            .await;
        match r {
            Ok(0) => return Err(Fail::conflict(format!("run {run} is no longer open: memory is written in an open run"))),
            Ok(_) => {
                if let Some(a) = &app.agents {
                    let content = payload["after"]["content"].as_str().or(payload["before"]["content"].as_str());
                    let scope = if payload["after"].is_object() { &payload["after"]["scope"] } else { &payload["before"]["scope"] };
                    a.observe().record(
                        run,
                        &format!("memory.{op}"),
                        true,
                        None,
                        Some(actor),
                        format!("{op} memory {id}"),
                        json!({ "memory": id, "seq": seq, "content": content, "scope": scope }),
                    );
                }
                return Ok(seq);
            }
            Err(e) if e.code().map(|c| c.code()) == Some("23505") => continue,
            Err(e) => return Err(Fail::internal(fb_db::sql_words(&e))),
        }
    }
    Err(Fail::conflict("the run is staging memory from several calls at once: try again"))
}

/// Stages a new memory: answers as `add` does, with `staged: true`.
pub async fn add(app: &App, run: &str, actor: &str, m: NewMem, dedup: &str) -> Res<Value> {
    let st = super::store(app);
    // what main already holds near it (a run's own staged memories are not compared)
    let probe = st.add(&m, true, false).await?;
    let suggestion = probe["suggestion"].as_str().unwrap_or("add").to_string();
    let mut answer = json!({ "written": false, "near": probe["near"], "suggestion": suggestion, "memory": null, "staged": true });
    if dedup == "check" || (dedup == "skip" && suggestion != "add") {
        return Ok(answer);
    }
    let id = fb_core::id("m");
    let row = store::new_row(&id, &m, now_ms());
    let seq = stage(app, run, "add", &id, json!({ "after": row, "embedding": m.embedding }), actor).await?;
    answer["written"] = true.into();
    answer["memory"] = super::present(&row);
    answer["seq"] = json!(seq);
    Ok(answer)
}

/// Stages a change to a memory the run sees.
pub async fn update(app: &App, run: &str, actor: &str, before: Value, p: Map<String, Value>) -> Res<Value> {
    let id = before["id"].as_str().unwrap_or_default().to_string();
    let after = store::patched(&before, &p, now_ms());
    let embedding = p.get("embedding").cloned().unwrap_or(Value::Null);
    let seq = stage(app, run, "update", &id, json!({ "before": before, "after": after, "patch": p, "embedding": embedding }), actor).await?;
    Ok(json!({ "memory": super::present(&after), "staged": true, "seq": seq }))
}

/// Stages forgetting (or deleting, `hard`) a memory the run sees.
pub async fn forget(app: &App, run: &str, actor: &str, before: Value, reason: Option<String>, hard: bool) -> Res<Value> {
    let id = before["id"].as_str().unwrap_or_default().to_string();
    let after = if hard {
        Value::Null
    } else {
        let mut a = before.clone();
        a["meta"]["status"] = json!("forgotten");
        if let Some(r) = &reason {
            a["meta"]["reason"] = json!(r);
        }
        a["updated_ms"] = json!(now_ms());
        a
    };
    let seq = stage(app, run, "forget", &id, json!({ "before": before, "after": after, "reason": reason, "hard": hard }), actor).await?;
    Ok(json!({ "id": id, "forgotten": true, "deleted": hard, "staged": true, "seq": seq }))
}

// ---- propose, merge, drop, undo ----

/// Why the run's memory ops want a person, under its policy's `[forkbase.memory]` and guardrails.
pub async fn check(app: &App, run: &str, rules: &Rules) -> Res<Vec<String>> {
    let ops = ops(app, run, true).await?;
    let r = &rules.memory;
    let mut why: Vec<String> = vec![];
    let writes = ops.iter().filter(|o| o.op != "forget").count() as i64;
    let forgets = ops.iter().filter(|o| o.op == "forget").count() as i64;
    if let Some(m) = r.max_writes
        && writes > m
    {
        why.push(format!("writes {writes} memories; the policy allows {m} in a run (max_writes)"));
    }
    if let Some(m) = r.max_forgets
        && forgets > m
    {
        why.push(format!("forgets {forgets} memories; the policy allows {m} in a run (max_forgets)"));
    }
    if r.review_shared {
        let shared = ops
            .iter()
            .filter(|o| {
                let row = o.after().or(o.before());
                row.is_some_and(|m| m["scope"].get("user_id").is_none())
            })
            .count();
        if shared > 0 {
            why.push(format!(
                "changes {shared} shared memor{} (no user_id); the policy reviews shared memory (review_shared)",
                if shared == 1 { "y" } else { "ies" }
            ));
        }
    }
    for k in &r.review_kinds {
        // the kind it had or the kind it gets: re-kinding a reviewed memory is reviewed too
        let is = |m: Option<&Value>| m.is_some_and(|m| m["meta"]["kind"].as_str() == Some(k));
        let n = ops.iter().filter(|o| is(o.after()) || is(o.before())).count();
        if n > 0 {
            why.push(format!("changes {n} memories of kind {k:?}; the policy reviews them (review_kinds)"));
        }
    }
    for o in &ops {
        if let Some(m) = o.after() {
            // all of its words: the content, tags, entities, kind, source and reason
            let mut text = m["content"].as_str().unwrap_or_default().to_string();
            for k in ["tags", "entities"] {
                for w in super::keys(&m[k]) {
                    text.push('\n');
                    text.push_str(w.as_str().unwrap_or_default());
                }
            }
            for k in ["kind", "source", "reason"] {
                if let Some(w) = m["meta"][k].as_str() {
                    text.push('\n');
                    text.push_str(w);
                }
            }
            for (_, what) in guarded(rules, &text) {
                why.push(format!("memory {}: the guardrails found {what}", o.id));
            }
        }
    }
    Ok(why)
}

/// Applies a merged run's waiting ops, in order, each once. How many.
///
/// Each op is claimed first (`applied_at` set to minus the time, only where it is still waiting), so a merge hook and
/// a sweep running at once never both apply it; done, it gets the time; failed, the claim is let go for the next sweep.
/// An update or forget of a memory changed on main since the run read it is skipped (`conflicts` in the event): the
/// run's approval was for the memory it saw.
pub async fn apply(app: &App, run: &str) -> Res<usize> {
    let st = super::store(app);
    let actor = format!("run:{run}");
    let ops = ops(app, run, true).await?;
    let mut n = 0;
    let mut conflicts: Vec<&str> = vec![];
    // memories an earlier op of this run changed: their `before` is the run's own version, not main's
    let mut touched: HashSet<&str> = HashSet::new();
    for o in &ops {
        let c = app.db.conn().await.map_err(db_err)?;
        let claimed = c
            .execute(
                "update memory.pending set applied_at = $3 where run_id = $1 and seq = $2 \
                 and (applied_at is null or (applied_at < 0 and applied_at > $4))",
                &[&run, &o.seq, &-now_ms(), &stale_claim()],
            )
            .await
            .map_err(db_err)?;
        if claimed == 0 {
            continue;
        }
        drop(c);
        let done = async {
            let now = match o.op.as_str() {
                "add" => None,
                _ => st.get(&o.id).await?,
            };
            // main changed it since the run read it
            let moved = |now: &Value| {
                !touched.contains(o.id.as_str())
                    && o.before().is_some_and(|b| b["updated_ms"].as_i64().is_some() && b["updated_ms"] != now["updated_ms"])
            };
            let changed = match (o.op.as_str(), &now) {
                ("add", _) => {
                    let row = o.after().ok_or_else(|| Fail::internal("a staged add without its memory"))?;
                    let e: Option<Vec<f32>> =
                        o.payload["embedding"].as_array().map(|a| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect());
                    st.insert(row, e.as_deref()).await?.then_some("added")
                }
                ("update" | "forget", Some(now)) if moved(now) => {
                    conflicts.push(o.id.as_str());
                    None
                }
                ("update", Some(_)) => {
                    let p = o.payload["patch"].as_object().cloned().unwrap_or_default();
                    st.update(&o.id, &p).await?;
                    Some("updated")
                }
                ("forget", Some(_)) => {
                    let hard = o.payload["hard"] == true;
                    st.forget(&o.id, o.payload["reason"].as_str(), hard).await?;
                    Some(if hard { "deleted" } else { "forgotten" })
                }
                // gone from main since: nothing to change
                _ => None,
            };
            if let Some(what) = changed {
                let row = st.get(&o.id).await?;
                record(app, &o.id, what, row.as_ref(), &actor, Some(run)).await?;
                if what == "deleted" {
                    super::scrub(app, &o.id).await?;
                }
            }
            Ok::<_, Fail>(changed.is_some())
        }
        .await;
        touched.insert(o.id.as_str());
        let c = app.db.conn().await.map_err(db_err)?;
        match done {
            Ok(applied) => {
                c.execute("update memory.pending set applied_at = $3 where run_id = $1 and seq = $2", &[&run, &o.seq, &now_ms()])
                    .await
                    .map_err(db_err)?;
                n += usize::from(applied);
            }
            Err(e) => {
                // let the claim go: the next sweep tries again
                let _ = c.execute("update memory.pending set applied_at = null where run_id = $1 and seq = $2", &[&run, &o.seq]).await;
                return Err(e);
            }
        }
    }
    if !ops.is_empty()
        && let Some(a) = &app.agents
    {
        let ids: Vec<&str> = ops.iter().map(|o| o.id.as_str()).collect();
        if !conflicts.is_empty() {
            tracing::warn!(run, ?conflicts, "memory changed on main since the run read it: its update or forget was skipped");
        }
        a.emit_event("memory.applied", Some(run), json!({ "run": run, "applied": n, "memories": ids, "conflicts": conflicts })).await;
    }
    Ok(n)
}

/// Drops a run's waiting ops (it was rejected, discarded or expired).
pub async fn drop_ops(app: &App, run: &str) -> Res<u64> {
    let c = app.db.conn().await.map_err(db_err)?;
    c.execute("delete from memory.pending where run_id = $1 and applied_at is null", &[&run]).await.map_err(db_err)
}

/// Each memory the run wrote, with its versions (oldest first).
async fn versions_of(app: &App, run: &str) -> Res<Vec<(String, Vec<(i32, Option<String>, Option<Value>)>)>> {
    let c = app.db.conn().await.map_err(db_err)?;
    let ids: Vec<String> = c
        .query("select memory_id from memory.versions where run_id = $1", &[&run])
        .await
        .map_err(db_err)?
        .iter()
        .map(|r| r.get(0))
        .collect::<HashSet<String>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let rows = c
        .query("select memory_id, version, run_id, memory::text from memory.versions where memory_id = any($1) order by memory_id, version", &[&ids])
        .await
        .map_err(db_err)?;
    let mut out: Vec<(String, Vec<(i32, Option<String>, Option<Value>)>)> = vec![];
    for r in rows {
        let id: String = r.get(0);
        let v = (r.get::<_, i32>(1), r.get::<_, Option<String>>(2), r.get::<_, Option<String>>(3).and_then(|s| serde_json::from_str(&s).ok()));
        match out.last_mut() {
            Some((last, vs)) if *last == id => vs.push(v),
            _ => out.push((id, vec![v])),
        }
    }
    Ok(out)
}

/// Memories the run wrote that someone changed since (their last version isn't the run's).
pub async fn changed_since(app: &App, run: &str) -> Res<Vec<String>> {
    Ok(versions_of(app, run)
        .await?
        .into_iter()
        .filter(|(_, vs)| vs.last().is_some_and(|v| v.1.as_deref() != Some(run)))
        .map(|(id, _)| id)
        .collect())
}

/// Puts back each memory the run changed as it was before the run; one changed since is left (it stops the undo
/// before this unless `skip_changed`).
pub async fn undo(app: &App, run: &str) -> Res<Value> {
    let st = super::store(app);
    let s = super::settings_of(app).await?;
    let actor = format!("undo:{run}");
    let (mut reverted, mut skipped) = (vec![], vec![]);
    for (id, vs) in versions_of(app, run).await? {
        if vs.last().is_some_and(|v| v.1.as_deref() != Some(run)) {
            skipped.push(id);
            continue;
        }
        let first = vs.iter().find(|v| v.1.as_deref() == Some(run)).map_or(0, |v| v.0);
        let before = vs.iter().rev().find(|v| v.0 < first).and_then(|v| v.2.clone());
        let now = st.get(&id).await?;
        match (before, now) {
            // the run made it
            (None, Some(_)) => {
                st.forget(&id, None, true).await?;
            }
            (None, None) => {}
            // the run deleted it for good
            (Some(b), None) => {
                let e = super::embed(app, &s, b["content"].as_str().unwrap_or_default()).await.ok().flatten();
                st.insert(&b, e.as_deref()).await?;
            }
            (Some(b), Some(n)) => {
                let mut p = Map::new();
                if b["content"] != n["content"] {
                    p.insert("content".into(), b["content"].clone());
                    if let Some(e) = super::embed(app, &s, b["content"].as_str().unwrap_or_default()).await.ok().flatten() {
                        p.insert("embedding".into(), json!(e));
                    }
                }
                p.insert("tags".into(), json!(super::keys(&b["tags"])));
                p.insert("entities".into(), json!(super::keys(&b["entities"])));
                for (k, v) in [("importance", &b["importance"]), ("kind", &b["meta"]["kind"]), ("source", &b["meta"]["source"])] {
                    p.insert(k.into(), v.clone());
                }
                if super::status(&b) == "active" {
                    p.insert("restore".into(), json!(true));
                }
                st.update(&id, &p).await?;
                if super::status(&b) != "active" && super::status(&n) == "active" {
                    st.forget(&id, b["meta"]["reason"].as_str(), false).await?;
                }
            }
        }
        let row = st.get(&id).await?;
        record(app, &id, "undone", row.as_ref(), &actor, None).await?;
        reverted.push(id);
    }
    Ok(json!({ "reverted": reverted, "skipped": skipped }))
}

/// Applies merged runs' ops a failed apply left, and drops ended runs' ops a missed hook left.
pub async fn sweep(app: &App) -> Res<()> {
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c
        .query(
            "select p.run_id, r.status from memory.pending p join agents.runs r on r.id = p.run_id \
             where p.applied_at is null or (p.applied_at < 0 and p.applied_at > $1)",
            &[&stale_claim()],
        )
        .await
        .map_err(db_err)?;
    let runs: HashMap<String, String> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    drop(c);
    for (run, status) in runs {
        match status.as_str() {
            "merged" => {
                apply(app, &run).await?;
            }
            "rejected" | "discarded" | "expired" => {
                drop_ops(app, &run).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// fb-agents' hooks into memory.
pub struct Runs(pub App);

impl Companion for Runs {
    fn check<'a>(&'a self, run: &'a fb_agents::RunInfo, rules: &'a Rules) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async move { check(&self.0, &run.id, rules).await.map_err(|e| e.message) })
    }
    fn merged<'a>(&'a self, run: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            if let Err(e) = apply(&self.0, run).await {
                // the sweep tries again
                tracing::warn!(run, "applying a run's memory: {}", e.message);
            }
        })
    }
    fn dropped<'a>(&'a self, run: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            if let Err(e) = drop_ops(&self.0, run).await {
                tracing::warn!(run, "dropping a run's memory: {}", e.message);
            }
        })
    }
    fn changed_since<'a>(&'a self, run: &'a str) -> Fut<'a, Result<Vec<String>, String>> {
        Box::pin(async move { changed_since(&self.0, run).await.map_err(|e| e.message) })
    }
    fn undo<'a>(&'a self, run: &'a str, _skip_changed: bool) -> Fut<'a, Result<Value, String>> {
        Box::pin(async move { undo(&self.0, run).await.map_err(|e| e.message) })
    }
    fn sweep<'a>(&'a self) -> Fut<'a, ()> {
        Box::pin(async move {
            if let Err(e) = sweep(&self.0).await {
                tracing::debug!("sweeping memory ops: {}", e.message);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, content: &str, scope: Value, status: &str) -> Value {
        json!({ "id": id, "content": content, "scope": scope, "meta": { "status": status }, "tags": {}, "entities": {},
                "importance": 0.5, "created_ms": 1, "updated_ms": 1 })
    }

    #[test]
    fn a_run_sees_its_own_changes_over_main() {
        let mut o = Overlay::default();
        o.rows.insert("m2".into(), Some(row("m2", "changed", json!({ "user_id": "a" }), "active")));
        o.rows.insert("m3".into(), None);
        o.rows.insert("m4".into(), Some(row("m4", "new", json!({ "user_id": "a" }), "active")));
        o.rows.insert("m5".into(), Some(row("m5", "forgot", json!({ "user_id": "a" }), "forgotten")));
        let main = vec![
            row("m1", "kept", json!({ "user_id": "a" }), "active"),
            row("m2", "old", json!({ "user_id": "a" }), "active"),
            row("m3", "deleted", json!({ "user_id": "a" }), "active"),
            row("m5", "forgot", json!({ "user_id": "a" }), "active"),
        ];
        let out = o.lay(main, false, |_| true);
        let got: Vec<(&str, &str)> = out.iter().map(|m| (m["id"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
        assert_eq!(got, vec![("m1", "kept"), ("m2", "changed"), ("m4", "new")]);
    }

    #[test]
    fn runs_write_their_own_agent_and_allowed_apps() {
        let mut rules = Rules::default();
        rules.memory.allow_apps = vec!["support".into()];
        let scope = |v: Value| v.as_object().unwrap().clone();
        assert!(writable(&scope(json!({ "user_id": "a" })), Some("bot"), &rules).is_ok());
        assert!(writable(&scope(json!({ "agent_id": "bot" })), Some("bot"), &rules).is_ok());
        assert!(writable(&scope(json!({ "agent_id": "other" })), Some("bot"), &rules).is_err());
        assert!(writable(&scope(json!({ "app_id": "support" })), Some("bot"), &rules).is_ok());
        assert!(writable(&scope(json!({ "app_id": "billing" })), Some("bot"), &rules).is_err());
        rules.memory.read_agents = vec!["other".into()];
        assert!(readable(&row("m", "x", json!({ "agent_id": "other" }), "active"), Some("bot"), &rules));
        assert!(!readable(&row("m", "x", json!({ "agent_id": "third" }), "active"), Some("bot"), &rules));
        assert!(readable(&row("m", "x", json!({ "user_id": "a" }), "active"), Some("bot"), &rules));
    }
}
