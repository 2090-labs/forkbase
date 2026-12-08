//! The `/agents/v1` routes.

use crate::{AgentRow, Agents, Fail, Res, Who, now_ms, plain_name};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post, put};
use axum::Router;
use serde_json::{Value, json};
use std::collections::HashMap;

pub fn router(a: Agents) -> Router {
    let p = crate::PREFIX;
    Router::new()
        .route(&format!("{p}/agents"), post(create_agent).get(list_agents))
        .route(&format!("{p}/agents/{{name}}"), delete(disable_agent))
        .route(&format!("{p}/runs"), post(create_run).get(list_runs))
        .route(&format!("{p}/runs/{{id}}"), get(get_run))
        .route(&format!("{p}/runs/{{id}}/sql"), post(run_sql))
        .route(&format!("{p}/runs/{{id}}/changes"), get(changes))
        .route(&format!("{p}/runs/{{id}}/ledger"), get(ledger).post(add_ledger))
        .route(&format!("{p}/runs/{{id}}/snapshot"), get(snapshot))
        .route(&format!("{p}/runs/{{id}}/checkpoints"), get(run_checkpoints).post(checkpoint_run))
        .route(&format!("{p}/runs/{{id}}/restore"), post(restore_run))
        .route(&format!("{p}/threads/{{thread}}"), delete(delete_thread))
        .route(&format!("{p}/threads/{{thread}}/checkpoints"), get(list_checkpoints))
        .route(&format!("{p}/threads/{{thread}}/checkpoints/{{cid}}"), get(get_checkpoint).put(put_checkpoint))
        .route(&format!("{p}/threads/{{thread}}/checkpoints/{{cid}}/writes"), put(put_writes))
        .route(&format!("{p}/conversations/threads"), get(list_conv_threads))
        .route(&format!("{p}/conversations/threads/{{id}}"), get(get_conv_thread).put(put_conv_thread).delete(delete_conv_thread))
        .route(&format!("{p}/conversations/messages"), post(put_conv_messages))
        .route(&format!("{p}/conversations/messages/query"), post(query_conv_messages))
        .route(&format!("{p}/conversations/messages/delete"), post(delete_conv_messages))
        .route(&format!("{p}/compare"), get(compare))
        .route(&format!("{p}/runs/{{id}}/propose"), post(propose))
        .route(&format!("{p}/runs/{{id}}/approve"), post(approve))
        .route(&format!("{p}/runs/{{id}}/reject"), post(reject))
        .route(&format!("{p}/runs/{{id}}/undo"), post(undo))
        .route(&format!("{p}/runs/{{id}}/discard"), post(discard))
        .route(&format!("{p}/runs/{{id}}/usage"), post(import_usage))
        .route(&format!("{p}/approvals/{{token}}"), get(approval_page).post(approval_decide))
        .route(&format!("{p}/webhooks"), post(create_webhook).get(list_webhooks))
        .route(&format!("{p}/webhooks/{{id}}"), delete(delete_webhook))
        .route(&format!("{p}/events"), get(events))
        .route(&format!("{p}/spend"), get(spend))
        .route(&format!("{p}/policies"), get(policies))
        .route(&format!("{p}/policies/check"), post(check_policy))
        .route(&format!("{p}/policies/{{name}}"), put(save_policy).delete(drop_policy))
        .route(&format!("{p}/guardrails"), get(guardrails))
        .route(&format!("{p}/guardrails/hits"), get(guardrail_hits))
        .route(&format!("{p}/guardrails/test"), post(test_guardrails))
        .route(&format!("{p}/guardrails/{{policy}}"), put(save_guardrails))
        .with_state(a)
}

type Out = Result<Response, Fail>;

fn ok(v: Value) -> Out {
    Ok(Json(v).into_response())
}

fn service(who: &Who) -> Res<()> {
    match who {
        Who::Service => Ok(()),
        _ => Err(Fail::forbidden("this needs the service key")),
    }
}

/// A JSON body, or `{}` when there is none.
fn body(b: &axum::body::Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))
}

impl Agents {
    pub(crate) async fn agent_named(&self, name: &str) -> Res<AgentRow> {
        let c = self.db().conn().await?;
        let rows = c.query("select id, name, policy from agents.agents where name = $1 and not disabled", &[&name]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no agent {name}")))?;
        Ok(AgentRow { id: r.get(0), name: r.get(1), policy: r.get(2) })
    }
}

async fn create_agent(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    let name = req["name"].as_str().filter(|n| plain_name(n)).ok_or_else(|| Fail::bad("name: letters, digits and _"))?;
    let policy = req["policy"].as_str().map(String::from);
    if policy.as_deref().is_some_and(|p| !plain_name(p)) {
        return Err(Fail::bad("policy: a merge policy's name"));
    }
    let id = fb_core::id("agt_");
    let token = fb_core::token("fba_");
    let c = a.db().conn().await?;
    c.execute(
        "insert into agents.agents (id, name, token_hash, policy, created_at) values ($1, $2, $3, $4, $5)",
        &[&id, &name, &fb_core::sha256_hex(&token), &policy, &now_ms()],
    )
    .await
    .map_err(|e| match e.as_db_error().map(|d| d.code().code()) {
        Some("23505") => Fail::conflict("exists", format!("an agent named {name} exists")),
        _ => e.into(),
    })?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "name": name, "policy": policy, "token": token }))).into_response())
}

async fn list_agents(State(a): State<Agents>, h: HeaderMap) -> Out {
    service(&a.who(&h).await?)?;
    let c = a.db().conn().await?;
    let rows = c.query("select id, name, policy, disabled, created_at from agents.agents order by created_at", &[]).await?;
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({ "id": r.get::<_, String>(0), "name": r.get::<_, String>(1), "policy": r.get::<_, Option<String>>(2),
                    "disabled": r.get::<_, bool>(3), "created_at": r.get::<_, i64>(4) })
        })
        .collect();
    ok(json!({ "agents": list }))
}

async fn disable_agent(State(a): State<Agents>, h: HeaderMap, Path(name): Path<String>) -> Out {
    service(&a.who(&h).await?)?;
    let c = a.db().conn().await?;
    let n = c.execute("update agents.agents set disabled = true where name = $1", &[&name]).await?;
    if n == 0 {
        return Err(Fail::not_found(format!("no agent {name}")));
    }
    ok(json!({ "name": name, "disabled": true }))
}

async fn create_run(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    let v = a.create_run(&who, &body(&b)?).await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// `GET /runs?status=&limit=&before=`: newest first; a full page answers `next`, the `before` of the page after it.
async fn list_runs(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    let who = a.who(&h).await?;
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
    ok(a.list_runs_before(&who, q.get("status").map(String::as_str), limit, q.get("before").map(String::as_str)).await?)
}

async fn get_run(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    let r = a.run_for(&who, &id).await?;
    let mut v = a.show(&r);
    v["mode"] = json!(a.trial(&r.id).await?.map_or("live".to_string(), |t| t.mode));
    a.put_times(std::slice::from_mut(&mut v)).await?;
    // before the merge: what it queued, as checked when it was held; after: what was sent
    v["actions"] = match r.status.as_str() {
        crate::runs::status::MERGED | crate::runs::status::UNDONE => json!(a.actions_of(&r.id).await?),
        _ => r.outcome.as_ref().map(|o| o["actions"].clone()).filter(|x| x.is_array()).unwrap_or_else(|| json!([])),
    };
    v["usage"] = a.run_spend(&r.id).await?.json();
    ok(v)
}

/// `POST /runs/:id/usage {model, input_tokens, output_tokens, cost_usd?}`: a model call the run made without the model
/// gateway, counted in its spend and budget. Without `cost_usd`, the price table's price for `model`.
async fn import_usage(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    let r = a.run_for(&who, &id).await?;
    if !matches!(r.status.as_str(), crate::runs::status::OPEN | crate::runs::status::HELD) {
        return Err(Fail::conflict("not_open", format!("run {id} is {}", r.status)));
    }
    let v = body(&b)?;
    let model = v["model"].as_str().filter(|m| !m.is_empty() && m.len() <= 200).ok_or_else(|| Fail::bad("model: the model's name"))?;
    let tokens = |k: &str| -> Res<i64> {
        match &v[k] {
            Value::Null => Ok(0),
            x => x.as_i64().filter(|n| (0..=1_000_000_000).contains(n)).ok_or_else(|| Fail::bad(format!("{k}: a number of tokens"))),
        }
    };
    let (input, output) = (tokens("input_tokens")?, tokens("output_tokens")?);
    let cost = match &v["cost_usd"] {
        Value::Null => a.price_of(model).await?.map(|p| p.cost(input, output, 0)),
        x => Some(crate::usage::micros(x.as_f64().filter(|c| (0.0..=1_000_000.0).contains(c)).ok_or_else(|| Fail::bad("cost_usd: a number of dollars"))?)),
    };
    let spend = crate::usage::Spend {
        calls: 1,
        input_tokens: input,
        output_tokens: output,
        cost_micros: cost.unwrap_or(0),
        unmetered: 0,
        unpriced: i64::from(cost.is_none()),
    };
    a.add_spend(Some(&r.id), r.agent_id.as_deref(), &spend).await?;
    let cost_usd = cost.map(crate::usage::usd);
    a.observe().record(
        &r.id,
        "llm",
        true,
        None,
        Some(&who.actor()),
        format!("{model}: {input} in, {output} out{}, reported by the run", cost.map(|c| format!(", {}", crate::usage::dollars(c))).unwrap_or_default()),
        json!({ "model": model, "input_tokens": input, "output_tokens": output, "cost_usd": cost_usd, "cost_micros": cost, "result": "imported" }),
    );
    ok(json!({ "run": r.id, "cost_usd": cost_usd, "usage": a.run_spend(&r.id).await?.json() }))
}

/// `GET /runs/:id/snapshot`: what the run changed (rows with before and after, effects, and for a trial the
/// policy's verdict and its checks), kept when it was proposed.
async fn snapshot(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    let mut v = a.snapshot(&who, &id).await?;
    // what it spent on models, for evals' `max_cost_usd`
    if v.is_object() {
        v["usage"] = a.run_spend(&id).await?.json();
    }
    ok(v)
}

/// `GET /compare?a=<run>&b=<run>&ignore=col,table.col`: two runs' snapshots, row by row.
async fn compare(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    let who = a.who(&h).await?;
    let (Some(x), Some(y)) = (q.get("a"), q.get("b")) else { return Err(Fail::bad("a and b: two run ids")) };
    let ignore: Vec<String> = q.get("ignore").map(|i| i.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    ok(a.compare_runs(&who, x, y, &ignore).await?)
}

async fn run_sql(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.run_sql(&who, &id, &body(&b)?).await?)
}

async fn changes(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let who = a.who(&h).await?;
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(200);
    ok(a.changes(&who, &id, limit, q.get("view").map(String::as_str)).await?)
}

/// `GET /runs/:id/ledger?after=<entry id>&limit=`: the run's steps, oldest first; `?format=jsonl` as JSON lines, one
/// entry each, for export.
async fn ledger(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let who = a.who(&h).await?;
    let limit: i64 = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(1000);
    let entries = a.run_ledger(&who, &id, q.get("after").map(String::as_str), limit).await?;
    if q.get("format").map(String::as_str) == Some("jsonl") {
        let mut out = String::new();
        for e in &entries {
            out.push_str(&serde_json::to_string(e).unwrap_or_default());
            out.push('\n');
        }
        return Ok(([(axum::http::header::CONTENT_TYPE, "application/x-ndjson")], out).into_response());
    }
    // a full page: there may be more after its last entry
    let next = if entries.len() as i64 >= limit.clamp(1, 5000) { entries.last().map(|e| e.id.clone()) } else { None };
    ok(json!({ "run": id, "entries": entries, "next": next }))
}

/// The kinds of entry a client may add to a run's ledger.
const CLIENT_KINDS: [&str; 4] = ["step", "tool", "handoff", "note"];
/// The most entries one `POST /runs/:id/ledger` adds.
const CLIENT_BATCH: usize = 100;

/// One client entry, checked: (kind, ok, duration, summary, detail).
fn client_entry(v: &Value) -> Res<(String, bool, Option<std::time::Duration>, String, Value)> {
    let kind = v["kind"].as_str().filter(|k| CLIENT_KINDS.contains(k)).ok_or_else(|| Fail::bad(format!("kind: one of {}", CLIENT_KINDS.join(", "))))?;
    let summary = v["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| Fail::bad("summary: what happened, in a line"))?;
    let summary: String = summary.chars().take(500).collect();
    let ok = match &v["ok"] {
        Value::Null => true,
        Value::Bool(b) => *b,
        _ => return Err(Fail::bad("ok: true or false")),
    };
    let took = match &v["duration_ms"] {
        Value::Null => None,
        d => Some(std::time::Duration::from_millis(d.as_u64().ok_or_else(|| Fail::bad("duration_ms: milliseconds, 0 or more"))?)),
    };
    let mut detail = match &v["detail"] {
        Value::Null => json!({}),
        d @ Value::Object(_) => d.clone(),
        _ => return Err(Fail::bad("detail: an object")),
    };
    if detail.to_string().len() > 16 * 1024 {
        return Err(Fail::bad("detail: at most 16 KB of JSON"));
    }
    detail["source"] = json!("client");
    if let Some(n) = v["name"].as_str() {
        detail["name"] = json!(n.chars().take(200).collect::<String>());
    }
    Ok((kind.to_string(), ok, took, summary, detail))
}

/// `POST /runs/:id/ledger {kind, summary, ok?, duration_ms?, name?, detail?}` (or `{entries: [...]}`, up to 100):
/// steps a framework took outside Forkbase (a tool in its own code, a handoff, a note), added to the run's ledger as
/// `source: client`. The run's token, its agent's, or the service key.
async fn add_ledger(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    let run = a.run_for(&who, &id).await?;
    let v = body(&b)?;
    let list: Vec<Value> = match &v["entries"] {
        Value::Array(l) => l.clone(),
        Value::Null => vec![v.clone()],
        _ => return Err(Fail::bad("entries: a list of entries")),
    };
    if list.is_empty() || list.len() > CLIENT_BATCH {
        return Err(Fail::bad(format!("entries: 1 to {CLIENT_BATCH}")));
    }
    let checked = list.iter().map(client_entry).collect::<Res<Vec<_>>>()?;
    let actor = match &who {
        Who::Service => "service".to_string(),
        Who::Agent(row) => format!("agent:{}", row.name),
        Who::Run(_) => match a.run_info(&run.id).await?.agent {
            Some(n) => format!("agent:{n}"),
            None => "run".to_string(),
        },
    };
    let n = checked.len();
    for (kind, ok_, took, summary, detail) in checked {
        a.observe().record(&run.id, &kind, ok_, took, Some(&actor), summary, detail);
    }
    Ok((StatusCode::CREATED, Json(json!({ "run": run.id, "recorded": n }))).into_response())
}

async fn checkpoint_run(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    let v = a.checkpoint_run(&who, &id, &body(&b)?).await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn run_checkpoints(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    ok(a.run_checkpoints(&who, &id).await?)
}

async fn restore_run(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.restore_run(&who, &id, &body(&b)?).await?)
}

async fn put_checkpoint(
    State(a): State<Agents>,
    h: HeaderMap,
    Path((thread, cid)): Path<(String, String)>,
    b: axum::body::Bytes,
) -> Out {
    let who = a.who(&h).await?;
    ok(a.put_checkpoint(&who, &thread, &cid, &body(&b)?).await?)
}

async fn put_writes(
    State(a): State<Agents>,
    h: HeaderMap,
    Path((thread, cid)): Path<(String, String)>,
    b: axum::body::Bytes,
) -> Out {
    let who = a.who(&h).await?;
    ok(a.put_writes(&who, &thread, &cid, &body(&b)?).await?)
}

async fn get_checkpoint(
    State(a): State<Agents>,
    h: HeaderMap,
    Path((thread, cid)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Out {
    let who = a.who(&h).await?;
    ok(a.get_checkpoint(&who, &thread, &cid, q.get("ns").map_or("", String::as_str)).await?)
}

async fn list_checkpoints(
    State(a): State<Agents>,
    h: HeaderMap,
    Path(thread): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Out {
    let who = a.who(&h).await?;
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
    ok(a.list_checkpoints(&who, &thread, q.get("ns").map(String::as_str), q.get("before").map(String::as_str), limit).await?)
}

async fn delete_thread(State(a): State<Agents>, h: HeaderMap, Path(thread): Path<String>) -> Out {
    let who = a.who(&h).await?;
    ok(a.delete_thread(&who, &thread).await?)
}

async fn put_conv_thread(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.put_conv_thread(&who, &id, &body(&b)?).await?)
}

async fn get_conv_thread(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    ok(a.get_conv_thread(&who, &id).await?)
}

async fn delete_conv_thread(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    ok(a.delete_conv_thread(&who, &id).await?)
}

async fn list_conv_threads(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    let who = a.who(&h).await?;
    let num = |k: &str, d: i64| q.get(k).and_then(|x| x.parse().ok()).unwrap_or(d);
    let s = |k: &str| q.get(k).map(String::as_str);
    ok(a.list_conv_threads(&who, s("resource_id"), s("order"), s("dir"), num("limit", 100), num("offset", 0)).await?)
}

async fn put_conv_messages(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.put_conv_messages(&who, &body(&b)?).await?)
}

async fn query_conv_messages(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.query_conv_messages(&who, &body(&b)?).await?)
}

async fn delete_conv_messages(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let who = a.who(&h).await?;
    ok(a.delete_conv_messages(&who, &body(&b)?).await?)
}

async fn propose(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    let (status, v) = a.propose(&who, &id).await?;
    Ok((status, Json(v)).into_response())
}

/// Who decided: the dashboard member who made the request (its team gate names them), else the service key.
fn by(h: &HeaderMap) -> String {
    h.get(fb_core::MEMBER_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|m| m["email"].as_str().map(String::from))
        .unwrap_or_else(|| "service".to_string())
}

async fn approve(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    service(&a.who(&h).await?)?;
    ok(a.approve(&id, &by(&h)).await?)
}

async fn reject(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    ok(a.reject(&id, &by(&h), req["reason"].as_str()).await?)
}

async fn undo(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    ok(a.undo(&id, req["skip_changed"] == true, &by(&h)).await?)
}

async fn discard(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let who = a.who(&h).await?;
    ok(a.discard(&who, &id).await?)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn page(title: &str, inner: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=utf-8><meta name=viewport content='width=device-width'>\
         <meta name=referrer content=no-referrer><title>{t}</title><style>body{{font:15px/1.5 system-ui,sans-serif;\
         max-width:48rem;margin:2rem auto;padding:0 1rem;color:#111}}table{{border-collapse:collapse;width:100%;\
         font:13px ui-monospace,monospace}}td,th{{border-bottom:1px solid #ddd;padding:4px 6px;text-align:left;\
         vertical-align:top}}.why{{background:#fff7e0;padding:8px 12px;border-radius:6px}}button{{font:inherit;\
         padding:8px 16px;margin-right:8px;border-radius:6px;border:1px solid #111;cursor:pointer}}\
         .go{{background:#111;color:#fff}}</style></head><body><h1>{t}</h1>{inner}</body></html>",
        t = esc(title)
    );
    let mut r = Html(html).into_response();
    let h = r.headers_mut();
    h.insert("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'".parse().unwrap());
    h.insert("x-frame-options", "DENY".parse().unwrap());
    h.insert("cache-control", "no-store".parse().unwrap());
    r
}

async fn approval_page(State(a): State<Agents>, Path(token): Path<String>) -> Response {
    let shown = async {
        let (id, _) = a.approval_claims(&token).await?;
        let run = a.run(&id).await?;
        let what = esc(run.intent.as_deref().unwrap_or(&run.id));
        if run.status != crate::runs::status::HELD {
            return Ok(page("Nothing to decide", &format!("<p>{what}: this run is <b>{}</b>.</p>", esc(&run.status))));
        }
        let why = run.outcome.as_ref().and_then(|o| o["reasons"].as_str()).unwrap_or("its merge policy asks for a person");
        let ch = a.changes(&Who::Service, &id, 100, None).await?;
        let mut rows = String::new();
        for c in ch["changes"].as_array().into_iter().flatten() {
            let kind = match (c["before"].is_null(), c["after"].is_null()) {
                (true, _) => "insert",
                (_, true) => "delete",
                _ => "update",
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{kind}</td><td>{}</td><td>{}</td></tr>",
                esc(c["key"].as_str().unwrap_or("")),
                esc(&c["before"].to_string()),
                esc(&c["after"].to_string())
            ));
        }
        let mut sends = String::new();
        for x in run.outcome.as_ref().and_then(|o| o["actions"].as_array()).into_iter().flatten() {
            let what = x["summary"].as_str().map(String::from).unwrap_or_else(|| x["payload"].to_string());
            let problem = x["problem"].as_str().map(|p| format!(" <i>({})</i>", esc(p))).unwrap_or_default();
            sends.push_str(&format!("<li><b>{}</b> {}{problem}</li>", esc(x["channel"].as_str().unwrap_or("")), esc(&what)));
        }
        if !sends.is_empty() {
            sends = format!("<p>When it merges, Forkbase sends:</p><ul>{sends}</ul>");
        }
        let inner = format!(
            "<p>{what}</p><p class=why>Why it waits for you: {}</p>{sends}<table><tr><th>row</th><th></th><th>before</th>\
             <th>after</th></tr>{rows}</table><form method=post style='margin-top:1.5rem'>\
             <button class=go name=action value=approve>Approve and merge</button>\
             <button name=action value=reject>Reject</button></form>",
            esc(why)
        );
        Ok::<Response, Fail>(page("An agent's change needs your approval", &inner))
    }
    .await;
    shown.unwrap_or_else(|e| {
        let mut r = page("Can't show this", &format!("<p>{}</p>", esc(&e.message)));
        *r.status_mut() = e.status;
        r
    })
}

async fn approval_decide(State(a): State<Agents>, Path(token): Path<String>, Form(f): Form<HashMap<String, String>>) -> Response {
    let done = async {
        let (id, by) = a.approval_claims(&token).await?;
        let by = format!("link:{by}");
        match f.get("action").map(String::as_str) {
            Some("approve") => a.approve(&id, &by).await.map(|_| "Approved: the change is merged."),
            Some("reject") => a.reject(&id, &by, Some("rejected from the approval page")).await.map(|_| "Rejected: the change is dropped."),
            _ => Err(Fail::bad("approve or reject")),
        }
    }
    .await;
    match done {
        Ok(msg) => page("Done", &format!("<p>{msg}</p>")),
        Err(e) => {
            let mut r = page("Not done", &format!("<p>{}</p>", esc(&e.message)));
            *r.status_mut() = e.status;
            r
        }
    }
}

async fn create_webhook(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    let url = req["url"].as_str().filter(|u| u.starts_with("https://") || u.starts_with("http://"));
    let url = url.ok_or_else(|| Fail::bad("url: an https:// (or http://) address"))?;
    let events: Vec<String> = match &req["events"] {
        Value::Null => vec!["*".into()],
        Value::Array(x) => x.iter().filter_map(|e| e.as_str().map(String::from)).collect(),
        _ => return Err(Fail::bad("events: a list of event types (\"*\", \"run.held\", \"effect.*\")")),
    };
    if events.is_empty() {
        return Err(Fail::bad("events: at least one"));
    }
    let id = fb_core::id("whk_");
    let secret = fb_core::token("whsec_");
    let c = a.db().conn().await?;
    c.execute(
        "insert into agents.webhooks (id, url, secret, events, created_at) values ($1, $2, $3, $4, $5)",
        &[&id, &url, &a.sealer().seal(secret.as_bytes()), &json!(events).to_string(), &now_ms()],
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "url": url, "events": events, "secret": secret }))).into_response())
}

async fn list_webhooks(State(a): State<Agents>, h: HeaderMap) -> Out {
    service(&a.who(&h).await?)?;
    let c = a.db().conn().await?;
    let rows = c.query("select id, url, events, created_at from agents.webhooks order by created_at", &[]).await?;
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            let events: Value = serde_json::from_str(&r.get::<_, String>(2)).unwrap_or(Value::Null);
            json!({ "id": r.get::<_, String>(0), "url": r.get::<_, String>(1), "events": events, "created_at": r.get::<_, i64>(3) })
        })
        .collect();
    ok(json!({ "webhooks": list }))
}

async fn delete_webhook(State(a): State<Agents>, h: HeaderMap, Path(id): Path<String>) -> Out {
    service(&a.who(&h).await?)?;
    let c = a.db().conn().await?;
    c.execute("delete from agents.deliveries where webhook_id = $1", &[&id]).await?;
    if c.execute("delete from agents.webhooks where id = $1", &[&id]).await? == 0 {
        return Err(Fail::not_found(format!("no webhook {id}")));
    }
    ok(json!({ "id": id, "deleted": true }))
}

/// `GET /events?after=<cursor>&limit=&run=`: events oldest first, each page with `next`, the cursor to pass as
/// `after` for the page after it. A cursor is `<created_at>:<id>`, so events made in the same millisecond are neither
/// skipped nor repeated; a bare `<created_at>` (what older clients send) still means "after that millisecond".
async fn events(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    service(&a.who(&h).await?)?;
    let (after, after_id) = event_cursor(q.get("after").map(String::as_str))?;
    let limit: i64 = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(100).clamp(1, 1000);
    let run = q.get("run").cloned();
    let c = a.db().conn().await?;
    let rows = match &after_id {
        Some(id) => {
            c.query(
                "select id, type, run_id, payload, created_at from agents.events \
                 where (created_at > $1 or (created_at = $1 and id > $4)) \
                 and ($3::text is null or run_id = $3) order by created_at, id limit $2",
                &[&after, &limit, &run, id],
            )
            .await?
        }
        None => {
            c.query(
                "select id, type, run_id, payload, created_at from agents.events where created_at > $1 \
                 and ($3::text is null or run_id = $3) order by created_at, id limit $2",
                &[&after, &limit, &run],
            )
            .await?
        }
    };
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            let data: Value = serde_json::from_str(&r.get::<_, String>(3)).unwrap_or(Value::Null);
            json!({ "id": r.get::<_, String>(0), "type": r.get::<_, String>(1), "run": r.get::<_, Option<String>>(2),
                    "data": data, "created_at": r.get::<_, i64>(4) })
        })
        .collect();
    // the last event's cursor; with none, where this page started (poll again with it)
    let next = match list.last() {
        Some(e) => Some(format!("{}:{}", e["created_at"], e["id"].as_str().unwrap_or(""))),
        None => q.get("after").cloned(),
    };
    ok(json!({ "events": list, "next": next }))
}

/// `after` as `(created_at, id)`: `<ms>:<id>` (the `next` of a page) or a bare `<ms>` (id None: after that whole
/// millisecond). Missing: from the start.
fn event_cursor(after: Option<&str>) -> Result<(i64, Option<String>), Fail> {
    let bad = || Fail::bad("after: the `next` of the page before (<created_at>:<id>), or a time in ms");
    match after.map(str::trim).filter(|x| !x.is_empty()) {
        None => Ok((0, None)),
        Some(x) => match x.split_once(':') {
            Some((t, id)) if !id.is_empty() => Ok((t.parse().map_err(|_| bad())?, Some(id.to_string()))),
            Some(_) => Err(bad()),
            None => Ok((x.parse().map_err(|_| bad())?, None)),
        },
    }
}

/// `GET /spend?days=7`: each agent's model spend a day at a time, beside its policy's budgets.
async fn spend(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    service(&a.who(&h).await?)?;
    let days = q.get("days").and_then(|d| d.parse().ok()).unwrap_or(7);
    ok(a.spend_by_agent(days).await?)
}

async fn policies(State(a): State<Agents>, h: HeaderMap) -> Out {
    service(&a.who(&h).await?)?;
    if let Some(ws) = a.ws() {
        ws.ensure(&a).await?;
    }
    let rows = a.engine().sql("show merge policies", vec![], None).await?;
    let files = crate::policies::files(a.cfg());
    ok(json!({ "policies": rows, "default": a.cfg().default_policy, "files": files, "folder": a.cfg().policies.display().to_string() }))
}

/// The largest policy file the dashboard writes.
const POLICY_MAX: usize = 64 * 1024;

fn policy_path(a: &Agents, name: &str) -> Res<std::path::PathBuf> {
    if !plain_name(name) {
        return Err(Fail::bad("a policy's name is letters, digits and _"));
    }
    Ok(a.cfg().policies.join(format!("{name}.toml")))
}

/// Puts `text` (or, None, no file) at `path`, by a rename so a reader never sees half a file.
fn put_file(path: &std::path::Path, text: Option<&str>) -> std::io::Result<()> {
    match text {
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        },
        Some(t) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("toml.part");
            std::fs::write(&tmp, t)?;
            std::fs::rename(&tmp, path)
        }
    }
}

/// `PUT /policies/:name {toml}`: writes `policies/<name>.toml` and applies it at once. A file the engine refuses is
/// put back as it was.
async fn save_policy(State(a): State<Agents>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let path = policy_path(&a, &name)?;
    let req = body(&b)?;
    let text = req["toml"].as_str().ok_or_else(|| Fail::bad("toml: the policy file's text"))?;
    if text.len() > POLICY_MAX {
        return Err(Fail::bad(format!("a policy file is at most {} KB", POLICY_MAX / 1024)));
    }
    let created = write_policy(&a, &name, &path, text).await?;
    ok(json!({ "name": name, "saved": true, "created": created }))
}

/// Writes policy `name`'s file and applies it; a file the engine refuses is put back. Whether the file is new.
async fn write_policy(a: &Agents, name: &str, path: &std::path::Path, text: &str) -> Res<bool> {
    crate::policies::parse(text).map_err(|e| Fail::bad(format!("{name}.toml: {e}")))?;
    if let Some(ws) = a.ws() {
        ws.ensure(a).await?;
    }
    let before = std::fs::read_to_string(path).ok();
    put_file(path, Some(text)).map_err(|e| Fail::internal(format!("{}: {e}", path.display())))?;
    if let Err(e) = a.sync_policies().await {
        if let Err(e2) = put_file(path, before.as_deref()) {
            tracing::warn!("putting back {}: {e2}", path.display());
        }
        let _ = a.sync_policies().await;
        return Err(Fail::bad(e));
    }
    Ok(before.is_none())
}

/// `GET /guardrails`: each policy file's guardrails (its `[forkbase.guardrails]` as JSON, one line per rule, or why
/// it doesn't parse), the agents that keep to it, and the names the rules use.
async fn guardrails(State(a): State<Agents>, h: HeaderMap) -> Out {
    service(&a.who(&h).await?)?;
    let files = crate::policies::files(a.cfg());
    let c = a.db().conn().await?;
    let mut users: HashMap<String, Vec<String>> = HashMap::new();
    for r in c.query("select name, policy from agents.agents where not disabled order by name", &[]).await? {
        let policy = r.get::<_, Option<String>>(1).unwrap_or_else(|| a.cfg().default_policy.clone());
        users.entry(policy).or_default().push(r.get(0));
    }
    let mut names: Vec<String> = files.keys().cloned().collect();
    if !names.contains(&a.cfg().default_policy) {
        names.push(a.cfg().default_policy.clone());
    }
    names.sort();
    let list: Vec<Value> = names
        .iter()
        .map(|name| {
            let text = files.get(name);
            let parsed = text.map(|t| crate::actions::Rules::parse(t));
            let (summary, error) = match &parsed {
                Some(Ok(r)) => (r.guardrails.summary(), None),
                Some(Err(e)) => (vec![], Some(e.clone())),
                None => (vec![], None),
            };
            json!({
                "name": name, "file": text.is_some(), "default": *name == a.cfg().default_policy,
                "guardrails": text.map(|t| crate::guardrails::raw_of(t)).unwrap_or(Value::Null),
                "summary": summary, "error": error, "agents": users.get(name).cloned().unwrap_or_default(),
            })
        })
        .collect();
    ok(json!({
        "policies": list,
        "pii_kinds": crate::guardrails::PII_KINDS,
        "actions": ["redact", "block", "hold", "flag"],
    }))
}

/// `PUT /guardrails/:policy {guardrails}`: sets a policy's `[forkbase.guardrails]` (an object in its shape; null or
/// `{}` removes it), keeping the rest of its file, and applies the file. A policy with no file gets one: the default
/// policy's keeps `max_deletes = 0`, which it has when no file defines it; any other must be made first.
async fn save_guardrails(State(a): State<Agents>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let path = policy_path(&a, &name)?;
    let req = body(&b)?;
    let g = req.get("guardrails").filter(|g| !g.is_null());
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) if name == a.cfg().default_policy => "# the default policy: runs without one keep to it\nmax_deletes = 0\n".to_string(),
        Err(_) => return Err(Fail::not_found(format!("no file {name}.toml: make the policy first (Agents, Policies)"))),
    };
    let out = crate::guardrails::set_in_policy(&text, g).map_err(|e| Fail::bad(format!("{name}.toml: {e}")))?;
    if out.len() > POLICY_MAX {
        return Err(Fail::bad(format!("a policy file is at most {} KB", POLICY_MAX / 1024)));
    }
    let created = write_policy(&a, &name, &path, &out).await?;
    let rules = crate::actions::Rules::parse(&out).map_err(Fail::bad)?;
    ok(json!({ "name": name, "saved": true, "created": created, "toml": out, "summary": rules.guardrails.summary() }))
}

/// `GET /guardrails/hits?run=&agent=&kind=&action=&limit=&before=`: what guardrails found, newest first, and the last
/// day's counts.
async fn guardrail_hits(State(a): State<Agents>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    service(&a.who(&h).await?)?;
    ok(a.list_hits(&q).await?)
}

/// `POST /guardrails/test {policy | toml | guardrails, text, dir?, from_tool?, tool?, arguments?}`: what a policy's
/// guardrails (as saved, a whole file's text, or a `[forkbase.guardrails]` object) would find in `text` going `dir`
/// (`input`, the default, or `output`), and the text as it would leave; with `tool` and `arguments`, what they say of
/// that call. Nothing is kept.
async fn test_guardrails(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    use crate::guardrails::{Dir, Guardrails, worst};
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    let g: Guardrails = match (&req["guardrails"], req["toml"].as_str(), req["policy"].as_str()) {
        (Value::Object(_), _, _) => {
            let text = crate::guardrails::set_in_policy("", Some(&req["guardrails"])).map_err(Fail::bad)?;
            crate::actions::Rules::parse(&text).map_err(Fail::bad)?.guardrails
        }
        (_, Some(t), _) => {
            if t.len() > POLICY_MAX {
                return Err(Fail::bad(format!("a policy file is at most {} KB", POLICY_MAX / 1024)));
            }
            crate::actions::Rules::parse(t).map_err(Fail::bad)?.guardrails
        }
        (_, None, Some(p)) if plain_name(p) => a.forkbase_rules_for(Some(p)).guardrails,
        _ => return Err(Fail::bad("policy, toml or guardrails: the guardrails to try")),
    };
    let mut out = json!({ "summary": g.summary() });
    if let Some(text) = req["text"].as_str() {
        if text.len() > 256 * 1024 {
            return Err(Fail::bad("text: at most 256 KB"));
        }
        let dir = match req["dir"].as_str() {
            None | Some("input") => Dir::Input,
            Some("output") => Dir::Output,
            Some(x) => return Err(Fail::bad(format!("dir is input or output, not {x}"))),
        };
        let from_tool = req["from_tool"].as_bool().unwrap_or(false);
        let found: Vec<Value> = g
            .scan(text, dir, from_tool)
            .iter()
            .map(|f| {
                let start = text[..f.start].chars().count();
                let end = start + text[f.start..f.end].chars().count();
                json!({ "start": start, "end": end, "kind": f.kind, "what": f.what, "action": f.act.as_str() })
            })
            .collect();
        let mut after = text.to_string();
        let hits = g.apply(&mut after, dir, from_tool);
        out["found"] = json!(found);
        out["text"] = json!(after);
        out["action"] = json!(worst(&hits).map(|x| x.as_str()));
    }
    if let Some(tool) = req["tool"].as_str() {
        let broken = g.tool_args(tool, &req["arguments"]);
        out["tool"] = json!({ "tool": tool, "allowed": broken.is_empty(), "broken": broken });
    }
    ok(out)
}

/// `DELETE /policies/:name`: drops the policy and its file. The default policy, and one an agent keeps to, stay.
async fn drop_policy(State(a): State<Agents>, h: HeaderMap, Path(name): Path<String>) -> Out {
    service(&a.who(&h).await?)?;
    let path = policy_path(&a, &name)?;
    if name == a.cfg().default_policy {
        return Err(Fail::bad(format!("{name} is the default policy: runs without one use it")));
    }
    let c = a.db().conn().await?;
    let users: Vec<String> = c
        .query("select name from agents.agents where policy = $1 and not disabled order by name", &[&name])
        .await?
        .iter()
        .map(|r| r.get(0))
        .collect();
    if !users.is_empty() {
        return Err(Fail::conflict("in_use", format!("agents keep to {name}: {}. Give them another policy first", users.join(", "))));
    }
    let Ok(before) = std::fs::read_to_string(&path) else {
        return Err(Fail::not_found(format!("no file {name}.toml: only policies made from files are deleted here")));
    };
    if let Some(ws) = a.ws() {
        ws.ensure(&a).await?;
    }
    put_file(&path, None).map_err(|e| Fail::internal(format!("{}: {e}", path.display())))?;
    if let Err(e) = a.engine().sql(&format!("drop merge policy {}", crate::ident(&name)), vec![], None).await {
        if let Err(e2) = put_file(&path, Some(&before)) {
            tracing::warn!("putting back {}: {e2}", path.display());
        }
        return Err(e.into());
    }
    ok(json!({ "name": name, "deleted": true }))
}

/// `POST /policies/check {run, name | toml}`: whether the run's merge would go through on its own under a policy (by
/// name, as it is) or under a policy file's text (as if it were the whole policy), and the rules it would break.
async fn check_policy(State(a): State<Agents>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    service(&a.who(&h).await?)?;
    let req = body(&b)?;
    let id = req["run"].as_str().ok_or_else(|| Fail::bad("run: the id of an open or held run"))?;
    let run = a.run(id).await?;
    if run.status != crate::runs::status::OPEN && run.status != crate::runs::status::HELD {
        return Err(Fail::conflict("no_world", format!("run {id} is {}: only an open or held run still has its world", run.status)));
    }
    let mut args = json!({ "branch": run.world });
    match (req["toml"].as_str(), req["name"].as_str()) {
        (Some(text), _) => {
            if text.len() > POLICY_MAX {
                return Err(Fail::bad(format!("a policy file is at most {} KB", POLICY_MAX / 1024)));
            }
            args["rules"] = crate::policies::rules_json(text, &a.system_tables().await).map_err(Fail::bad)?;
        }
        (None, Some(name)) if plain_name(name) => args["name"] = name.into(),
        (None, _) => return Err(Fail::bad("name or toml: the policy to try")),
    }
    if let Some(ws) = a.ws() {
        ws.ensure(&a).await?;
    }
    // as the run's own engine agent: its world, and the engine's MCP takes agents' tokens only
    let token = a.engine_token(&run)?;
    let text = a.engine().tool("check_merge_policy", args, &token).await?;
    let broken = crate::policies::broken_of(&text);
    ok(json!({ "run": id, "merges": broken.is_empty(), "broken": broken }))
}
