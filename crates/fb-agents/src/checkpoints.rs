//! A framework's checkpointer on `/agents/v1/threads` (LangGraph's saver keeps its checkpoints here, on main, so they
//! outlive the runs), and a run's own checkpoints: named points in its world that `restore` puts its data back to.

use crate::runs::status;
use crate::{Agents, Fail, Res, Who, now_ms};
use serde_json::{Value, json};

/// Biggest checkpoint, metadata or write value the server keeps, as JSON text.
const MAX_VALUE: usize = 4 << 20;
const MAX_NAME: usize = 200;
const MAX_WRITES: usize = 500;

fn text_of(v: &Value, what: &str) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        v => {
            let s = v.to_string();
            if s.len() > MAX_VALUE {
                return Err(Fail::bad(format!("{what}: at most {} MB as JSON", MAX_VALUE >> 20)));
            }
            Ok(Some(s))
        }
    }
}

fn name_of(v: &Value, what: &str, empty_ok: bool) -> Res<String> {
    match v {
        Value::Null if empty_ok => Ok(String::new()),
        Value::String(s) if (empty_ok || !s.is_empty()) && s.chars().count() <= MAX_NAME => Ok(s.clone()),
        _ => Err(Fail::bad(format!("{what}: a string of {} to {MAX_NAME} characters", if empty_ok { 0 } else { 1 }))),
    }
}

fn parse(s: Option<String>) -> Value {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

impl Agents {
    /// Whose threads `who` sees: an agent's id (a run's, its agent's), '' for the service key and agentless runs.
    pub(crate) async fn owner(&self, who: &Who) -> Res<String> {
        Ok(match who {
            Who::Service => String::new(),
            Who::Agent(a) => a.id.clone(),
            Who::Run(id) => self.run(id).await?.agent_id.unwrap_or_default(),
        })
    }

    /// `PUT /threads/{thread}/checkpoints/{id}` `{ns?, parent_id?, checkpoint, metadata?, run?}`: stores (or replaces) a
    /// checkpoint.
    pub async fn put_checkpoint(&self, who: &Who, thread: &str, id: &str, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        name_of(&json!(thread), "thread", false)?;
        name_of(&json!(id), "id", false)?;
        let ns = name_of(&req["ns"], "ns", true)?;
        let parent = match &req["parent_id"] {
            Value::Null => None,
            v => Some(name_of(v, "parent_id", false)?),
        };
        let checkpoint = text_of(&req["checkpoint"], "checkpoint")?.ok_or_else(|| Fail::bad("checkpoint is required"))?;
        let metadata = text_of(&req["metadata"], "metadata")?;
        let run = match &req["run"] {
            Value::Null => match who {
                Who::Run(r) => Some(r.clone()),
                _ => None,
            },
            Value::String(r) => Some(self.run_for(who, r).await.map_err(|_| Fail::bad(format!("run: no run {r}")))?.id),
            _ => return Err(Fail::bad("run: a run id")),
        };
        let c = self.db().conn().await?;
        c.execute(
            "delete from agents.checkpoints where owner = $1 and thread = $2 and ns = $3 and id = $4",
            &[&owner, &thread, &ns, &id],
        )
        .await?;
        c.execute(
            "insert into agents.checkpoints (owner, thread, ns, id, parent_id, run_id, checkpoint, metadata, created_at) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            &[&owner, &thread, &ns, &id, &parent, &run, &checkpoint, &metadata, &now_ms()],
        )
        .await?;
        Ok(json!({ "thread": thread, "ns": ns, "id": id }))
    }

    /// `PUT /threads/{thread}/checkpoints/{id}/writes` `{ns?, task_id, task_path?, writes: [{idx?, channel, kind?, value}]}`:
    /// a task's writes after a checkpoint. A write at an index already stored replaces it.
    pub async fn put_writes(&self, who: &Who, thread: &str, id: &str, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        let ns = name_of(&req["ns"], "ns", true)?;
        let task = name_of(&req["task_id"], "task_id", false)?;
        let path = match &req["task_path"] {
            Value::Null => None,
            Value::String(s) if s.len() <= 1000 => Some(s.clone()),
            _ => return Err(Fail::bad("task_path: a string")),
        };
        let writes = req["writes"].as_array().ok_or_else(|| Fail::bad("writes: a list of {channel, value}"))?;
        if writes.len() > MAX_WRITES {
            return Err(Fail::bad(format!("writes: at most {MAX_WRITES}")));
        }
        let mut rows = Vec::with_capacity(writes.len());
        for (n, w) in writes.iter().enumerate() {
            let idx = match &w["idx"] {
                Value::Null => n as i64,
                v => v.as_i64().ok_or_else(|| Fail::bad("writes[].idx: a whole number"))?,
            };
            let channel = name_of(&w["channel"], "writes[].channel", false)?;
            let kind = match &w["kind"] {
                Value::Null => None,
                v => Some(name_of(v, "writes[].kind", false)?),
            };
            rows.push((idx, channel, kind, text_of(&w["value"], "writes[].value")?));
        }
        let c = self.db().conn().await?;
        let now = now_ms();
        for (idx, channel, kind, value) in &rows {
            c.execute(
                "delete from agents.checkpoint_writes where owner = $1 and thread = $2 and ns = $3 and checkpoint_id = $4 \
                 and task_id = $5 and idx = $6",
                &[&owner, &thread, &ns, &id, &task, idx],
            )
            .await?;
            c.execute(
                "insert into agents.checkpoint_writes (owner, thread, ns, checkpoint_id, task_id, idx, channel, kind, value, \
                 task_path, created_at) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                &[&owner, &thread, &ns, &id, &task, idx, channel, kind, value, &path, &now],
            )
            .await?;
        }
        Ok(json!({ "thread": thread, "ns": ns, "id": id, "written": rows.len() }))
    }

    /// `GET /threads/{thread}/checkpoints/{id}?ns=` (`id` = `latest` for the newest): one checkpoint and its writes.
    pub async fn get_checkpoint(&self, who: &Who, thread: &str, id: &str, ns: &str) -> Res<Value> {
        let owner = self.owner(who).await?;
        let c = self.db().conn().await?;
        let cols = "id, parent_id, run_id, checkpoint, metadata, created_at";
        let row = if id == "latest" {
            c.query_opt(
                &format!(
                    "select {cols} from agents.checkpoints where owner = $1 and thread = $2 and ns = $3 order by id desc limit 1"
                ),
                &[&owner, &thread, &ns],
            )
            .await?
        } else {
            c.query_opt(
                &format!("select {cols} from agents.checkpoints where owner = $1 and thread = $2 and ns = $3 and id = $4"),
                &[&owner, &thread, &ns, &id],
            )
            .await?
        };
        let Some(r) = row else {
            return Err(Fail::not_found(format!("no checkpoint {id} in thread {thread}")));
        };
        let mut v = show(thread, ns, &r);
        let cid: String = r.get(0);
        let writes = c
            .query(
                "select task_id, idx, channel, kind, value, task_path from agents.checkpoint_writes where owner = $1 \
                 and thread = $2 and ns = $3 and checkpoint_id = $4 order by task_id, idx",
                &[&owner, &thread, &ns, &cid],
            )
            .await?;
        v["writes"] = writes
            .iter()
            .map(|w| {
                json!({
                    "task_id": w.get::<_, String>(0), "idx": w.get::<_, i64>(1), "channel": w.get::<_, String>(2),
                    "kind": w.get::<_, Option<String>>(3), "value": parse(w.get(4)), "task_path": w.get::<_, Option<String>>(5),
                })
            })
            .collect();
        Ok(v)
    }

    /// `GET /threads/{thread}/checkpoints?ns=&before=<id>&limit=`: newest first, without their writes. Without `ns`,
    /// every namespace.
    pub async fn list_checkpoints(&self, who: &Who, thread: &str, ns: Option<&str>, before: Option<&str>, limit: i64) -> Res<Value> {
        let owner = self.owner(who).await?;
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select id, parent_id, run_id, checkpoint, metadata, created_at, ns from agents.checkpoints \
                 where owner = $1 and thread = $2 and ($3::text is null or ns = $3) and ($4::text is null or id < $4) \
                 order by id desc limit $5",
                &[&owner, &thread, &ns, &before, &limit.clamp(1, 1000)],
            )
            .await?;
        let list: Vec<Value> = rows.iter().map(|r| show(thread, &r.get::<_, String>(6), r)).collect();
        Ok(json!({ "thread": thread, "checkpoints": list }))
    }

    /// `DELETE /threads/{thread}`: its checkpoints and writes.
    pub async fn delete_thread(&self, who: &Who, thread: &str) -> Res<Value> {
        let owner = self.owner(who).await?;
        let c = self.db().conn().await?;
        c.execute("delete from agents.checkpoint_writes where owner = $1 and thread = $2", &[&owner, &thread]).await?;
        let n = c.execute("delete from agents.checkpoints where owner = $1 and thread = $2", &[&owner, &thread]).await?;
        Ok(json!({ "thread": thread, "deleted": n }))
    }

    /// `POST /runs/{id}/checkpoints {name}`: names the run's world as it is now. An open run only.
    pub async fn checkpoint_run(&self, who: &Who, id: &str, req: &Value) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        if run.status != status::OPEN {
            return Err(Fail::conflict("not_open", format!("run {id} is {}", run.status)));
        }
        let name = name_of(&req["name"], "name", false)?;
        let made = self.engine().op("checkpoint", json!({ "branch": run.world, "name": name }), None).await?;
        let at = made["at"].as_i64().unwrap_or_else(now_ms);
        let c = self.db().conn().await?;
        c.execute("delete from agents.run_checkpoints where run_id = $1 and name = $2", &[&run.id, &name]).await?;
        c.execute(
            "insert into agents.run_checkpoints (run_id, name, at, created_at) values ($1, $2, $3, $4)",
            &[&run.id, &name, &at, &now_ms()],
        )
        .await?;
        drop(c);
        self.observe().record(&run.id, "checkpoint", true, None, None, format!("checkpoint {name}"), json!({ "name": name, "at": at }));
        Ok(json!({ "run": run.id, "name": name, "at": at }))
    }

    /// `GET /runs/{id}/checkpoints`: the run's checkpoints, oldest first.
    pub async fn run_checkpoints(&self, who: &Who, id: &str) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        let c = self.db().conn().await?;
        let rows = c
            .query("select name, at, created_at from agents.run_checkpoints where run_id = $1 order by at, name", &[&run.id])
            .await?;
        let list: Vec<Value> = rows
            .iter()
            .map(|r| json!({ "name": r.get::<_, String>(0), "at": r.get::<_, i64>(1), "created_at": r.get::<_, i64>(2) }))
            .collect();
        Ok(json!({ "run": run.id, "checkpoints": list }))
    }

    /// `POST /runs/{id}/restore {checkpoint}`: puts the run's world back as it was at one of its checkpoints. Its later
    /// changes are gone from the world (the ledger keeps the steps). An open run only.
    pub async fn restore_run(&self, who: &Who, id: &str, req: &Value) -> Res<Value> {
        let run = self.run_for(who, id).await?;
        if run.status != status::OPEN {
            return Err(Fail::conflict("not_open", format!("run {id} is {}", run.status)));
        }
        let name = name_of(&req["checkpoint"], "checkpoint", false)?;
        let c = self.db().conn().await?;
        let known = c
            .query_opt("select at from agents.run_checkpoints where run_id = $1 and name = $2", &[&run.id, &name])
            .await?;
        drop(c);
        if known.is_none() {
            return Err(Fail::not_found(format!("run {id} has no checkpoint {name}")));
        }
        let out = self.engine().op("restore", json!({ "branch": run.world, "checkpoint": name }), None).await?;
        let restored = out["restored"].clone();
        self.observe().record(
            &run.id,
            "restore",
            true,
            None,
            None,
            format!("restored to checkpoint {name}"),
            json!({ "checkpoint": name, "restored": restored }),
        );
        Ok(json!({ "run": run.id, "checkpoint": name, "restored": restored }))
    }
}

fn show(thread: &str, ns: &str, r: &tokio_postgres::Row) -> Value {
    json!({
        "thread": thread, "ns": ns, "id": r.get::<_, String>(0), "parent_id": r.get::<_, Option<String>>(1),
        "run": r.get::<_, Option<String>>(2), "checkpoint": parse(Some(r.get(3))), "metadata": parse(r.get(4)),
        "created_at": r.get::<_, i64>(5),
    })
}
