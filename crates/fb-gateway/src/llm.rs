//! The model gateway (`/llm/v1`): agents call models through Forkbase with their run's (or agent's) token, never a
//! provider's key. Three formats pass through as they are: Anthropic's Messages (`POST /llm/v1/messages`, to
//! `anthropic` connections), OpenAI's Chat Completions (`POST /llm/v1/chat/completions`) and OpenAI's Responses
//! (`POST /llm/v1/responses`, stateless: `store` false, no `previous_response_id`, `conversation`, `background` or
//! `prompt`; hosted tools only when the policy's `model_tools` allows them), both to `openai` and `openai_compatible`
//! connections. Forkbase checks the policy's `models` and budgets, swaps the token for the connection's key,
//! streams the answer back unchanged, and counts tokens and cost on the run.
//!
//! - **Model:** `connection/model` (`anthropic/claude-sonnet-5-5`), or a bare model when only one connection speaks
//!   the format.
//! - **Budgets:** before a call, the run's spend plus calls in flight (each reserving its `max_tokens` at the model's
//!   price) must be under `max_cost_usd`, `max_tokens` and the agent's `agent_daily_cost_usd`; a token budget lowers
//!   the call's `max_tokens` to what is left. One call can still go past a cost budget by what it costs.
//! - **Metering:** from the answer's `usage` (the final SSE events when streamed; `stream_options.include_usage` is
//!   asked of OpenAI's Chat Completions; a Responses stream's terminal event carries it). No usage: the call is
//!   `unmetered`, never failed.
//! - **Guardrails:** the policy's `[forkbase.guardrails]` (`fb_agents::guardrails`): `max_model_calls`; content rules on
//!   what is sent (redacted before it leaves, or the call refused) and on a whole answer (redacted, or refused after it
//!   is paid for). A streamed answer is passed on as it comes and read when it ends: what an output rule would redact
//!   or block holds the run instead, unless the policy has `streams = "refuse"`.

use crate::Gateway;
use crate::connections::Conn;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use crate::guard::{self, Shape};
use fb_agents::guardrails::{Act, Dir, Guardrails, Hit, worst};
use fb_agents::usage::{Price, Spend, Spender, day_of, dollars, micros, usd};
use fb_agents::{Fail, Res};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PREFIX: &str = "/llm/v1";

/// How long a provider may take to start answering.
const FIRST_BYTE: Duration = Duration::from_secs(120);
/// How long a whole call may take, streamed or not.
const WHOLE: Duration = Duration::from_secs(900);
/// The largest request body passed on.
const MAX_BODY: usize = 32 << 20;
/// The largest answer read whole (an answer that isn't streamed).
const MAX_ANSWER: usize = 32 << 20;

/// A call's format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Anthropic,
    OpenAi,
    /// OpenAI's Responses API.
    Responses,
}

impl Format {
    fn kinds(self) -> &'static [&'static str] {
        match self {
            Format::Anthropic => &["anthropic"],
            Format::OpenAi | Format::Responses => &["openai", "openai_compatible"],
        }
    }
    fn path(self) -> &'static str {
        match self {
            Format::Anthropic => "messages",
            Format::OpenAi => "chat/completions",
            Format::Responses => "responses",
        }
    }
    fn shape(self) -> Shape {
        match self {
            Format::Anthropic => Shape::Anthropic,
            Format::OpenAi => Shape::Chat,
            Format::Responses => Shape::Responses,
        }
    }
    /// The name a ledger entry gives it.
    fn name(self) -> &'static str {
        match self {
            Format::Anthropic => "anthropic",
            Format::OpenAi => "openai",
            Format::Responses => "openai_responses",
        }
    }
}

/// Calls in flight: what each run (or agent with no run) and each agent's day have reserved.
#[derive(Default)]
pub(crate) struct InFlight {
    by: Mutex<HashMap<String, (i64, i64)>>,
}

/// One call's reservation, given back when it is dropped.
struct Hold {
    flight: Arc<InFlight>,
    keys: Vec<String>,
    cost: i64,
    tokens: i64,
}

impl InFlight {
    fn reserved(&self, key: &str) -> (i64, i64) {
        self.by.lock().unwrap_or_else(|p| p.into_inner()).get(key).copied().unwrap_or((0, 0))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut m = self.flight.by.lock().unwrap_or_else(|p| p.into_inner());
        for k in &self.keys {
            if let Some(v) = m.get_mut(k) {
                v.0 -= self.cost;
                v.1 -= self.tokens;
                if v.0 <= 0 && v.1 <= 0 {
                    m.remove(k);
                }
            }
        }
    }
}

pub fn router(g: Gateway) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/messages"), post(messages))
        .route(&format!("{PREFIX}/chat/completions"), post(chat))
        .route(&format!("{PREFIX}/responses"), post(responses))
        .route(&format!("{PREFIX}/responses/{{id}}"), get(not_stored).delete(not_stored))
        .route(&format!("{PREFIX}/responses/{{id}}/{{what}}"), get(not_stored).post(not_stored))
        .route(&format!("{PREFIX}/models"), get(models))
        .with_state(g)
}

/// An error as the format's clients read it: Anthropic's `{type: "error", error: {type, message}}`, OpenAI's
/// `{error: {message, type, code}}`; both carry Forkbase's `code` too.
fn refusal(f: Format, e: Fail) -> Response {
    let status = e.status;
    let body = match f {
        Format::Anthropic => json!({ "type": "error", "error": { "type": e.code, "message": e.message }, "code": e.code }),
        Format::OpenAi | Format::Responses => json!({ "error": { "message": e.message, "type": e.code, "code": e.code } }),
    };
    (status, Json(body)).into_response()
}

async fn messages(State(g): State<Gateway>, h: HeaderMap, b: Bytes) -> Response {
    g.call(Format::Anthropic, &h, b).await.unwrap_or_else(|e| refusal(Format::Anthropic, e))
}

async fn chat(State(g): State<Gateway>, h: HeaderMap, b: Bytes) -> Response {
    g.call(Format::OpenAi, &h, b).await.unwrap_or_else(|e| refusal(Format::OpenAi, e))
}

async fn responses(State(g): State<Gateway>, h: HeaderMap, b: Bytes) -> Response {
    g.call(Format::Responses, &h, b).await.unwrap_or_else(|e| refusal(Format::Responses, e))
}

/// `GET/DELETE /llm/v1/responses/{id}` and the rest: Forkbase keeps no responses.
async fn not_stored() -> Response {
    refusal(
        Format::Responses,
        Fail::new(
            StatusCode::NOT_FOUND,
            "responses_not_stored",
            "Forkbase passes Responses through statelessly (store: false): there is no stored response to read, cancel or delete",
        ),
    )
}

/// The tool types a Responses call may always declare: those the caller runs itself.
const CLIENT_TOOLS: &[&str] = &["function", "custom", "namespace"];

/// The tool types `tools` declares (a `namespace`'s inner tools too, and `tool_search` as `tool_search:client` or
/// `tool_search:server`), or the first tool with no type.
fn tool_types(tools: &[Value], out: &mut Vec<String>) -> Result<(), String> {
    for t in tools {
        let Some(ty) = t["type"].as_str() else { return Err("a tool has no type".into()) };
        match ty {
            "tool_search" => out.push(format!("tool_search:{}", t["execution"].as_str().unwrap_or("server"))),
            "shell" if t["environment"]["type"] == "local" => out.push("shell:local".into()),
            _ => out.push(ty.to_string()),
        }
        if ty == "namespace"
            && let Some(inner) = t["tools"].as_array()
        {
            tool_types(inner, out)?;
        }
    }
    Ok(())
}

/// Whether a tool type may be declared: the tools the caller runs always; the rest (hosted at the provider, or acting
/// on a machine Forkbase doesn't govern) when the policy's `model_tools` names them.
fn tool_allowed(allowed: Option<&[String]>, ty: &str) -> bool {
    if CLIENT_TOOLS.contains(&ty) || ty == "tool_search:client" {
        return true;
    }
    let base = ty.split(':').next().unwrap_or(ty);
    allowed.is_some_and(|list| list.iter().any(|a| a == ty || a == base))
}

/// Checks a Responses call for what Forkbase doesn't pass through, and sets `store` false.
fn responses_policy(model_tools: Option<&[String]>, body: &mut Value) -> Res<()> {
    let bad = |code: &'static str, why: &'static str| Err(Fail::new(StatusCode::BAD_REQUEST, code, why));
    if body["background"] == true {
        return bad("responses_background", "background responses aren't passed through: call without background");
    }
    if !body["previous_response_id"].is_null() || body.get("conversation").is_some_and(|c| !c.is_null()) {
        return bad(
            "responses_state",
            "Forkbase passes Responses through statelessly: send the whole conversation in input (the OpenAI Agents SDK does by default), without previous_response_id or conversation",
        );
    }
    if body.get("prompt").is_some_and(|p| !p.is_null()) {
        return bad("responses_prompt", "stored prompts aren't passed through: send instructions and input");
    }
    match &body["store"] {
        Value::Null | Value::Bool(false) => body["store"] = json!(false),
        _ => return bad("responses_store", "Forkbase passes Responses through with store: false: leave store out or set it false"),
    }
    let mut types = vec![];
    if let Some(tools) = body["tools"].as_array() {
        tool_types(tools, &mut types).map_err(Fail::bad)?;
    }
    for ty in &types {
        if !tool_allowed(model_tools, ty) {
            return Err(Fail::new(
                StatusCode::FORBIDDEN,
                "tool_not_allowed",
                format!("`{ty}` runs at the provider (or on a machine Forkbase doesn't govern), outside the run's held effects: the policy's model_tools can allow it"),
            ));
        }
    }
    Ok(())
}

/// Chat Completions' one hosted tool: `web_search_options` on search models.
fn chat_policy(model_tools: Option<&[String]>, body: &Value) -> Res<()> {
    if body.get("web_search_options").is_some_and(|v| !v.is_null()) && !tool_allowed(model_tools, "web_search") {
        return Err(Fail::new(
            StatusCode::FORBIDDEN,
            "tool_not_allowed",
            "web_search_options searches at the provider, outside the run's held effects: the policy's model_tools can allow web_search",
        ));
    }
    Ok(())
}

/// The caller's token: `x-api-key`, or `Authorization: Bearer`.
fn token_of(h: &HeaderMap) -> Option<String> {
    let key = h.get("x-api-key").and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
    let bearer = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|v| !v.is_empty());
    key.or(bearer).map(String::from)
}

/// The URL a call goes to: `base` + `/v1/<path>`, or `base` + `/<path>` when the base already ends in a version.
fn endpoint(base: &str, f: Format) -> String {
    endpoint_for(base, f.path())
}

pub(crate) fn endpoint_for(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    let last = base.rsplit('/').next().unwrap_or_default();
    let versioned = last.len() >= 2 && last.starts_with('v') && last[1..].chars().next().is_some_and(|c| c.is_ascii_digit());
    if versioned { format!("{base}/{path}") } else { format!("{base}/v1/{path}") }
}

/// The most inputs sent in one embeddings request.
const EMBED_BATCH: usize = 128;

/// Usage read from an answer.
#[derive(Debug, Default, Clone, PartialEq)]
struct Usage {
    /// Input not read from or written to a cache.
    input: Option<i64>,
    /// Input written to the provider's cache, priced at 1.25 times input (Anthropic's 5 minutes, OpenAI's 30).
    cache_write: i64,
    /// Input written to OpenAI's 12-hour cache, priced at 2.5 times input.
    cache_write_long: i64,
    /// Input read from the provider's cache.
    cache_read: i64,
    output: Option<i64>,
    /// The model that answered.
    model: Option<String>,
    /// Responses: the response's id, status, reasoning tokens and `tool_usage`.
    response_id: Option<String>,
    status: Option<String>,
    reasoning: Option<i64>,
    tool_usage: Option<Value>,
}

impl Usage {
    fn metered(&self) -> bool {
        self.input.is_some() || self.output.is_some()
    }
    /// All input tokens.
    fn input_total(&self) -> i64 {
        self.input.unwrap_or(0) + self.cache_write + self.cache_write_long + self.cache_read
    }
    /// The cost at `p`, in micro-dollars: cache writes at 1.25 times the input price (2.5 for 12-hour writes).
    fn cost(&self, p: &Price) -> i64 {
        p.cost(self.input.unwrap_or(0) + self.cache_write * 5 / 4 + self.cache_write_long * 5 / 2, self.output.unwrap_or(0), self.cache_read)
    }

    /// Takes what one JSON object (an answer, or one SSE event's data) says.
    fn read(&mut self, f: Format, v: &Value) {
        match f {
            Format::Anthropic => {
                // a whole answer, `message_start` (its message), `message_delta` (its usage, cumulative)
                let (u, m) = match v["type"].as_str() {
                    Some("message_start") => (&v["message"]["usage"], &v["message"]["model"]),
                    _ => (&v["usage"], &v["model"]),
                };
                if let Some(m) = m.as_str() {
                    self.model = Some(m.to_string());
                }
                if let Some(n) = u["input_tokens"].as_i64() {
                    self.input = Some(n);
                }
                if let Some(n) = u["cache_creation_input_tokens"].as_i64() {
                    self.cache_write = n;
                }
                if let Some(n) = u["cache_read_input_tokens"].as_i64() {
                    self.cache_read = n;
                }
                if let Some(n) = u["output_tokens"].as_i64() {
                    self.output = Some(n);
                }
            }
            Format::OpenAi => {
                if let Some(m) = v["model"].as_str() {
                    self.model = Some(m.to_string());
                }
                let u = &v["usage"];
                if let Some(p) = u["prompt_tokens"].as_i64() {
                    let d = &u["prompt_tokens_details"];
                    let cached = d["cached_tokens"].as_i64().unwrap_or(0).clamp(0, p);
                    let written = d["cache_write_tokens"].as_i64().unwrap_or(0).clamp(0, p - cached);
                    self.input = Some(p - cached - written);
                    self.cache_read = cached;
                    self.cache_write = written;
                }
                if let Some(n) = u["completion_tokens"].as_i64() {
                    self.output = Some(n);
                }
            }
            Format::Responses => {
                // a whole answer (`object: "response"`), or a stream event: only the terminal ones carry usage
                let r = if v["response"].is_object() { &v["response"] } else { v };
                if let Some(m) = r["model"].as_str() {
                    self.model = Some(m.to_string());
                }
                if let Some(id) = r["id"].as_str() {
                    self.response_id = Some(id.to_string());
                }
                if let Some(st) = r["status"].as_str() {
                    self.status = Some(st.to_string());
                }
                if r["tool_usage"].is_object() {
                    self.tool_usage = Some(r["tool_usage"].clone());
                }
                let u = &r["usage"];
                if let Some(total) = u["input_tokens"].as_i64() {
                    let d = &u["input_tokens_details"];
                    let read = d["cached_tokens"].as_i64().unwrap_or(0).clamp(0, total);
                    let long = d["cache_write_tokens_details"]["ttl_12h_tokens"].as_i64().unwrap_or(0);
                    // with no breakdown, every write is a 30-minute write
                    let short = d["cache_write_tokens_details"]["ttl_30m_tokens"]
                        .as_i64()
                        .unwrap_or_else(|| d["cache_write_tokens"].as_i64().unwrap_or(0) - long);
                    let short = short.clamp(0, total - read);
                    let long = long.clamp(0, total - read - short);
                    self.input = Some(total - read - short - long);
                    self.cache_read = read;
                    self.cache_write = short;
                    self.cache_write_long = long;
                }
                if let Some(n) = u["output_tokens"].as_i64() {
                    self.output = Some(n);
                }
                if let Some(n) = u["output_tokens_details"]["reasoning_tokens"].as_i64() {
                    self.reasoning = Some(n);
                }
            }
        }
    }

    /// The error a Responses answer or event reports: `response.failed` (its `response.error`), or an `error` event.
    fn failure(f: Format, v: &Value) -> Option<String> {
        if f != Format::Responses {
            return None;
        }
        let r = if v["response"].is_object() { &v["response"] } else { v };
        if v["type"] == "error" {
            return Some(v["message"].as_str().or(v["error"]["message"].as_str()).unwrap_or("the provider reported an error").to_string());
        }
        if v["type"] == "response.failed" || (v["type"].is_null() && r["status"] == "failed") {
            return Some(r["error"]["message"].as_str().unwrap_or("the response failed").to_string());
        }
        None
    }
}

/// The `usage` object in the tail of a JSON line too long to parse whole (a Responses terminal event repeats the
/// whole response): the last balanced `"usage":{...}` in it.
fn usage_in_tail(tail: &[u8]) -> Option<Value> {
    let t = String::from_utf8_lossy(tail);
    let at = t.rfind("\"usage\":{")? + "\"usage\":".len();
    let bytes = t[at..].as_bytes();
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            match b {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return serde_json::from_str(&t[at..at + i + 1]).ok();
                }
            }
            _ => {}
        }
    }
    None
}

/// The longest SSE line read whole.
const MAX_LINE: usize = 1 << 20;
/// What is kept of a longer line: its end, where a Responses terminal event puts `usage`.
const TAIL: usize = 64 << 10;

/// Reads SSE `data:` lines as they stream past, for their usage. Lines are kept across chunks; of one longer than
/// 1 MB only the last 64 KB is kept, for a Responses `usage` at its end.
struct Sse {
    format: Format,
    line: Vec<u8>,
    skipping: bool,
    usage: Usage,
    /// The error a Responses stream reported (`response.failed`, `error`).
    failed: Option<String>,
    /// The answer's text, kept (to 1 MB) when output guardrails read it at the end.
    text: Option<String>,
}

impl Sse {
    fn new(format: Format) -> Sse {
        Sse { format, line: vec![], skipping: false, usage: Usage::default(), failed: None, text: None }
    }
    fn feed(&mut self, chunk: &[u8]) {
        for &b in chunk {
            if b == b'\n' {
                if self.skipping {
                    self.take_tail();
                } else {
                    self.take_line();
                }
                self.line.clear();
                self.skipping = false;
            } else {
                self.line.push(b);
                if self.skipping && self.line.len() > 2 * TAIL {
                    self.line.drain(..self.line.len() - TAIL);
                } else if !self.skipping && self.line.len() > MAX_LINE {
                    self.line.drain(..self.line.len() - TAIL);
                    self.skipping = true;
                }
            }
        }
    }
    /// The end of a line too long to parse: a Responses terminal event's `usage`.
    fn take_tail(&mut self) {
        if self.format != Format::Responses {
            return;
        }
        if let Some(u) = usage_in_tail(&self.line) {
            self.usage.read(Format::Responses, &json!({ "usage": u }));
        }
    }
    fn take_line(&mut self) {
        let line = String::from_utf8_lossy(&self.line);
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else { return };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            self.usage.read(self.format, &v);
            if let Some(e) = Usage::failure(self.format, &v) {
                self.failed = Some(e);
            }
            if let Some(t) = &mut self.text
                && t.len() < 1 << 20
            {
                guard::delta_text(self.format.shape(), &v, t);
            }
        }
    }
}

/// What a call's ledger entry and spend need once it ends.
struct Call {
    g: Gateway,
    who: Spender,
    format: Format,
    connection: String,
    kind: String,
    model: String,
    started: Instant,
    first_byte: Duration,
    status: u16,
    stream: bool,
    price: Option<Price>,
    _hold: Hold,
}

impl Call {
    /// Records the call: the spend, the ledger entry, `last_used_at`.
    async fn finish(self, usage: Usage, error: Option<String>) {
        let ok = (200..300).contains(&self.status) && error.is_none();
        let cost = if usage.metered() { self.price.map(|p| usage.cost(&p)) } else { None };
        let spend = Spend {
            calls: 1,
            input_tokens: usage.input_total(),
            output_tokens: usage.output.unwrap_or(0),
            cost_micros: cost.unwrap_or(0),
            unmetered: i64::from(!usage.metered()),
            unpriced: i64::from(usage.metered() && self.price.is_none()),
        };
        if let Some(a) = self.g.agents()
            && let Err(e) = a.add_spend(self.who.run.as_deref(), self.who.agent_id.as_deref(), &spend).await
        {
            tracing::warn!("model gateway: counting a call's spend: {}", e.message);
        }
        self.g.connections().touch(&self.connection).await;
        let result = if !ok {
            "error"
        } else if usage.metered() {
            "ok"
        } else {
            "unmetered"
        };
        let target = format!("{}/{}", self.connection, self.model);
        let summary = match (&error, usage.metered()) {
            (Some(e), _) => format!("{target}: {e}"),
            (None, _) if !ok => format!("{target}: the provider answered {}", self.status),
            (None, true) => format!(
                "{target}: {} in, {} out{}",
                spend.input_tokens,
                spend.output_tokens,
                cost.map(|c| format!(", {}", dollars(c))).unwrap_or_else(|| ", no price".into())
            ),
            (None, false) => format!("{target}: no usage in the answer"),
        };
        self.g.observe().record(
            &self.who.ledger(),
            "llm",
            ok,
            Some(self.started.elapsed()),
            Some(&self.who.actor),
            summary,
            json!({
                "model": self.model,
                "connection": self.connection,
                "provider": self.kind,
                "format": self.format.name(),
                "response_model": usage.model,
                "input_tokens": usage.metered().then_some(spend.input_tokens),
                "output_tokens": usage.output,
                "cached_input_tokens": usage.cache_read,
                "cache_write_tokens": usage.cache_write + usage.cache_write_long,
                "reasoning_tokens": usage.reasoning,
                "response_id": usage.response_id,
                "response_status": usage.status,
                "tool_usage": usage.tool_usage,
                "cost_usd": cost.map(usd),
                "cost_micros": cost,
                "status": self.status,
                "stream": self.stream,
                "first_byte_ms": self.first_byte.as_millis() as i64,
                "result": result,
                "error": error,
            }),
        );
    }
}

/// Response headers passed back from the provider.
fn passed(name: &HeaderName) -> bool {
    let n = name.as_str();
    matches!(n, "content-type" | "request-id" | "x-request-id" | "retry-after" | "openai-processing-ms" | "openai-version")
        || n.starts_with("anthropic-")
        || n.starts_with("x-ratelimit-")
}

impl Gateway {
    /// The embeddings of `inputs`, in order, from an OpenAI-format connection's `/embeddings` (`model`:
    /// `connection/model`, or a bare model when one connection speaks the format). For Forkbase's own use (vector
    /// collections), so it is not metered to a run.
    pub async fn embed(&self, model: &str, inputs: &[String]) -> Res<Vec<Vec<f32>>> {
        let (conn, model) = self.target(Format::OpenAi, model).await?;
        let base = conn.base().ok_or_else(|| Fail::internal(format!("connection {} has no base_url", conn.name)))?;
        let url = endpoint_for(&base, "embeddings");
        let parsed = url::Url::parse(&url).map_err(|e| Fail::internal(format!("{url}: {e}")))?;
        let client = crate::net::client_for(&parsed, self.connections().allow_private(&conn), WHOLE)
            .await
            .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", e))?;
        let mut out = Vec::with_capacity(inputs.len());
        for chunk in inputs.chunks(EMBED_BATCH) {
            let mut req = client.post(parsed.clone()).json(&json!({ "model": model, "input": chunk }));
            if let Some(k) = conn.secret_str("api_key") {
                req = req.bearer_auth(k);
            }
            if let Some(o) = conn.meta_str("organization") {
                req = req.header("openai-organization", o);
            }
            let res = tokio::time::timeout(FIRST_BYTE, req.send())
                .await
                .map_err(|_| Fail::new(StatusCode::GATEWAY_TIMEOUT, "provider_timeout", format!("{} didn't answer in time", conn.name)))?
                .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", format!("{}: {e}", conn.name)))?;
            let status = res.status();
            let text = res.text().await.map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", e.to_string()))?;
            if !status.is_success() {
                let said: String = text.chars().take(300).collect();
                return Err(Fail::new(StatusCode::BAD_GATEWAY, "embedding_failed", format!("{} answered {status}: {said}", conn.name)));
            }
            out.extend(embeddings_of(&text, chunk.len()).map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "embedding_failed", format!("{}: {e}", conn.name)))?);
        }
        Ok(out)
    }

    /// Keeps what the guardrails found.
    async fn guarded(&self, who: &Spender, hits: &[Hit]) {
        if let Some(a) = self.agents() {
            a.record_hits(&who.hit_ctx(), hits).await;
        }
    }

    /// Refuses a call before it is made, with its `llm` ledger entry (`result: refused`).
    fn refuse(&self, who: &Spender, model: &str, e: Fail) -> Fail {
        self.observe().record(
            &who.ledger(),
            "llm",
            false,
            None,
            Some(&who.actor),
            format!("{model}: refused, {}", e.message),
            json!({ "model": model, "result": "refused", "error": e.message, "code": e.code }),
        );
        e
    }

    /// The connection and model a call's `model` names.
    async fn target(&self, f: Format, model: &str) -> Res<(Conn, String)> {
        if let Some((c, m)) = model.split_once('/')
            && let Some(conn) = self.connections().get(c).await?
        {
            if !f.kinds().contains(&conn.kind.as_str()) {
                return Err(Fail::new(
                    StatusCode::BAD_REQUEST,
                    "format_mismatch",
                    format!("connection {c} is {}: this route speaks {}", conn.kind, f.kinds().join(" or ")),
                ));
            }
            if m.is_empty() {
                return Err(Fail::bad(format!("model: {c}/<model>")));
            }
            return Ok((conn, m.to_string()));
        }
        let mut all = vec![];
        for kind in f.kinds() {
            for v in self.connections().list().await? {
                if v["kind"] == *kind
                    && let Some(n) = v["name"].as_str()
                {
                    all.push(n.to_string());
                }
            }
        }
        match all.as_slice() {
            [one] => {
                let conn = self.connections().get(one).await?.ok_or_else(|| Fail::not_found(format!("there is no connection {one}")))?;
                Ok((conn, model.to_string()))
            }
            [] => Err(Fail::new(
                StatusCode::BAD_REQUEST,
                "no_connection",
                format!("no {} connection: an admin adds one (Settings, Connections)", f.kinds().join(" or ")),
            )),
            many => Err(Fail::bad(format!("model: name it as <connection>/{model}, one of {}", many.join(", ")))),
        }
    }

    /// Checks the budgets and reserves the call's most it can cost (`max_tokens` at the model's price, and its input
    /// at a guess of a token per 4 bytes). Gives back the tokens the call may use, when a token budget limits them.
    fn reserve(&self, who: &Spender, spent: &Spend, day: Option<&Spend>, price: Option<&Price>, body_len: usize, asked: Option<i64>) -> Res<(Hold, Option<i64>)> {
        let r = &who.rules;
        let flight = self.in_flight();
        let key = who.run.clone().unwrap_or_else(|| format!("agent:{}", who.agent_id.as_deref().unwrap_or_default()));
        let day_key = who.agent_id.as_ref().map(|a| format!("day:{a}:{}", day_of(crate::now_ms())));
        let (held_cost, held_tokens) = flight.reserved(&key);
        let budget = |what: String| Fail::new(StatusCode::PAYMENT_REQUIRED, "budget_exhausted", what);
        if let Some(max) = r.max_cost_usd
            && spent.cost_micros + held_cost >= micros(max)
        {
            return Err(budget(format!("spent {} of {} on models", dollars(spent.cost_micros + held_cost), dollars(micros(max)))));
        }
        let mut allowed = asked;
        if let Some(max) = r.max_tokens {
            let left = max - spent.tokens() - held_tokens;
            if left <= 0 {
                return Err(budget(format!("used {} of {max} model tokens", spent.tokens() + held_tokens)));
            }
            allowed = Some(asked.map_or(left, |a| a.min(left)));
        }
        if let (Some(max), Some(d), Some(dk)) = (r.agent_daily_cost_usd, day, &day_key) {
            let held = flight.reserved(dk).0;
            if d.cost_micros + held >= micros(max) {
                return Err(budget(format!("the agent spent {} of {} on models today", dollars(d.cost_micros + held), dollars(micros(max)))));
            }
        }
        let input_guess = (body_len / 4) as i64;
        let out = allowed.unwrap_or(4096);
        let cost = price.map_or(0, |p| p.cost(input_guess, out, 0));
        let tokens = input_guess + out;
        let mut keys = vec![key];
        keys.extend(day_key);
        {
            let mut m = flight.by.lock().unwrap_or_else(|p| p.into_inner());
            for k in &keys {
                let v = m.entry(k.clone()).or_default();
                v.0 += cost;
                v.1 += tokens;
            }
        }
        Ok((Hold { flight, keys, cost, tokens }, allowed))
    }

    async fn call(&self, f: Format, h: &HeaderMap, b: Bytes) -> Result<Response, Fail> {
        let agents = self.agents().ok_or_else(|| Fail::not_found("agents are off: the model gateway bills runs and agents"))?;
        let token = token_of(h).ok_or_else(|| {
            Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "send a run's token (fbr_) or an agent's token (fba_) as x-api-key or a Bearer token")
        })?;
        let who = agents.spender(&token).await?;
        if b.len() > MAX_BODY {
            return Err(Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "the request is larger than 32 MB"));
        }
        let mut body: Value = serde_json::from_slice(&b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))?;
        if !body.is_object() {
            return Err(Fail::bad("the body is a JSON object"));
        }
        let asked_model = body["model"].as_str().filter(|m| !m.is_empty()).ok_or_else(|| Fail::bad("model: the model to call"))?.to_string();
        let (conn, model) = match self.target(f, &asked_model).await {
            Ok(t) => t,
            Err(e) => return Err(self.refuse(&who, &asked_model, e)),
        };
        if !who.rules.allows_model(&conn.name, &model) {
            return Err(self.refuse(
                &who,
                &asked_model,
                Fail::new(StatusCode::FORBIDDEN, "model_not_allowed", format!("{}/{model} isn't in the policy's models", conn.name)),
            ));
        }
        let model_tools = who.rules.model_tools.as_deref();
        let checked = match f {
            Format::Responses => responses_policy(model_tools, &mut body),
            Format::OpenAi => chat_policy(model_tools, &body),
            Format::Anthropic => Ok(()),
        };
        if let Err(e) = checked {
            return Err(self.refuse(&who, &asked_model, e));
        }
        let price = agents.price_of(&model).await?;
        let spent = match &who.run {
            Some(r) => agents.run_spend(r).await?,
            None => Spend::default(),
        };
        let day = match (&who.agent_id, who.rules.agent_daily_cost_usd) {
            (Some(a), Some(_)) => Some(agents.agent_day_spend(a, &day_of(crate::now_ms())).await?),
            _ => None,
        };
        let g: Guardrails = who.rules.guardrails.clone();
        if let (Some(max), Some(_)) = (g.max_model_calls, &who.run)
            && spent.calls >= max
        {
            let hit = Hit::new("limit", "max_model_calls", "run", Act::Block, format!("{} model calls, the policy allows {max}", spent.calls));
            self.guarded(&who, std::slice::from_ref(&hit)).await;
            return Err(self.refuse(
                &who,
                &asked_model,
                Fail::new(StatusCode::TOO_MANY_REQUESTS, "guardrail_limit", format!("the run made {} model calls: its policy allows {max} (max_model_calls)", spent.calls)),
            ));
        }
        let stream_asked = body["stream"] == true;
        if stream_asked && g.refuse_streams && g.checks_output() && g.output_rewrites() {
            return Err(self.refuse(
                &who,
                &asked_model,
                Fail::new(
                    StatusCode::BAD_REQUEST,
                    "guardrail_stream",
                    format!("policy {}'s guardrails rewrite answers, which a stream can't take back: call without stream", who.policy),
                ),
            ));
        }
        if g.checks_content() {
            let hits = guard::apply(&g, Dir::Input, &mut body, guard::input, f.shape());
            if !hits.is_empty() {
                self.guarded(&who, &hits).await;
            }
            if worst(&hits) == Some(Act::Block) {
                return Err(self.refuse(
                    &who,
                    &asked_model,
                    Fail::new(StatusCode::FORBIDDEN, "guardrail_blocked", format!("policy {}'s guardrails block this call: {}", who.policy, fb_agents::guardrails::words(&hits))),
                ));
            }
        }
        let limit_key = match f {
            Format::Anthropic => "max_tokens",
            Format::OpenAi if body.get("max_completion_tokens").is_some() => "max_completion_tokens",
            Format::OpenAi if conn.kind == "openai" && body.get("max_tokens").is_none() => "max_completion_tokens",
            Format::OpenAi => "max_tokens",
            Format::Responses => "max_output_tokens",
        };
        let asked = body[limit_key].as_i64();
        let (hold, allowed) = match self.reserve(&who, &spent, day.as_ref(), price.as_ref(), b.len(), asked) {
            Ok(x) => x,
            Err(e) => return Err(self.refuse(&who, &asked_model, e)),
        };
        // what the provider gets: its own model name, the budget's max_tokens, usage asked of an OpenAI stream
        body["model"] = json!(model);
        if let Some(n) = allowed
            && Some(n) != asked
        {
            body[limit_key] = json!(n);
        }
        let stream = stream_asked;
        if stream && f == Format::OpenAi && conn.kind == "openai" {
            body["stream_options"]["include_usage"] = json!(true);
        }
        let base = conn.base().ok_or_else(|| Fail::internal(format!("connection {} has no base_url", conn.name)))?;
        let url = endpoint(&base, f);
        let parsed = url::Url::parse(&url).map_err(|e| Fail::internal(format!("{url}: {e}")))?;
        let client = match crate::net::client_for(&parsed, self.connections().allow_private(&conn), WHOLE).await {
            Ok(c) => c,
            Err(e) => return Err(self.refuse(&who, &asked_model, Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", e))),
        };
        let mut req = client.post(parsed).header(header::CONTENT_TYPE, "application/json").body(body.to_string());
        match f {
            Format::Anthropic => {
                if let Some(k) = conn.secret_str("api_key") {
                    req = req.header("x-api-key", k);
                }
                let version = h.get("anthropic-version").and_then(|v| v.to_str().ok()).unwrap_or("2023-06-01");
                req = req.header("anthropic-version", version);
                if let Some(beta) = h.get("anthropic-beta") {
                    req = req.header("anthropic-beta", beta.clone());
                }
            }
            Format::OpenAi | Format::Responses => {
                if let Some(k) = conn.secret_str("api_key") {
                    req = req.bearer_auth(k);
                }
                if let Some(o) = conn.meta_str("organization") {
                    req = req.header("openai-organization", o);
                }
            }
        }
        if stream {
            req = req.header(header::ACCEPT, "text/event-stream");
        }
        let started = Instant::now();
        let sent = tokio::time::timeout(FIRST_BYTE, req.send()).await;
        let mut call = Call {
            g: self.clone(),
            who: who.clone(),
            format: f,
            connection: conn.name.clone(),
            kind: conn.kind.clone(),
            model: model.clone(),
            started,
            first_byte: started.elapsed(),
            status: 0,
            stream,
            price,
            _hold: hold,
        };
        let resp = match sent {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let why = if e.is_timeout() { "the provider took too long".to_string() } else { format!("the provider couldn't be reached: {}", crate::connections::net_words(&e)) };
                call.finish(Usage::default(), Some(why.clone())).await;
                return Err(Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", why));
            }
            Err(_) => {
                let why = format!("the provider didn't answer within {} s", FIRST_BYTE.as_secs());
                call.finish(Usage::default(), Some(why.clone())).await;
                return Err(Fail::new(StatusCode::GATEWAY_TIMEOUT, "provider_timeout", why));
            }
        };
        call.first_byte = started.elapsed();
        call.status = resp.status().as_u16();
        let status = StatusCode::from_u16(call.status).unwrap_or(StatusCode::BAD_GATEWAY);
        let mut headers = HeaderMap::new();
        for (k, v) in resp.headers() {
            if passed(k) {
                headers.append(k.clone(), v.clone());
            }
        }
        if let Ok(v) = HeaderValue::from_str(&format!("{}/{}", conn.name, model)) {
            headers.insert(HeaderName::from_static("x-forkbase-model"), v);
        }
        let is_sse = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("text/event-stream"));
        if is_sse && status.is_success() {
            // pass each chunk on as it comes, reading usage on the way; record when the stream ends or is dropped
            let mut sse = Sse::new(f);
            let guard_out = g.checks_output().then(|| (g.clone(), who.clone()));
            if guard_out.is_some() {
                sse.text = Some(String::new());
            }
            let meter = Metered { sse, call: Some(call), failed: None, guard: guard_out };
            let meter = Arc::new(Mutex::new(meter));
            let m2 = meter.clone();
            let s = resp.bytes_stream().map(move |chunk| {
                let mut m = m2.lock().unwrap_or_else(|p| p.into_inner());
                match &chunk {
                    Ok(b) => m.sse.feed(b),
                    Err(e) => m.failed = Some(format!("the stream broke: {}", crate::connections::net_words(e))),
                }
                chunk
            });
            let guarded = Guarded { inner: Box::pin(s), _meter: MeterDrop(meter) };
            return Ok((status, headers, Body::from_stream(guarded)).into_response());
        }
        // a whole answer: read it (to a cap), take its usage, pass it on
        let mut bytes: Vec<u8> = vec![];
        let mut s = resp.bytes_stream();
        let mut error = None;
        while let Some(chunk) = s.next().await {
            match chunk {
                Ok(c) if bytes.len() + c.len() <= MAX_ANSWER => bytes.extend_from_slice(&c),
                Ok(_) => {
                    error = Some("the answer is larger than 32 MB".to_string());
                    break;
                }
                Err(e) => {
                    error = Some(format!("reading the answer: {}", crate::connections::net_words(&e)));
                    break;
                }
            }
        }
        let mut usage = Usage::default();
        let mut failed = None;
        if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
            if status.is_success() {
                usage.read(f, &v);
                failed = Usage::failure(f, &v);
            }
        } else if is_sse {
            let mut sse = Sse::new(f);
            sse.feed(&bytes);
            sse.feed(b"\n");
            usage = sse.usage;
            failed = sse.failed;
        }
        call.finish(usage, error.clone().or(failed)).await;
        if let Some(e) = error {
            return Err(Fail::new(StatusCode::BAD_GATEWAY, "provider_failed", e));
        }
        if status.is_success()
            && g.checks_output()
            && let Ok(mut answer) = serde_json::from_slice::<Value>(&bytes)
        {
            let hits = guard::apply(&g, Dir::Output, &mut answer, guard::output, f.shape());
            if !hits.is_empty() {
                self.guarded(&who, &hits).await;
                if worst(&hits) == Some(Act::Block) {
                    return Err(Fail::new(
                        StatusCode::FORBIDDEN,
                        "guardrail_blocked",
                        format!("policy {}'s guardrails block this answer: {}", who.policy, fb_agents::guardrails::words(&hits)),
                    ));
                }
                if hits.iter().any(|h| h.act == Act::Redact) {
                    bytes = answer.to_string().into_bytes();
                }
            }
        }
        Ok((status, headers, Body::from(bytes)).into_response())
    }
}

/// A stream's usage so far, and its call to record when it ends.
struct Metered {
    sse: Sse,
    call: Option<Call>,
    failed: Option<String>,
    /// Output guardrails, read over the whole answer when it ends.
    guard: Option<(Guardrails, Spender)>,
}

/// Records the call when the stream is dropped: done, broken, or the client gone.
struct MeterDrop(Arc<Mutex<Metered>>);

impl Drop for MeterDrop {
    fn drop(&mut self) {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(call) = m.call.take() {
            let usage = m.sse.usage.clone();
            let failed = m.failed.take().or_else(|| m.sse.failed.take());
            let gw = call.g.clone();
            let guard = m.guard.take();
            let text = m.sse.text.take();
            tokio::spawn(async move {
                call.finish(usage, failed).await;
                if let (Some((g, who)), Some(mut text)) = (guard, text) {
                    // a stream went out as it came: what would be redacted or blocked holds the run instead
                    let hits: Vec<Hit> = g
                        .apply(&mut text, Dir::Output, false)
                        .into_iter()
                        .map(|mut h| {
                            if matches!(h.act, Act::Redact | Act::Block) {
                                h.act = Act::Hold;
                            }
                            h
                        })
                        .collect();
                    gw.guarded(&who, &hits).await;
                }
            });
        }
    }
}

/// A body stream that records its call when it is dropped.
struct Guarded<S> {
    inner: std::pin::Pin<Box<S>>,
    _meter: MeterDrop,
}

impl<S: futures_util::Stream + Send> futures_util::Stream for Guarded<S> {
    type Item = S::Item;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<S::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

/// `GET /llm/v1/models`: the models the caller may name: each priced model on each connection of its format (the
/// policy's `models` applied), and each connection, for models without a price.
async fn models(State(g): State<Gateway>, h: HeaderMap) -> Response {
    let out = async {
        let agents = g.agents().ok_or_else(|| Fail::not_found("agents are off"))?;
        let token = token_of(&h).ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "send a run's or an agent's token"))?;
        let who = agents.spender(&token).await?;
        let prices = g.list_prices().await?;
        let mut data = vec![];
        let mut conns = vec![];
        for c in g.connections().list().await? {
            let (Some(name), Some(kind)) = (c["name"].as_str(), c["kind"].as_str()) else { continue };
            let format = match kind {
                "anthropic" => "anthropic",
                "openai" | "openai_compatible" => "openai",
                _ => continue,
            };
            conns.push(json!({ "connection": name, "kind": kind, "format": format, "routes": if format == "openai" { json!(["chat/completions", "responses"]) } else { json!(["messages"]) } }));
            for p in prices["prices"].as_array().into_iter().flatten() {
                let Some(m) = p["model"].as_str() else { continue };
                let fits = if format == "anthropic" { m.starts_with("claude-") } else { !m.starts_with("claude-") };
                if fits && who.rules.allows_model(name, m) {
                    data.push(json!({ "id": format!("{name}/{m}"), "object": "model", "type": "model", "connection": name, "format": format, "price": p }));
                }
            }
        }
        Ok::<_, Fail>(json!({ "object": "list", "data": data, "connections": conns, "policy_models": who.rules.models }))
    }
    .await;
    match out {
        Ok(v) => Json(v).into_response(),
        Err(e) => refusal(Format::OpenAi, e),
    }
}

/// The `n` vectors of an OpenAI embeddings answer (`data[].embedding`, put in `index` order).
fn embeddings_of(text: &str, n: usize) -> Result<Vec<Vec<f32>>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("the answer isn't JSON: {e}"))?;
    let mut data: Vec<(u64, Vec<f32>)> = vec![];
    for (i, d) in v["data"].as_array().ok_or("the answer has no data")?.iter().enumerate() {
        let e = d["embedding"].as_array().ok_or("an item of data has no embedding (ask for floats, not base64)")?;
        let e: Option<Vec<f32>> = e.iter().map(|x| x.as_f64().map(|f| f as f32)).collect();
        data.push((d["index"].as_u64().unwrap_or(i as u64), e.ok_or("an embedding holds something other than numbers")?));
    }
    if data.len() != n {
        return Err(format!("{n} inputs were sent and {} embeddings came back", data.len()));
    }
    data.sort_by_key(|(i, _)| *i);
    Ok(data.into_iter().map(|(_, e)| e).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_come_back_in_order() {
        let t = r#"{"data": [{"index": 1, "embedding": [0.5, 1]}, {"index": 0, "embedding": [1, 0]}]}"#;
        assert_eq!(embeddings_of(t, 2).unwrap(), vec![vec![1.0, 0.0], vec![0.5, 1.0]]);
        assert!(embeddings_of(t, 3).is_err());
        assert!(embeddings_of(r#"{"data": [{"embedding": "AAAA"}]}"#, 1).is_err());
        assert_eq!(endpoint_for("http://x/compat/v1", "embeddings"), "http://x/compat/v1/embeddings");
        assert_eq!(endpoint_for("https://api.openai.com", "embeddings"), "https://api.openai.com/v1/embeddings");
    }

    #[test]
    fn endpoints() {
        assert_eq!(endpoint("https://api.anthropic.com", Format::Anthropic), "https://api.anthropic.com/v1/messages");
        assert_eq!(endpoint("https://api.openai.com/", Format::OpenAi), "https://api.openai.com/v1/chat/completions");
        assert_eq!(endpoint("https://openrouter.ai/api/v1", Format::OpenAi), "https://openrouter.ai/api/v1/chat/completions");
        assert_eq!(endpoint("http://localhost:11434/v1", Format::OpenAi), "http://localhost:11434/v1/chat/completions");
        assert_eq!(endpoint("http://x/api", Format::OpenAi), "http://x/api/v1/chat/completions");
    }

    #[test]
    fn anthropic_streams_are_metered() {
        let mut s = Sse::new(Format::Anthropic);
        let text = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-haiku-5-5\",\"usage\":{\"input_tokens\":12,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":30}}\n\n";
        // in uneven chunks, as the network gives them
        for c in text.as_bytes().chunks(7) {
            s.feed(c);
        }
        assert_eq!(s.usage.input, Some(12));
        assert_eq!(s.usage.cache_read, 100);
        assert_eq!(s.usage.output, Some(30));
        assert_eq!(s.usage.input_total(), 112);
        assert_eq!(s.usage.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn openai_answers_are_metered() {
        let mut u = Usage::default();
        u.read(Format::OpenAi, &json!({ "model": "gpt-x", "usage": { "prompt_tokens": 100, "completion_tokens": 20, "prompt_tokens_details": { "cached_tokens": 40 } } }));
        assert_eq!((u.input, u.cache_read, u.output), (Some(60), 40, Some(20)));
        let mut s = Sse::new(Format::OpenAi);
        s.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}],\"usage\":null}\r\n\r\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\ndata: [DONE]\n\n");
        assert_eq!((s.usage.input, s.usage.output), (Some(5), Some(7)));
        let none = Usage::default();
        assert!(!none.metered());
        let p = Price { input: 1_000_000, output: 2_000_000, cached_input: Some(100_000) };
        let u = Usage { input: Some(1000), cache_write: 400, cache_read: 1000, output: Some(500), ..Default::default() };
        assert_eq!(u.cost(&p), 1500 + 1000 + 100);
    }

    #[test]
    fn responses_usage() {
        // the prompt-caching guide's example: 12000 in, 4000 read, 3000 30-minute and 4000 12-hour writes
        let mut u = Usage::default();
        u.read(
            Format::Responses,
            &json!({ "id": "resp_1", "object": "response", "status": "completed", "model": "gpt-x", "usage": {
                "input_tokens": 12000,
                "input_tokens_details": { "cached_tokens": 4000, "cache_write_tokens": 7000, "cache_write_tokens_details": { "ttl_30m_tokens": 3000, "ttl_12h_tokens": 4000 } },
                "output_tokens": 0, "output_tokens_details": { "reasoning_tokens": 0 } } }),
        );
        assert_eq!((u.input, u.cache_read, u.cache_write, u.cache_write_long), (Some(1000), 4000, 3000, 4000));
        assert_eq!(u.input_total(), 12000);
        let p = Price { input: 1_000_000, output: 2_000_000, cached_input: Some(100_000) };
        // 1000 + 3000*1.25 + 4000*2.5 = 14750 input-priced tokens, 4000 read at 0.1
        assert_eq!(u.cost(&p), 14_750 + 400);
        assert_eq!(u.response_id.as_deref(), Some("resp_1"));
        // no breakdown: every write is a 30-minute write
        let mut u = Usage::default();
        u.read(Format::Responses, &json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 100, "input_tokens_details": { "cached_tokens": 10, "cache_write_tokens": 20 }, "output_tokens": 5 } } }));
        assert_eq!((u.input, u.cache_read, u.cache_write, u.output), (Some(70), 10, 20, Some(5)));
        // created and in_progress carry no usage
        let mut u = Usage::default();
        u.read(Format::Responses, &json!({ "type": "response.created", "response": { "status": "in_progress", "usage": null } }));
        assert!(!u.metered());
        // Chat Completions' cache writes are counted too
        let mut u = Usage::default();
        u.read(Format::OpenAi, &json!({ "usage": { "prompt_tokens": 100, "completion_tokens": 1, "prompt_tokens_details": { "cached_tokens": 30, "cache_write_tokens": 50 } } }));
        assert_eq!((u.input, u.cache_read, u.cache_write), (Some(20), 30, 50));
    }

    #[test]
    fn responses_streams() {
        let mut s = Sse::new(Format::Responses);
        s.text = Some(String::new());
        let text = "event: response.created\ndata: {\"type\":\"response.created\",\"sequence_number\":0,\"response\":{\"id\":\"resp_1\",\"status\":\"in_progress\",\"usage\":null}}\n\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":1,\"delta\":\"Approve \"}\n\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":2,\"delta\":\"claim c1.\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"sequence_number\":3,\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-x\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"Approve claim c1.\"}]}],\"usage\":{\"input_tokens\":1200,\"input_tokens_details\":{\"cached_tokens\":200},\"output_tokens\":9}}}\n\n";
        for c in text.as_bytes().chunks(11) {
            s.feed(c);
        }
        assert_eq!((s.usage.input, s.usage.cache_read, s.usage.output), (Some(1000), 200, Some(9)));
        assert_eq!(s.text.as_deref(), Some("Approve claim c1."), "the terminal event's text isn't read twice");
        assert!(s.failed.is_none());
        let mut f = Sse::new(Format::Responses);
        f.feed(b"data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"boom\"},\"usage\":null}}\n\n");
        assert_eq!(f.failed.as_deref(), Some("boom"));
        // a terminal event over 1 MB: its usage is read from the line's tail
        let mut h = Sse::new(Format::Responses);
        let long = "x".repeat(1_500_000);
        let line = format!("data: {{\"type\":\"response.completed\",\"response\":{{\"output\":[{{\"type\":\"message\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{long}\"}}]}}],\"usage\":{{\"input_tokens\":50,\"input_tokens_details\":{{\"cached_tokens\":0}},\"output_tokens\":400000}}}}}}\n\n");
        for c in line.as_bytes().chunks(65_536) {
            h.feed(c);
        }
        assert_eq!((h.usage.input, h.usage.output), (Some(50), Some(400_000)));
    }

    #[test]
    fn responses_requests() {
        let mut ok = json!({ "model": "m", "input": "hi", "tools": [{ "type": "function", "name": "f" }, { "type": "namespace", "tools": [{ "type": "function", "name": "g" }] }] });
        responses_policy(None, &mut ok).unwrap();
        assert_eq!(ok["store"], false);
        let code = |mut b: Value, allow: Option<&[String]>| responses_policy(allow, &mut b).unwrap_err().code;
        assert_eq!(code(json!({ "previous_response_id": "resp_1" }), None), "responses_state");
        assert_eq!(code(json!({ "conversation": "conv_1" }), None), "responses_state");
        assert_eq!(code(json!({ "background": true }), None), "responses_background");
        assert_eq!(code(json!({ "store": true }), None), "responses_store");
        assert_eq!(code(json!({ "prompt": { "id": "p" } }), None), "responses_prompt");
        assert_eq!(code(json!({ "tools": [{ "type": "web_search" }] }), None), "tool_not_allowed");
        assert_eq!(code(json!({ "tools": [{ "type": "mcp", "server_url": "https://x" }] }), None), "tool_not_allowed");
        assert_eq!(code(json!({ "tools": [{ "type": "namespace", "tools": [{ "type": "code_interpreter" }] }] }), None), "tool_not_allowed");
        assert_eq!(code(json!({ "tools": [{ "type": "shell", "environment": { "type": "local" } }] }), None), "tool_not_allowed");
        assert_eq!(code(json!({ "tools": [{ "name": "untyped" }] }), None), "bad_request");
        let allow = vec!["function".to_string(), "web_search".to_string()];
        responses_policy(Some(&allow), &mut json!({ "tools": [{ "type": "web_search" }, { "type": "function", "name": "f" }] })).unwrap();
        responses_policy(None, &mut json!({ "tools": [{ "type": "tool_search", "execution": "client" }] })).unwrap();
        assert_eq!(code(json!({ "tools": [{ "type": "tool_search" }] }), None), "tool_not_allowed");
        assert!(chat_policy(None, &json!({ "web_search_options": {} })).is_err());
        assert!(chat_policy(Some(&allow), &json!({ "web_search_options": {} })).is_ok());
        assert!(chat_policy(None, &json!({ "messages": [] })).is_ok());
    }
}
