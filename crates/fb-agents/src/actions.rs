//! Actions: effects on the built-in channels, which Forkbase performs itself once the run that queued them merges.
//!
//! A world queues `NOTIFY ON MERGE "slack.post", '{"channel": "#claims", "text": "..."}'`; when the run merges, the
//! engine releases it to main's outbox, and Forkbase keeps it as an action (`gateway.actions`) that the gateway's
//! executor sends: a Slack message, an email, or an HTTP request to an `http` connection's base URL. Other channels
//! stay events only, as before.
//!
//! Before a run merges, its queued effects are checked here: a payload that isn't valid, or a target the policy's
//! `[forkbase.actions]` allowlist doesn't name, holds the run for a person (with the reason).
//!
//! `account.http` is a request made with a person's own linked account (`/gateway/v1/accounts`), as that person: the
//! policy's `[forkbase.accounts]` decides which providers and actions its runs may use (`AccountRules`), and only a run
//! that acts for the account's person may queue one.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The channels Forkbase performs.
pub const CHANNELS: [&str; 4] = ["slack.post", "email.send", "http.request", ACCOUNT_HTTP];

/// A request made as a person, with their linked account.
pub const ACCOUNT_HTTP: &str = "account.http";

/// The channels `[forkbase.actions]` lists targets for (an account's actions are `[forkbase.accounts]`'s).
pub const TARGETED: [&str; 3] = ["slack.post", "email.send", "http.request"];

/// The name a policy gives a read through any path of a provider's API (`account_request`).
pub const ACCOUNT_READ: &str = "account.request";

/// Whether Forkbase performs effects on `channel`: the three above, and `tool.<id>` (a write tool of the tool gateway,
/// called once the run merges).
pub fn built_in(channel: &str) -> bool {
    CHANNELS.contains(&channel) || tool_channel(channel).is_some() || crate::account_actions::is_typed_write(channel)
}

/// Whether `channel` acts with a person's account: `account.http` or a typed write (`google.gmail.send`).
pub fn account_channel(channel: &str) -> bool {
    channel == ACCOUNT_HTTP || crate::account_actions::is_typed_write(channel)
}

/// The tool a `tool.<id>` channel calls.
pub fn tool_channel(channel: &str) -> Option<&str> {
    channel.strip_prefix("tool.").filter(|id| valid_tool_id(id))
}

/// A tool gateway tool's id, `<connection>__<tool>`: 1 to 64 letters, digits, `_` and `-` (what model providers
/// take as a tool's name).
pub fn valid_tool_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The most recipients one `email.send` takes.
pub const MAX_RECIPIENTS: usize = 20;

/// HTTP methods an `http.request` may use.
const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// Headers an `http.request` payload may not set: the connection and Forkbase set them.
const RESERVED_HEADERS: [&str; 7] =
    ["host", "content-length", "transfer-encoding", "connection", "idempotency-key", "authorization", "cookie"];

/// An action's payload, checked.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Slack { connection: Option<String>, channel: String, text: String, blocks: Option<Value>, thread_ts: Option<String> },
    Email { connection: Option<String>, to: Vec<String>, subject: String, text: String, html: Option<String> },
    Http { connection: String, method: String, path: String, body: Option<Value>, headers: BTreeMap<String, String> },
    /// A write tool of the tool gateway, with the arguments the agent gave.
    Tool { id: String, arguments: Value },
    /// A request to a provider's API with a person's linked account: `provider` is the OAuth connection's name,
    /// `account` an account id when the person has more than one there.
    Account { provider: String, account: Option<String>, method: String, path: String, body: Option<Value>, headers: BTreeMap<String, String> },
    /// A typed action with a person's account (`google.gmail.send`), checked into its request.
    Typed(Box<crate::account_actions::Call>),
}

/// An effect's payload as JSON: the engine gives it as text.
pub fn payload_of(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone())),
        v => v.clone(),
    }
}

pub(crate) fn text_field(p: &Value, key: &str, max: usize, required: bool) -> Result<Option<String>, String> {
    match &p[key] {
        Value::Null if required => Err(format!("{key} is missing")),
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() && required => Err(format!("{key} is empty")),
        Value::String(s) if s.chars().count() > max => Err(format!("{key} is longer than {max} characters")),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("{key} is text")),
    }
}

pub(crate) fn no_breaks(key: &str, s: &str) -> Result<(), String> {
    if s.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
        return Err(format!("{key} has a line break"));
    }
    Ok(())
}

fn connection_name(p: &Value) -> Result<Option<String>, String> {
    let c = text_field(p, "connection", 41, false)?;
    if let Some(c) = &c
        && !valid_name(c)
    {
        return Err(format!("connection {c:?} isn't a connection's name"));
    }
    Ok(c)
}

/// A connection's name: a lowercase letter, then 1 to 40 lowercase letters, digits or `_`.
pub fn valid_name(n: &str) -> bool {
    let b = n.as_bytes();
    (2..=41).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// One email address, strictly: `local@domain`, no display name, spaces, quotes, brackets or line breaks. The domain
/// comes back lowercase.
pub fn email_address(a: &str) -> Result<String, String> {
    let bad = || format!("{a:?} isn't an email address");
    if a.len() > 254 || a.chars().any(|c| c.is_whitespace() || c.is_control() || "<>()[]\\,;:\"".contains(c)) {
        return Err(bad());
    }
    let (local, domain) = a.split_once('@').ok_or_else(bad)?;
    if local.is_empty() || local.len() > 64 || domain.contains('@') || domain.starts_with('.') || domain.ends_with('.') {
        return Err(bad());
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2
        || labels.iter().any(|l| l.is_empty() || l.len() > 63 || l.starts_with('-') || l.ends_with('-'))
        || !domain.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(bad());
    }
    Ok(format!("{local}@{}", domain.to_ascii_lowercase()))
}

/// An `http.request` path, made safe to put after a base URL: it starts with one `/`, has no `..` segment, backslash,
/// fragment, control character or scheme. The query is kept.
pub fn clean_path(p: &str) -> Result<String, String> {
    let bad = |why: &str| format!("path {p:?} {why}");
    if !p.starts_with('/') {
        return Err(bad("starts with /"));
    }
    if p.starts_with("//") {
        return Err(bad("can't start with //"));
    }
    if p.len() > 2048 {
        return Err(bad("is longer than 2048 characters"));
    }
    if p.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\' || c == '#') {
        return Err(bad("has a space, backslash, # or control character"));
    }
    let (path, _) = p.split_once('?').unwrap_or((p, ""));
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(bad("has an encoded dot or slash"));
    }
    if path.split('/').any(|s| s == ".." || s == ".") {
        return Err(bad("has a . or .. segment"));
    }
    Ok(p.to_string())
}

/// An `http.request`'s or `account.http`'s own headers: at most 20, none Forkbase or the connection sets.
fn headers_of(p: &Value) -> Result<BTreeMap<String, String>, String> {
    let mut headers = BTreeMap::new();
    match &p["headers"] {
        Value::Null => {}
        Value::Object(m) => {
            if m.len() > 20 {
                return Err("headers: at most 20".into());
            }
            for (k, v) in m {
                let name = k.to_ascii_lowercase();
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
                    return Err(format!("header {k:?} isn't a header's name"));
                }
                if RESERVED_HEADERS.contains(&name.as_str()) {
                    return Err(format!("header {k} is set by Forkbase, not the payload"));
                }
                let v = v.as_str().ok_or_else(|| format!("header {k}: text"))?;
                no_breaks(&format!("header {k}"), v)?;
                if v.len() > 1024 {
                    return Err(format!("header {k} is longer than 1024 characters"));
                }
                headers.insert(name, v.to_string());
            }
        }
        _ => return Err("headers: an object of names and values".into()),
    }
    Ok(headers)
}

impl Action {
    /// The action an effect on `channel` asks for; why not, when its payload isn't valid.
    pub fn parse(channel: &str, payload: &Value) -> Result<Action, String> {
        if !payload.is_object() {
            return Err("its payload isn't a JSON object".into());
        }
        let p = payload;
        if crate::account_actions::is_typed_write(channel) {
            return crate::account_actions::parse(channel, p).map(|c| Action::Typed(Box::new(c)));
        }
        if let Some(id) = channel.strip_prefix("tool.") {
            if !valid_tool_id(id) {
                return Err(format!("{id:?} isn't a tool's id"));
            }
            let arguments = match &p["arguments"] {
                Value::Object(_) => p["arguments"].clone(),
                Value::Null => json!({}),
                _ => return Err("arguments: an object".into()),
            };
            return Ok(Action::Tool { id: id.to_string(), arguments });
        }
        match channel {
            "slack.post" => {
                let connection = connection_name(p)?;
                let channel = text_field(p, "channel", 80, true)?.unwrap_or_default();
                if channel.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(format!("channel {channel:?} has a space"));
                }
                let text = text_field(p, "text", 40_000, true)?.unwrap_or_default();
                let blocks = match &p["blocks"] {
                    Value::Null => None,
                    Value::Array(a) if a.len() <= 50 => Some(Value::Array(a.clone())),
                    Value::Array(_) => return Err("blocks: at most 50".into()),
                    _ => return Err("blocks is a list".into()),
                };
                let thread_ts = text_field(p, "thread_ts", 40, false)?;
                Ok(Action::Slack { connection, channel, text, blocks, thread_ts })
            }
            "email.send" => {
                let connection = connection_name(p)?;
                let to: Vec<String> = match &p["to"] {
                    Value::String(s) => vec![s.clone()],
                    Value::Array(a) => a.iter().map(|x| x.as_str().map(String::from).ok_or("to: a list of addresses")).collect::<Result<_, _>>()?,
                    Value::Null => return Err("to is missing".into()),
                    _ => return Err("to: an address or a list of them".into()),
                };
                if to.is_empty() {
                    return Err("to is empty".into());
                }
                if to.len() > MAX_RECIPIENTS {
                    return Err(format!("to: at most {MAX_RECIPIENTS} recipients"));
                }
                let to = to.iter().map(|a| email_address(a)).collect::<Result<Vec<_>, _>>()?;
                let subject = text_field(p, "subject", 998, true)?.unwrap_or_default();
                no_breaks("subject", &subject)?;
                let text = text_field(p, "text", 200_000, true)?.unwrap_or_default();
                let html = text_field(p, "html", 400_000, false)?;
                Ok(Action::Email { connection, to, subject, text, html })
            }
            "http.request" => {
                let connection = connection_name(p)?.ok_or("connection is missing: an http.request names its connection")?;
                let method = text_field(p, "method", 10, false)?.unwrap_or_else(|| "POST".into()).to_ascii_uppercase();
                if !METHODS.contains(&method.as_str()) {
                    return Err(format!("method {method} isn't one of {}", METHODS.join(", ")));
                }
                let path = clean_path(&text_field(p, "path", 2048, true)?.unwrap_or_default())?;
                let body = match &p["body"] {
                    Value::Null => None,
                    v => Some(v.clone()),
                };
                let headers = headers_of(p)?;
                Ok(Action::Http { connection, method, path, body, headers })
            }
            ACCOUNT_HTTP => {
                let provider = text_field(p, "provider", 41, true)?.unwrap_or_default();
                if !valid_name(&provider) {
                    return Err(format!("provider {provider:?} isn't a connection's name"));
                }
                let account = text_field(p, "account", 64, false)?;
                if let Some(a) = &account
                    && !a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return Err(format!("account {a:?} isn't an account's id"));
                }
                let method = text_field(p, "method", 10, false)?.unwrap_or_else(|| "POST".into()).to_ascii_uppercase();
                if !METHODS.contains(&method.as_str()) {
                    return Err(format!("method {method} isn't one of {}", METHODS.join(", ")));
                }
                let path = clean_path(&text_field(p, "path", 2048, true)?.unwrap_or_default())?;
                let body = match &p["body"] {
                    Value::Null => None,
                    v => Some(v.clone()),
                };
                let headers = headers_of(p)?;
                Ok(Action::Account { provider, account, method, path, body, headers })
            }
            other => Err(format!("{other} isn't a channel Forkbase performs")),
        }
    }

    pub fn channel(&self) -> &'static str {
        match self {
            Action::Slack { .. } => "slack.post",
            Action::Email { .. } => "email.send",
            Action::Http { .. } => "http.request",
            Action::Tool { .. } => "tool",
            Action::Account { .. } => ACCOUNT_HTTP,
            Action::Typed(c) => c.name,
        }
    }

    /// The kind of connection it is sent with.
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Slack { .. } => "slack",
            Action::Email { .. } => "smtp",
            Action::Http { .. } => "http",
            Action::Tool { .. } => "mcp",
            Action::Account { .. } | Action::Typed(_) => "oauth",
        }
    }

    /// The connection the payload names (None: the only one of its kind).
    pub fn connection(&self) -> Option<&str> {
        match self {
            Action::Slack { connection, .. } | Action::Email { connection, .. } => connection.as_deref(),
            Action::Http { connection, .. } => Some(connection),
            Action::Tool { id, .. } => id.split_once("__").map(|(c, _)| c),
            Action::Account { provider, .. } => Some(provider),
            Action::Typed(c) => Some(&c.provider),
        }
    }

    /// What the policy's allowlist is matched against: the Slack channel, each recipient, or
    /// `<connection>:<METHOD> <path without its query>`.
    pub fn targets(&self) -> Vec<String> {
        match self {
            Action::Slack { channel, .. } => vec![channel.clone()],
            Action::Email { to, .. } => to.clone(),
            Action::Http { connection, method, path, .. } => {
                vec![format!("{connection}:{method} {}", path.split('?').next().unwrap_or(path))]
            }
            Action::Tool { id, .. } => vec![id.clone()],
            Action::Account { provider, method, path, .. } => {
                vec![format!("{provider}:{method} {}", path.split('?').next().unwrap_or(path))]
            }
            Action::Typed(c) => vec![format!("{}:{}", c.provider, c.name)],
        }
    }

    /// One line a person reads before approving: where it goes and the first 80 characters of what it says.
    pub fn summary(&self) -> String {
        fn cut(s: &str) -> String {
            let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if one.chars().count() > 80 { format!("{}…", one.chars().take(80).collect::<String>()) } else { one }
        }
        match self {
            Action::Slack { channel, text, .. } => format!("post to {channel}: {}", cut(text)),
            Action::Email { to, subject, .. } => format!("email {}: {}", to.join(", "), cut(subject)),
            Action::Http { connection, method, path, .. } => format!("{method} {path} on {connection}"),
            Action::Tool { id, arguments } => format!("call {id}: {}", cut(&arguments.to_string())),
            Action::Account { provider, method, path, .. } => format!("{method} {path} on {provider}, as the person"),
            Action::Typed(c) => c.summary.clone(),
        }
    }
}

/// Whether allowlist entry `pattern` lets `channel` reach `target`.
pub fn allows(pattern: &str, channel: &str, target: &str) -> bool {
    let pattern = pattern.trim();
    if pattern == "*" {
        return true;
    }
    match channel {
        "slack.post" => pattern.eq_ignore_ascii_case(target),
        "email.send" => match pattern.strip_prefix("*@") {
            Some(domain) => target.rsplit_once('@').is_some_and(|(_, d)| d.eq_ignore_ascii_case(domain)),
            None => pattern.eq_ignore_ascii_case(target),
        },
        "http.request" => {
            let (Some((pc, prest)), Some((tc, trest))) = (pattern.split_once(':'), target.split_once(':')) else { return false };
            let (Some((pm, pp)), Some((tm, tp))) = (prest.split_once(' '), trest.split_once(' ')) else { return false };
            if pc != tc || !(pm == "*" || pm.eq_ignore_ascii_case(tm)) {
                return false;
            }
            match pp.strip_suffix('*') {
                Some(prefix) => tp.starts_with(prefix),
                None => pp == tp,
            }
        }
        _ => false,
    }
}

/// A policy's own rules, kept in its file's `[forkbase]` table and never sent to the engine.
#[derive(Debug, Clone)]
pub struct Rules {
    /// `[forkbase.actions]`: per channel, the targets it may reach. None: the table is absent, and every target is
    /// allowed. Present: a channel it doesn't name may reach none.
    pub actions: Option<BTreeMap<String, Vec<String>>>,
    /// `invalid_effects = "hold"` (the default): an effect on a built-in channel whose payload isn't valid holds the
    /// run. `"allow"`: it merges, and the action fails when it is sent.
    pub hold_invalid: bool,
    /// `models`: the models its runs may call through `/llm/v1`, as `connection/model` or a model's name (`*` for any
    /// model, `connection/*` for any of a connection's). None: any.
    pub models: Option<Vec<String>>,
    /// `model_tools`: the tool types a model call may declare beyond those the caller runs (`function`, `custom`,
    /// `namespace`, client `tool_search`): hosted ones such as `web_search`, `file_search`, `code_interpreter`, `mcp`,
    /// and ones acting on a machine Forkbase doesn't govern (`computer`, `local_shell`, `shell`, `apply_patch`).
    /// None: none of them.
    pub model_tools: Option<Vec<String>>,
    /// `max_cost_usd`: what one run may spend on models.
    pub max_cost_usd: Option<f64>,
    /// `max_tokens`: the tokens (input and output) one run may use.
    pub max_tokens: Option<i64>,
    /// `agent_daily_cost_usd`: what an agent's runs (and its own token) may spend on models in a UTC day.
    pub agent_daily_cost_usd: Option<f64>,
    /// `over_budget`: what proposing a run that spent past `max_cost_usd` or `max_tokens` does: `hold` (the default),
    /// `reject` or `allow`.
    pub over_budget: OverBudget,
    /// `require_run`: an agent's own token may not call models; only its runs may.
    pub require_run: bool,
    /// `tools`: the tool gateway's tools its runs may call, by id (`linear__create_issue`), `<connection>__*` or `*`.
    /// None: every tool assigned to the agent.
    pub tools: Option<Vec<String>>,
    /// `[forkbase.guardrails]`: checks on what its runs say, send and change (`crate::guardrails`).
    pub guardrails: crate::guardrails::Guardrails,
    /// `[forkbase.memory]`: what its runs may remember (`/memory/v1`), and what holds them.
    pub memory: MemoryRules,
    /// `[forkbase.accounts]`: what its runs may do with the people's own accounts.
    pub accounts: AccountRules,
    /// Why the policy's file doesn't parse, when it doesn't. Its rules can't be known, so nothing that needs them
    /// goes ahead: runs aren't started, models and tools aren't called, staged tool calls wait, and a run proposed
    /// is held (`Rules::usable`).
    pub broken: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverBudget {
    Hold,
    Reject,
    Allow,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            actions: None,
            hold_invalid: true,
            models: None,
            model_tools: None,
            max_cost_usd: None,
            max_tokens: None,
            agent_daily_cost_usd: None,
            over_budget: OverBudget::Hold,
            require_run: false,
            tools: None,
            guardrails: Default::default(),
            memory: Default::default(),
            accounts: Default::default(),
            broken: None,
        }
    }
}

/// `[forkbase.memory]`. Without the table: memories about a person or a thread merge with the run, shared ones (no
/// `user_id`: an agent's or an app's) are held for a person, and the guardrails read memory text.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRules {
    /// More memories added or changed than this in one run: hold.
    pub max_writes: Option<i64>,
    /// More memories forgotten than this in one run: hold.
    pub max_forgets: Option<i64>,
    /// A memory with no `user_id` in its scope (an agent's or an app's, which every person's runs read): hold.
    pub review_shared: bool,
    /// Memories of these kinds: hold.
    pub review_kinds: Vec<String>,
    /// The `app` scopes its runs may write; any other is refused when written.
    pub allow_apps: Vec<String>,
    /// Other agents whose own memories (scope `agent`) its runs may read.
    pub read_agents: Vec<String>,
    /// The policy's guardrails (secrets, personal data, terms, injection) read memory text; a hit that holds or
    /// blocks holds the run.
    pub guardrails: bool,
}

impl Default for MemoryRules {
    fn default() -> MemoryRules {
        MemoryRules {
            max_writes: None,
            max_forgets: None,
            review_shared: true,
            review_kinds: vec![],
            allow_apps: vec![],
            read_agents: vec![],
            guardrails: true,
        }
    }
}

impl MemoryRules {
    fn parse(t: &toml::Table) -> Result<MemoryRules, String> {
        let mut m = MemoryRules::default();
        let words = |k: &str, v: &toml::Value| -> Result<Vec<String>, String> {
            v.as_array()
                .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect::<Option<Vec<_>>>())
                .ok_or_else(|| format!("forkbase.memory.{k}: a list of names"))
        };
        for (k, v) in t {
            match k.as_str() {
                "max_writes" | "max_forgets" => {
                    let n = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| format!("forkbase.memory.{k}: a number, 0 or more"))?;
                    if k == "max_writes" {
                        m.max_writes = Some(n);
                    } else {
                        m.max_forgets = Some(n);
                    }
                }
                "review_shared" => m.review_shared = v.as_bool().ok_or("forkbase.memory.review_shared: true or false")?,
                "guardrails" => m.guardrails = v.as_bool().ok_or("forkbase.memory.guardrails: true or false")?,
                "review_kinds" => m.review_kinds = words(k, v)?,
                "allow_apps" => m.allow_apps = words(k, v)?,
                "read_agents" => m.read_agents = words(k, v)?,
                other => {
                    return Err(format!(
                        "forkbase.memory.{other} isn't a memory rule (max_writes, max_forgets, review_shared, review_kinds, \
                         allow_apps, read_agents, guardrails)"
                    ))
                }
            }
        }
        Ok(m)
    }
}

/// `[forkbase.accounts]`. Without the table, a run uses no account: every read is refused and every write holds it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountRules {
    /// The providers (OAuth connections, by name) whose accounts its runs may use.
    pub providers: Vec<String>,
    /// Reads its runs may make at once: `account.request` (any GET under the provider's API), or a typed read
    /// (`google.calendar.list_events`); a pattern may end in `*`.
    pub read: Vec<String>,
    /// Writes that merge with the run and are sent after: `account.http`, or a typed write.
    pub write: Vec<String>,
    /// Writes allowed, but whose run is held for a person.
    pub review: Vec<String>,
    /// More account writes than this in one run: hold.
    pub max_writes: Option<i64>,
    /// An email to an address outside the person's own domain: `review` (hold the run) or `allow`.
    pub review_external: bool,
}

/// Whether one of `patterns` names action `name` (`*`, the name, or a prefix ending in `*`).
pub fn names_action(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| p == "*" || p == name || p.strip_suffix('*').is_some_and(|pre| name.starts_with(pre)))
}

impl AccountRules {
    fn parse(t: &toml::Table) -> Result<AccountRules, String> {
        let mut a = AccountRules { review_external: true, ..Default::default() };
        let words = |k: &str, v: &toml::Value| -> Result<Vec<String>, String> {
            v.as_array()
                .and_then(|a| a.iter().map(|x| x.as_str().map(|s| s.trim().replace("account_request", ACCOUNT_READ))).collect::<Option<Vec<_>>>())
                .ok_or_else(|| format!("forkbase.accounts.{k}: a list of names"))
        };
        for (k, v) in t {
            match k.as_str() {
                "providers" => {
                    a.providers = words(k, v)?;
                    if let Some(bad) = a.providers.iter().find(|p| *p != "*" && !valid_name(p)) {
                        return Err(format!("forkbase.accounts.providers: {bad:?} isn't a connection's name"));
                    }
                }
                "read" => a.read = words(k, v)?,
                "write" => a.write = words(k, v)?,
                "review" => a.review = words(k, v)?,
                "max_writes" => a.max_writes = Some(v.as_integer().filter(|n| *n >= 0).ok_or("forkbase.accounts.max_writes: a number, 0 or more")?),
                "external_recipients" => {
                    a.review_external = match v.as_str() {
                        Some("review") => true,
                        Some("allow") => false,
                        _ => return Err("forkbase.accounts.external_recipients: \"review\" or \"allow\"".into()),
                    }
                }
                other => {
                    return Err(format!(
                        "forkbase.accounts.{other} isn't an accounts rule (providers, read, write, review, max_writes, external_recipients)"
                    ))
                }
            }
        }
        Ok(a)
    }

    /// Whether its runs may use `provider`'s accounts.
    pub fn allows_provider(&self, provider: &str) -> bool {
        self.providers.iter().any(|p| p == "*" || p == provider)
    }

    /// Whether its runs may make read `name` (`account.request` or a typed read) on `provider` at once.
    pub fn allows_read(&self, provider: &str, name: &str) -> bool {
        self.allows_provider(provider) && names_action(&self.read, name)
    }

    /// Why write `name` on `provider` holds its run, if it does.
    pub fn write_problem(&self, provider: &str, name: &str) -> Option<String> {
        if !self.allows_provider(provider) {
            return Some(format!("the policy's accounts allow no provider {provider}"));
        }
        if names_action(&self.review, name) {
            return Some(format!("{name} on {provider} is held for a person by the policy's accounts review"));
        }
        if !names_action(&self.write, name) {
            return Some(format!("{name} on {provider} isn't in the policy's accounts write list"));
        }
        None
    }
}

impl Rules {
    /// Refuses (409 `policy_broken`) when the policy's file doesn't parse.
    pub fn usable(&self) -> Result<(), crate::Fail> {
        match &self.broken {
            Some(why) => Err(crate::Fail::conflict("policy_broken", why.clone())),
            None => Ok(()),
        }
    }
}

/// A dollar amount from a rule: a number of 0 or more.
fn dollars(key: &str, v: &toml::Value) -> Result<f64, String> {
    let n = v.as_float().or_else(|| v.as_integer().map(|i| i as f64)).ok_or_else(|| format!("forkbase.{key}: a number of dollars"))?;
    if !(0.0..=1_000_000.0).contains(&n) {
        return Err(format!("forkbase.{key}: from 0 to 1000000"));
    }
    Ok(n)
}

impl Rules {
    /// Whether the policy lets its runs call `model` on `connection`.
    pub fn allows_model(&self, connection: &str, model: &str) -> bool {
        let Some(list) = &self.models else { return true };
        list.iter().any(|p| {
            p == "*"
                || p == model
                || match p.split_once('/') {
                    Some((c, m)) => c == connection && (m == "*" || m == model),
                    None => false,
                }
        })
    }

    /// Whether the policy lets its runs call the tool gateway's tool `id`.
    pub fn allows_tool(&self, id: &str) -> bool {
        let Some(list) = &self.tools else { return true };
        list.iter().any(|p| p == "*" || p == id || p.strip_suffix('*').is_some_and(|pre| id.starts_with(pre)))
    }

    /// Whether the policy sets a budget for models.
    pub fn has_budget(&self) -> bool {
        self.max_cost_usd.is_some() || self.max_tokens.is_some() || self.agent_daily_cost_usd.is_some()
    }
}

fn flatten(prefix: &str, t: &toml::Table, out: &mut BTreeMap<String, Vec<String>>) -> Result<(), String> {
    for (k, v) in t {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::Table(inner) => flatten(&key, inner, out)?,
            toml::Value::Array(a) => {
                let items = a
                    .iter()
                    .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("forkbase.actions.{key}: a list of targets")))
                    .collect::<Result<Vec<_>, _>>()?;
                out.insert(key, items);
            }
            toml::Value::String(s) => {
                out.insert(key, vec![s.clone()]);
            }
            _ => return Err(format!("forkbase.actions.{key}: a list of targets")),
        }
    }
    Ok(())
}

impl Rules {
    /// The `[forkbase]` table of a policy file.
    pub fn parse(text: &str) -> Result<Rules, String> {
        let t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut rules = Rules::default();
        let Some(fb) = t.get("forkbase") else { return Ok(rules) };
        let fb = fb.as_table().ok_or("forkbase: a table ([forkbase])")?;
        for (k, v) in fb {
            match k.as_str() {
                "actions" => {
                    let a = v.as_table().ok_or("forkbase.actions: a table of channels and their targets")?;
                    let mut out = BTreeMap::new();
                    flatten("", a, &mut out)?;
                    if let Some(bad) = out.keys().find(|c| !TARGETED.contains(&c.as_str())) {
                        return Err(format!("forkbase.actions: {bad} isn't one of {}", TARGETED.join(", ")));
                    }
                    rules.actions = Some(out);
                }
                "invalid_effects" => {
                    rules.hold_invalid = match v.as_str() {
                        Some("hold") => true,
                        Some("allow") => false,
                        _ => return Err("forkbase.invalid_effects: \"hold\" or \"allow\"".into()),
                    }
                }
                "models" => {
                    let list = v
                        .as_array()
                        .ok_or("forkbase.models: a list of models")?
                        .iter()
                        .map(|x| x.as_str().map(String::from).ok_or_else(|| "forkbase.models: a list of models".to_string()))
                        .collect::<Result<Vec<_>, _>>()?;
                    rules.models = Some(list);
                }
                "model_tools" => {
                    let list = v
                        .as_array()
                        .ok_or("forkbase.model_tools: a list of tool types, such as [\"web_search\"]")?
                        .iter()
                        .map(|x| x.as_str().map(String::from).ok_or_else(|| "forkbase.model_tools: a list of tool types".to_string()))
                        .collect::<Result<Vec<_>, _>>()?;
                    rules.model_tools = Some(list);
                }
                "max_cost_usd" => rules.max_cost_usd = Some(dollars(k, v)?),
                "agent_daily_cost_usd" => rules.agent_daily_cost_usd = Some(dollars(k, v)?),
                "max_tokens" => {
                    let n = v.as_integer().filter(|n| *n >= 0).ok_or("forkbase.max_tokens: a number of tokens, 0 or more")?;
                    rules.max_tokens = Some(n);
                }
                "over_budget" => {
                    rules.over_budget = match v.as_str() {
                        Some("hold") => OverBudget::Hold,
                        Some("reject") => OverBudget::Reject,
                        Some("allow") => OverBudget::Allow,
                        _ => return Err("forkbase.over_budget: \"hold\", \"reject\" or \"allow\"".into()),
                    }
                }
                "require_run" => rules.require_run = v.as_bool().ok_or("forkbase.require_run: true or false")?,
                "tools" => {
                    let list = v
                        .as_array()
                        .ok_or("forkbase.tools: a list of tools")?
                        .iter()
                        .map(|x| x.as_str().map(String::from).ok_or_else(|| "forkbase.tools: a list of tools".to_string()))
                        .collect::<Result<Vec<_>, _>>()?;
                    rules.tools = Some(list);
                }
                "guardrails" => {
                    let t = v.as_table().ok_or("forkbase.guardrails: a table ([forkbase.guardrails])")?;
                    rules.guardrails = crate::guardrails::Guardrails::parse(t)?;
                }
                "memory" => {
                    let t = v.as_table().ok_or("forkbase.memory: a table ([forkbase.memory])")?;
                    rules.memory = MemoryRules::parse(t)?;
                }
                "accounts" => {
                    let t = v.as_table().ok_or("forkbase.accounts: a table ([forkbase.accounts])")?;
                    rules.accounts = AccountRules::parse(t)?;
                }
                other => {
                    return Err(format!(
                        "forkbase.{other} isn't one of Forkbase's rules (actions, invalid_effects, models, model_tools, max_cost_usd, \
                         max_tokens, agent_daily_cost_usd, over_budget, require_run, tools, guardrails, memory, accounts)"
                    ))
                }
            }
        }
        Ok(rules)
    }

    /// Why these queued effects (`[{channel, payload}]`, as the engine's diff gives them) hold the run: none when they
    /// may go.
    pub fn problems(&self, effects: &[Value]) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let mut add = |s: String| {
            if !out.contains(&s) {
                out.push(s);
            }
        };
        let mut writes = 0i64;
        for e in effects {
            let channel = e["channel"].as_str().unwrap_or_default();
            if !built_in(channel) {
                continue;
            }
            match Action::parse(channel, &payload_of(&e["payload"])) {
                // an account's write never goes unchecked: a payload that isn't valid holds the run whatever the policy
                Err(why) if self.hold_invalid || account_channel(channel) => add(format!("its {channel} effect isn't valid: {why}")),
                Err(_) => {}
                Ok(Action::Tool { id, .. }) => {
                    if !self.allows_tool(&id) {
                        add(format!("tool {id} isn't in the policy's tools"));
                    }
                }
                Ok(Action::Account { provider, .. }) => {
                    writes += 1;
                    if let Some(why) = self.accounts.write_problem(&provider, ACCOUNT_HTTP) {
                        add(why);
                    }
                }
                Ok(Action::Typed(c)) => {
                    writes += 1;
                    if let Some(why) = self.accounts.write_problem(&c.provider, c.name) {
                        add(why);
                    }
                }
                Ok(a) => {
                    let Some(allow) = &self.actions else { continue };
                    let Some(list) = allow.get(channel) else {
                        add(format!("the policy's actions allow no {channel}"));
                        continue;
                    };
                    for t in a.targets() {
                        if !list.iter().any(|p| allows(p, channel, &t)) {
                            add(format!("{channel} to {t} isn't in the policy's actions"));
                        }
                    }
                }
            }
        }
        if let Some(max) = self.accounts.max_writes
            && writes > max
        {
            add(format!("{writes} writes with people's accounts: the policy's accounts allow {max} (max_writes)"));
        }
        out
    }
}

/// The built-in actions among queued effects, as a person sees them before approving:
/// `[{channel, summary, payload, problem}]`.
pub fn describe(effects: &[Value], rules: &Rules) -> Vec<Value> {
    effects
        .iter()
        .filter(|e| e["channel"].as_str().is_some_and(built_in))
        .map(|e| {
            let channel = e["channel"].as_str().unwrap_or_default();
            let payload = payload_of(&e["payload"]);
            match Action::parse(channel, &payload) {
                Ok(a) => {
                    let problems = rules.problems(std::slice::from_ref(e));
                    json!({ "channel": channel, "summary": a.summary(), "payload": payload, "problem": problems.first() })
                }
                Err(why) => json!({ "channel": channel, "summary": null, "payload": payload, "problem": why }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_are_checked() {
        let a = Action::parse("slack.post", &json!({"channel": "#claims", "text": "Claim 42 approved"})).unwrap();
        assert_eq!(a.targets(), vec!["#claims"]);
        assert_eq!(a.summary(), "post to #claims: Claim 42 approved");
        assert!(Action::parse("slack.post", &json!({"channel": "#a b", "text": "x"})).is_err());
        assert!(Action::parse("slack.post", &json!({"text": "x"})).is_err());
        assert!(Action::parse("slack.post", &json!("text")).is_err());

        let e = Action::parse("email.send", &json!({"to": ["Ada@Example.COM"], "subject": "Hi", "text": "x"})).unwrap();
        assert_eq!(e.targets(), vec!["Ada@example.com"]);
        assert!(Action::parse("email.send", &json!({"to": "a@b.com", "subject": "x\r\nBcc: c@d.com", "text": "x"})).is_err());
        assert!(Action::parse("email.send", &json!({"to": "Ada <a@b.com>", "subject": "x", "text": "x"})).is_err());
        assert!(Action::parse("email.send", &json!({"to": "a@b.com,c@d.com", "subject": "x", "text": "x"})).is_err());
        let many: Vec<String> = (0..21).map(|i| format!("a{i}@b.com")).collect();
        assert!(Action::parse("email.send", &json!({"to": many, "subject": "x", "text": "x"})).is_err());

        let h = Action::parse("http.request", &json!({"connection": "billing", "method": "post", "path": "/refunds?x=1", "body": {"a": 1}}))
            .unwrap();
        assert_eq!(h.targets(), vec!["billing:POST /refunds"]);
        assert!(Action::parse("http.request", &json!({"method": "POST", "path": "/x"})).is_err());
        for p in ["//evil.com/x", "x", "/a/../b", "/a\\b", "/%2e%2e/x", "/a b", "/a#b"] {
            assert!(Action::parse("http.request", &json!({"connection": "billing", "path": p})).is_err(), "{p}");
        }
        assert!(
            Action::parse("http.request", &json!({"connection": "billing", "path": "/x", "headers": {"Authorization": "x"}})).is_err()
        );
        assert!(Action::parse("http.request", &json!({"connection": "billing", "path": "/x", "headers": {"X-A": "a\nb"}})).is_err());
    }

    #[test]
    fn allowlists_match() {
        assert!(allows("#claims", "slack.post", "#Claims"));
        assert!(!allows("#claims", "slack.post", "#ops"));
        assert!(allows("*@ourco.com", "email.send", "ada@ourco.com"));
        assert!(!allows("*@ourco.com", "email.send", "ada@ourco.com.evil.io"));
        assert!(allows("billing:POST /refunds", "http.request", "billing:POST /refunds"));
        assert!(!allows("billing:POST /refunds", "http.request", "billing:POST /refunds/1"));
        assert!(allows("billing:* /refunds/*", "http.request", "billing:DELETE /refunds/1"));
        assert!(!allows("billing:POST /refunds", "http.request", "other:POST /refunds"));
        assert!(allows("*", "http.request", "x:GET /"));
    }

    #[test]
    fn policies_hold_what_they_dont_allow() {
        let text = "max_rows = 5\n[forkbase]\ninvalid_effects = \"hold\"\n[forkbase.actions]\nslack.post = [\"#claims\"]\n\"email.send\" = [\"*@ourco.com\"]\n";
        let r = Rules::parse(text).unwrap();
        assert_eq!(r.actions.as_ref().unwrap()["slack.post"], vec!["#claims"]);
        let ok = json!({"channel": "slack.post", "payload": "{\"channel\":\"#claims\",\"text\":\"hi\"}"});
        let off = json!({"channel": "slack.post", "payload": {"channel": "#ops", "text": "hi"}});
        let bad = json!({"channel": "email.send", "payload": {"to": "nope", "subject": "x", "text": "x"}});
        let http = json!({"channel": "http.request", "payload": {"connection": "billing", "path": "/x"}});
        let other = json!({"channel": "billing", "payload": "anything"});
        assert!(r.problems(&[ok.clone(), other.clone()]).is_empty());
        assert_eq!(r.problems(&[off.clone()]), vec!["slack.post to #ops isn't in the policy's actions"]);
        assert!(r.problems(&[bad.clone()])[0].starts_with("its email.send effect isn't valid"));
        assert_eq!(r.problems(&[http]), vec!["the policy's actions allow no http.request"]);
        // no [forkbase.actions]: every target; invalid payloads still hold
        let open = Rules::parse("max_rows = 5").unwrap();
        assert!(open.problems(&[off.clone()]).is_empty());
        assert_eq!(open.problems(&[bad.clone()]).len(), 1);
        let lax = Rules::parse("[forkbase]\ninvalid_effects = \"allow\"").unwrap();
        assert!(lax.problems(&[bad]).is_empty());
        assert!(Rules::parse("[forkbase.actions]\n\"tool.x\" = [\"*\"]").is_err());
        let t = Rules::parse("[forkbase]\ntools = [\"linear__*\", \"github__create_issue\"]\n[forkbase.actions]\n\"slack.post\" = [\"#a\"]").unwrap();
        assert!(t.allows_tool("linear__create_issue") && t.allows_tool("github__create_issue") && !t.allows_tool("github__delete_repo"));
        let call = |id: &str| json!({"channel": format!("tool.{id}"), "payload": {"arguments": {"title": "x"}}});
        assert!(t.problems(&[call("linear__create_issue")]).is_empty(), "the actions table doesn't hold tools");
        assert_eq!(t.problems(&[call("github__delete_repo")]), vec!["tool github__delete_repo isn't in the policy's tools"]);
        assert_eq!(Action::parse("tool.linear__x", &json!({"arguments": {"a": 1}})).unwrap().summary(), "call linear__x: {\"a\":1}");
        assert!(Action::parse("tool.bad.id", &json!({})).is_err() && !built_in("tool.bad id"));
        assert!(Rules::parse("[forkbase]\nmodels = 1").is_err());
        let d = describe(&[ok, off, other], &r);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0]["summary"], "post to #claims: hi");
        assert!(d[0]["problem"].is_null() && d[1]["problem"].is_string());
    }

    #[test]
    fn model_rules_parse() {
        let r = Rules::parse(
            "[forkbase]\nmodels = [\"anthropic/claude-haiku-5-5\", \"local/*\", \"gpt-5\"]\nmax_cost_usd = 2\nmax_tokens = 50000\nagent_daily_cost_usd = 0.5\nover_budget = \"reject\"\nrequire_run = true\n",
        )
        .unwrap();
        assert_eq!(r.max_cost_usd, Some(2.0));
        assert_eq!(r.max_tokens, Some(50000));
        assert_eq!(r.agent_daily_cost_usd, Some(0.5));
        assert_eq!(r.over_budget, OverBudget::Reject);
        assert!(r.require_run && r.has_budget());
        assert!(r.allows_model("anthropic", "claude-haiku-5-5"));
        assert!(!r.allows_model("anthropic", "claude-opus-5-5"));
        assert!(r.allows_model("local", "llama"));
        assert!(r.allows_model("openai", "gpt-5"));
        assert!(Rules::default().allows_model("x", "y"));
        assert!(Rules::parse("[forkbase]\nmax_cost_usd = -1\n").is_err());
        assert!(Rules::parse("[forkbase]\nover_budget = \"maybe\"\n").is_err());
        assert!(Rules::parse("[forkbase]\nmax_tokens = 1.5\n").is_err());
    }

    #[test]
    fn account_actions_and_rules() {
        let a = Action::parse(ACCOUNT_HTTP, &json!({"provider": "google", "path": "/calendar/v3/events?x=1", "body": {"summary": "1:1"}})).unwrap();
        assert_eq!((a.channel(), a.connection(), a.targets()), (ACCOUNT_HTTP, Some("google"), vec!["google:POST /calendar/v3/events".to_string()]));
        assert_eq!(a.summary(), "POST /calendar/v3/events?x=1 on google, as the person");
        assert!(built_in(ACCOUNT_HTTP));
        for bad in [
            json!({"path": "/x"}),
            json!({"provider": "Google", "path": "/x"}),
            json!({"provider": "google", "path": "/../x"}),
            json!({"provider": "google", "path": "/x", "account": "a b"}),
            json!({"provider": "google", "path": "/x", "headers": {"Authorization": "Bearer x"}}),
            json!({"provider": "google", "path": "/x", "method": "TRACE"}),
        ] {
            assert!(Action::parse(ACCOUNT_HTTP, &bad).is_err(), "{bad}");
        }

        // without [forkbase.accounts]: nothing
        let eff = |p: Value| json!({"channel": ACCOUNT_HTTP, "payload": p.to_string()});
        let write = eff(json!({"provider": "google", "path": "/x"}));
        assert_eq!(Rules::default().problems(std::slice::from_ref(&write)), vec!["the policy's accounts allow no provider google"]);
        assert!(!Rules::default().accounts.allows_read("google", ACCOUNT_READ));

        let r = Rules::parse(
            "[forkbase.accounts]\nproviders = [\"google\", \"github\"]\nread = [\"account_request\", \"google.calendar.*\"]\n\
             write = [\"account.http\"]\nreview = [\"google.gmail.send\"]\nmax_writes = 2\nexternal_recipients = \"allow\"\n",
        )
        .unwrap();
        assert!(r.accounts.allows_read("google", ACCOUNT_READ) && r.accounts.allows_read("google", "google.calendar.list_events"));
        assert!(!r.accounts.allows_read("slack", ACCOUNT_READ) && !r.accounts.allows_read("github", "github.list_issues"));
        assert!(!r.accounts.review_external);
        assert!(r.problems(std::slice::from_ref(&write)).is_empty());
        assert_eq!(r.problems(&[eff(json!({"provider": "slack", "path": "/x"}))]), vec!["the policy's accounts allow no provider slack"]);
        assert_eq!(r.accounts.write_problem("google", "google.gmail.send").unwrap(), "google.gmail.send on google is held for a person by the policy's accounts review");
        assert!(r.accounts.write_problem("google", "google.gmail.draft").unwrap().contains("isn't in the policy's accounts write list"));
        let three = vec![write.clone(), write.clone(), write.clone()];
        assert_eq!(r.problems(&three), vec!["3 writes with people's accounts: the policy's accounts allow 2 (max_writes)"]);
        // an account's write that isn't valid holds the run even when the policy lets invalid effects through
        let lax = Rules::parse("[forkbase]\ninvalid_effects = \"allow\"\n[forkbase.accounts]\nproviders = [\"*\"]\nwrite = [\"*\"]\n").unwrap();
        assert_eq!(lax.problems(&[eff(json!({"provider": "google"}))]).len(), 1);
        assert!(lax.problems(&[json!({"channel": "slack.post", "payload": "{}"})]).is_empty());
        assert!(Rules::parse("[forkbase.accounts]\nproviders = [\"Bad Name\"]\n").is_err());
        assert!(Rules::parse("[forkbase.accounts]\nnope = 1\n").is_err());
        assert!(Rules::parse("[forkbase.accounts]\nexternal_recipients = \"maybe\"\n").is_err());
        assert!(Rules::parse("[forkbase.actions]\n\"account.http\" = [\"*\"]\n").is_err(), "accounts have their own table");
    }
}
