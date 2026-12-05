//! The tool gateway: tools of upstream MCP servers (connections of kind `mcp`) that agents call through Forkbase.
//!
//! - **Sync** (`POST /gateway/v1/mcp-servers/:name/sync`, and every 6 hours) lists a server's tools. A new tool starts
//!   turned off, as a `write` tool. Each tool's definition (name, title, description, input and output schemas,
//!   annotations) is hashed over canonical JSON.
//! - **Pinning:** an admin approves a tool: its definition is copied and agents only ever see that copy. A sync that
//!   finds the definition changed upstream stops the tool (it leaves agents' lists, and calls fail) until an admin
//!   approves it again, having seen what changed.
//! - **Who calls what:** a tool is assigned to agents (`PUT /gateway/v1/agents/:name/tools`), and an agent's policy may
//!   narrow it further (`[forkbase] tools = [...]`). A declared agent lists its own in its file.
//! - **Read tools** are called at once. **Write tools** need the caller's own open run (`forkbase_run`): the call is
//!   queued in its world as an effect on `tool.<id>` and made by the actions' executor only once the run merges,
//!   never for a rejected or discarded run. Every call is in the run's ledger, with its arguments.

mod client;

use crate::connections::{Conn, Connections};
use crate::send::Sent;
use fb_agents::{AgentRow, Agents, Fail, Res, Who};
use fb_db::Db;
use serde_json::{Map, Value, json};
use sha2::Digest;
use std::time::Duration;

pub use client::{UpErr, result_text};

/// What starts the note Forkbase adds to a write tool's description.
const NOTE: &str = "\n\n(Forkbase: ";
/// The argument that names the caller's run.
pub const RUN_ARG: &str = "forkbase_run";
/// With more tools than this, an agent sees `search_tools` and `call_tool` instead of each one.
pub const LIST_MAX: usize = 20;
/// How often a server is synced by itself.
const SYNC_EVERY_MS: i64 = 6 * 3600 * 1000;
/// The longest a call takes.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most of a result kept (an action's result, a ledger line).
const RESULT_MAX: usize = 256 * 1024;
/// The most of a write tool's arguments.
const ARGS_MAX: usize = 64 * 1024;

fn now_ms() -> i64 {
    crate::now_ms()
}

/// JSON with every object's keys sorted, so the same definition always hashes the same.
pub fn canonical(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut out = Map::new();
                for k in keys {
                    out.insert(k.clone(), sort(&m[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            v => v.clone(),
        }
    }
    // serde_json keeps insertion order when its `preserve_order` feature is on: write the keys in order by hand
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String((*k).clone()).to_string());
                    out.push(':');
                    write(&m[*k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            v => out.push_str(&v.to_string()),
        }
    }
    let mut s = String::new();
    write(&sort(v), &mut s);
    s
}

fn sha(s: &str) -> String {
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

/// What of an upstream tool is kept and pinned.
pub fn definition(t: &Value) -> Value {
    let mut d = Map::new();
    for k in ["name", "title", "description", "inputSchema", "outputSchema", "annotations"] {
        if let Some(v) = t.get(k).filter(|v| !v.is_null()) {
            d.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(d)
}

/// A tool's id: `<connection>__<tool>`, the tool's name made of letters, digits, `_` and `-`, 64 characters at most
/// (what model providers take as a tool's name). A name changed to fit gets a short hash, so two can't meet.
pub fn tool_id(server: &str, name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let id = format!("{server}__{clean}");
    if clean == name && id.len() <= 64 {
        return id;
    }
    let h = &sha(name)[..8];
    let room = 64usize.saturating_sub(server.len() + 2 + 9);
    format!("{server}__{}_{h}", clean.chars().take(room).collect::<String>())
}

/// Whether `id` matches one of `patterns` (`*`, an id, or a prefix ending in `*`).
pub fn matches(patterns: &[String], id: &str) -> bool {
    patterns.iter().any(|p| p == "*" || p == id || p.strip_suffix('*').is_some_and(|pre| id.starts_with(pre)))
}

/// A tool as agents see it on `/mcp` or in a declared agent's loop: the approved copy, with `forkbase_run`.
pub fn shown(id: &str, def: &Value, kind: &str) -> Value {
    let mut schema = match &def["inputSchema"] {
        Value::Object(_) => def["inputSchema"].clone(),
        _ => json!({ "type": "object" }),
    };
    let write = kind == "write";
    if !schema["properties"].is_object() {
        schema["properties"] = json!({});
    }
    schema["properties"][RUN_ARG] = json!({
        "type": "string",
        "description": if write { "your open run's id (run_...): the call is made only once that run merges" } else { "your run's id, to keep the call in its record (optional)" },
    });
    if write {
        let mut req = schema["required"].as_array().cloned().unwrap_or_default();
        req.push(json!(RUN_ARG));
        schema["required"] = Value::Array(req);
    }
    let base = def["description"].as_str().unwrap_or_default();
    let description = if write {
        format!("{base}{NOTE}this changes something outside the database, so it runs only after your run merges, never if it is rejected. Pass your open run as {RUN_ARG}.)")
    } else {
        base.to_string()
    };
    let title = def["title"].as_str().or(def["annotations"]["title"].as_str()).or(def["name"].as_str()).unwrap_or(id).to_string();
    let mut ann = match &def["annotations"] {
        Value::Object(m) => Value::Object(m.clone()),
        _ => json!({}),
    };
    ann["title"] = json!(title);
    ann["readOnlyHint"] = json!(!write);
    json!({ "name": id, "title": title, "description": description.trim(), "inputSchema": schema, "annotations": ann })
}

/// Its state: `new` (never approved), `approved`, `changed` (upstream differs from the approved copy) or `gone`.
fn state(present: bool, hash: &str, approved: Option<&str>) -> &'static str {
    match approved {
        _ if !present => "gone",
        None => "new",
        Some(a) if a == hash => "approved",
        Some(_) => "changed",
    }
}

fn up_fail(e: UpErr) -> Fail {
    Fail::new(axum::http::StatusCode::BAD_GATEWAY, "upstream", e.message().to_string())
}

/// Ranks `tools` (as shown) against `query`: BM25 over each one's name (split at `_`) and description; the best 8.
pub fn search(tools: &[Value], query: &str) -> Vec<Value> {
    const STOP: &[&str] = &["a", "an", "the", "to", "of", "and", "or", "in", "on", "for", "by", "with", "it", "is", "my", "me", "i"];
    fn words(s: &str) -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).filter(|w| !STOP.contains(&w.as_str())).collect()
    }
    // the tool's own words: not the note Forkbase adds to a write tool, which would only make every write tool rank lower
    let own = |t: &Value| t["description"].as_str().unwrap_or("").split(NOTE).next().unwrap_or("").to_string();
    let docs: Vec<Vec<String>> =
        tools.iter().map(|t| words(&format!("{} {} {}", t["name"].as_str().unwrap_or(""), t["title"].as_str().unwrap_or(""), own(t)))).collect();
    let n = docs.len() as f64;
    let avg = docs.iter().map(Vec::len).sum::<usize>() as f64 / n.max(1.0);
    let q = words(query);
    let mut scored: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let mut s = 0.0;
            for w in &q {
                let df = docs.iter().filter(|x| x.contains(w)).count() as f64;
                if df == 0.0 {
                    continue;
                }
                let tf = d.iter().filter(|x| *x == w).count() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
                s += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * d.len() as f64 / avg.max(1.0)));
            }
            (s, i)
        })
        .filter(|(s, _)| *s > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    scored.into_iter().take(8).map(|(_, i)| tools[i].clone()).collect()
}

/// The two tools an agent with many tools sees instead of them.
pub fn search_and_call() -> Vec<Value> {
    vec![
        json!({
            "name": "search_tools", "title": "Find a tool",
            "description": "Searches the tools you may call (beyond Forkbase's own) by what they do; returns the best 8 with their input schemas. Then use call_tool.",
            "inputSchema": { "type": "object", "properties": { "query": { "type": "string", "description": "what you want to do" } }, "required": ["query"] },
            "annotations": { "title": "Find a tool", "readOnlyHint": true },
        }),
        json!({
            "name": "call_tool", "title": "Call a tool",
            "description": "Calls a tool search_tools found, by its name, with its arguments (forkbase_run among them when it changes something outside the database: it then runs only once your run merges).",
            "inputSchema": { "type": "object", "properties": { "name": { "type": "string" }, "arguments": { "type": "object" } }, "required": ["name", "arguments"] },
            "annotations": { "title": "Call a tool", "readOnlyHint": false },
        }),
    ]
}

/// The tool gateway's store and its calls. Cheap to clone.
#[derive(Clone)]
pub struct Tools {
    db: Db,
    conns: Connections,
}

impl Tools {
    pub fn new(db: Db, conns: Connections) -> Tools {
        Tools { db, conns }
    }

    async fn mcp_conn(&self, name: &str) -> Res<Conn> {
        let c = self.conns.get(name).await?.ok_or_else(|| Fail::not_found(format!("no connection {name}")))?;
        if c.kind != "mcp" {
            return Err(Fail::bad(format!("connection {name} is {}, not mcp", c.kind)));
        }
        Ok(c)
    }

    /// Lists server `name`'s tools and records what changed: new tools (off, write), changed ones (stopped), gone ones.
    pub async fn sync(&self, name: &str) -> Res<Value> {
        let conn = self.mcp_conn(name).await?;
        let listed = async {
            let mut up = client::Upstream::open(&self.conns, &conn, CALL_TIMEOUT).await?;
            let tools = up.list_tools().await?;
            Ok::<_, UpErr>((up.info.clone(), tools))
        }
        .await;
        let c = self.db.conn().await?;
        let now = now_ms();
        c.execute("delete from gateway.mcp_servers where connection = $1", &[&name]).await?;
        let (info, tools) = match listed {
            Ok(x) => x,
            Err(e) => {
                let msg = e.message().to_string();
                c.execute(
                    "insert into gateway.mcp_servers (connection, status, error, info, synced_at) values ($1, 'failed', $2, null, $3)",
                    &[&name, &msg, &now],
                )
                .await?;
                tracing::warn!(server = %name, "syncing an MCP server's tools: {msg}");
                return Err(up_fail(e));
            }
        };
        c.execute(
            "insert into gateway.mcp_servers (connection, status, error, info, synced_at) values ($1, 'ok', null, $2, $3)",
            &[&name, &info.to_string(), &now],
        )
        .await?;
        let mut seen = vec![];
        let (mut new, mut changed) = (vec![], vec![]);
        for t in &tools {
            let Some(tname) = t["name"].as_str().filter(|n| !n.is_empty() && n.len() <= 128) else { continue };
            let id = tool_id(name, tname);
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            let def = definition(t);
            let hash = sha(&canonical(&def));
            let rows = c.query("select hash, approved_hash, enabled from gateway.tools where id = $1", &[&id]).await?;
            match rows.first() {
                None => {
                    c.execute(
                        "insert into gateway.tools (id, server, name, def, hash, kind, enabled, present, first_seen, updated_at) \
                         values ($1, $2, $3, $4, $5, 'write', false, true, $6, $6)",
                        &[&id, &name, &tname, &def.to_string(), &hash, &now],
                    )
                    .await?;
                    new.push(id);
                }
                Some(r) => {
                    let (old, approved, enabled): (String, Option<String>, bool) = (r.get(0), r.get(1), r.get(2));
                    let stop = approved.as_deref().is_some_and(|a| a != hash) && enabled;
                    if old != hash && approved.as_deref() != Some(hash.as_str()) {
                        changed.push(id.clone());
                        if stop {
                            tracing::warn!(tool = %id, "an MCP tool's definition changed upstream: it is off until an admin approves it again");
                        }
                    }
                    c.execute(
                        "update gateway.tools set def = $2, hash = $3, present = true, enabled = enabled and not $4, updated_at = $5 where id = $1",
                        &[&id, &def.to_string(), &hash, &stop, &now],
                    )
                    .await?;
                }
            }
        }
        let mut gone = vec![];
        for r in c.query("select id from gateway.tools where server = $1 and present", &[&name]).await? {
            let id: String = r.get(0);
            if !seen.contains(&id) {
                c.execute("update gateway.tools set present = false, updated_at = $2 where id = $1", &[&id, &now]).await?;
                gone.push(id);
            }
        }
        Ok(json!({ "connection": name, "status": "ok", "tools": seen.len(), "new": new, "changed": changed, "gone": gone, "info": info }))
    }

    /// The MCP connections and what their last sync found.
    pub async fn servers(&self) -> Res<Value> {
        let c = self.db.conn().await?;
        let mut out = vec![];
        for r in c.query("select name, meta from gateway.connections where kind = 'mcp' order by name", &[]).await? {
            let name: String = r.get(0);
            let meta: Value = serde_json::from_str(&r.get::<_, String>(1)).unwrap_or(Value::Null);
            let s = c.query("select status, error, info, synced_at from gateway.mcp_servers where connection = $1", &[&name]).await?;
            let counts = c
                .query("select hash, approved_hash, enabled, present from gateway.tools where server = $1", &[&name])
                .await?
                .iter()
                .map(|t| (state(t.get(3), &t.get::<_, String>(0), t.get::<_, Option<String>>(1).as_deref()), t.get::<_, bool>(2)))
                .collect::<Vec<_>>();
            let n = |st: &str| counts.iter().filter(|(s, _)| *s == st).count();
            out.push(json!({
                "connection": name,
                "url": meta["url"],
                "status": s.first().map(|x| x.get::<_, String>(0)),
                "error": s.first().and_then(|x| x.get::<_, Option<String>>(1)),
                "info": s.first().and_then(|x| x.get::<_, Option<String>>(2)).and_then(|i| serde_json::from_str::<Value>(&i).ok()),
                "synced_at": s.first().map(|x| x.get::<_, i64>(3)),
                "tools": counts.iter().filter(|(s, _)| *s != "gone").count(),
                "on": counts.iter().filter(|(s, on)| *s == "approved" && *on).count(),
                "new": n("new"),
                "changed": n("changed"),
            }));
        }
        Ok(json!({ "servers": out }))
    }

    fn row_json(r: &tokio_postgres::Row, agents: Vec<String>) -> Value {
        let def: Value = serde_json::from_str(&r.get::<_, String>(3)).unwrap_or(Value::Null);
        let approved: Option<Value> = r.get::<_, Option<String>>(5).and_then(|s| serde_json::from_str(&s).ok());
        let hash: String = r.get(4);
        let approved_hash: Option<String> = r.get(6);
        let present: bool = r.get(10);
        let st = state(present, &hash, approved_hash.as_deref());
        json!({
            "id": r.get::<_, String>(0),
            "server": r.get::<_, String>(1),
            "name": r.get::<_, String>(2),
            "state": st,
            "kind": r.get::<_, String>(8),
            "enabled": r.get::<_, bool>(9),
            "present": present,
            "title": def["title"].as_str().or(def["annotations"]["title"].as_str()),
            "description": def["description"],
            "read_only_hint": def["annotations"]["readOnlyHint"],
            "destructive_hint": def["annotations"]["destructiveHint"],
            "definition": def,
            "approved_definition": if st == "changed" { approved } else { None },
            "approved_by": r.get::<_, Option<String>>(7),
            "agents": agents,
            "first_seen": r.get::<_, i64>(11),
            "updated_at": r.get::<_, i64>(12),
        })
    }

    const COLS: &'static str = "id, server, name, def, hash, approved_def, approved_hash, approved_by, kind, enabled, present, first_seen, updated_at";

    async fn agents_of(&self, id: &str) -> Res<Vec<String>> {
        let c = self.db.conn().await?;
        let rows = c
            .query("select a.name from gateway.agent_tools t join agents.agents a on a.id = t.agent_id where t.tool_id = $1 order by a.name", &[&id])
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// Every tool (of server `server`, when given).
    pub async fn list(&self, server: Option<&str>) -> Res<Value> {
        let c = self.db.conn().await?;
        let rows = match server {
            Some(s) => c.query(&format!("select {} from gateway.tools where server = $1 order by id", Self::COLS), &[&s]).await?,
            None => c.query(&format!("select {} from gateway.tools order by id", Self::COLS), &[]).await?,
        };
        let mut out = vec![];
        for r in &rows {
            out.push(Self::row_json(r, self.agents_of(&r.get::<_, String>(0)).await?));
        }
        Ok(json!({ "tools": out }))
    }

    pub async fn show(&self, id: &str) -> Res<Value> {
        let c = self.db.conn().await?;
        let rows = c.query(&format!("select {} from gateway.tools where id = $1", Self::COLS), &[&id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no tool {id}")))?;
        Ok(Self::row_json(r, self.agents_of(id).await?))
    }

    /// `PATCH /gateway/v1/tools/:id {approve?, kind?, enabled?}`: an admin approves its current definition, says
    /// whether it reads or writes, turns it on or off. Turning on needs the current definition approved.
    pub async fn patch(&self, id: &str, body: &Value, by: &str) -> Res<Value> {
        self.show(id).await?;
        let c = self.db.conn().await?;
        let now = now_ms();
        for k in body.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            if !["approve", "kind", "enabled"].contains(&k.as_str()) {
                return Err(Fail::bad(format!("{k}: a tool takes approve, kind and enabled")));
            }
        }
        if body["approve"] == true {
            c.execute(
                "update gateway.tools set approved_def = def, approved_hash = hash, approved_by = $2, updated_at = $3 where id = $1",
                &[&id, &by, &now],
            )
            .await?;
        }
        match &body["kind"] {
            Value::Null => {}
            Value::String(k) if k == "read" || k == "write" => {
                c.execute("update gateway.tools set kind = $2, updated_at = $3 where id = $1", &[&id, k, &now]).await?;
            }
            _ => return Err(Fail::bad("kind: read (called at once) or write (called after the run merges)")),
        }
        match &body["enabled"] {
            Value::Null => {}
            Value::Bool(on) => {
                if *on {
                    let r = c.query_one("select hash, approved_hash, present from gateway.tools where id = $1", &[&id]).await?;
                    let (hash, approved, present): (String, Option<String>, bool) = (r.get(0), r.get(1), r.get(2));
                    if !present {
                        return Err(Fail::conflict("tool_gone", format!("tool {id} is no longer on its server")));
                    }
                    if approved.as_deref() != Some(hash.as_str()) {
                        return Err(Fail::conflict("not_approved", format!("tool {id}'s definition isn't approved: approve it first (\"approve\": true)")));
                    }
                }
                c.execute("update gateway.tools set enabled = $2, updated_at = $3 where id = $1", &[&id, on, &now]).await?;
            }
            _ => return Err(Fail::bad("enabled: true or false")),
        }
        self.show(id).await
    }

    async fn agent_id(&self, agent: &str) -> Res<String> {
        let c = self.db.conn().await?;
        let rows = c.query("select id from agents.agents where name = $1", &[&agent]).await?;
        rows.first().map(|r| r.get(0)).ok_or_else(|| Fail::not_found(format!("no agent {agent}")))
    }

    /// The tools assigned to agent `agent`.
    pub async fn assigned(&self, agent: &str) -> Res<Value> {
        let aid = self.agent_id(agent).await?;
        let c = self.db.conn().await?;
        let ids: Vec<String> = c
            .query("select tool_id from gateway.agent_tools where agent_id = $1 order by tool_id", &[&aid])
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        Ok(json!({ "agent": agent, "tools": ids }))
    }

    /// `PUT /gateway/v1/agents/:name/tools {tools: [ids]}`: the tools agent `agent` may call, all of them.
    pub async fn assign(&self, agent: &str, body: &Value) -> Res<Value> {
        let aid = self.agent_id(agent).await?;
        let ids: Vec<String> = body["tools"]
            .as_array()
            .ok_or_else(|| Fail::bad("tools: a list of tools' ids"))?
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| Fail::bad("tools: a list of tools' ids")))
            .collect::<Res<_>>()?;
        let c = self.db.conn().await?;
        for id in &ids {
            if c.query("select 1 from gateway.tools where id = $1", &[id]).await?.is_empty() {
                return Err(Fail::bad(format!("tools: there is no tool {id} (sync its server first)")));
            }
        }
        c.execute("delete from gateway.agent_tools where agent_id = $1", &[&aid]).await?;
        let now = now_ms();
        let mut done: Vec<&String> = vec![];
        for id in &ids {
            if done.contains(&id) {
                continue;
            }
            c.execute("insert into gateway.agent_tools (agent_id, tool_id, added_at) values ($1, $2, $3)", &[&aid, id, &now]).await?;
            done.push(id);
        }
        self.assigned(agent).await
    }

    /// The tools an agent may call now: assigned to it (and, for a declared agent, named in its file), approved and
    /// unchanged, on, and allowed by its policy. As shown to it.
    pub async fn available(&self, agents: &Agents, agent: &AgentRow, declared: Option<&[String]>) -> Res<Vec<Value>> {
        let rules = agents.forkbase_rules_for(agent.policy.as_deref());
        rules.usable()?;
        let c = self.db.conn().await?;
        let rows = c
            .query(
                "select t.id, t.approved_def, t.kind from gateway.tools t join gateway.agent_tools a on a.tool_id = t.id \
                 where a.agent_id = $1 and t.enabled and t.present and t.approved_hash = t.hash order by t.id",
                &[&agent.id],
            )
            .await?;
        Ok(rows
            .iter()
            .filter(|r| {
                let id: String = r.get(0);
                rules.allows_tool(&id) && declared.is_none_or(|p| matches(p, &id))
            })
            .map(|r| {
                let def: Value = r.get::<_, Option<String>>(1).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                shown(&r.get::<_, String>(0), &def, &r.get::<_, String>(2))
            })
            .collect())
    }

    /// Calls tool `id` for agent `agent` (as `who`, which owns the run): a read tool at once, a write tool queued in
    /// the caller's open run, made once it merges. `declared`: the tools a declared agent's file names.
    pub async fn call(&self, agents: &Agents, who: &Who, agent: &AgentRow, declared: Option<&[String]>, id: &str, args: &Value) -> Res<Value> {
        let rules = agents.forkbase_rules_for(agent.policy.as_deref());
        rules.usable()?;
        let c = self.db.conn().await?;
        let rows = c.query("select server, name, kind, enabled, present, hash, approved_hash from gateway.tools where id = $1", &[&id]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no tool {id}")))?;
        let (server, name, kind, enabled, present, hash, approved): (String, String, String, bool, bool, String, Option<String>) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6));
        let mine = declared.is_none_or(|p| matches(p, id))
            && !c.query("select 1 from gateway.agent_tools where agent_id = $1 and tool_id = $2", &[&agent.id, &id]).await?.is_empty();
        if !mine {
            return Err(Fail::forbidden(format!("tool {id} isn't one of agent {}'s tools", agent.name)));
        }
        if !rules.allows_tool(id) {
            return Err(Fail::forbidden(format!("tool {id} isn't in the policy's tools")));
        }
        if !present {
            return Err(Fail::conflict("tool_gone", format!("tool {id} is no longer on its server")));
        }
        if approved.as_deref() != Some(hash.as_str()) {
            return Err(Fail::conflict("tool_changed", format!("tool {id} changed upstream: it waits for an admin to approve it again")));
        }
        if !enabled {
            return Err(Fail::conflict("tool_off", format!("tool {id} is turned off")));
        }
        let mut args = match args {
            Value::Object(_) => args.clone(),
            Value::Null => json!({}),
            _ => return Err(Fail::bad("arguments: an object")),
        };
        let run = args.as_object_mut().and_then(|o| o.remove(RUN_ARG)).and_then(|v| v.as_str().map(String::from));
        let actor = format!("agent:{}", agent.name);
        // the policy's guardrails: limits on the arguments, and on how many calls a run makes
        let ctx = fb_agents::guardrails::HitCtx {
            run: run.clone(),
            agent_id: Some(agent.id.clone()),
            agent: Some(agent.name.clone()),
            policy: Some(agent.policy.clone().unwrap_or_else(|| agents.default_policy().to_string())),
            actor: actor.clone(),
        };
        let g = &rules.guardrails;
        let broken = g.tool_args(id, &args);
        if !broken.is_empty() {
            let hit = fb_agents::guardrails::Hit::new("tool_args", id, "tool", fb_agents::guardrails::Act::Block, broken.join("; "));
            agents.record_hits(&ctx, std::slice::from_ref(&hit)).await;
            return Err(Fail::new(axum::http::StatusCode::FORBIDDEN, "guardrail_blocked", format!("the policy's guardrails refuse {id}: {}", broken.join("; "))));
        }
        if let (Some(max), Some(run)) = (g.max_tool_calls, &run) {
            let n = agents.count_tool_call(run);
            if n > max {
                let hit = fb_agents::guardrails::Hit::new("limit", "max_tool_calls", "run", fb_agents::guardrails::Act::Block, format!("tool call {n}, the policy allows {max}"));
                agents.record_hits(&ctx, std::slice::from_ref(&hit)).await;
                return Err(Fail::new(
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    "guardrail_limit",
                    format!("run {run} has made {max} tool calls: its policy allows {max} (max_tool_calls)"),
                ));
            }
        }
        if kind == "write" {
            let run = run.ok_or_else(|| Fail::bad(format!("{id} changes something outside the database: start a run first and pass its id as {RUN_ARG}")))?;
            let r = agents.run_for(who, &run).await?;
            if r.status != "open" {
                return Err(Fail::conflict("not_open", format!("run {run} is {}: a write tool needs an open run", r.status)));
            }
            let payload = json!({ "arguments": args }).to_string();
            if payload.len() > ARGS_MAX {
                return Err(Fail::bad(format!("the arguments are larger than {} KB", ARGS_MAX / 1024)));
            }
            let channel = format!("tool.{id}");
            let sql = format!("notify on merge \"{channel}\", '{}'", payload.replace('\'', "''"));
            agents.run_sql(who, &run, &json!({ "sql": sql })).await?;
            agents.observe().record(
                &run,
                "tool",
                true,
                None,
                Some(&actor),
                format!("Queued {id}: called once the run merges"),
                json!({ "tool": id, "server": server, "staged": true, "arguments": args }),
            );
            return Ok(json!({ "staged": true, "tool": id, "run": run, "channel": channel, "runs": "after this run merges, never if it is rejected" }));
        }
        if let Some(run) = &run {
            agents.run_for(who, run).await?;
        }
        let conn = self.mcp_conn(&server).await?;
        let t = std::time::Instant::now();
        let out = async {
            let mut up = client::Upstream::open(&self.conns, &conn, CALL_TIMEOUT).await?;
            up.call(&name, &args).await
        }
        .await;
        if let Some(run) = &run {
            let (ok, line) = match &out {
                Ok(r) if r["isError"] == true => (false, format!("{id} answered an error: {}", clip(&result_text(r), 200))),
                Ok(_) => (true, format!("Called {id}")),
                Err(e) => (false, format!("Calling {id} failed: {}", e.message())),
            };
            agents.observe().record(run, "tool", ok, Some(t.elapsed()), Some(&actor), line, json!({ "tool": id, "server": server, "arguments": args }));
        }
        let r = out.map_err(up_fail)?;
        if r.to_string().len() > RESULT_MAX {
            return Err(Fail::new(axum::http::StatusCode::BAD_GATEWAY, "upstream", format!("{id}'s result is larger than {} KB", RESULT_MAX / 1024)));
        }
        Ok(r)
    }

    /// Makes a staged write tool's call for run `run`, for the actions' executor: only while the tool is on, its approved
    /// definition is the current one, and it is assigned to the run's agent. (A world can queue any channel with
    /// `NOTIFY ON MERGE`; this is where a tool its agent may not call stops.)
    pub async fn send(&self, run: Option<&str>, id: &str, arguments: &Value) -> Sent {
        let Some(run) = run else { return Sent::Failed("a tool is called for a run".into()) };
        let assigned = match self.db.conn().await {
            Ok(c) => c
                .query(
                    "select 1 from agents.runs r join gateway.agent_tools t on t.agent_id = r.agent_id where r.id = $1 and t.tool_id = $2",
                    &[&run, &id],
                )
                .await
                .map(|r| !r.is_empty()),
            Err(e) => return Sent::Again { error: e.to_string(), after: None },
        };
        match assigned {
            Ok(true) => {}
            Ok(false) => return Sent::Failed(format!("tool {id} isn't one of the run's agent's tools")),
            Err(e) => return Sent::Again { error: fb_db::sql_words(&e), after: None },
        }
        let row = match self.db.conn().await {
            Ok(c) => match c.query("select server, name, enabled, present, hash, approved_hash from gateway.tools where id = $1", &[&id]).await {
                Ok(rows) => rows.first().map(|r| {
                    (r.get::<_, String>(0), r.get::<_, String>(1), r.get::<_, bool>(2), r.get::<_, bool>(3), r.get::<_, String>(4), r.get::<_, Option<String>>(5))
                }),
                Err(e) => return Sent::Again { error: fb_db::sql_words(&e), after: None },
            },
            Err(e) => return Sent::Again { error: e.to_string(), after: None },
        };
        let Some((server, name, enabled, present, hash, approved)) = row else { return Sent::Failed(format!("there is no tool {id}")) };
        if !present {
            return Sent::Failed(format!("tool {id} is no longer on its server"));
        }
        if approved.as_deref() != Some(hash.as_str()) {
            return Sent::Failed(format!("tool {id} changed upstream: approve it again, then retry"));
        }
        if !enabled {
            return Sent::Failed(format!("tool {id} is turned off"));
        }
        let conn = match self.conns.get(&server).await {
            Ok(Some(c)) => c,
            Ok(None) => return Sent::Failed(format!("there is no connection {server}")),
            Err(e) => return Sent::Again { error: e.message, after: None },
        };
        let out = async {
            let mut up = client::Upstream::open(&self.conns, &conn, CALL_TIMEOUT).await?;
            up.call(&name, arguments).await
        }
        .await;
        match out {
            Ok(r) if r["isError"] == true => Sent::Failed(format!("{id} answered an error: {}", clip(&result_text(&r), 500))),
            Ok(r) if r.to_string().len() > RESULT_MAX => Sent::Done(json!({ "text": clip(&result_text(&r), RESULT_MAX), "truncated": true })),
            Ok(r) => Sent::Done(r),
            Err(UpErr::Again(e)) => Sent::Again { error: e, after: None },
            Err(UpErr::Failed(e)) => Sent::Failed(e),
        }
    }

    /// Syncs the MCP connections never synced, or not for 6 hours.
    pub async fn sync_due(&self) -> Res<usize> {
        let c = self.db.conn().await?;
        let names: Vec<String> = c.query("select name from gateway.connections where kind = 'mcp' order by name", &[]).await?.iter().map(|r| r.get(0)).collect();
        let mut n = 0;
        for name in names {
            let last = c.query("select synced_at from gateway.mcp_servers where connection = $1", &[&name]).await?.first().map(|r| r.get::<_, i64>(0));
            if last.is_none_or(|t| t < now_ms() - SYNC_EVERY_MS) {
                n += 1;
                let _ = self.sync(&name).await;
            }
        }
        Ok(n)
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

pub fn start(tools: Tools) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = tools.sync_due().await {
                tracing::debug!("the tool gateway's sync: {}", e.message);
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_hashes_and_shapes() {
        assert_eq!(tool_id("linear", "create_issue"), "linear__create_issue");
        let odd = tool_id("linear", "issues.create");
        assert!(odd.starts_with("linear__issues_create_") && odd.len() <= 64, "{odd}");
        assert_ne!(tool_id("x", "a.b"), tool_id("x", "a/b"));
        assert!(tool_id("x", &"n".repeat(100)).len() <= 64);
        assert_eq!(canonical(&json!({"b": 1, "a": {"d": [1, {"z": 0, "y": 1}], "c": null}})), r#"{"a":{"c":null,"d":[1,{"y":1,"z":0}]},"b":1}"#);
        let def = definition(&json!({"name": "create_issue", "description": "Creates an issue", "inputSchema": {"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]}, "extra": 1}));
        assert!(def.get("extra").is_none());
        let w = shown("linear__create_issue", &def, "write");
        assert_eq!(w["inputSchema"]["required"], json!(["title", RUN_ARG]));
        assert_eq!(w["annotations"]["readOnlyHint"], false);
        assert!(w["description"].as_str().unwrap().contains("after your run merges"));
        let r = shown("linear__get_issue", &def, "read");
        assert_eq!(r["inputSchema"]["required"], json!(["title"]));
        assert!(matches(&["linear__*".into()], "linear__x") && !matches(&["linear__*".into()], "github__x"));
        assert_eq!(state(true, "a", None), "new");
        assert_eq!(state(true, "a", Some("b")), "changed");
        assert_eq!(state(false, "a", Some("a")), "gone");
    }

    #[test]
    fn search_ranks_by_words() {
        let t = |n: &str, d: &str| json!({ "name": n, "description": d });
        let tools = vec![t("github__list_repos", "Lists repositories"), t("linear__create_issue", "Creates an issue"), t("github__create_issue", "Opens an issue on a repository"), t("slack__post", "Posts a message")];
        let found = search(&tools, "create issue");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|f| f["name"].as_str().unwrap().ends_with("create_issue")));
        assert!(search(&tools, "zebra").is_empty());
        // a write tool's note doesn't push it below a read tool, nor do stopwords count
        let mut noise: Vec<Value> = (0..20).map(|i| t(&format!("x__noise_{i}"), "Does an unrelated thing")).collect();
        noise.push(shown("x__get_issue", &json!({ "name": "get_issue", "description": "Reads an issue by id" }), "read"));
        noise.push(shown("x__create_issue", &json!({ "name": "create_issue", "description": "Creates an issue in the tracker" }), "write"));
        assert_eq!(search(&noise, "create an issue")[0]["name"], "x__create_issue");
    }
}
