//! Runs' steps in the ledger (`fb-observe`): every event of a run (`run.*`, `effect.*`, `job.*`) is also a ledger
//! entry, with a line a person reads; the SQL a run runs, its proposals and refused approvals are recorded where they
//! happen. `GET /runs/:id/ledger` reads it back.

use crate::runs::Run;
use crate::{Agents, Fail, Res, Who};
use serde_json::{Value, json};
use std::time::Duration;

/// The run ended with an event of this kind: its own span (`invoke_agent`) can be sent.
fn ends_run(kind: &str) -> Option<&'static str> {
    match kind {
        "run.merged" => Some("merged"),
        "run.rejected" => Some("rejected"),
        "run.discarded" => Some("discarded"),
        "run.expired" => Some("expired"),
        _ => None,
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

fn n(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::Number(x)) => x.to_string(),
        Some(Value::Array(a)) => a.len().to_string(),
        _ => "?".into(),
    }
}

/// An event as the ledger shows it: its line, whether it went well, and who caused it.
pub(crate) fn line(kind: &str, p: &Value) -> (String, bool, Option<String>) {
    let by = s(p, "by").map(String::from);
    match kind {
        "run.created" => {
            let who = s(p, "agent").unwrap_or("an agent");
            let what = s(p, "intent").map(|i| format!(": {i}")).unwrap_or_default();
            (format!("Run started by {who}{what}"), true, s(p, "agent").map(|a| format!("agent:{a}")))
        }
        "run.held" => {
            let why = match p.get("reasons") {
                Some(Value::String(r)) => r.clone(),
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "),
                _ => "the policy holds it".into(),
            };
            (format!("Held for a person: {why}"), true, Some("policy".into()))
        }
        "run.merged" => {
            let who = by.clone().unwrap_or_else(|| "policy".into());
            let how = if who == "policy" { "by its policy".to_string() } else { format!("approved by {who}") };
            (format!("Merged {} rows, {how}", n(p, "rows")), true, Some(who))
        }
        "run.rejected" => {
            let why = s(p, "reason").map(|r| format!(": {r}")).unwrap_or_default();
            (format!("Rejected by {}{why}", by.as_deref().unwrap_or("a person")), true, by)
        }
        "run.conflict" => (format!("Merge refused: {}", s(p, "message").unwrap_or("main changed the same rows")), false, None),
        "run.discarded" => (format!("Discarded by {}", by.as_deref().unwrap_or("its owner")), true, by),
        "run.expired" => (format!("Expired while {}", s(p, "was").unwrap_or("open")), true, Some("forkbase".into())),
        "run.undone" => (
            format!("Undone by {}: {} rows put back, {} skipped", by.as_deref().unwrap_or("a person"), n(p, "undone"), n(p, "skipped")),
            true,
            by,
        ),
        "memory.applied" => (format!("Memory applied: {} changes", n(p, "applied")), true, Some("forkbase".into())),
        "job.succeeded" => (format!("Job {} succeeded", s(p, "function").unwrap_or("")), true, None),
        "job.failed" => (format!("Job {} failed: {}", s(p, "function").unwrap_or(""), s(p, "error").unwrap_or("")), false, None),
        k if k.starts_with("effect.") => (format!("Side effect sent: {}", &k["effect.".len()..]), true, None),
        k => (k.to_string(), true, None),
    }
}

/// How many rows a SQL answer returned or changed: the engine answers `{"results": [{"command": "DELETE 1",
/// "rows": [...]}]}`; the last statement's tag counts (its last number), or the rows it returned.
fn rows_of(v: &Value) -> Value {
    if let Some(last) = v.get("results").and_then(Value::as_array).and_then(|r| r.last()) {
        let tag = last.get("command").and_then(Value::as_str).unwrap_or("");
        let verb = tag.split_whitespace().next().unwrap_or("");
        if matches!(verb, "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY")
            && let Some(n) = tag.split_whitespace().last().and_then(|n| n.parse::<u64>().ok())
        {
            return json!(n);
        }
        if let Some(Value::Array(rows)) = last.get("rows") {
            return json!(rows.len());
        }
        return Value::Null;
    }
    for k in ["rows_affected", "affected", "count", "row_count"] {
        if let Some(x) = v.get(k).filter(|x| x.is_number()) {
            return x.clone();
        }
    }
    match v.get("rows") {
        Some(Value::Array(a)) => json!(a.len()),
        Some(x) if x.is_number() => x.clone(),
        _ => match v {
            Value::Array(a) => json!(a.len()),
            _ => Value::Null,
        },
    }
}

impl Agents {
    /// An event of run `run`, into the ledger; when it ends the run, the run's own span too.
    pub(crate) async fn ledger_event(&self, kind: &str, run: &str, payload: &Value) {
        let (summary, ok, actor) = line(kind, payload);
        self.observe().record(run, kind, ok, None, actor.as_deref(), summary, payload.clone());
        if let Some(outcome) = ends_run(kind)
            && self.observe().exporting()
            && let Ok(r) = self.run(run).await
        {
            let agent = self.agent_name_of(&r).await;
            self.observe().end_run(fb_observe::RunEnd {
                run_id: r.id.clone(),
                agent_id: r.agent_id.clone().unwrap_or_default(),
                agent,
                intent: r.intent.clone().unwrap_or_default(),
                started_at: r.created_at,
                ended_at: fb_observe::now_ms(),
                outcome: outcome.into(),
            });
        }
    }

    async fn agent_name_of(&self, r: &Run) -> String {
        let Some(id) = &r.agent_id else { return "service".into() };
        match self.db().conn().await {
            Ok(c) => match c.query("select name from agents.agents where id = $1", &[id]).await {
                Ok(rows) => rows.first().map(|x| x.get(0)).unwrap_or_else(|| id.clone()),
                Err(_) => id.clone(),
            },
            Err(_) => id.clone(),
        }
    }

    /// A statement run in a run's world, into the ledger.
    pub(crate) fn ledger_sql(&self, run: &str, who: &Who, sql: &str, params: usize, took: Duration, res: Result<&Value, &str>) {
        let mut detail = self.observe().sql(sql);
        detail["tool"] = "run_sql".into();
        detail["params"] = params.into();
        let first = sql.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        let (ok, summary) = match res {
            Ok(v) => {
                let rows = rows_of(v);
                detail["rows"] = rows.clone();
                let r = if rows.is_null() { String::new() } else { format!(", {rows} rows") };
                (true, format!("{first} in its world{r}"))
            }
            Err(e) => {
                detail["error"] = e.into();
                (false, format!("{first} failed: {e}"))
            }
        };
        self.observe().record(run, "sql", ok, Some(took), Some(&who.actor()), summary, detail);
    }

    /// `GET /runs/:id/ledger`: the run's steps, oldest first.
    pub async fn run_ledger(&self, who: &Who, id: &str, after: Option<&str>, limit: i64) -> Res<Vec<fb_observe::Entry>> {
        self.run_for(who, id).await?;
        self.observe().ledger(id, after, limit.clamp(1, 5000)).await.map_err(|e| {
            if e.starts_with("no ledger entry") { Fail::bad(e) } else { Fail::internal(e) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_read_well() {
        assert_eq!(line("run.merged", &json!({"rows": 3, "by": "policy"})).0, "Merged 3 rows, by its policy");
        assert_eq!(line("run.merged", &json!({"rows": 2, "by": "link:ana"})).0, "Merged 2 rows, approved by link:ana");
        assert_eq!(line("run.held", &json!({"reasons": ["deletes 2 rows"]})).0, "Held for a person: deletes 2 rows");
        let (l, ok, _) = line("run.conflict", &json!({"message": "row 3 changed"}));
        assert_eq!((l.as_str(), ok), ("Merge refused: row 3 changed", false));
        assert_eq!(rows_of(&json!({"rows": [1, 2]})), json!(2));
        assert_eq!(rows_of(&json!({"rows_affected": 4})), json!(4));
        assert_eq!(rows_of(&json!({"results": [{"command": "DELETE 1", "rows": []}]})), json!(1));
        assert_eq!(rows_of(&json!({"results": [{"command": "INSERT 0 3"}]})), json!(3));
        assert_eq!(rows_of(&json!({"results": [{"command": "SELECT 2", "rows": [[1], [2]]}]})), json!(2));
    }
}
