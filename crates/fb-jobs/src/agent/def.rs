//! A declared agent's file: YAML frontmatter between `---` lines, then the prompt.
//!
//! ```markdown
//! ---
//! name: triage
//! model: anthropic/claude-sonnet-5-5
//! policy: small_claims
//! tools:
//!   - sql: { read: [claims, policies], write: [claims] }
//!   - action: [email.send]
//!   - fn: [lookup_customer]
//! triggers:
//!   - table: claims
//!     on: insert
//! limits: { max_steps: 20, max_cost_usd: 0.50, timeout_s: 300 }
//! ---
//! You are a claims adjuster for Acme Insurance. ...
//! ```

use serde_json::{Map, Value, json};

/// The file a declared agent is deployed as.
pub const FILE: &str = "agent.md";

/// The most steps (model calls) a declared agent may be given.
pub const MAX_STEPS: u64 = 200;

#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    /// A table's changes: `{table, on}`.
    Table { table: String, ops: Vec<String> },
    /// Forkbase's events: `{event}`.
    Event(String),
    /// A schedule: `{cron, payload?}`.
    Cron { cron: String, payload: Value },
}

#[derive(Debug, Clone)]
pub struct Def {
    pub name: String,
    pub description: Option<String>,
    /// `connection/model`, or a model alone (the gateway finds its connection).
    pub model: String,
    /// The agent identity its runs belong to (default: its name).
    pub agent: String,
    /// The merge policy of that identity, when the file names one.
    pub policy: Option<String>,
    /// Tables it may read (its write tables included) and write; empty: no SQL tools.
    pub read: Vec<String>,
    pub write: Vec<String>,
    /// Effects it may queue, by channel (`email.send`).
    pub actions: Vec<String>,
    /// Functions it may run, in its world.
    pub functions: Vec<String>,
    /// Declared agents it may ask, read-only.
    pub agents: Vec<String>,
    /// The tool gateway's tools it may call (`linear__create_issue`, `linear__*`), of those assigned to its agent.
    pub mcp: Vec<String>,
    /// What it may do with the run's person's linked accounts (`google.calendar.*`, `account.request`, `*`):
    /// typed actions, `account.request` for reads and `account.http` for raw writes. Its runs must act for a person.
    pub accounts: Vec<String>,
    pub triggers: Vec<Trigger>,
    pub max_steps: u64,
    pub max_cost_usd: Option<f64>,
    pub timeout_s: Option<u64>,
    /// Each model call's `max_tokens`.
    pub max_tokens: u64,
    pub temperature: Option<f64>,
    /// The JSON Schema its final answer is checked against.
    pub output_schema: Option<Value>,
    /// People may chat with it (`/chat/v1`): each turn runs as the person, held to their rows.
    pub chat: Option<Chat>,
    /// What it remembers (`/memory/v1`): the scopes it reads and writes, what it recalls into its prompt.
    pub memory: Option<Memory>,
    pub prompt: String,
}

/// A declared agent's `memory:` setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Memory {
    /// `user`, `thread`, `agent`, `app:<name>`: the scope of what it reads and writes (default user and thread).
    pub scopes: Vec<String>,
    /// Memories put in the system prompt at the start of each run (default 8; 0: none).
    pub recall: u64,
    /// Whether it gets `memory_add`, `memory_update` and `memory_forget` beside `memory_search` (default true).
    pub write: bool,
}

fn memory(v: &Value) -> Result<Option<Memory>, String> {
    let o = match v {
        Value::Null => return Ok(None),
        Value::Bool(true) => return Ok(Some(Memory { scopes: vec!["user".into(), "thread".into()], recall: 8, write: true })),
        Value::Bool(false) => return Ok(None),
        Value::Object(o) => o,
        _ => return Err("memory: { scopes: [user, thread], recall: 8, write: true }".into()),
    };
    for k in o.keys() {
        if !["scopes", "recall", "write"].contains(&k.as_str()) {
            return Err(format!("memory.{k}: only scopes, recall and write"));
        }
    }
    let scopes = match o.get("scopes") {
        None | Some(Value::Null) => vec!["user".into(), "thread".into()],
        Some(v) => strings(v, "memory.scopes")?,
    };
    for s in &scopes {
        let ok = matches!(s.as_str(), "user" | "thread" | "agent") || s.strip_prefix("app:").is_some_and(plain);
        if !ok {
            return Err(format!("memory.scopes: {s} isn't a scope (user, thread, agent, app:<name>)"));
        }
    }
    if scopes.is_empty() {
        return Err("memory.scopes: at least one (user, thread, agent, app:<name>)".into());
    }
    let recall = match o.get("recall") {
        None | Some(Value::Null) => 8,
        Some(v) => v.as_u64().filter(|n| *n <= 50).ok_or("memory.recall: 0 to 50")?,
    };
    let write = match o.get("write") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        _ => return Err("memory.write: true or false".into()),
    };
    Ok(Some(Memory { scopes, recall, write }))
}

/// A declared agent's `chat:` setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    /// The column that holds a row's owner (the person's user id): a turn reads and writes only that person's rows
    /// in tables that have it.
    pub owner_column: String,
    /// How many earlier messages of the thread each turn sends the model.
    pub history: u64,
}

const TOP: &[&str] = &["name", "description", "model", "agent", "policy", "tools", "triggers", "limits", "output", "temperature", "chat", "memory"];
const LIMITS: &[&str] = &["max_steps", "max_cost_usd", "timeout_s", "max_tokens"];

/// A name for agents, functions, tables: letters, digits and _ (a table may be `schema.table`).
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit())
}

fn table_ok(s: &str) -> bool {
    match s.split_once('.') {
        Some((a, b)) => plain(a) && plain(b),
        None => plain(s),
    }
}

fn channel_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn strings(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Null => Ok(vec![]),
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("{what}: a list of names"))).collect(),
        _ => Err(format!("{what}: a list of names")),
    }
}

/// Splits a file into its frontmatter and its prompt.
pub fn split(text: &str) -> Result<(&str, &str), String> {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = t.strip_prefix("---\n").or_else(|| t.strip_prefix("---\r\n")).ok_or("the file starts with a --- line, then its settings, then ---")?;
    let end = rest.find("\n---\n").map(|i| (i, i + 5)).or_else(|| rest.find("\n---\r\n").map(|i| (i, i + 6))).or_else(|| {
        rest.strip_suffix("\n---").map(|r| (r.len(), rest.len()))
    });
    let (fm_end, body_start) = end.ok_or("its settings end with a --- line")?;
    Ok((&rest[..fm_end], &rest[body_start.min(rest.len())..]))
}

/// Reads and checks a declared agent's file. `files` are the deploy's other files (an output schema it names).
pub fn parse(text: &str, files: &Map<String, Value>) -> Result<Def, String> {
    let (fm, body) = split(text)?;
    let v = super::yaml::parse(fm)?;
    let m = v.as_object().ok_or("its settings are `key: value` lines")?;
    for k in m.keys() {
        if !TOP.contains(&k.as_str()) {
            return Err(format!("{k} isn't a setting of a declared agent (they are: {})", TOP.join(", ")));
        }
    }
    let name = m.get("name").and_then(Value::as_str).filter(|n| plain(n)).ok_or("name: letters, digits and _")?.to_string();
    let model = m
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 200 && !s.contains(char::is_whitespace))
        .ok_or("model: a gateway model, as connection/model (anthropic/claude-sonnet-5-5)")?
        .to_string();
    let agent = match m.get("agent") {
        None | Some(Value::Null) => name.clone(),
        Some(Value::String(a)) if plain(a) => a.clone(),
        _ => return Err("agent: the name of the agent its runs belong to (letters, digits and _)".into()),
    };
    let policy = match m.get("policy") {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) if plain(p) => Some(p.clone()),
        _ => return Err("policy: a merge policy's name".into()),
    };
    let description = match m.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() <= 1000 => Some(s.clone()),
        _ => return Err("description: a line of text".into()),
    };
    let mut def = Def {
        name,
        description,
        model,
        agent,
        policy,
        read: vec![],
        write: vec![],
        actions: vec![],
        functions: vec![],
        agents: vec![],
        mcp: vec![],
        accounts: vec![],
        triggers: vec![],
        max_steps: 20,
        max_cost_usd: None,
        timeout_s: None,
        max_tokens: 4096,
        temperature: None,
        output_schema: None,
        chat: None,
        memory: memory(m.get("memory").unwrap_or(&Value::Null))?,
        prompt: body.trim().to_string(),
    };
    if def.prompt.is_empty() {
        return Err("the prompt (the text after the settings) is empty".into());
    }
    if def.prompt.len() > 200_000 {
        return Err("the prompt is longer than 200 KB".into());
    }
    // tools: a list of one-key maps, or one map
    let tools: Vec<(String, Value)> = match m.get("tools") {
        None | Some(Value::Null) => vec![],
        Some(Value::Object(t)) => t.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(Value::Array(a)) => {
            let mut out = vec![];
            for item in a {
                let o = item.as_object().ok_or("tools: a list of `- sql: ...`, `- action: [...]`, `- fn: [...]`, `- agent: [...]`")?;
                for (k, v) in o {
                    out.push((k.clone(), v.clone()));
                }
            }
            out
        }
        _ => return Err("tools: a list of `- sql: ...`, `- action: [...]`, `- fn: [...]`, `- agent: [...]`, `- mcp: [...]`".into()),
    };
    for (k, v) in tools {
        match k.as_str() {
            "sql" => {
                let o = v.as_object().ok_or("tools.sql: { read: [tables], write: [tables] }")?;
                for key in o.keys() {
                    if key != "read" && key != "write" {
                        return Err(format!("tools.sql.{key}: only read and write"));
                    }
                }
                let read = strings(o.get("read").unwrap_or(&Value::Null), "tools.sql.read")?;
                let write = strings(o.get("write").unwrap_or(&Value::Null), "tools.sql.write")?;
                for t in read.iter().chain(write.iter()) {
                    if !table_ok(t) {
                        return Err(format!("tools.sql: {t} isn't a table's name"));
                    }
                }
                for t in read {
                    if !def.read.contains(&t) {
                        def.read.push(t);
                    }
                }
                for t in write {
                    if !def.write.contains(&t) {
                        def.write.push(t.clone());
                    }
                    if !def.read.contains(&t) {
                        def.read.push(t);
                    }
                }
            }
            "action" | "actions" => {
                for c in strings(&v, "tools.action")? {
                    if !channel_ok(&c) {
                        return Err(format!("tools.action: {c} isn't a channel (email.send, slack.post, ...)"));
                    }
                    if c.starts_with("tool.") {
                        return Err(format!("tools.action: {c}: list the tool gateway's tools under tools.mcp"));
                    }
                    def.actions.push(c);
                }
            }
            "fn" | "functions" => {
                for f in strings(&v, "tools.fn")? {
                    if f.is_empty() || f.len() > 63 || !f.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                        return Err(format!("tools.fn: {f} isn't a function's name"));
                    }
                    def.functions.push(f);
                }
            }
            "agent" | "agents" => {
                for a in strings(&v, "tools.agent")? {
                    if !plain(&a) {
                        return Err(format!("tools.agent: {a} isn't a declared agent's name"));
                    }
                    if a == def.name {
                        return Err("tools.agent: an agent can't ask itself".into());
                    }
                    def.agents.push(a);
                }
            }
            "mcp" => {
                for t in strings(&v, "tools.mcp")? {
                    let stem = t.strip_suffix('*').unwrap_or(&t);
                    if t != "*" && (stem.is_empty() || !fb_agents::actions::valid_tool_id(stem)) {
                        return Err(format!("tools.mcp: {t} isn't a tool's id (connection__tool, connection__*)"));
                    }
                    def.mcp.push(t);
                }
            }
            "account" | "accounts" => {
                for a in strings(&v, "tools.account")? {
                    if !account_pattern(&a) {
                        return Err(format!(
                            "tools.account: {a} isn't an account action (google.calendar.create_event, google.calendar.*, account.request, account.http, *)"
                        ));
                    }
                    def.accounts.push(a);
                }
            }
            other => return Err(format!("tools: {other} isn't a tool (sql, action, fn, agent, mcp, account)")),
        }
    }
    let n_tools = usize::from(!def.read.is_empty()) * 2 + def.actions.len() + def.functions.len() + def.agents.len() + def.mcp.len()
        + usize::from(!def.accounts.is_empty()) * 3;
    if n_tools > 64 {
        return Err("tools: at most 64".into());
    }
    match m.get("triggers") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => {
            for t in a {
                def.triggers.push(trigger(t)?);
            }
        }
        Some(t @ Value::Object(_)) => def.triggers.push(trigger(t)?),
        _ => return Err("triggers: a list of `- table: t` (with `on:`), `- event: run.merged`, `- cron: \"@daily\"`".into()),
    }
    match m.get("limits") {
        None | Some(Value::Null) => {}
        Some(Value::Object(l)) => {
            for k in l.keys() {
                if !LIMITS.contains(&k.as_str()) {
                    return Err(format!("limits.{k} isn't a limit (they are: {})", LIMITS.join(", ")));
                }
            }
            if let Some(v) = l.get("max_steps") {
                def.max_steps = v.as_u64().filter(|n| (1..=MAX_STEPS).contains(n)).ok_or(format!("limits.max_steps: 1 to {MAX_STEPS}"))?;
            }
            if let Some(v) = l.get("max_cost_usd") {
                def.max_cost_usd = Some(v.as_f64().filter(|d| *d > 0.0 && *d <= 1e6).ok_or("limits.max_cost_usd: dollars, above 0")?);
            }
            if let Some(v) = l.get("timeout_s") {
                def.timeout_s = Some(v.as_u64().filter(|n| *n >= 1).ok_or("limits.timeout_s: seconds")?);
            }
            if let Some(v) = l.get("max_tokens") {
                def.max_tokens = v.as_u64().filter(|n| (1..=200_000).contains(n)).ok_or("limits.max_tokens: 1 to 200000 (each model call's)")?;
            }
        }
        _ => return Err("limits: { max_steps, max_cost_usd, timeout_s, max_tokens }".into()),
    }
    if let Some(t) = m.get("temperature").filter(|t| !t.is_null()) {
        def.temperature = Some(t.as_f64().filter(|t| (0.0..=2.0).contains(t)).ok_or("temperature: 0 to 2")?);
    }
    match m.get("output") {
        None | Some(Value::Null) => {}
        Some(Value::Object(o)) => {
            for k in o.keys() {
                if k != "schema" {
                    return Err(format!("output.{k}: only schema"));
                }
            }
            let schema = match o.get("schema") {
                Some(Value::String(path)) => {
                    let p = path.trim_start_matches("./");
                    let text = files.get(p).and_then(Value::as_str).ok_or(format!(
                        "output.schema: {path} isn't among the deployed files (forkbase deploy sends the file it names)"
                    ))?;
                    serde_json::from_str::<Value>(text).map_err(|e| format!("output.schema: {path} isn't JSON: {e}"))?
                }
                Some(s @ Value::Object(_)) => s.clone(),
                _ => return Err("output.schema: a JSON Schema, or the path of a .json file beside the agent".into()),
            };
            super::schema::check_schema(&schema).map_err(|e| format!("output.schema: {e}"))?;
            def.output_schema = Some(schema);
        }
        _ => return Err("output: { schema: ./file.schema.json }".into()),
    }
    match m.get("chat") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => def.chat = Some(Chat { owner_column: "user_id".into(), history: 20 }),
        Some(Value::Object(o)) => {
            for k in o.keys() {
                if k != "owner_column" && k != "history" {
                    return Err(format!("chat.{k}: only owner_column and history"));
                }
            }
            let owner_column = match o.get("owner_column") {
                None | Some(Value::Null) => "user_id".to_string(),
                Some(Value::String(c)) if plain(c) => c.clone(),
                _ => return Err("chat.owner_column: the column that holds a row's owner (letters, digits and _)".into()),
            };
            let history = match o.get("history") {
                None | Some(Value::Null) => 20,
                Some(v) => v.as_u64().filter(|n| *n <= 200).ok_or("chat.history: 0 to 200 earlier messages")?,
            };
            def.chat = Some(Chat { owner_column, history });
        }
        _ => return Err("chat: true, or { owner_column: user_id, history: 20 }".into()),
    }
    if def.chat.is_some() && def.output_schema.is_some() {
        return Err("chat: an agent people chat with answers in text, without output.schema".into());
    }
    Ok(def)
}

fn trigger(t: &Value) -> Result<Trigger, String> {
    let o = t.as_object().ok_or("triggers: each is `table: t` (with `on:`), `event: run.merged` or `cron: \"@daily\"`")?;
    if let Some(table) = o.get("table").and_then(Value::as_str) {
        for k in o.keys() {
            if k != "table" && k != "on" {
                return Err(format!("triggers: a table trigger has table and on, not {k}"));
            }
        }
        if !table_ok(table) {
            return Err(format!("triggers: {table} isn't a table's name"));
        }
        let ops = match o.get("on") {
            None | Some(Value::Null) => vec!["insert".to_string(), "update".into(), "delete".into()],
            Some(v) => strings(v, "triggers.on")?.into_iter().map(|s| s.to_ascii_lowercase()).collect(),
        };
        if ops.is_empty() || !ops.iter().all(|o| matches!(o.as_str(), "insert" | "update" | "delete")) {
            return Err("triggers.on: insert, update, delete, or a list of them".into());
        }
        return Ok(Trigger::Table { table: table.to_string(), ops });
    }
    if let Some(e) = o.get("event").and_then(Value::as_str) {
        if o.len() != 1 {
            return Err("triggers: an event trigger has event only".into());
        }
        return Ok(Trigger::Event(e.to_string()));
    }
    if let Some(c) = o.get("cron").and_then(Value::as_str) {
        for k in o.keys() {
            if k != "cron" && k != "payload" {
                return Err(format!("triggers: a cron trigger has cron and payload, not {k}"));
            }
        }
        crate::Cron::parse(c).map_err(|e| format!("triggers.cron: {e}"))?;
        return Ok(Trigger::Cron { cron: c.to_string(), payload: o.get("payload").cloned().unwrap_or(Value::Null) });
    }
    Err("triggers: each is `table: t` (with `on:`), `event: run.merged` or `cron: \"@daily\"`".into())
}

impl Def {
    /// The engine role its SQL runs as: one per name and table lists, so a deploy that changes them gets a new one.
    pub fn role(&self) -> String {
        let spec = json!({ "read": self.read, "write": self.write }).to_string();
        format!("fbagent_{}_{}", self.name.to_ascii_lowercase(), &fb_core::sha256_hex(&spec)[..10])
    }

    /// What the dashboard and `GET /functions/:name` show of it.
    pub fn summary(&self) -> Value {
        json!({
            "name": self.name, "description": self.description, "model": self.model, "agent": self.agent,
            "policy": self.policy,
            "tools": { "sql": { "read": self.read, "write": self.write }, "action": self.actions, "fn": self.functions, "agent": self.agents, "mcp": self.mcp },
            "triggers": self.triggers.iter().map(|t| match t {
                Trigger::Table { table, ops } => json!({ "table": table, "on": ops }),
                Trigger::Event(e) => json!({ "event": e }),
                Trigger::Cron { cron, payload } => json!({ "cron": cron, "payload": payload }),
            }).collect::<Vec<_>>(),
            "limits": { "max_steps": self.max_steps, "max_cost_usd": self.max_cost_usd, "timeout_s": self.timeout_s, "max_tokens": self.max_tokens },
            "temperature": self.temperature,
            "output_schema": self.output_schema,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE_TEXT: &str = "---\nname: triage\nmodel: anthropic/claude-haiku-5-5\npolicy: small_claims\ntools:\n  - sql: { read: [policies], write: [claims] }\n  - action: [email.send]\n  - fn: [lookup-customer]\ntriggers:\n  - table: claims\n    on: insert\nlimits: { max_steps: 8, max_cost_usd: 0.5 }\noutput: { schema: ./triage.schema.json }\n---\nYou triage claims.\n";

    #[test]
    fn reads_a_file() {
        let mut files = Map::new();
        files.insert("triage.schema.json".into(), json!(r#"{"type": "object", "required": ["status"], "properties": {"status": {"enum": ["approved", "denied"]}}}"#));
        let d = parse(FILE_TEXT, &files).unwrap();
        assert_eq!(d.name, "triage");
        assert_eq!(d.agent, "triage");
        assert_eq!(d.read, vec!["policies", "claims"]);
        assert_eq!(d.write, vec!["claims"]);
        assert_eq!(d.actions, vec!["email.send"]);
        assert_eq!(d.functions, vec!["lookup-customer"]);
        assert_eq!(d.triggers, vec![Trigger::Table { table: "claims".into(), ops: vec!["insert".into()] }]);
        assert_eq!(d.max_steps, 8);
        assert_eq!(d.prompt, "You triage claims.");
        assert!(d.output_schema.is_some());
        assert!(d.role().starts_with("fbagent_triage_"));
    }

    #[test]
    fn unknown_settings_are_errors() {
        let e = parse("---\nname: a\nmodel: m\ntool: []\n---\nhi\n", &Map::new()).unwrap_err();
        assert!(e.contains("tool isn't a setting"), "{e}");
        let e = parse("---\nname: a\nmodel: m\nlimits: { steps: 3 }\n---\nhi\n", &Map::new()).unwrap_err();
        assert!(e.contains("limits.steps"), "{e}");
        let e = parse("---\nname: a\nmodel: m\n---\nhi\n", &Map::new()).unwrap();
        assert_eq!(e.max_steps, 20);
        assert!(parse("name: a\n", &Map::new()).is_err());
        assert!(parse("---\nname: a\nmodel: m\n---\n\n", &Map::new()).unwrap_err().contains("prompt"));
        assert!(parse("---\nname: a\nmodel: m\noutput: { schema: ./x.json }\n---\nhi\n", &Map::new()).unwrap_err().contains("deployed files"));
    }

    #[test]
    fn account_tools() {
        let d = parse("---\nname: a\nmodel: m\ntools:\n  - account: [google.calendar.*, google.gmail.send, account.request]\n---\nhi\n", &Map::new()).unwrap();
        assert_eq!(d.accounts, vec!["google.calendar.*", "google.gmail.send", "account.request"]);
        for bad in ["google.calendar.nuke", "slack.post", "zzz.*", ""] {
            let e = parse(&format!("---\nname: a\nmodel: m\ntools:\n  - account: [\"{bad}\"]\n---\nhi\n"), &Map::new()).unwrap_err();
            assert!(e.contains("tools.account"), "{bad}: {e}");
        }
        assert!(parse("---\nname: a\nmodel: m\n---\nhi\n", &Map::new()).unwrap().accounts.is_empty());
    }

    #[test]
    fn chat_settings() {
        let d = parse("---\nname: a\nmodel: m\nchat: true\n---\nhi\n", &Map::new()).unwrap();
        assert_eq!(d.chat, Some(Chat { owner_column: "user_id".into(), history: 20 }));
        let d = parse("---\nname: a\nmodel: m\nchat: { owner_column: owner, history: 4 }\n---\nhi\n", &Map::new()).unwrap();
        assert_eq!(d.chat, Some(Chat { owner_column: "owner".into(), history: 4 }));
        assert!(parse("---\nname: a\nmodel: m\n---\nhi\n", &Map::new()).unwrap().chat.is_none());
        assert!(parse("---\nname: a\nmodel: m\nchat: { owner_column: \"a b\" }\n---\nhi\n", &Map::new()).unwrap_err().contains("owner_column"));
        assert!(parse("---\nname: a\nmodel: m\nchat: { size: 3 }\n---\nhi\n", &Map::new()).unwrap_err().contains("chat.size"));
        assert!(parse("---\nname: a\nmodel: m\nchat: { history: 900 }\n---\nhi\n", &Map::new()).unwrap_err().contains("history"));
    }
}

/// `tools.account`: `*`, a typed action, a prefix of one ending in `*`, `account.request` or `account.http`.
fn account_pattern(a: &str) -> bool {
    use fb_agents::account_actions::TYPED;
    match a {
        "*" | "account.request" | "account_request" | "account.http" => true,
        _ => match a.strip_suffix('*') {
            Some(stem) => !stem.is_empty() && TYPED.iter().any(|t| t.0.starts_with(stem)),
            None => TYPED.iter().any(|t| t.0 == a),
        },
    }
}
