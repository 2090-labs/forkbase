//! MCP at `/mcp`: Streamable HTTP, stateless (each POST is one JSON-RPC message, answered with JSON; no sessions, no
//! server-sent events). Every request needs a bearer token: an OAuth access token (`fbm_`, see `oauth.rs`) or an
//! agent's own `fba_` token. Either way the client **works as one agent**: it reads and writes in its runs' worlds,
//! and its changes reach the data only as that agent's merge policy allows or a person approves. No tool approves,
//! rejects or undoes; that stays with people (the dashboard, the approval links).
//!
//! Tools: `describe_schema`; runs (`start_run`, `run_sql`, `run_changes`, `propose_run`, `discard_run`, `list_runs`,
//! `get_run`); with the `jobs` scope, functions and jobs (`list_functions`, `invoke_function`, `get_job`,
//! `list_jobs`).

use crate::App;
use crate::oauth::{self, Granted};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use fb_agents::Who;
use serde_json::{Value, json};

/// The protocol versions this server speaks, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Forkbase: you work as one agent. Every change happens in a run: `start_run` with your \
intent makes a world (a private copy of the data); `run_sql` reads and writes there; `run_changes` shows the rows you \
changed; `propose_run` asks to merge them. The agent's merge policy decides: `merged` (done), `held` (a person \
reviews it: stop and tell the user, don't retry or work around it) or `conflict` (the data changed underneath: start a \
new run). `discard_run` drops a world you don't want. Read the schema first with `describe_schema`.";

pub fn router(app: App) -> Router {
    Router::new()
        .route("/mcp", post(handle).get(no_stream).delete(no_stream))
        .layer(axum::middleware::from_fn(oauth::open_cors))
        .with_state(app)
}

/// No server-sent stream and no sessions: this server only answers POSTs.
async fn no_stream() -> Response {
    let mut r = (StatusCode::METHOD_NOT_ALLOWED, "this MCP server answers POSTs only (stateless)").into_response();
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
    r
}

/// 401 with where to find the authorization server (RFC 9728 section 5.1), so a client can start OAuth.
fn unauthorized(app: &App, error: Option<&str>, message: &str) -> Response {
    let meta = format!("{}/.well-known/oauth-protected-resource/mcp", oauth::issuer(app));
    let challenge = match error {
        Some(e) => format!("Bearer error=\"{e}\", error_description=\"{message}\", resource_metadata=\"{meta}\""),
        None => format!("Bearer resource_metadata=\"{meta}\""),
    };
    let mut r = (StatusCode::UNAUTHORIZED, Json(json!({ "error": error.unwrap_or("unauthorized"), "error_description": message }))).into_response();
    if let Ok(v) = HeaderValue::from_str(&challenge) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    r
}

/// Who the bearer token makes the caller, or the response that says why not.
async fn caller(app: &App, h: &HeaderMap) -> Result<Granted, Response> {
    let token = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        return Err(unauthorized(app, None, "sign in: this server uses OAuth (or an agent's fba_ token)"));
    };
    if token.starts_with("fbm_") {
        return match oauth::granted(app, token).await {
            Ok(Some(g)) => Ok(g),
            Ok(None) => Err(unauthorized(app, Some("invalid_token"), "the access token is not valid or expired")),
            Err(e) => Err(e.into_response()),
        };
    }
    if token.starts_with("fba_") {
        let Some(agents) = &app.agents else {
            return Err(unauthorized(app, Some("invalid_token"), "agents are off on this server"));
        };
        return match agents.who(h).await {
            Ok(Who::Agent(a)) => Ok(Granted { agent: a.name, scopes: vec!["agent".into()], grant: None }),
            _ => Err(unauthorized(app, Some("invalid_token"), "the agent token is not valid")),
        };
    }
    Err(unauthorized(
        app,
        Some("invalid_token"),
        "MCP clients work as an agent: connect with OAuth, or send an agent's fba_ token (not an API key)",
    ))
}

async fn handle(State(app): State<App>, h: HeaderMap, b: axum::body::Bytes) -> Response {
    let who = match caller(&app, &h).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let msg: Value = match serde_json::from_slice(&b) {
        Ok(v) => v,
        Err(e) => return Json(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))).into_response(),
    };
    match msg {
        Value::Array(list) => {
            let mut out = vec![];
            for m in list {
                if let Some(r) = one(&app, &who, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() }
        }
        m => match one(&app, &who, m).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// One message: its response, or None for a notification (or a response the client sent).
async fn one(app: &App, who: &Granted, m: Value) -> Option<Value> {
    let id = m.get("id").cloned();
    let method = m["method"].as_str().unwrap_or_default().to_string();
    let Some(id) = id else { return None };
    if method.is_empty() {
        return if m.get("result").is_some() || m.get("error").is_some() { None } else { Some(rpc_error(id, -32600, "invalid request")) };
    }
    let p = &m["params"];
    Some(match method.as_str() {
        "initialize" => {
            let asked = p["protocolVersion"].as_str().unwrap_or_default();
            let version = VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(VERSIONS[0]);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "forkbase", "title": "Forkbase", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": format!("{INSTRUCTIONS} You work as agent `{}`.", who.agent),
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, json!({ "tools": tools(who) })),
        "tools/call" => {
            let name = p["name"].as_str().unwrap_or_default();
            let args = if p["arguments"].is_object() { p["arguments"].clone() } else { json!({}) };
            if !tools(who).iter().any(|t| t["name"] == name) {
                return Some(rpc_error(id, -32602, &format!("no tool {name}")));
            }
            let t = std::time::Instant::now();
            // what the tool records in a run's ledger is marked as coming through MCP
            let (ok, value) = match fb_observe::via("mcp", call(app, who, name, &args)).await {
                Ok(v) => (true, v),
                Err(e) => (false, e),
            };
            // reads of a run record nothing themselves: the ledger notes them as tool calls
            if ok
                && matches!(name, "run_changes" | "get_run")
                && let (Some(run), Some(agents)) = (args["run"].as_str(), app.agents.as_ref())
            {
                agents.observe().record(
                    run,
                    "tool",
                    ok,
                    Some(t.elapsed()),
                    Some(&format!("agent:{}", who.agent)),
                    format!("{name} over MCP"),
                    json!({ "tool": name, "via": "mcp" }),
                );
            }
            let text = if ok { serde_json::to_string_pretty(&value).unwrap_or_default() } else { value["message"].as_str().unwrap_or("failed").to_string() };
            let mut result = json!({ "content": [{ "type": "text", "text": text }], "isError": !ok });
            if ok && value.is_object() {
                result["structuredContent"] = value;
            }
            rpc_ok(id, result)
        }
        "resources/list" => rpc_ok(id, json!({ "resources": [] })),
        "prompts/list" => rpc_ok(id, json!({ "prompts": [] })),
        _ => rpc_error(id, -32601, &format!("no method {method}")),
    })
}

fn tool(name: &str, title: &str, description: &str, props: Value, required: &[&str], read_only: bool) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": { "type": "object", "properties": props, "required": required, "additionalProperties": false },
        "annotations": { "title": title, "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false },
    })
}

/// The tools this caller's scopes allow.
fn tools(who: &Granted) -> Vec<Value> {
    let run = json!({ "type": "string", "description": "the run's id (run_...)" });
    let mut list = vec![
        tool("describe_schema", "Describe the schema", "The app's tables: columns, types, primary and foreign keys.", json!({}), &[], true),
        tool(
            "start_run",
            "Start a run",
            "Opens a run: a world of its own (a copy-on-write fork of the data) where you read and write. Nothing \
             reaches the data until you propose it. Returns the run's id, and a database_url any Postgres driver can \
             connect to for bulk work in the same world.",
            json!({
                "intent": { "type": "string", "description": "what you are going to do, in a sentence (shown to reviewers)" },
                "ttl_seconds": { "type": "integer", "description": "how long the world lives (default and maximum: the server's)" },
            }),
            &["intent"],
            false,
        ),
        tool(
            "run_sql",
            "Run SQL in a run",
            "Runs one SQL statement in the run's world (Postgres SQL): reads see your own writes; nothing reaches the \
             data until propose_run.",
            json!({
                "run": run,
                "sql": { "type": "string" },
                "params": { "type": "array", "description": "values for $1, $2, ...", "items": {} },
            }),
            &["run", "sql"],
            false,
        ),
        tool(
            "run_changes",
            "Show a run's changes",
            "The rows the run inserted, updated and deleted, against the data it forked from.",
            json!({ "run": run, "limit": { "type": "integer", "description": "rows per table (default 200)" } }),
            &["run"],
            true,
        ),
        tool(
            "propose_run",
            "Propose a run's changes",
            "Asks to merge the run's changes. status `merged`: done. `held`: a person must review them; stop and tell \
             the user, don't retry or work around it. `conflict`: the data changed underneath; start a new run.",
            json!({ "run": run }),
            &["run"],
            false,
        ),
        tool("discard_run", "Discard a run", "Drops an open run's world and everything in it.", json!({ "run": run }), &["run"], false),
        tool(
            "list_runs",
            "List runs",
            "Your runs, newest first.",
            json!({
                "status": { "type": "string", "enum": ["open", "held", "merged", "rejected", "conflict", "discarded", "expired", "undone"] },
                "limit": { "type": "integer" },
            }),
            &[],
            true,
        ),
        tool("get_run", "Get a run", "A run: its status, intent, policy and outcome.", json!({ "run": run }), &["run"], true),
    ];
    if who.has("jobs") {
        list.extend([
            tool("list_functions", "List functions", "Your functions: those deployed with your agent (TypeScript, JavaScript, Python). Their jobs work in your worlds, under your policy.", json!({}), &[], true),
            tool(
                "invoke_function",
                "Start a job",
                "Starts a job of a function with a payload, now or after a delay; with wait_s, waits (up to 60 s) for it \
                 to end and returns its result.",
                json!({
                    "name": { "type": "string" },
                    "payload": { "description": "the job's input (JSON)" },
                    "delay_s": { "type": "integer" },
                    "idempotency_key": { "type": "string", "description": "a repeat with the same key returns the first job" },
                    "wait_s": { "type": "integer", "description": "seconds to wait for the job to end, up to 60" },
                }),
                &["name"],
                false,
            ),
            tool("get_job", "Get a job", "A job: its status, result or error, each attempt's output, its steps.", json!({ "id": { "type": "string" } }), &["id"], true),
            tool(
                "list_jobs",
                "List jobs",
                "A function's jobs, newest first.",
                json!({
                    "function": { "type": "string", "description": "one of your functions" },
                    "status": { "type": "string", "enum": ["queued", "running", "succeeded", "failed", "canceled"] },
                    "limit": { "type": "integer" },
                }),
                &["function"],
                true,
            ),
        ]);
    }
    list
}

/// An error as a tool result: `{"message", "code", ...}`.
fn failed(code: &str, message: impl Into<String>, extra: Option<Value>) -> Value {
    let mut v = json!({ "code": code, "message": message.into() });
    if let Some(x) = extra {
        v["detail"] = x;
    }
    v
}

fn from_agents(e: fb_agents::Fail) -> Value {
    failed(e.code, e.message, e.extra)
}

fn run_arg(args: &Value) -> Result<String, Value> {
    args["run"].as_str().map(String::from).ok_or_else(|| failed("bad_request", "run: the run's id", None))
}

async fn call(app: &App, who: &Granted, name: &str, args: &Value) -> Result<Value, Value> {
    if name == "describe_schema" {
        return crate::studio::tables_json(app).await.map_err(|e| failed(e.code, e.message, None));
    }
    if let Some(r) = jobs_tool(app, who, name, args).await {
        return r;
    }
    let agents = app.agents.as_ref().ok_or_else(|| failed("agents_off", "agents are off on this server (no chronos engine)", None))?;
    let me = agents.as_agent(&who.agent).await.map_err(from_agents)?;
    match name {
        "start_run" => {
            let intent = args["intent"].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| failed("bad_request", "intent: what you are going to do", None))?;
            let mut req = json!({ "intent": intent, "meta": { "via": "mcp", "grant": who.grant } });
            if let Some(t) = args["ttl_seconds"].as_u64() {
                req["ttl_seconds"] = json!(t);
            }
            let mut v = agents.create_run(&me, &req).await.map_err(from_agents)?;
            // the run's own token isn't needed here: the tools act as the agent; database_url carries what a driver needs
            if let Some(o) = v.as_object_mut() {
                o.remove("token");
            }
            Ok(v)
        }
        "run_sql" => {
            let run = run_arg(args)?;
            let sql = args["sql"].as_str().ok_or_else(|| failed("bad_request", "sql: one statement", None))?;
            let req = json!({ "sql": sql, "params": args.get("params").cloned().unwrap_or(json!([])) });
            agents.run_sql(&me, &run, &req).await.map_err(from_agents)
        }
        "run_changes" => {
            let limit = args["limit"].as_u64().unwrap_or(200).min(1000);
            agents.changes(&me, &run_arg(args)?, limit, None).await.map_err(from_agents)
        }
        "propose_run" => match agents.propose(&me, &run_arg(args)?).await {
            Ok((_, v)) => Ok(v),
            Err(e) if e.status == StatusCode::CONFLICT => {
                let mut v = json!({ "status": "conflict", "message": e.message });
                if let Some(x) = e.extra {
                    v["detail"] = x;
                }
                Ok(v)
            }
            Err(e) => Err(from_agents(e)),
        },
        "discard_run" => agents.discard(&me, &run_arg(args)?).await.map_err(from_agents),
        "list_runs" => {
            let limit = args["limit"].as_i64().unwrap_or(50).clamp(1, 200);
            agents.list_runs(&me, args["status"].as_str(), limit).await.map_err(from_agents)
        }
        "get_run" => {
            let r = agents.run_for(&me, &run_arg(args)?).await.map_err(from_agents)?;
            Ok(agents.show(&r))
        }
        _ => Err(failed("bad_request", format!("no tool {name}"), None)),
    }
}

/// The `jobs` tools (checked against the scope in `tools`), or None for another tool.
async fn jobs_tool(app: &App, who: &Granted, name: &str, args: &Value) -> Option<Result<Value, Value>> {
    let jf = |e: fb_jobs::Fail| failed(e.code, e.message, e.extra);
    // A client works as its agent: it sees and starts only functions deployed with that agent (whose jobs run in that
    // agent's worlds, under its policy), never another agent's or an agent-less one.
    let own = |n: &str| {
        let n = n.to_string();
        async move {
            match app.jobs.function(&n).await {
                Ok(f) if f.agent.as_deref() == Some(who.agent.as_str()) => Ok(f.name),
                Ok(_) | Err(_) => Err(failed("not_found", format!("no function {n} of agent {}", who.agent), None)),
            }
        }
    };
    Some(match name {
        "list_functions" => app.jobs.list_functions().await.map_err(jf).map(|mut v| {
            if let Some(list) = v["functions"].as_array_mut() {
                list.retain(|f| f["agent"].as_str() == Some(who.agent.as_str()));
            }
            v
        }),
        "invoke_function" => {
            let Some(f) = args["name"].as_str() else { return Some(Err(failed("bad_request", "name: the function's name", None))) };
            if let Err(e) = own(f).await {
                return Some(Err(e));
            }
            let wait = args["wait_s"].as_u64().unwrap_or(0);
            app.jobs.invoke(f, args, wait).await.map(|(_, j)| j).map_err(jf)
        }
        "get_job" => {
            let Some(id) = args["id"].as_str() else { return Some(Err(failed("bad_request", "id: the job's id", None))) };
            match app.jobs.job(id).await {
                Ok(j) => match own(j["function"].as_str().unwrap_or_default()).await {
                    Ok(_) => Ok(j),
                    Err(_) => Err(failed("not_found", format!("no job {id}"), None)),
                },
                Err(e) => Err(jf(e)),
            }
        }
        "list_jobs" => {
            let limit = args["limit"].as_i64().unwrap_or(50).clamp(1, 200);
            let Some(f) = args["function"].as_str() else {
                return Some(Err(failed("bad_request", "function: one of your functions (list_functions)", None)));
            };
            if let Err(e) = own(f).await {
                return Some(Err(e));
            }
            app.jobs.list_jobs(Some(f), args["status"].as_str(), None, limit).await.map_err(jf)
        }
        _ => return None,
    })
}
