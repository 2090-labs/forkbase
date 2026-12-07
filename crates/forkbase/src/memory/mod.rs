//! Agent memory (`/memory/v1`): facts an agent keeps ("Alice is vegetarian"), finds again in later sessions, corrects
//! and forgets. Every memory has a scope of up to four keys (`user_id`, `thread`, `agent`, `app`); a search sees only
//! memories whose scope holds every key it gives. Every change is a version in `memory.versions`, with who made it,
//! so a memory's history can be read, read as it was (`as_of`), and restored.
//!
//! - `POST /memories`: add one (`{content, scope, kind?, source?, tags?, entities?, importance?, embedding?, dedup?}`),
//!   with the near memories of its scope and a suggestion (`add`, `update:<id>`, `duplicate:<id>`).
//! - `POST /search`: the best memories for a `query` (words) and/or `embedding` (meaning), with each one's signals.
//! - `GET /profile`, `GET /memories`: a scope's memories, most important first, or newest first.
//! - `GET, PATCH /memories/{id}`, `POST /memories/{id}/forget`, `POST /memories/{id}/restore`,
//!   `GET /memories/{id}/history`.
//! - `DELETE /users/{user_id}`: erase everything remembered about a person.
//! - `GET, PUT /settings`: the model that embeds memory text, and the embeddings' length.
//!
//! The service key (or a member key) does everything. A signed-in person (their access token) may search, list, read
//! and forget their own memories (scope `user_id` = them), never another's or shared ones. A run's token reads main's
//! memories with its own changes laid over them, and its writes are staged until the run merges (`runs`). An agent's
//! token reads; it writes only inside a run. Both read another agent's memories only when the policy's
//! `[forkbase.memory] read_agents` names it.

pub mod runs;
pub mod store;

use crate::App;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
pub use store::Store;

pub const PREFIX: &str = "/memory/v1";

/// The longest memory, in characters: one self-contained fact, not a document.
const MAX_CONTENT: usize = 2_000;
const MAX_TAGS: usize = 20;
const MAX_ENTITIES: usize = 50;
const MAX_K: u64 = 50;
const MAX_LIST: i64 = 500;
/// API scope keys and the engine's names for them.
const SCOPE: [(&str, &str); 4] = [("user_id", "user_id"), ("thread", "session_id"), ("agent", "agent_id"), ("app", "app_id")];

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/memories"), get(list).post(add))
        .route(&format!("{PREFIX}/memories/{{id}}"), get(read).patch(patch))
        .route(&format!("{PREFIX}/memories/{{id}}/forget"), post(forget))
        .route(&format!("{PREFIX}/memories/{{id}}/restore"), post(restore))
        .route(&format!("{PREFIX}/memories/{{id}}/history"), get(history))
        .route(&format!("{PREFIX}/search"), post(search))
        .route(&format!("{PREFIX}/profile"), get(profile))
        .route(&format!("{PREFIX}/users/{{user}}"), axum::routing::delete(erase))
        .route(&format!("{PREFIX}/settings"), get(settings).put(put_settings))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

pub fn store(app: &App) -> Store {
    Store::new(app.db.clone())
}

/// The table memories go in, in both modes. It is in the `memory` schema, which agents never read (chronos mode: its
/// columns are masked from them like Forkbase's other schemas; postgres mode: only `public` is attached to the engine).
pub async fn prepare(db: &fb_db::Db) -> Result<(), String> {
    Store::new(db.clone()).prepare().await
}

// ---- who is asking ----

/// The service key (or a member), a signed-in person (their user id), an agent's token, or a run's.
enum Who {
    Service(String),
    Person(String),
    Agent { name: String, rules: Box<fb_agents::actions::Rules> },
    Run { id: String, status: String, agent: Option<String>, rules: Box<fb_agents::actions::Rules> },
}

impl Who {
    fn actor(&self) -> String {
        match self {
            Who::Service(s) => s.clone(),
            Who::Person(u) => format!("user:{u}"),
            Who::Agent { name, .. } => format!("agent:{name}"),
            Who::Run { id, .. } => format!("run:{id}"),
        }
    }

    /// The agent's name and policy rules, for an agent's or a run's token.
    fn agent(&self) -> Option<(Option<&str>, &fb_agents::actions::Rules)> {
        match self {
            Who::Agent { name, rules } => Some((Some(name.as_str()), rules)),
            Who::Run { agent, rules, .. } => Some((agent.as_deref(), rules)),
            _ => None,
        }
    }
}

fn from_agents(e: fb_agents::Fail) -> Fail {
    Fail::new(e.status, e.code, e.message)
}

async fn who(app: &App, h: &HeaderMap) -> Res<Who> {
    let bearer = h.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::trim).unwrap_or("");
    let token = bearer.strip_prefix("Bearer ").or_else(|| bearer.strip_prefix("bearer ")).unwrap_or("").trim();
    if token.starts_with("fba_") || token.starts_with("fbr_") {
        let a = app.agents.as_ref().ok_or_else(|| Fail::forbidden("agents are off on this server"))?;
        return match a.who(h).await.map_err(from_agents)? {
            fb_agents::Who::Agent(r) => Ok(Who::Agent { rules: Box::new(a.forkbase_rules_for(r.policy.as_deref())), name: r.name }),
            fb_agents::Who::Run(id) => {
                let info = a.run_info(&id).await.map_err(from_agents)?;
                let rules = a.run_rules(&id).await.map_err(from_agents)?;
                Ok(Who::Run { id, status: info.status, agent: info.agent, rules: Box::new(rules) })
            }
            fb_agents::Who::Service => Ok(Who::Service("service".into())),
        };
    }
    let c = app.auth.caller(h).await?;
    match c.role {
        Role::Service => Ok(Who::Service(c.claims["email"].as_str().or(c.claims["sub"].as_str()).unwrap_or("service").to_string())),
        Role::Authenticated => match c.user_id() {
            Some(u) => Ok(Who::Person(u.to_string())),
            None => Err(Fail::forbidden("this access token names no person")),
        },
        Role::Anon => Err(Fail::unauthorized("memory takes the service_role key, or a signed-in person's access token")),
    }
}

async fn service(app: &App, h: &HeaderMap) -> Res<String> {
    match who(app, h).await? {
        Who::Service(s) => Ok(s),
        Who::Person(_) => Err(Fail::forbidden("this takes the service_role key: a person may search, read and forget their own memories")),
        _ => Err(Fail::forbidden("this takes the service_role key: agents and runs search, read, add, change and forget")),
    }
}

/// The open run a write is staged in, for a run's token; None for the service key. Anyone else is refused.
fn writer(who: &Who) -> Res<Option<&str>> {
    match who {
        Who::Service(_) => Ok(None),
        Who::Run { id, status, .. } if status == "open" => Ok(Some(id)),
        Who::Run { id, status, .. } => Err(Fail::conflict(format!("run {id} is {status}: memory is written in an open run"))),
        Who::Agent { .. } => Err(Fail::forbidden("an agent writes memory inside a run: use the run's token")),
        Who::Person(_) => Err(Fail::forbidden("this takes the service_role key or a run's token")),
    }
}

// ---- requests ----

fn body(b: &Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body is not JSON: {e}")))
}

/// A scope from `{scope: {...}}` or the keys at the top level (a body, or a query string's values), in the engine's
/// names. A person's own id is put in `user_id`, whatever was asked.
fn scope_of(v: &Value, who: &Who) -> Res<Map<String, Value>> {
    let src = if v["scope"].is_object() { &v["scope"] } else { v };
    let mut out = Map::new();
    if let Some(o) = src.as_object() {
        for k in o.keys() {
            if !SCOPE.iter().any(|(api, _)| api == k) && v["scope"].is_object() {
                return Err(Fail::bad(format!("scope.{k}: the scope keys are user_id, thread, agent and app")));
            }
        }
    }
    for (api, engine) in SCOPE {
        match &src[api] {
            Value::Null => {}
            Value::String(s) if !s.trim().is_empty() && s.len() <= 200 => {
                out.insert(engine.into(), json!(s.trim()));
            }
            _ => return Err(Fail::bad(format!("scope.{api}: a string of 1 to 200 characters"))),
        }
    }
    if let Who::Person(u) = who {
        if out.get("user_id").is_some_and(|x| x != u) {
            return Err(Fail::forbidden("a person reads only their own memories"));
        }
        out.insert("user_id".into(), json!(u));
    }
    if let Some((agent, rules)) = who.agent()
        && let Some(a) = out.get("agent_id").and_then(Value::as_str)
        && agent != Some(a)
        && !rules.memory.read_agents.iter().any(|x| x == a)
    {
        return Err(Fail::forbidden(format!("scope.agent {a:?}: the policy's [forkbase.memory] read_agents doesn't name it")));
    }
    Ok(out)
}

fn words_of(v: &Value, what: &str, max: usize) -> Res<Vec<String>> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) if a.len() <= max => a
            .iter()
            .map(|x| x.as_str().filter(|s| !s.trim().is_empty() && s.len() <= 100).map(String::from))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Fail::bad(format!("{what}: words of 1 to 100 characters"))),
        _ => Err(Fail::bad(format!("{what}: a list of at most {max} words"))),
    }
}

fn importance_of(v: &Value) -> Res<Option<f64>> {
    match v {
        Value::Null => Ok(None),
        x => x.as_f64().filter(|f| (0.0..=1.0).contains(f)).map(Some).ok_or_else(|| Fail::bad("importance: a number from 0 to 1")),
    }
}

fn short(v: &Value, what: &str) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= 200 => Ok(Some(s.clone())),
        _ => Err(Fail::bad(format!("{what}: a string of at most 200 characters"))),
    }
}

fn content_of(v: &Value) -> Res<String> {
    let c = v.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| Fail::bad("content: the fact to remember, one sentence"))?;
    if c.chars().count() > MAX_CONTENT {
        return Err(Fail::bad(format!("content: at most {MAX_CONTENT} characters: one fact, not a document")));
    }
    Ok(c.to_string())
}

// ---- settings and embeddings ----

#[derive(Debug, Clone, Default)]
struct Settings {
    model: Option<String>,
    dimension: Option<usize>,
}

async fn settings_of(app: &App) -> Res<Settings> {
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let r = c.query_opt("select model, dimension from memory.settings where id = 'memory'", &[]).await.map_err(Fail::internal)?;
    Ok(r.map(|r| Settings { model: r.get(0), dimension: r.get::<_, Option<i32>>(1).map(|d| d.max(1) as usize) }).unwrap_or_default())
}

async fn save_dimension(app: &App, n: usize) -> Res<()> {
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let n = n as i32;
    let now = now_ms();
    let changed = c
        .execute("update memory.settings set dimension = $1 where id = 'memory' and dimension is null", &[&n])
        .await
        .map_err(Fail::internal)?;
    if changed == 0 {
        let _ = c
            .execute("insert into memory.settings (id, dimension, updated_at) values ('memory', $1, $2)", &[&n, &now])
            .await;
    }
    Ok(())
}

/// The embedding a call sent, checked against the settings' length (the first one sets it).
async fn embedding_of(app: &App, s: &Settings, v: &Value) -> Res<Option<Vec<f32>>> {
    let a = match v {
        Value::Null => return Ok(None),
        Value::Array(a) if !a.is_empty() && a.len() <= 16_000 => a,
        _ => return Err(Fail::bad("embedding: a list of numbers")),
    };
    let e: Vec<f32> = a
        .iter()
        .map(|x| x.as_f64().filter(|f| f.is_finite()).map(|f| f as f32))
        .collect::<Option<_>>()
        .ok_or_else(|| Fail::bad("embedding: numbers only"))?;
    match s.dimension {
        Some(d) if d != e.len() => return Err(Fail::bad(format!("embedding: {d} numbers (memory.settings), not {}", e.len()))),
        None => save_dimension(app, e.len()).await?,
        _ => {}
    }
    if store::normalized(&e).is_none() {
        return Err(Fail::bad("embedding: at least one number that isn't 0"));
    }
    Ok(Some(e))
}

/// `text` embedded by the settings' model, or None without one.
async fn embed(app: &App, s: &Settings, text: &str) -> Res<Option<Vec<f32>>> {
    let Some(model) = &s.model else { return Ok(None) };
    let mut out = app.gateway.embed(model, &[text.to_string()]).await.map_err(|e| Fail::new(e.status, e.code, e.message))?;
    let e = out.pop().ok_or_else(|| Fail::new(StatusCode::BAD_GATEWAY, "embedding_failed", format!("{model} gave no embedding")))?;
    match s.dimension {
        Some(d) if d != e.len() => Err(Fail::new(
            StatusCode::BAD_GATEWAY,
            "embedding_failed",
            format!("{model} gave {} numbers; memory holds {d} (memory.settings)", e.len()),
        )),
        None => {
            save_dimension(app, e.len()).await?;
            Ok(Some(e))
        }
        _ => Ok(Some(e)),
    }
}

// ---- versions ----

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Records a change to memory `id`: its row after the change (None when it is gone).
async fn record(app: &App, id: &str, op: &str, row: Option<&Value>, actor: &str, run: Option<&str>) -> Res<i32> {
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let row = row.map(Value::to_string);
    // two changes to one memory at once: the second takes the next number
    for _ in 0..3 {
        let v: i32 = c
            .query_one("select coalesce(max(version), 0) + 1 from memory.versions where memory_id = $1", &[&id])
            .await
            .map_err(Fail::internal)?
            .get(0);
        let r = c
            .execute(
                "insert into memory.versions (memory_id, version, op, memory, run_id, actor, at) values ($1, $2, $3, cast($4::text as jsonb), $5, $6, $7)",
                &[&id, &v, &op, &row, &run, &actor, &now_ms()],
            )
            .await;
        match r {
            Ok(_) => return Ok(v),
            Err(e) if e.code().map(|c| c.code()) == Some("23505") => continue,
            Err(e) => return Err(Fail::internal(fb_db::sql_words(&e))),
        }
    }
    Err(Fail::conflict(format!("memory {id} is being changed by someone else: try again")))
}

/// A memory as it was at `at` (ms): its last version then. None if it didn't exist then or was deleted.
async fn as_of(app: &App, id: &str, at: i64) -> Res<Option<Value>> {
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let r = c
        .query_opt(
            "select memory::text from memory.versions where memory_id = $1 and at <= $2 order by version desc limit 1",
            &[&id, &at],
        )
        .await
        .map_err(Fail::internal)?;
    Ok(r.and_then(|r| r.get::<_, Option<String>>(0)).and_then(|s| serde_json::from_str(&s).ok()))
}

/// Every memory of a scope as it was at `at`.
async fn all_as_of(app: &App, scope: &Map<String, Value>, at: i64) -> Res<Vec<Value>> {
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let rows = c
        .query(
            "select v.memory::text from memory.versions v \
             join (select memory_id, max(version) as mv from memory.versions where at <= $1 group by memory_id) l \
               on l.memory_id = v.memory_id and l.mv = v.version \
             where v.memory is not null and v.memory->'scope' @> cast($2::text as jsonb)",
            &[&at, &Value::Object(scope.clone()).to_string()],
        )
        .await
        .map_err(Fail::internal)?;
    Ok(rows.iter().filter_map(|r| r.get::<_, Option<String>>(0)).filter_map(|s| serde_json::from_str(&s).ok()).collect())
}

// ---- answers ----

fn status(m: &Value) -> &str {
    m["meta"]["status"].as_str().unwrap_or("active")
}

/// A set's words: the engine keeps `{"a": true}` in rows and gives `["a"]` in searches.
fn keys(v: &Value) -> Vec<Value> {
    match v {
        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
        Value::Array(a) => a.clone(),
        _ => vec![],
    }
}

/// A memory in the engine's shape, as the API gives it.
pub fn present(m: &Value) -> Value {
    let mut scope = Map::new();
    for (api, engine) in SCOPE {
        if let Some(v) = m["scope"].get(engine) {
            scope.insert(api.into(), v.clone());
        }
    }
    let mut out = json!({
        "id": m["id"], "content": m["content"], "scope": scope,
        "kind": m["meta"]["kind"], "source": m["meta"]["source"],
        "tags": keys(&m["tags"]), "entities": keys(&m["entities"]),
        "importance": m["importance"], "status": status(m),
        "created_at": m["created_ms"], "updated_at": m["updated_ms"],
    });
    if let Some(r) = m["meta"].get("reason") {
        out["reason"] = r.clone();
    }
    for k in ["score", "signals"] {
        if let Some(v) = m.get(k) {
            out[k] = v.clone();
        }
    }
    out
}

/// Whether a person may see this memory: it is filed under their user id.
fn theirs(m: &Value, who: &Who) -> bool {
    match who {
        Who::Service(_) => true,
        Who::Person(u) => m["scope"]["user_id"].as_str() == Some(u),
        Who::Agent { name, rules } => runs::readable(m, Some(name), rules),
        Who::Run { agent, rules, .. } => runs::readable(m, agent.as_deref(), rules),
    }
}

/// The run's own changes, for a run's token.
async fn overlay(app: &App, who: &Who) -> Res<Option<runs::Overlay>> {
    match who {
        Who::Run { id, .. } => Ok(Some(runs::Overlay::of(app, id).await?)),
        _ => Ok(None),
    }
}

async fn memory(app: &App, id: &str, who: &Who) -> Res<Value> {
    let st = store(app);
    let m = match overlay(app, who).await? {
        Some(o) => o.get(&st, id).await?,
        None => st.get(id).await?,
    };
    m.filter(|m| theirs(m, who)).ok_or_else(|| Fail::not_found(format!("there is no memory {id:?}")))
}

// ---- metrics ----

static OPS: Mutex<Option<HashMap<(&'static str, &'static str), u64>>> = Mutex::new(None);

fn count(op: &'static str, ok: bool) {
    let mut g = OPS.lock().unwrap_or_else(|p| p.into_inner());
    *g.get_or_insert_with(HashMap::new).entry((op, if ok { "ok" } else { "error" })).or_insert(0) += 1;
}

fn counted<T>(op: &'static str, r: Res<T>) -> Res<T> {
    count(op, r.is_ok());
    r
}

/// `forkbase_memory_ops_total{op, result}` in Prometheus' text format.
pub fn prometheus() -> String {
    let g = OPS.lock().unwrap_or_else(|p| p.into_inner());
    let mut lines: Vec<String> = g
        .iter()
        .flat_map(|m| m.iter())
        .map(|((op, res), n)| format!("forkbase_memory_ops_total{{op=\"{op}\",result=\"{res}\"}} {n}"))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    lines.sort();
    format!("# HELP forkbase_memory_ops_total Memory operations.\n# TYPE forkbase_memory_ops_total counter\n{}\n", lines.join("\n"))
}

// ---- handlers ----

async fn add(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    let who = who(&app, &h).await?;
    counted("add", add_inner(&app, &who, &body(&b)?).await).map(|v| (StatusCode::CREATED, Json(v)).into_response())
}

async fn add_inner(app: &App, who: &Who, v: &Value) -> Res<Value> {
    let run = writer(who)?;
    let actor = who.actor();
    let content = content_of(&v["content"])?;
    let scope = scope_of(v, who)?;
    if scope.is_empty() {
        return Err(Fail::bad("scope: at least one of user_id, thread, agent, app"));
    }
    if let Some((agent, rules)) = who.agent() {
        runs::writable(&scope, agent, rules)?;
        runs::screen(rules, &content)?;
    }
    let s = settings_of(app).await?;
    let mut embedding = embedding_of(app, &s, &v["embedding"]).await?;
    if embedding.is_none() {
        embedding = embed(app, &s, &content).await?;
    }
    let m = store::NewMem {
        content,
        scope,
        kind: short(&v["kind"], "kind")?,
        source: short(&v["source"], "source")?,
        tags: words_of(&v["tags"], "tags", MAX_TAGS)?,
        entities: words_of(&v["entities"], "entities", MAX_ENTITIES)?,
        importance: importance_of(&v["importance"])?,
        embedding,
    };
    let dedup = v["dedup"].as_str().unwrap_or("add");
    let (dry, skip) = match dedup {
        "add" => (false, false),
        "skip" => (false, true),
        "check" => (true, false),
        d => return Err(Fail::bad(format!("dedup {d:?}: add (the default), skip (only if new) or check (write nothing)"))),
    };
    if let Some(run) = run {
        return runs::add(app, run, &actor, m, dedup).await;
    }
    let st = store(app);
    let out = st.add(&m, dry, skip).await?;
    let mut answer = json!({ "written": out["written"], "near": out["near"], "suggestion": out["suggestion"], "memory": null });
    if out["written"] == true {
        let id = out["id"].as_str().unwrap_or_default().to_string();
        let row = st.get(&id).await?;
        let version = record(app, &id, "added", row.as_ref(), &actor, None).await?;
        answer["memory"] = row.as_ref().map(present).unwrap_or(Value::Null);
        answer["version"] = json!(version);
    }
    Ok(answer)
}

async fn search(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let v = body(&b)?;
    counted("search", search_inner(&app, &who, &v).await).map(Json)
}

async fn search_inner(app: &App, who: &Who, v: &Value) -> Res<Value> {
    let scope = scope_of(v, who)?;
    if scope.is_empty() {
        return Err(Fail::bad("scope: at least one of user_id, thread, agent, app"));
    }
    let query = v["query"].as_str().map(str::trim).filter(|q| !q.is_empty()).map(String::from);
    let s = settings_of(app).await?;
    let mut embedding = embedding_of(app, &s, &v["embedding"]).await?;
    if embedding.is_none() && let Some(q) = &query {
        embedding = embed(app, &s, q).await?;
    }
    if query.is_none() && embedding.is_none() {
        return Err(Fail::bad("query (words) or embedding (numbers): what to look for"));
    }
    let k = v["k"].as_u64().unwrap_or(10).clamp(1, MAX_K) as usize;
    let search = store::Search {
        query,
        embedding,
        scope,
        k,
        tags: words_of(&v["tags"], "tags", MAX_TAGS)?,
        entities: words_of(&v["entities"], "entities", MAX_ENTITIES)?,
        kind: short(&v["kind"], "kind")?,
        since_ms: v["since"].as_i64(),
        until_ms: v["until"].as_i64(),
        min_importance: importance_of(&v["min_importance"])?,
        include_forgotten: v["include_forgotten"] == true && !matches!(who, Who::Person(_)),
    };
    let st = store(app);
    let mut hits = match overlay(app, who).await? {
        Some(o) => o.search(&st, &search).await?,
        None => st.search(&search).await?,
    };
    hits.retain(|m| theirs(m, who));
    Ok(json!({ "memories": hits.iter().map(present).collect::<Vec<_>>() }))
}

/// A query string as a JSON object, for `scope_of`.
fn query_json(q: &HashMap<String, String>) -> Value {
    Value::Object(q.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

fn at_of(q: &HashMap<String, String>) -> Res<Option<i64>> {
    match q.get("as_of") {
        None => Ok(None),
        Some(s) => s.parse::<i64>().map(Some).map_err(|_| Fail::bad("as_of: a time in milliseconds since 1970")),
    }
}

async fn profile(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let scope = scope_of(&query_json(&q), &who)?;
    if scope.is_empty() {
        return Err(Fail::bad("user_id, thread, agent or app: whose profile"));
    }
    let limit = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(50i64).clamp(1, MAX_LIST);
    let kind = q.get("kind").map(String::as_str);
    let mut ms: Vec<Value> = match at_of(&q)? {
        Some(at) => all_as_of(&app, &scope, at).await?.into_iter().filter(|m| status(m) == "active").collect(),
        None => {
            let st = store(&app);
            match overlay(&app, &who).await? {
                Some(o) => o.lay(st.profile(&scope, kind, limit + o.len() as i64).await?, false, |m| store::holds(m, &scope)),
                None => st.profile(&scope, kind, limit).await?,
            }
        }
    };
    ms.retain(|m| theirs(m, &who));
    if let Some(k) = kind {
        ms.retain(|m| m["meta"]["kind"].as_str() == Some(k));
    }
    ms.sort_by(|a, b| {
        let i = |m: &Value| m["importance"].as_f64().unwrap_or(0.5);
        i(b).total_cmp(&i(a)).then(b["updated_ms"].as_i64().cmp(&a["updated_ms"].as_i64()))
    });
    ms.truncate(limit as usize);
    count("profile", true);
    Ok(Json(json!({ "memories": ms.iter().map(present).collect::<Vec<_>>() })))
}

async fn list(State(app): State<App>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let scope = scope_of(&query_json(&q), &who)?;
    let limit = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(50i64).clamp(1, MAX_LIST);
    let kind = q.get("kind").map(String::as_str);
    let forgotten = q.get("include_forgotten").is_some_and(|x| x == "true");
    let before = q.get("before").and_then(|x| x.parse::<i64>().ok());
    let ms: Vec<Value> = match at_of(&q)? {
        Some(at) => {
            let mut all: Vec<Value> = all_as_of(&app, &scope, at)
                .await?
                .into_iter()
                .filter(|m| forgotten || status(m) == "active")
                .filter(|m| kind.is_none_or(|k| m["meta"]["kind"].as_str() == Some(k)))
                .filter(|m| before.is_none_or(|b| m["updated_ms"].as_i64().unwrap_or(0) < b))
                .collect();
            all.sort_by(|a, b| b["updated_ms"].as_i64().cmp(&a["updated_ms"].as_i64()));
            all.truncate(limit as usize);
            all
        }
        None => {
            let st = store(&app);
            match overlay(&app, &who).await? {
                Some(o) => {
                    let keep = |m: &Value| {
                        store::holds(m, &scope)
                            && kind.is_none_or(|k| m["meta"]["kind"].as_str() == Some(k))
                            && before.is_none_or(|b| m["updated_ms"].as_i64().unwrap_or(0) < b)
                    };
                    let mut all = o.lay(st.list(&scope, kind, forgotten, before, limit + o.len() as i64).await?, forgotten, keep);
                    all.sort_by(|a, b| b["updated_ms"].as_i64().cmp(&a["updated_ms"].as_i64()));
                    all.truncate(limit as usize);
                    all
                }
                None => st.list(&scope, kind, forgotten, before, limit).await?,
            }
        }
    };
    let ms: Vec<Value> = ms.into_iter().filter(|m| theirs(m, &who)).collect();
    // the next page: memories changed before the last one here
    let next = (ms.len() as i64 == limit).then(|| ms.last().and_then(|m| m["updated_ms"].as_i64())).flatten();
    Ok(Json(json!({ "memories": ms.iter().map(present).collect::<Vec<_>>(), "next": next })))
}

async fn read(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let m = match at_of(&q)? {
        Some(at) => as_of(&app, &id, at).await?.filter(|m| theirs(m, &who)),
        None => memory(&app, &id, &who).await.ok(),
    };
    m.map(|m| Json(present(&m))).ok_or_else(|| Fail::not_found(format!("there is no memory {id:?}")))
}

async fn patch(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let v = body(&b)?;
    counted("update", patch_inner(&app, &who, &id, &v).await).map(Json)
}

async fn patch_inner(app: &App, who: &Who, id: &str, v: &Value) -> Res<Value> {
    let run = writer(who)?;
    let actor = who.actor();
    let before = memory(app, id, who).await?;
    if let Some((agent, rules)) = who.agent() {
        runs::writable(before["scope"].as_object().unwrap_or(&Map::new()), agent, rules)?;
        if let Some(c) = v["content"].as_str() {
            runs::screen(rules, c)?;
        }
    }
    let o = v.as_object().ok_or_else(|| Fail::bad("a JSON object of the fields to change"))?;
    let mut p = Map::new();
    for k in o.keys() {
        if !["content", "embedding", "tags", "entities", "importance", "kind", "source"].contains(&k.as_str()) {
            return Err(Fail::bad(format!("{k}: content, embedding, tags, entities, importance, kind and source can change")));
        }
    }
    let s = settings_of(app).await?;
    if o.contains_key("content") {
        let c = content_of(&v["content"])?;
        p.insert("content".into(), json!(c));
        if !o.contains_key("embedding") && let Some(e) = embed(app, &s, &c).await? {
            p.insert("embedding".into(), json!(e));
        }
    }
    if o.contains_key("embedding") {
        p.insert("embedding".into(), embedding_of(app, &s, &v["embedding"]).await?.map_or(Value::Null, |e| json!(e)));
    }
    for k in ["tags", "entities"] {
        if o.contains_key(k) {
            p.insert(k.into(), json!(words_of(&v[k], k, if k == "tags" { MAX_TAGS } else { MAX_ENTITIES })?));
        }
    }
    if o.contains_key("importance") {
        p.insert("importance".into(), json!(importance_of(&v["importance"])?));
    }
    for k in ["kind", "source"] {
        if o.contains_key(k) {
            p.insert(k.into(), short(&v[k], k)?.map_or(Value::Null, |s| json!(s)));
        }
    }
    if let Some(run) = run {
        return runs::update(app, run, &actor, before, p).await;
    }
    let st = store(app);
    let out = st.update(id, &p).await?;
    let row = st.get(id).await?;
    let version = record(app, id, "updated", row.as_ref(), &actor, None).await?;
    Ok(json!({ "memory": row.as_ref().map(present), "version": version, "vector_dropped": out["vector_dropped"] }))
}

async fn forget(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    let who = who(&app, &h).await?;
    let v = body(&b)?;
    let r = async {
        let run = match &who {
            Who::Person(_) => None,
            w => writer(w)?,
        };
        let before = memory(&app, &id, &who).await?;
        let reason = short(&v["reason"], "reason")?;
        let hard = v["hard"] == true;
        if let Some(run) = run {
            if let Some((agent, rules)) = who.agent() {
                runs::writable(before["scope"].as_object().unwrap_or(&Map::new()), agent, rules)?;
            }
            return runs::forget(&app, run, &who.actor(), before, reason, hard).await;
        }
        let st = store(&app);
        st.forget(&id, reason.as_deref(), hard).await?;
        let row = st.get(&id).await?;
        let version = record(&app, &id, if hard { "deleted" } else { "forgotten" }, row.as_ref(), &who.actor(), None).await?;
        Ok(json!({ "id": id, "forgotten": true, "deleted": hard, "version": version }))
    }
    .await;
    counted("forget", r).map(Json)
}

async fn restore(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    let actor = service(&app, &h).await?;
    let v = body(&b)?;
    let r = async {
        let st = store(&app);
        let now = st.get(&id).await?.ok_or_else(|| {
            Fail::conflict(format!("memory {id:?} was deleted for good (or never was): only a forgotten memory can be restored"))
        })?;
        // to a version: its fields come back; with none, the memory is only made active again
        let mut p = Map::new();
        p.insert("restore".into(), json!(true));
        if let Some(n) = v["version"].as_i64() {
            let c = app.db.conn().await.map_err(Fail::internal)?;
            let n = n as i32;
            let r = c
                .query_opt("select memory::text from memory.versions where memory_id = $1 and version = $2", &[&id, &n])
                .await
                .map_err(Fail::internal)?
                .and_then(|r| r.get::<_, Option<String>>(0))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .ok_or_else(|| Fail::not_found(format!("memory {id} has no version {n} to restore")))?;
            if r["content"] != now["content"] {
                p.insert("content".into(), r["content"].clone());
                if let Some(e) = embed(&app, &settings_of(&app).await?, r["content"].as_str().unwrap_or_default()).await? {
                    p.insert("embedding".into(), json!(e));
                }
            }
            p.insert("tags".into(), json!(keys(&r["tags"])));
            p.insert("entities".into(), json!(keys(&r["entities"])));
            for (k, v) in [("importance", &r["importance"]), ("kind", &r["meta"]["kind"]), ("source", &r["meta"]["source"])] {
                if !v.is_null() {
                    p.insert(k.into(), v.clone());
                }
            }
        }
        st.update(&id, &p).await?;
        let row = st.get(&id).await?;
        let version = record(&app, &id, "restored", row.as_ref(), &actor, None).await?;
        Ok(json!({ "memory": row.as_ref().map(present), "version": version }))
    }
    .await;
    counted("restore", r).map(Json)
}

async fn history(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let limit = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(50i64).clamp(1, MAX_LIST);
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let rows = c
        .query(
            &format!("select version, op, memory::text, run_id, actor, at from memory.versions where memory_id = $1 order by version desc limit {limit}"),
            &[&id],
        )
        .await
        .map_err(Fail::internal)?;
    if rows.is_empty() {
        return Err(Fail::not_found(format!("memory {id:?} has no history")));
    }
    let versions: Vec<Value> = rows
        .iter()
        .map(|r| {
            let m = r.get::<_, Option<String>>(2).and_then(|s| serde_json::from_str::<Value>(&s).ok());
            json!({
                "version": r.get::<_, i32>(0), "op": r.get::<_, String>(1),
                "memory": m.as_ref().map(present), "run": r.get::<_, Option<String>>(3),
                "actor": r.get::<_, Option<String>>(4), "at": r.get::<_, i64>(5),
            })
        })
        .collect();
    Ok(Json(json!({ "id": id, "versions": versions })))
}

async fn erase(State(app): State<App>, h: HeaderMap, Path(user): Path<String>) -> Res<Json<Value>> {
    let actor = service(&app, &h).await?;
    let r = async {
        let memories = store(&app).erase_user(&user).await?;
        let c = app.db.conn().await.map_err(Fail::internal)?;
        let versions = c
            .execute("delete from memory.versions where memory->'scope'->>'user_id' = $1", &[&user])
            .await
            .map_err(Fail::internal)?;
        tracing::info!(memories, versions, by = %actor, "erased a person's memories");
        Ok(json!({ "user_id": user, "memories": memories, "versions": versions }))
    }
    .await;
    counted("erase", r).map(Json)
}

async fn settings(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let s = settings_of(&app).await?;
    Ok(Json(json!({ "model": s.model, "dimension": s.dimension })))
}

async fn put_settings(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Json<Value>> {
    let actor = service(&app, &h).await?;
    let v = body(&b)?;
    let model = match &v["model"] {
        Value::Null => None,
        Value::String(m) if m.contains('/') => Some(m.trim().to_string()),
        _ => return Err(Fail::bad("model: connection/model that embeds memory text (e.g. openai/text-embedding-3-small), or null")),
    };
    let old = settings_of(&app).await?;
    let dimension = match &v["dimension"] {
        Value::Null => old.dimension,
        x => Some(x.as_u64().filter(|d| (1..=16_000).contains(d)).ok_or_else(|| Fail::bad("dimension: 1 to 16000"))? as usize),
    };
    if old.dimension.is_some() && dimension != old.dimension {
        // embeddings of another length can't be compared with the ones kept
        let kept = store(&app).list(&Map::new(), None, true, None, 1).await?;
        if !kept.is_empty() {
            return Err(Fail::conflict(format!(
                "memory already holds embeddings of {} numbers; erase memories before changing the length",
                old.dimension.unwrap_or_default()
            )));
        }
    }
    let c = app.db.conn().await.map_err(Fail::internal)?;
    let d = dimension.map(|d| d as i32);
    let now = now_ms();
    let n = c
        .execute("update memory.settings set model = $1, dimension = $2, updated_at = $3, updated_by = $4 where id = 'memory'", &[&model, &d, &now, &actor])
        .await
        .map_err(Fail::internal)?;
    if n == 0 {
        c.execute(
            "insert into memory.settings (id, model, dimension, updated_at, updated_by) values ('memory', $1, $2, $3, $4)",
            &[&model, &d, &now, &actor],
        )
        .await
        .map_err(Fail::internal)?;
    }
    Ok(Json(json!({ "model": model, "dimension": dimension })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_take_api_names_and_hold_people_to_themselves() {
        let svc = Who::Service("s".into());
        let s = scope_of(&json!({ "scope": { "user_id": "alice", "thread": "t1" } }), &svc).unwrap();
        assert_eq!(Value::Object(s), json!({ "user_id": "alice", "session_id": "t1" }));
        let s = scope_of(&json!({ "agent": "bot", "app": "support" }), &svc).unwrap();
        assert_eq!(Value::Object(s), json!({ "agent_id": "bot", "app_id": "support" }));
        assert!(scope_of(&json!({ "scope": { "tenant": "x" } }), &svc).is_err());
        assert!(scope_of(&json!({ "scope": { "user_id": 3 } }), &svc).is_err());
        let alice = Who::Person("alice".into());
        let s = scope_of(&json!({ "thread": "t1" }), &alice).unwrap();
        assert_eq!(Value::Object(s), json!({ "user_id": "alice", "session_id": "t1" }));
        assert!(scope_of(&json!({ "user_id": "bob" }), &alice).is_err());
    }

    #[test]
    fn memories_are_presented_in_api_names() {
        let m = json!({
            "id": "m1", "content": "Alice is vegetarian", "scope": { "user_id": "alice", "session_id": "t1", "agent_id": "bot" },
            "meta": { "status": "forgotten", "kind": "preference", "reason": "wrong" }, "tags": { "food": true },
            "entities": {}, "importance": 0.7, "created_ms": 1, "updated_ms": 2, "score": 0.03,
        });
        let p = present(&m);
        assert_eq!(p["scope"], json!({ "user_id": "alice", "thread": "t1", "agent": "bot" }));
        assert_eq!((p["status"].as_str(), p["kind"].as_str(), p["reason"].as_str()), (Some("forgotten"), Some("preference"), Some("wrong")));
        assert_eq!(p["tags"], json!(["food"]));
        assert_eq!(p["score"], json!(0.03));
        assert_eq!(present(&json!({ "tags": ["a", "b"], "entities": [] }))["tags"], json!(["a", "b"]));
        assert!(theirs(&m, &Who::Person("alice".into())) && !theirs(&m, &Who::Person("bob".into())));
    }
}
