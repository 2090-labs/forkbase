//! Functions, their versions, jobs, schedules and triggers, as kept in the `jobs` schema.

use crate::{Fail, Jobs, Res, now_ms, plain_name};
use serde_json::{Map, Value, json};

/// Files a deploy may hold, and how big.
const MAX_FILES: usize = 200;
const MAX_BYTES: usize = 5 * 1024 * 1024;
/// A job's payload, and its result, at most.
pub const MAX_JSON: usize = 1024 * 1024;

/// A function, as kept (its variables still sealed).
#[derive(Debug, Clone)]
pub struct Function {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub version: i32,
    pub entry: String,
    pub agent: Option<String>,
    pub propose: bool,
    pub timeout_s: i32,
    pub memory_mb: i32,
    pub max_attempts: i32,
    pub concurrency: i32,
    pub env: String,
    pub disabled: bool,
    /// Who may call it at `/functions/v1/<name>`: None (nobody but the service key), `public` or `user`.
    pub http: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

const FUNCTION_COLS: &str = "id, name, runtime, version, entry, agent, propose, timeout_s, memory_mb, max_attempts, \
                             concurrency, env, disabled, created_at, updated_at, http";

fn function_row(r: &tokio_postgres::Row) -> Function {
    Function {
        id: r.get(0),
        name: r.get(1),
        runtime: r.get(2),
        version: r.get(3),
        entry: r.get(4),
        agent: r.get(5),
        propose: r.get(6),
        timeout_s: r.get(7),
        memory_mb: r.get(8),
        max_attempts: r.get(9),
        concurrency: r.get(10),
        env: r.get(11),
        disabled: r.get(12),
        http: r.get(15),
        created_at: r.get(13),
        updated_at: r.get(14),
    }
}

/// A trigger, as kept.
#[derive(Debug, Clone)]
pub struct Trigger {
    pub id: String,
    pub function_id: String,
    pub function: String,
    pub kind: String,
    pub target: String,
    pub ops: Vec<String>,
    pub enabled: bool,
    pub created_at: i64,
}

/// The runtime a file is run by, from its extension.
pub fn runtime_of(file: &str) -> Option<&'static str> {
    let ext = file.rsplit_once('.').map(|(_, e)| e)?;
    match ext {
        "js" | "mjs" | "cjs" | "ts" | "mts" => Some("node"),
        "py" => Some("python"),
        // a declared agent: its file, run by Forkbase's own loop
        "md" => Some("agent"),
        _ => None,
    }
}

/// A file's name in a deploy: relative, plain characters, no `..`, not Forkbase's own.
fn file_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 200
        && !n.starts_with('/')
        && n.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
        && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && !n.starts_with("node_modules/")
        && n != "forkbase.py"
}

fn env_name_ok(k: &str) -> bool {
    let mut cs = k.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_uppercase() || c == '_')
        && cs.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && k.len() <= 128
        && !k.starts_with("FORKBASE_")
        && !matches!(k, "PATH" | "HOME" | "TMPDIR" | "DATABASE_URL" | "NODE_OPTIONS" | "PYTHONPATH" | "PYTHONHOME" | "LD_PRELOAD" | "DYLD_INSERT_LIBRARIES")
}

fn json_of(s: Option<String>) -> Value {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

impl Jobs {
    pub async fn function(&self, name: &str) -> Res<Function> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {FUNCTION_COLS} from jobs.functions where name = $1"), &[&name]).await?;
        rows.first().map(function_row).ok_or_else(|| Fail::not_found(format!("no function {name}")))
    }

    pub(crate) async fn function_by_id(&self, id: &str) -> Res<Option<Function>> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {FUNCTION_COLS} from jobs.functions where id = $1"), &[&id]).await?;
        Ok(rows.first().map(function_row))
    }

    pub(crate) fn env_of(&self, f: &Function) -> Map<String, Value> {
        let plain = self.sealer().open(&f.env).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        match plain {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        }
    }

    pub(crate) fn show_function(&self, f: &Function) -> Value {
        let mut keys: Vec<String> = self.env_of(f).keys().cloned().collect();
        keys.sort();
        json!({
            "id": f.id, "name": f.name, "runtime": f.runtime, "version": f.version, "entry": f.entry, "agent": f.agent,
            "propose": f.propose, "timeout_s": f.timeout_s, "memory_mb": f.memory_mb, "max_attempts": f.max_attempts,
            "concurrency": f.concurrency, "env": keys, "disabled": f.disabled, "http": f.http, "created_at": f.created_at,
            "updated_at": f.updated_at,
        })
    }

    pub async fn list_functions(&self) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {FUNCTION_COLS} from jobs.functions order by name"), &[]).await?;
        let stats = c
            .query(
                "select function_id, status, count(*), max(created_at) from jobs.jobs where created_at > $1 \
                 group by function_id, status",
                &[&(now_ms() - 86_400_000)],
            )
            .await?;
        let bound: Vec<(String, String)> = c
            .query("select function_name, connection from gateway.bindings order by 1, 2", &[])
            .await?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let list: Vec<Value> = rows
            .iter()
            .map(function_row)
            .map(|f| {
                let mut v = self.show_function(&f);
                v["connections"] = json!(bound.iter().filter(|(fname, _)| *fname == f.name).map(|(_, c)| c.clone()).collect::<Vec<String>>());
                let mut counts = Map::new();
                let mut last: Option<i64> = None;
                for s in stats.iter().filter(|s| s.get::<_, String>(0) == f.id) {
                    counts.insert(s.get(1), json!(s.get::<_, i64>(2)));
                    last = last.max(Some(s.get(3)));
                }
                v["last_24h"] = Value::Object(counts);
                v["last_job_at"] = json!(last);
                v
            })
            .collect();
        Ok(json!({ "functions": list }))
    }

    /// The files of `f`'s `version` (its current one when None), and that version's entry.
    pub(crate) async fn files(&self, f: &Function, version: Option<i32>) -> Res<(Map<String, Value>, String, i32)> {
        let v = version.unwrap_or(f.version);
        let c = self.db().conn().await?;
        let rows = c
            .query("select files, entry from jobs.versions where function_id = $1 and version = $2", &[&f.id, &v])
            .await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("function {} has no version {v}", f.name)))?;
        let files = match serde_json::from_str::<Value>(&r.get::<_, String>(0)) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        Ok((files, r.get(1), v))
    }

    /// `POST /functions`: a new function, or a new version and settings of one. Returns (made, function).
    pub(crate) async fn deploy(&self, req: &Value) -> Res<(bool, Value)> {
        let name = req["name"].as_str().filter(|n| plain_name(n)).ok_or_else(|| Fail::bad("name: letters, digits, _ and -"))?;
        let existing = match self.function(name).await {
            Ok(f) => Some(f),
            Err(e) if e.status.as_u16() == 404 => None,
            Err(e) => return Err(e),
        };
        // the files: {"files": {name: text}} or {"source": text} (one file, named by entry or after the runtime)
        let mut files: Option<Map<String, Value>> = match (&req["files"], &req["source"]) {
            (Value::Object(m), Value::Null) => Some(m.clone()),
            (Value::Null, Value::String(src)) => {
                let entry = match (req["entry"].as_str(), req["runtime"].as_str()) {
                    (Some(e), _) => e.to_string(),
                    (None, Some("python")) => "main.py".into(),
                    (None, Some("node") | None) => "index.ts".into(),
                    (None, Some(r)) => return Err(Fail::bad(format!("runtime: node or python, not {r}"))),
                };
                let mut m = Map::new();
                m.insert(entry, Value::String(src.clone()));
                Some(m)
            }
            (Value::Null, Value::Null) => None,
            _ => return Err(Fail::bad("files: an object of file name to text, or source: the one file's text")),
        };
        if existing.is_none() && files.is_none() {
            return Err(Fail::bad("a new function needs its code: files or source"));
        }
        let mut entry = req["entry"].as_str().map(String::from);
        if let Some(fs) = &mut files {
            if fs.is_empty() || fs.len() > MAX_FILES {
                return Err(Fail::bad(format!("files: 1 to {MAX_FILES}")));
            }
            let mut total = 0;
            for (n, v) in fs.iter() {
                if !file_name_ok(n) {
                    return Err(Fail::bad(format!("file {n:?}: a relative path of letters, digits, . _ - and /")));
                }
                let t = v.as_str().ok_or_else(|| Fail::bad(format!("file {n}: its text, as a string")))?;
                total += t.len();
            }
            if total > MAX_BYTES {
                return Err(Fail::bad(format!("files: at most {} MB in all", MAX_BYTES / 1024 / 1024)));
            }
            if entry.is_none() {
                entry = if fs.len() == 1 {
                    fs.keys().next().cloned()
                } else {
                    ["index.ts", "index.mjs", "index.js", "main.py", "main.ts", crate::agent::def::FILE].iter().find(|e| fs.contains_key(**e)).map(|e| e.to_string())
                };
            }
            let e = entry.clone().ok_or_else(|| Fail::bad("entry: which file is run (index.ts, main.py, ...)"))?;
            if !fs.contains_key(&e) {
                return Err(Fail::bad(format!("entry {e} is not among the files")));
            }
        }
        let entry = match (&entry, &existing) {
            (Some(e), _) => e.clone(),
            (None, Some(f)) => f.entry.clone(),
            (None, None) => unreachable!("a new function has files"),
        };
        if files.is_none() && existing.as_ref().is_some_and(|f| f.entry != entry) {
            return Err(Fail::bad("entry changes with a deploy of files"));
        }
        let runtime = runtime_of(&entry).ok_or_else(|| Fail::bad(format!("entry {entry}: .ts, .mts, .js, .mjs, .cjs, .py or .md (a declared agent)")))?;
        if runtime == "agent" && entry != crate::agent::def::FILE {
            return Err(Fail::bad(format!("a declared agent's file is deployed as {}, not {entry}", crate::agent::def::FILE)));
        }
        // a declared agent's file says its identity, policy, limits and triggers
        let declared = match (&files, runtime) {
            (Some(fs), "agent") => {
                let text = fs.get(&entry).and_then(Value::as_str).unwrap_or_default();
                let d = crate::agent::def::parse(text, fs).map_err(|e| Fail::bad(format!("{entry}: {e}")))?;
                if d.name != name {
                    return Err(Fail::bad(format!("{entry} names the agent {}, deployed as {name}: deploy it as {}", d.name, d.name)));
                }
                let agents = self.agents().ok_or_else(|| Fail::bad("declared agents run in worlds; agents are off on this server"))?;
                agents.ensure_agent(&d.agent, d.policy.as_deref()).await?;
                Some(d)
            }
            _ => None,
        };
        if let Some(r) = req["runtime"].as_str()
            && r != runtime
        {
            return Err(Fail::bad(format!("runtime {r} doesn't run {entry} (that is {runtime})")));
        }
        let cfg = self.cfg();
        let num = |k: &str, cur: Option<i32>, def: u64, min: u64, max: u64| -> Res<i32> {
            match &req[k] {
                Value::Null => Ok(cur.unwrap_or(def as i32)),
                v => v.as_u64().filter(|n| *n >= min && *n <= max).map(|n| n as i32).ok_or_else(|| Fail::bad(format!("{k}: {min} to {max}"))),
            }
        };
        let ex = existing.as_ref();
        let mut timeout_s = num("timeout_s", ex.map(|f| f.timeout_s), cfg.timeout_s, 1, cfg.max_timeout_s)?;
        if let Some(t) = declared.as_ref().and_then(|d| d.timeout_s) {
            if t > cfg.max_timeout_s {
                return Err(Fail::bad(format!("limits.timeout_s: at most {} on this server", cfg.max_timeout_s)));
            }
            timeout_s = t as i32;
        }
        let memory_mb = num("memory_mb", ex.map(|f| f.memory_mb), cfg.memory_mb, 64, cfg.max_memory_mb)?;
        let max_attempts = num("max_attempts", ex.map(|f| f.max_attempts), cfg.max_attempts as u64, 1, 100)?;
        let concurrency = num("concurrency", ex.map(|f| f.concurrency), 0, 0, 1000)?;
        let agent = match (&req["agent"], &declared) {
            (_, Some(d)) => Some(d.agent.clone()),
            (v, None) => match v {
            Value::Null => ex.and_then(|f| f.agent.clone()),
            Value::String(s) if s.is_empty() => None,
            Value::String(s) => Some(s.clone()),
            _ => return Err(Fail::bad("agent: an agent's name, or \"\" for none")),
            },
        };
        if runtime == "agent" && agent.is_none() {
            return Err(Fail::bad("a declared agent runs as its agent: deploy its file again"));
        }
        if let Some(a) = &agent {
            if self.agents().is_none() {
                return Err(Fail::bad("agent: agents are off on this server (no chronos engine)"));
            }
            let c = self.db().conn().await?;
            if c.query("select 1 from agents.agents where name = $1 and not disabled", &[a]).await?.is_empty() {
                return Err(Fail::bad(format!("agent: no agent {a} (POST /agents/v1/agents)")));
            }
        }
        let propose = match &req["propose"] {
            // a declared agent's changes are always proposed: that is what its policy and reviewers see
            _ if runtime == "agent" => true,
            Value::Null => ex.map(|f| f.propose).unwrap_or(true),
            Value::Bool(b) => *b,
            _ => return Err(Fail::bad("propose: true or false")),
        };
        let disabled = match &req["disabled"] {
            Value::Null => ex.map(|f| f.disabled).unwrap_or(false),
            Value::Bool(b) => *b,
            _ => return Err(Fail::bad("disabled: true or false")),
        };
        let http: Option<String> = match &req["http"] {
            Value::Null if req.as_object().is_some_and(|o| o.contains_key("http")) => None,
            Value::Null => ex.and_then(|f| f.http.clone()),
            Value::String(s) if s == "off" => None,
            Value::String(s) if s == "public" || s == "user" => {
                if runtime == "agent" {
                    return Err(Fail::bad("http: a declared agent is called through chat or its tools, not over HTTP"));
                }
                Some(s.clone())
            }
            _ => return Err(Fail::bad("http: \"public\" (any API key), \"user\" (a signed-in person) or \"off\"")),
        };
        let env = match &req["env"] {
            Value::Null => ex.map(|f| self.env_of(f)).unwrap_or_default(),
            Value::Object(m) => {
                // a null value removes one variable; the others are kept
                let mut env = ex.map(|f| self.env_of(f)).unwrap_or_default();
                for (k, v) in m {
                    if !env_name_ok(k) {
                        return Err(Fail::bad(format!("env {k}: UPPER_CASE, not FORKBASE_* nor PATH, HOME, DATABASE_URL")));
                    }
                    match v {
                        Value::Null => {
                            env.remove(k);
                        }
                        Value::String(_) => {
                            env.insert(k.clone(), v.clone());
                        }
                        _ => return Err(Fail::bad(format!("env {k}: a string (or null to remove it)"))),
                    }
                }
                env
            }
            _ => return Err(Fail::bad("env: an object of NAME to value")),
        };
        let connections: Option<Vec<String>> = match &req["connections"] {
            Value::Null => None,
            Value::Array(a) => Some(
                a.iter()
                    .map(|x| x.as_str().map(String::from).ok_or_else(|| Fail::bad("connections: a list of connections' names")))
                    .collect::<Res<Vec<_>>>()?,
            ),
            _ => return Err(Fail::bad("connections: a list of connections' names (the gateway's)")),
        };
        if let Some(names) = &connections {
            for n in names {
                if self.connections().get(n).await?.is_none() {
                    return Err(Fail::bad(format!("connections: there is no connection {n} (POST /gateway/v1/connections)")));
                }
            }
        }
        let sealed = self.sealer().seal(Value::Object(env).to_string().as_bytes());
        let now = now_ms();
        let mut c = self.db().conn().await?;
        let tx = c.transaction().await?;
        let (id, version, made) = match ex {
            Some(f) => {
                let version = if files.is_some() { f.version + 1 } else { f.version };
                tx.execute(
                    "update jobs.functions set runtime = $2, version = $3, entry = $4, agent = $5, propose = $6, \
                     timeout_s = $7, memory_mb = $8, max_attempts = $9, concurrency = $10, env = $11, disabled = $12, \
                     updated_at = $13, http = $14 where id = $1",
                    &[&f.id, &runtime, &version, &entry, &agent, &propose, &timeout_s, &memory_mb, &max_attempts, &concurrency, &sealed, &disabled, &now, &http],
                )
                .await?;
                (f.id.clone(), version, false)
            }
            None => {
                let id = fb_core::id("fn_");
                tx.execute(
                    "insert into jobs.functions (id, name, runtime, version, entry, agent, propose, timeout_s, memory_mb, \
                     max_attempts, concurrency, env, disabled, created_at, updated_at, http) \
                     values ($1, $2, $3, 1, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13, $14)",
                    &[&id, &name, &runtime, &entry, &agent, &propose, &timeout_s, &memory_mb, &max_attempts, &concurrency, &sealed, &disabled, &now, &http],
                )
                .await
                .map_err(|e| match e.as_db_error().map(|d| d.code().code()) {
                    Some("23505") => Fail::conflict("exists", format!("a function named {name} was just made: deploy again")),
                    _ => e.into(),
                })?;
                (id, 1, true)
            }
        };
        if let Some(fs) = &files {
            tx.execute(
                "insert into jobs.versions (function_id, version, files, entry, created_at) values ($1, $2, $3, $4, $5)",
                &[&id, &version, &Value::Object(fs.clone()).to_string(), &entry, &now],
            )
            .await?;
        }
        tx.commit().await?;
        if let Some(names) = &connections {
            self.connections().bind(name, names).await?;
        }
        if let Some(d) = &declared {
            self.sync_declared(name, d).await?;
        }
        let f = self.function(name).await?;
        let mut out = self.show_function(&f);
        out["connections"] = json!(self.connections().bindings(name).await?);
        if let Some(d) = &declared {
            out["declared"] = d.summary();
        }
        if f.runtime != "agent" && self.runtime(&f.runtime).is_none() {
            out["warning"] = json!(format!("{} is not installed on this server: its jobs wait for one that has it", f.runtime));
        }
        Ok((made, out))
    }

    /// Deletes a function, its versions, schedules and triggers; its queued jobs are canceled, its jobs kept.
    pub(crate) async fn delete_function(&self, name: &str) -> Res<Value> {
        let f = self.function(name).await?;
        let c = self.db().conn().await?;
        let now = now_ms();
        c.execute(
            "update jobs.jobs set status = 'canceled', error = 'the function was deleted', finished_at = $2, updated_at = $2 \
             where function_id = $1 and status = 'queued'",
            &[&f.id, &now],
        )
        .await?;
        c.execute("update jobs.jobs set cancel = true where function_id = $1 and status = 'running'", &[&f.id]).await?;
        c.execute("delete from jobs.triggers where function_id = $1", &[&f.id]).await?;
        c.execute("delete from jobs.schedules where function_id = $1", &[&f.id]).await?;
        c.execute("delete from jobs.versions where function_id = $1", &[&f.id]).await?;
        c.execute("delete from jobs.functions where id = $1", &[&f.id]).await?;
        c.execute("delete from gateway.bindings where function_name = $1", &[&f.name]).await?;
        self.load_triggers().await?;
        Ok(json!({ "name": name, "deleted": true }))
    }

    /// A declared agent's triggers and schedules: the ones its file lists, in place of the ones it had.
    async fn sync_declared(&self, name: &str, d: &crate::agent::def::Def) -> Res<()> {
        let f = self.function(name).await?;
        let c = self.db().conn().await?;
        c.execute("delete from jobs.triggers where function_id = $1", &[&f.id]).await?;
        c.execute("delete from jobs.schedules where function_id = $1", &[&f.id]).await?;
        drop(c);
        use crate::agent::def::Trigger;
        for t in &d.triggers {
            match t {
                Trigger::Table { table, ops } => {
                    self.create_trigger(&json!({ "function": name, "table": table, "ops": ops })).await?;
                }
                Trigger::Event(e) => {
                    self.create_trigger(&json!({ "function": name, "event": e })).await?;
                }
                Trigger::Cron { cron, payload } => {
                    self.create_schedule(&json!({ "function": name, "cron": cron, "payload": payload })).await?;
                }
            }
        }
        self.load_triggers().await?;
        Ok(())
    }

    /// Queues a job of `f` a declared agent's job `parent` calls as a tool: it runs in the parent's world, once,
    /// and its key (`dedupe`) makes the same call give the same job back.
    pub(crate) async fn enqueue_child(&self, parent: &str, f: &Function, payload: &Value, dedupe: &str) -> Res<Value> {
        let text = payload.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("payload: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let id = fb_core::id("job_");
        let now = now_ms();
        let c = self.db().conn().await?;
        let made = c
            .execute(
                "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, \
                 depth, dedupe, created_at, updated_at, parent_job, agent_run, world) \
                 select $1, $2, $3, $4, 'queued', $5, 1, $6, 'agent', p.depth + 1, $7, $6, $6, p.id, p.agent_run, p.world \
                 from jobs.jobs p where p.id = $8",
                &[&id, &f.id, &f.name, &f.version, &text, &now, &dedupe, &parent],
            )
            .await;
        let id = match made {
            Ok(1) => {
                self.wake();
                id
            }
            Ok(_) => return Err(Fail::not_found(format!("no job {parent}"))),
            Err(e) if e.as_db_error().map(|d| d.code().code()) == Some("23505") => {
                let rows = c.query("select id from jobs.jobs where dedupe = $1", &[&dedupe]).await?;
                rows.first().map(|r| r.get::<_, String>(0)).ok_or_else(|| Fail::internal("a job's key collided but no job holds it"))?
            }
            Err(e) => return Err(e.into()),
        };
        self.job(&id).await
    }

    /// Queues a job of `f`. With `dedupe` (an idempotency key) a second call gives the first job back. Returns (made,
    /// job).
    pub(crate) async fn enqueue(
        &self,
        f: &Function,
        payload: &Value,
        run_at: i64,
        source: &str,
        depth: i32,
        dedupe: Option<String>,
    ) -> Res<(bool, Value)> {
        let text = payload.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("payload: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let id = fb_core::id("job_");
        let dedupe = dedupe.unwrap_or_else(|| id.clone());
        let now = now_ms();
        let c = self.db().conn().await?;
        let made = c
            .execute(
                "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, \
                 depth, dedupe, created_at, updated_at) values ($1, $2, $3, $4, 'queued', $5, $6, $7, $8, $9, $10, $11, $11)",
                &[&id, &f.id, &f.name, &f.version, &text, &f.max_attempts, &run_at, &source, &depth, &dedupe, &now],
            )
            .await;
        match made {
            Ok(_) => {
                self.wake();
                Ok((true, self.job(&id).await?))
            }
            Err(e) if e.as_db_error().map(|d| d.code().code()) == Some("23505") => {
                let rows = c.query("select id from jobs.jobs where dedupe = $1", &[&dedupe]).await?;
                let r = rows.first().ok_or_else(|| Fail::internal("a job's idempotency key collided but no job holds it"))?;
                Ok((false, self.job(&r.get::<_, String>(0)).await?))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Starts a trial job of `f` (a dry run, an eval case or a replay): at `version` of its code, tried once, in
    /// the trial pool. `spec` is the run's `{mode, setup, checks, replay_of}`.
    pub async fn enqueue_trial(&self, f: &Function, version: i32, payload: &Value, spec: &Value, source: &str) -> Res<Value> {
        let text = payload.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("payload: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let spec_text = spec.to_string();
        if spec_text.len() > MAX_JSON {
            return Err(Fail::bad(format!("setup and checks: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let mode = spec["mode"].as_str().unwrap_or("dry");
        let id = fb_core::id("job_");
        let now = now_ms();
        let c = self.db().conn().await?;
        // the trial's row first: the worker never sees the job without it
        c.execute("insert into jobs.trials (job_id, mode, spec) values ($1, $2, $3)", &[&id, &mode, &spec_text]).await?;
        c.execute(
            "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, \
             depth, dedupe, created_at, updated_at) values ($1, $2, $3, $4, 'queued', $5, 1, $6, $7, 0, $1, $6, $6)",
            &[&id, &f.id, &f.name, &version, &text, &now, &source],
        )
        .await?;
        self.wake();
        self.job(&id).await
    }

    /// Queues a live job of `f` that opens its run with `with` (`act_as`, `tenant`): a chat turn, run as the user who
    /// sent it. The spec is kept beside the job (it holds the user's claims, never a token).
    pub(crate) async fn enqueue_with(&self, f: &Function, payload: &Value, with: &Value, source: &str) -> Res<Value> {
        let text = payload.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("payload: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let spec = with.to_string();
        let id = fb_core::id("job_");
        let now = now_ms();
        {
            let c = self.db().conn().await?;
            // the spec first: the worker never sees the job without it
            c.execute("insert into jobs.run_with (job_id, spec) values ($1, $2)", &[&id, &spec]).await?;
            c.execute(
                "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, \
                 depth, dedupe, created_at, updated_at) values ($1, $2, $3, $4, 'queued', $5, 1, $6, $7, 0, $1, $6, $6)",
                &[&id, &f.id, &f.name, &f.version, &text, &now, &source],
            )
            .await?;
        }
        self.wake();
        self.job(&id).await
    }

    /// Queues a call over HTTP to `f`: a live job tried once, with its request (and the caller's token) sealed beside
    /// it. Returns the job's id.
    pub(crate) async fn enqueue_request(&self, f: &Function, payload: &Value, request: &Value) -> Res<String> {
        let text = payload.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("the body: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let sealed = self.sealer().seal(request.to_string().as_bytes());
        let id = fb_core::id("job_");
        let now = now_ms();
        {
            let c = self.db().conn().await?;
            // the request first: the worker never sees the job without it
            c.execute("insert into jobs.requests (job_id, sealed) values ($1, $2)", &[&id, &sealed]).await?;
            c.execute(
                "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, \
                 depth, dedupe, created_at, updated_at) values ($1, $2, $3, $4, 'queued', $5, 1, $6, 'http', 0, $1, $6, $6)",
                &[&id, &f.id, &f.name, &f.version, &text, &now],
            )
            .await?;
        }
        self.wake();
        Ok(id)
    }

    /// The request a job was started by over HTTP, taken: the row (and the caller's token in it) is deleted as it is
    /// read, so it lives only as long as the attempt that answers the call.
    pub(crate) async fn take_request(&self, id: &str) -> Res<Option<Value>> {
        let c = self.db().conn().await?;
        let rows = c.query("select sealed from jobs.requests where job_id = $1", &[&id]).await?;
        let Some(r) = rows.first() else { return Ok(None) };
        c.execute("delete from jobs.requests where job_id = $1", &[&id]).await?;
        Ok(self.sealer().open(&r.get::<_, String>(0)).and_then(|b| serde_json::from_slice(&b).ok()))
    }

    /// How a job's run is opened (`act_as`, `tenant`), when it was queued with one.
    pub(crate) async fn run_with_of(&self, id: &str) -> Res<Option<Value>> {
        let c = self.db().conn().await?;
        let rows = c.query("select spec from jobs.run_with where job_id = $1", &[&id]).await?;
        Ok(rows.first().and_then(|r| serde_json::from_str(&r.get::<_, String>(0)).ok()))
    }

    /// A trial job's spec, None for a live job.
    pub(crate) async fn trial_of(&self, id: &str) -> Res<Option<Value>> {
        let c = self.db().conn().await?;
        let rows = c.query("select spec from jobs.trials where job_id = $1", &[&id]).await?;
        Ok(rows.first().and_then(|r| serde_json::from_str(&r.get::<_, String>(0)).ok()))
    }

    /// Whether job `id` is a trial (its events are never recorded).
    pub(crate) async fn is_trial(&self, id: &str) -> bool {
        matches!(self.trial_of(id).await, Ok(Some(_)))
    }

    /// Each job's `mode` (live, dry, eval or replay).
    async fn with_modes(&self, jobs: &mut [Value]) -> Res<()> {
        let ids: Vec<String> = jobs.iter().filter_map(|j| j["id"].as_str().map(|s| format!("'{}'", s.replace('\'', "''")))).collect();
        let mut modes = std::collections::HashMap::new();
        if !ids.is_empty() {
            let c = self.db().conn().await?;
            let rows = c.query(&format!("select job_id, mode from jobs.trials where job_id in ({})", ids.join(", ")), &[]).await?;
            modes = rows.iter().map(|r| (r.get::<_, String>(0), r.get::<_, String>(1))).collect();
        }
        for j in jobs.iter_mut() {
            let m = j["id"].as_str().and_then(|id| modes.get(id)).map_or("live", String::as_str).to_string();
            j["mode"] = json!(m);
        }
        Ok(())
    }

    fn show_job(r: &tokio_postgres::Row) -> Value {
        json!({
            "id": r.get::<_, String>(0), "function": r.get::<_, String>(1), "version": r.get::<_, i32>(2),
            "status": r.get::<_, String>(3), "payload": json_of(r.get(4)), "result": json_of(r.get(5)),
            "error": r.get::<_, Option<String>>(6), "attempts": r.get::<_, i32>(7), "max_attempts": r.get::<_, i32>(8),
            "run_at": r.get::<_, i64>(9), "source": r.get::<_, String>(10), "run": r.get::<_, Option<String>>(11),
            "merge": json_of(r.get(12)), "cancel": r.get::<_, bool>(13), "created_at": r.get::<_, i64>(14),
            "updated_at": r.get::<_, i64>(15), "finished_at": r.get::<_, Option<i64>>(16), "depth": r.get::<_, i32>(17),
        })
    }

    const JOB_COLS: &str = "id, function, version, status, payload, result, error, attempts, max_attempts, run_at, source, \
                            agent_run, merge, cancel, created_at, updated_at, finished_at, depth";

    /// A job with its attempts (and their output) and steps.
    pub async fn job(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {} from jobs.jobs where id = $1", Self::JOB_COLS), &[&id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no job {id}")))?;
        let mut v = Self::show_job(r);
        self.with_modes(std::slice::from_mut(&mut v)).await?;
        let attempts = c
            .query(
                "select n, status, error, exit_code, logs, started_at, ended_at from jobs.attempts where job_id = $1 order by n",
                &[&id],
            )
            .await?;
        v["attempt_log"] = attempts
            .iter()
            .map(|a| {
                json!({ "n": a.get::<_, i32>(0), "status": a.get::<_, String>(1), "error": a.get::<_, Option<String>>(2),
                        "exit_code": a.get::<_, Option<i32>>(3), "logs": a.get::<_, Option<String>>(4),
                        "started_at": a.get::<_, i64>(5), "ended_at": a.get::<_, Option<i64>>(6) })
            })
            .collect();
        let steps = c
            .query("select name, result, attempt, created_at from jobs.steps where job_id = $1 order by created_at, name", &[&id])
            .await?;
        v["steps"] = steps
            .iter()
            .map(|s| {
                json!({ "name": s.get::<_, String>(0), "result": json_of(s.get(1)), "attempt": s.get::<_, i32>(2),
                        "created_at": s.get::<_, i64>(3) })
            })
            .collect();
        Ok(v)
    }

    /// `GET /jobs`: newest first; `before` (a job's `created_at`) pages back.
    pub async fn list_jobs(&self, function: Option<&str>, status: Option<&str>, before: Option<i64>, limit: i64) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                &format!(
                    "select {} from jobs.jobs where ($1::text is null or function = $1) and ($2::text is null or status = $2) \
                     and ($3::bigint is null or created_at < $3) order by created_at desc, id desc limit $4",
                    Self::JOB_COLS
                ),
                &[&function, &status, &before, &limit.clamp(1, 500)],
            )
            .await?;
        let mut jobs: Vec<Value> = rows.iter().map(Self::show_job).collect();
        self.with_modes(&mut jobs).await?;
        let counts = c.query("select status, count(*) from jobs.jobs group by status", &[]).await?;
        let mut m = Map::new();
        for r in &counts {
            m.insert(r.get(0), json!(r.get::<_, i64>(1)));
        }
        Ok(json!({ "jobs": jobs, "counts": m }))
    }

    /// `POST /jobs/:id/cancel`: a queued job ends now; a running one is stopped within a second or two.
    pub(crate) async fn cancel(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let now = now_ms();
        let n = c
            .execute(
                "update jobs.jobs set status = 'canceled', error = 'canceled', finished_at = $2, updated_at = $2 \
                 where id = $1 and status = 'queued'",
                &[&id, &now],
            )
            .await?;
        if n == 0 {
            let m = c.execute("update jobs.jobs set cancel = true, updated_at = $2 where id = $1 and status = 'running'", &[&id, &now]).await?;
            if m == 0 {
                let j = self.job(id).await?;
                return Err(Fail::conflict("finished", format!("job {id} is {}", j["status"].as_str().unwrap_or("?"))));
            }
        } else {
            self.end_world(id, "canceled").await;
        }
        self.job(id).await
    }

    /// `POST /jobs/:id/retry`: a failed or canceled job again, as a new job with the same payload.
    pub(crate) async fn retry(&self, id: &str) -> Res<Value> {
        let j = self.job(id).await?;
        if !matches!(j["status"].as_str(), Some("failed" | "canceled")) {
            return Err(Fail::conflict("not_finished", format!("job {id} is {}: only failed or canceled jobs are tried again", j["status"])));
        }
        let c = self.db().conn().await?;
        let rows = c.query("select function_id from jobs.jobs where id = $1", &[&id]).await?;
        let fid: String = rows.first().map(|r| r.get(0)).unwrap_or_default();
        let f = self.function_by_id(&fid).await?.ok_or_else(|| Fail::conflict("gone", "its function was deleted"))?;
        let (_, job) = self.enqueue(&f, &j["payload"], now_ms(), &format!("retry:{id}"), j["depth"].as_i64().unwrap_or(0) as i32, None).await?;
        Ok(job)
    }

    // ---- schedules ----

    fn show_schedule(r: &tokio_postgres::Row) -> Value {
        json!({ "id": r.get::<_, String>(0), "function": r.get::<_, String>(1), "cron": r.get::<_, String>(2),
                "payload": json_of(r.get(3)), "enabled": r.get::<_, bool>(4), "next_at": r.get::<_, i64>(5),
                "last_at": r.get::<_, Option<i64>>(6), "created_at": r.get::<_, i64>(7) })
    }

    pub(crate) async fn list_schedules(&self) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select s.id, f.name, s.cron, s.payload, s.enabled, s.next_at, s.last_at, s.created_at \
                 from jobs.schedules s join jobs.functions f on f.id = s.function_id order by f.name, s.created_at",
                &[],
            )
            .await?;
        Ok(json!({ "schedules": rows.iter().map(Self::show_schedule).collect::<Vec<_>>() }))
    }

    pub(crate) async fn schedule(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select s.id, f.name, s.cron, s.payload, s.enabled, s.next_at, s.last_at, s.created_at \
                 from jobs.schedules s join jobs.functions f on f.id = s.function_id where s.id = $1",
                &[&id],
            )
            .await?;
        rows.first().map(Self::show_schedule).ok_or_else(|| Fail::not_found(format!("no schedule {id}")))
    }

    pub(crate) async fn create_schedule(&self, req: &Value) -> Res<Value> {
        let name = req["function"].as_str().ok_or_else(|| Fail::bad("function: its name"))?;
        let f = self.function(name).await?;
        let text = req["cron"].as_str().ok_or_else(|| Fail::bad("cron: as \"*/5 * * * *\", \"@daily\" or \"@every 10m\" (UTC)"))?;
        let cron = crate::Cron::parse(text).map_err(Fail::bad)?;
        let next = cron.next_after(now_ms()).ok_or_else(|| Fail::bad(format!("cron {text:?} never runs")))?;
        let payload = req.get("payload").cloned().unwrap_or(Value::Null).to_string();
        if payload.len() > MAX_JSON {
            return Err(Fail::bad("payload: too big"));
        }
        let id = fb_core::id("sch_");
        let c = self.db().conn().await?;
        c.execute(
            "insert into jobs.schedules (id, function_id, cron, payload, enabled, next_at, created_at) values ($1, $2, $3, $4, true, $5, $6)",
            &[&id, &f.id, &text.trim(), &payload, &next, &now_ms()],
        )
        .await?;
        self.schedule(&id).await
    }

    pub(crate) async fn update_schedule(&self, id: &str, req: &Value) -> Res<Value> {
        let cur = self.schedule(id).await?;
        let text = req["cron"].as_str().unwrap_or(cur["cron"].as_str().unwrap_or_default()).to_string();
        let cron = crate::Cron::parse(&text).map_err(Fail::bad)?;
        let enabled = match &req["enabled"] {
            Value::Null => cur["enabled"].as_bool().unwrap_or(true),
            Value::Bool(b) => *b,
            _ => return Err(Fail::bad("enabled: true or false")),
        };
        let payload = req.get("payload").cloned().unwrap_or(cur["payload"].clone()).to_string();
        let next = cron.next_after(now_ms()).ok_or_else(|| Fail::bad(format!("cron {text:?} never runs")))?;
        let c = self.db().conn().await?;
        c.execute(
            "update jobs.schedules set cron = $2, enabled = $3, payload = $4, next_at = $5 where id = $1",
            &[&id, &text.trim(), &enabled, &payload, &next],
        )
        .await?;
        self.schedule(id).await
    }

    pub(crate) async fn delete_schedule(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        if c.execute("delete from jobs.schedules where id = $1", &[&id]).await? == 0 {
            return Err(Fail::not_found(format!("no schedule {id}")));
        }
        Ok(json!({ "id": id, "deleted": true }))
    }

    /// `POST /schedules/:id/run`: a job of it now, as if it were due.
    pub(crate) async fn run_schedule_now(&self, id: &str) -> Res<Value> {
        let s = self.schedule(id).await?;
        let f = self.function(s["function"].as_str().unwrap_or_default()).await?;
        let (_, job) = self.enqueue(&f, &s["payload"], now_ms(), &format!("schedule:{id}"), 0, None).await?;
        Ok(job)
    }

    // ---- triggers ----

    pub(crate) fn show_trigger(t: &Trigger) -> Value {
        let mut v = json!({ "id": t.id, "function": t.function, "kind": t.kind, "enabled": t.enabled, "created_at": t.created_at });
        if t.kind == "table" {
            v["table"] = json!(t.target);
            v["ops"] = json!(t.ops);
        } else {
            v["event"] = json!(t.target);
        }
        v
    }

    /// Reads the triggers into memory (the table and event readers match against these).
    pub(crate) async fn load_triggers(&self) -> Res<()> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select t.id, t.function_id, f.name, t.kind, t.target, t.ops, t.enabled, t.created_at \
                 from jobs.triggers t join jobs.functions f on f.id = t.function_id order by t.created_at",
                &[],
            )
            .await?;
        let list = rows
            .iter()
            .map(|r| Trigger {
                id: r.get(0),
                function_id: r.get(1),
                function: r.get(2),
                kind: r.get(3),
                target: r.get(4),
                ops: serde_json::from_str(&r.get::<_, String>(5)).unwrap_or_default(),
                enabled: r.get(6),
                created_at: r.get(7),
            })
            .collect();
        *self.inner.triggers.write().await = list;
        Ok(())
    }

    pub(crate) async fn triggers(&self) -> Vec<Trigger> {
        self.inner.triggers.read().await.clone()
    }

    pub(crate) async fn create_trigger(&self, req: &Value) -> Res<Value> {
        let name = req["function"].as_str().ok_or_else(|| Fail::bad("function: its name"))?;
        let f = self.function(name).await?;
        let (kind, target, ops) = match (req["table"].as_str(), req["event"].as_str()) {
            (Some(t), None) => {
                let (s, n) = t.split_once('.').unwrap_or(("public", t));
                let ops: Vec<String> = match &req["ops"] {
                    Value::Null => vec!["insert".into(), "update".into(), "delete".into()],
                    Value::Array(a) => a.iter().filter_map(|o| o.as_str()).map(|o| o.to_ascii_lowercase()).collect(),
                    _ => return Err(Fail::bad("ops: a list of insert, update, delete")),
                };
                if ops.is_empty() || !ops.iter().all(|o| matches!(o.as_str(), "insert" | "update" | "delete")) {
                    return Err(Fail::bad("ops: a list of insert, update, delete"));
                }
                // the table sends its changes from now on (realtime's trigger)
                self.inner.realtime.enable(s, n).await.map_err(|e| Fail::bad(format!("table {s}.{n}: {}", e.message)))?;
                ("table", format!("{s}.{n}"), ops)
            }
            (None, Some(e)) => {
                if self.agents().is_none() {
                    return Err(Fail::bad("event: events come from agents, which are off on this server"));
                }
                let ok = !e.is_empty() && e.len() <= 100 && e.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '*'));
                if !ok {
                    return Err(Fail::bad("event: an event type (run.held, job.failed) or a prefix (effect.*), or *"));
                }
                ("event", e.to_string(), vec![])
            }
            _ => return Err(Fail::bad("table (\"public.orders\") or event (\"run.held\"), one of them")),
        };
        let id = fb_core::id("trg_");
        let c = self.db().conn().await?;
        c.execute(
            "insert into jobs.triggers (id, function_id, kind, target, ops, enabled, created_at) values ($1, $2, $3, $4, $5, true, $6)",
            &[&id, &f.id, &kind, &target, &json!(ops).to_string(), &now_ms()],
        )
        .await?;
        if kind == "event" {
            // events from now on, not the past
            self.cursor_at_least("events", now_ms()).await?;
        }
        self.load_triggers().await?;
        let t = self.triggers().await.into_iter().find(|t| t.id == id).ok_or_else(|| Fail::internal("a trigger made but not read back"))?;
        Ok(Self::show_trigger(&t))
    }

    pub(crate) async fn update_trigger(&self, id: &str, req: &Value) -> Res<Value> {
        let enabled = req["enabled"].as_bool().ok_or_else(|| Fail::bad("enabled: true or false"))?;
        let c = self.db().conn().await?;
        if c.execute("update jobs.triggers set enabled = $2 where id = $1", &[&id, &enabled]).await? == 0 {
            return Err(Fail::not_found(format!("no trigger {id}")));
        }
        self.load_triggers().await?;
        let t = self.triggers().await.into_iter().find(|t| t.id == id).ok_or_else(|| Fail::not_found(format!("no trigger {id}")))?;
        Ok(Self::show_trigger(&t))
    }

    pub(crate) async fn delete_trigger(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        if c.execute("delete from jobs.triggers where id = $1", &[&id]).await? == 0 {
            return Err(Fail::not_found(format!("no trigger {id}")));
        }
        self.load_triggers().await?;
        Ok(json!({ "id": id, "deleted": true }))
    }

    // ---- cursors ----

    pub(crate) async fn cursor(&self, name: &str) -> Res<Option<(i64, String)>> {
        let c = self.db().conn().await?;
        let rows = c.query("select at, last_id from jobs.cursors where name = $1", &[&name]).await?;
        Ok(rows.first().map(|r| (r.get(0), r.get(1))))
    }

    pub(crate) async fn set_cursor(&self, name: &str, at: i64, last: &str) -> Res<()> {
        let c = self.db().conn().await?;
        let n = c
            .execute(
                "update jobs.cursors set at = $2, last_id = $3 where name = $1 and (at < $2 or (at = $2 and last_id < $3))",
                &[&name, &at, &last],
            )
            .await?;
        if n == 0 && c.query("select 1 from jobs.cursors where name = $1", &[&name]).await?.is_empty() {
            let _ = c.execute("insert into jobs.cursors (name, at, last_id) values ($1, $2, $3)", &[&name, &at, &last]).await;
        }
        Ok(())
    }

    async fn cursor_at_least(&self, name: &str, at: i64) -> Res<()> {
        if self.cursor(name).await?.is_none() {
            self.set_cursor(name, at, "").await?;
        }
        Ok(())
    }

    // ---- the step journal ----

    pub(crate) async fn get_step(&self, job: &str, name: &str) -> Res<Option<Value>> {
        let c = self.db().conn().await?;
        let rows = c.query("select result from jobs.steps where job_id = $1 and name = $2", &[&job, &name]).await?;
        Ok(rows.first().map(|r| json_of(r.get(0))))
    }

    pub(crate) async fn put_step(&self, job: &str, attempt: i32, name: &str, result: &Value) -> Res<Value> {
        if name.is_empty() || name.len() > 200 {
            return Err(Fail::bad("a step's name: 1 to 200 characters"));
        }
        let text = result.to_string();
        if text.len() > MAX_JSON {
            return Err(Fail::bad(format!("a step's result: at most {} KB of JSON", MAX_JSON / 1024)));
        }
        let c = self.db().conn().await?;
        let r = c
            .execute(
                "insert into jobs.steps (job_id, name, result, attempt, created_at) values ($1, $2, $3, $4, $5)",
                &[&job, &name, &text, &attempt, &now_ms()],
            )
            .await;
        match r {
            Ok(_) => Ok(result.clone()),
            // kept already (the same step twice in one attempt): the first result stands
            Err(e) if e.as_db_error().map(|d| d.code().code()) == Some("23505") => {
                Ok(self.get_step(job, name).await?.unwrap_or(Value::Null))
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_variables() {
        assert_eq!(runtime_of("index.ts"), Some("node"));
        assert_eq!(runtime_of("a/b.py"), Some("python"));
        assert_eq!(runtime_of("x.rb"), None);
        assert!(file_name_ok("src/lib/util.ts") && file_name_ok("main.py"));
        for bad in ["", "/etc/passwd", "../x.js", "a/../b.js", "a//b", "node_modules/x/index.js", "forkbase.py", "a b.js", "./a.js"] {
            assert!(!file_name_ok(bad), "{bad}");
        }
        assert!(env_name_ok("OPENAI_API_KEY") && env_name_ok("_X1"));
        for bad in ["lower", "1X", "FORKBASE_URL", "PATH", "DATABASE_URL", "NODE_OPTIONS", "A-B", ""] {
            assert!(!env_name_ok(bad), "{bad}");
        }
    }
}
