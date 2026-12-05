//! The SQL editor's assistant (`/platform/v1/sql/assist`): asks a model, through one of the gateway's model
//! connections (`anthropic`, `openai`, `openai_compatible`; see `fb_gateway::Gateway::complete`), to write, explain or
//! fix SQL, with the database's schema as context. It never runs SQL: the person reads what comes back, puts it in
//! the editor and runs it themselves.
//!
//! - `GET /sql/assist`: whether a model is ready, and which (`{ready, model}`, or `{ready: false, code, message}`
//!   saying where to add a connection).
//! - `POST /sql/assist {prompt, sql?, error?, mode: generate|explain|fix, model?, stream?}`: `{sql, explanation,
//!   model}`. With `stream: true` (or `Accept: text/event-stream`) the answer comes as server-sent events as the model
//!   writes it: `model` `{model}`, then `delta` `{text}` pieces, then `done` `{sql, explanation, model}`, or `error`
//!   `{error, message}`.
//!
//! The model is the request's `model`, else `gateway.assistant_model`, else the only model connection (Anthropic's
//! default model on an Anthropic connection). The context is the served schemas' tables and views, their columns and
//! types, keys, foreign keys and row level security policies, cut to `SCHEMA_BUDGET` bytes. These calls are the
//! server's own, not a run's: no merge policy or run budget applies. Admins only, as the SQL editor is.

use crate::App;
use crate::studio::service;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use fb_auth::{Fail, Res};
use futures_util::StreamExt;
use serde_json::{Value, json};

/// The most schema text a request sends the model.
pub const SCHEMA_BUDGET: usize = 24 * 1024;
const PROMPT_MAX: usize = 8000;
const SQL_MAX: usize = 100 * 1024;
const MAX_TOKENS: u32 = 2048;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Generate,
    Explain,
    Fix,
}

impl Mode {
    fn parse(s: &str) -> Option<Mode> {
        match s {
            "generate" => Some(Mode::Generate),
            "explain" => Some(Mode::Explain),
            "fix" => Some(Mode::Fix),
            _ => None,
        }
    }
}

fn from_gateway(e: fb_agents::Fail) -> Fail {
    Fail::new(e.status, e.code, e.message)
}

/// The model the settings name (`gateway.assistant_model`), if any.
fn configured(app: &App) -> Option<String> {
    app.settings
        .items
        .iter()
        .find(|i| i.section == "gateway" && i.key == "assistant_model")
        .and_then(|i| i.value.as_str())
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(String::from)
}

/// `GET /sql/assist`: whether the assistant can be asked, and which model answers.
pub async fn ready(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let name = configured(&app);
    Ok(Json(match app.gateway.model_target(name.as_deref()).await {
        Ok((c, m)) => json!({ "ready": true, "model": format!("{}/{m}", c.name), "connection": c.name, "kind": c.kind }),
        Err(e) => json!({ "ready": false, "code": e.code, "message": e.message }),
    }))
}

/// One line per table: `schema.name (col type pk, col type not null, ...)`, its foreign keys, then the policies; the
/// whole cut at `budget` bytes, with how many tables were left out.
pub fn schema_text(tables: &Value, policies: &[Value], budget: usize) -> String {
    let mut out = String::new();
    let list = tables["tables"].as_array().cloned().unwrap_or_default();
    let mut left = 0;
    for (i, t) in list.iter().enumerate() {
        let cols: Vec<String> = t["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let mut s = format!("{} {}", c["name"].as_str().unwrap_or(""), c["type"].as_str().unwrap_or(""));
                if c["pk"] == true {
                    s.push_str(" primary key");
                } else if c["nullable"] == false {
                    s.push_str(" not null");
                }
                if c["has_default"] == true {
                    s.push_str(" default");
                }
                s
            })
            .collect();
        let kind = if t["view"] == true { "view" } else { "table" };
        let mut line = format!("{kind} {}.{} ({})\n", t["schema"].as_str().unwrap_or(""), t["name"].as_str().unwrap_or(""), cols.join(", "));
        for f in t["fks"].as_array().into_iter().flatten() {
            line.push_str(&format!(
                "  {} references {}.{}({})\n",
                f["column"].as_str().unwrap_or(""),
                f["schema"].as_str().unwrap_or(""),
                f["table"].as_str().unwrap_or(""),
                f["ref_column"].as_str().unwrap_or("")
            ));
        }
        if out.len() + line.len() > budget {
            left = list.len() - i;
            break;
        }
        out.push_str(&line);
    }
    if left > 0 {
        out.push_str(&format!("({left} more tables are left out for length)\n"));
        return out;
    }
    let mut pols = String::new();
    for p in policies {
        let mut line = format!(
            "policy \"{}\" on {}.{} for {} to {}",
            p["name"].as_str().unwrap_or(""),
            p["schema"].as_str().unwrap_or(""),
            p["table"].as_str().unwrap_or(""),
            p["cmd"].as_str().unwrap_or("all"),
            p["roles"].as_str().unwrap_or("public")
        );
        if let Some(q) = p["using"].as_str() {
            line.push_str(&format!(" using ({q})"));
        }
        if let Some(q) = p["check"].as_str() {
            line.push_str(&format!(" with check ({q})"));
        }
        line.push('\n');
        if out.len() + pols.len() + line.len() > budget {
            pols.push_str("(more policies are left out for length)\n");
            break;
        }
        pols.push_str(&line);
    }
    if !pols.is_empty() {
        out.push_str("\nRow level security policies:\n");
        out.push_str(&pols);
    }
    out
}

/// The served schemas' row level security policies, where the database lists them (`pg_policies`); none otherwise.
async fn policies(app: &App) -> Vec<Value> {
    let schemas: Vec<String> = app.rest.schemas().to_vec();
    let Ok(c) = app.db.conn().await else { return vec![] };
    let q = "select schemaname::text, tablename::text, policyname::text, cmd::text, array_to_string(roles, ', '), qual::text, with_check::text \
             from pg_policies where schemaname::text = any($1) order by 1, 2, 3";
    match c.query(q, &[&schemas]).await {
        Ok(rows) => rows
            .iter()
            .map(|r| {
                json!({
                    "schema": r.get::<_, Option<String>>(0), "table": r.get::<_, Option<String>>(1), "name": r.get::<_, Option<String>>(2),
                    "cmd": r.get::<_, Option<String>>(3).map(|c| c.to_lowercase()), "roles": r.get::<_, Option<String>>(4),
                    "using": r.get::<_, Option<String>>(5), "check": r.get::<_, Option<String>>(6),
                })
            })
            .collect(),
        Err(e) => {
            tracing::debug!("assistant: no policies listed: {}", fb_db::sql_words(&e));
            vec![]
        }
    }
}

fn system_prompt(app: &App, schema: &str) -> String {
    let db = match app.db.kind() {
        fb_db::Kind::Chronos => "the Chronos engine, which speaks PostgreSQL's SQL (as PostgreSQL 16)",
        fb_db::Kind::Postgres => "PostgreSQL",
    };
    format!(
        "You are the SQL assistant in Forkbase's dashboard SQL editor. The database is {db}. Unqualified names resolve \
         in these schemas, in order: {}. auth.uid() is the signed-in user's id in policies.\n\n\
         Rules: write SQL for this database and this schema only; never invent tables or columns that aren't listed \
         (say so when the request needs one). When you write or fix SQL, give it in exactly one ```sql fenced block, \
         then at most three short sentences on what it does. When asked to explain, answer in a few short sentences \
         with no code block unless a fix is asked for. You never run SQL: the person reviews and runs it.\n\n\
         The schema:\n{schema}",
        app.rest.schemas().join(", "),
    )
}

fn user_prompt(mode: Mode, prompt: &str, sql: Option<&str>, error: Option<&str>) -> String {
    let block = |s: &str| format!("```sql\n{}\n```", s.trim());
    match mode {
        Mode::Generate => {
            let mut t = format!("Write SQL for this: {prompt}");
            if let Some(s) = sql.filter(|s| !s.trim().is_empty()) {
                t.push_str(&format!("\n\nThe editor holds this now (change it or build on it if it fits):\n{}", block(s)));
            }
            t
        }
        Mode::Explain => {
            let mut t = format!("Explain what this SQL does, briefly:\n{}", block(sql.unwrap_or_default()));
            if !prompt.is_empty() {
                t.push_str(&format!("\n\nIn particular: {prompt}"));
            }
            t
        }
        Mode::Fix => {
            let mut t = format!("This SQL failed:\n{}\n\nThe database said: {}\n\nFix it.", block(sql.unwrap_or_default()), error.unwrap_or_default());
            if !prompt.is_empty() {
                t.push_str(&format!(" {prompt}"));
            }
            t
        }
    }
}

/// The answer's SQL (its first fenced block) and the rest of its text, trimmed.
pub fn split_answer(text: &str) -> (Option<String>, String) {
    let Some(open) = text.find("```") else { return (None, text.trim().to_string()) };
    let after = &text[open + 3..];
    // the fence's language word, up to the line's end
    let body_start = after.find('\n').map(|i| i + 1).unwrap_or(after.len());
    let body = &after[body_start..];
    let (sql, rest) = match body.find("```") {
        Some(close) => (&body[..close], &body[close + 3..]),
        None => (body, ""),
    };
    let sql = sql.trim();
    let explanation = format!("{} {}", text[..open].trim(), rest.trim()).trim().to_string();
    ((!sql.is_empty()).then(|| sql.to_string()), explanation)
}

/// What a request asks, checked.
struct Req {
    mode: Mode,
    prompt: String,
    sql: Option<String>,
    error: Option<String>,
    model: Option<String>,
    stream: bool,
}

fn read(h: &HeaderMap, b: &[u8]) -> Res<Req> {
    let v: Value = serde_json::from_slice(b).map_err(|e| Fail::bad(format!("send JSON {{\"prompt\", \"mode\"}}: {e}")))?;
    let text = |k: &str, max: usize| -> Res<Option<String>> {
        match &v[k] {
            Value::Null => Ok(None),
            Value::String(s) if s.len() <= max => Ok((!s.trim().is_empty()).then(|| s.clone())),
            Value::String(_) => Err(Fail::bad(format!("{k}: at most {max} bytes"))),
            _ => Err(Fail::bad(format!("{k}: text"))),
        }
    };
    let mode = match v["mode"].as_str() {
        None if v["mode"].is_null() => Mode::Generate,
        Some(m) => Mode::parse(m).ok_or_else(|| Fail::bad("mode: generate, explain or fix"))?,
        None => return Err(Fail::bad("mode: generate, explain or fix")),
    };
    let prompt = text("prompt", PROMPT_MAX)?.unwrap_or_default();
    let sql = text("sql", SQL_MAX)?;
    let error = text("error", PROMPT_MAX)?;
    match mode {
        Mode::Generate if prompt.trim().is_empty() => return Err(Fail::bad("prompt: say what the SQL should do")),
        Mode::Explain if sql.is_none() => return Err(Fail::bad("sql: the SQL to explain")),
        Mode::Fix if sql.is_none() || error.is_none() => return Err(Fail::bad("fix needs sql and the error it gave")),
        _ => {}
    }
    let model = text("model", 300)?;
    let accept = h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream"));
    let stream = v["stream"].as_bool().unwrap_or(false) || accept;
    Ok(Req { mode, prompt: prompt.trim().to_string(), sql, error, model, stream })
}

/// `POST /sql/assist`.
pub async fn assist(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    service(&app, &h).await?;
    let r = read(&h, &b)?;
    let tables = crate::studio::tables_json(&app).await?;
    let schema = schema_text(&tables, &policies(&app).await, SCHEMA_BUDGET);
    let ask = fb_gateway::Ask {
        model: r.model.clone().or_else(|| configured(&app)),
        system: system_prompt(&app, &schema),
        messages: vec![("user".into(), user_prompt(r.mode, &r.prompt, r.sql.as_deref(), r.error.as_deref()))],
        max_tokens: MAX_TOKENS,
    };
    let answer = app.gateway.complete(ask).await.map_err(from_gateway)?;
    let model = answer.model.clone();
    if !r.stream {
        let mut text = String::new();
        let mut s = answer.text;
        while let Some(p) = s.next().await {
            text.push_str(&p.map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{model}: {e}")))?);
        }
        let (sql, explanation) = split_answer(&text);
        if sql.is_none() && explanation.is_empty() {
            return Err(Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{model} gave an empty answer")));
        }
        return Ok(Json(json!({ "sql": sql, "explanation": explanation, "model": model, "mode": mode_name(r.mode) })).into_response());
    }
    let mode = mode_name(r.mode);
    let events = futures_util::stream::unfold((answer.text, String::new(), 0u8, model), move |(mut t, mut acc, phase, model)| async move {
        let ev = |name: &str, v: Value| Event::default().event(name).json_data(v);
        match phase {
            0 => {
                let e = ev("model", json!({ "model": model, "mode": mode }));
                Some((e, (t, acc, 1, model)))
            }
            1 => match t.next().await {
                Some(Ok(p)) => {
                    acc.push_str(&p);
                    let e = ev("delta", json!({ "text": p }));
                    Some((e, (t, acc, 1, model)))
                }
                Some(Err(m)) => {
                    let e = ev("error", json!({ "error": "model_failed", "message": format!("{model}: {m}") }));
                    Some((e, (t, acc, 2, model)))
                }
                None => {
                    let (sql, explanation) = split_answer(&acc);
                    let e = ev("done", json!({ "sql": sql, "explanation": explanation, "model": model, "mode": mode }));
                    Some((e, (t, acc, 2, model)))
                }
            },
            _ => None,
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::default()).into_response())
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Generate => "generate",
        Mode::Explain => "explain",
        Mode::Fix => "fix",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_split_into_sql_and_words() {
        let (s, e) = split_answer("Here you go:\n```sql\nselect 1;\n```\nIt selects one.");
        assert_eq!(s.as_deref(), Some("select 1;"));
        assert_eq!(e, "Here you go: It selects one.");
        let (s, e) = split_answer("It counts rows.");
        assert_eq!((s, e.as_str()), (None, "It counts rows."));
        let (s, _) = split_answer("```\nselect 2\n```");
        assert_eq!(s.as_deref(), Some("select 2"));
        let (s, e) = split_answer("```sql\nselect 3");
        assert_eq!((s.as_deref(), e.as_str()), (Some("select 3"), ""));
    }

    #[test]
    fn the_schema_fits_its_budget() {
        let t = json!({"tables": [
            {"schema": "public", "name": "claims", "view": false, "fks": [],
             "columns": [{"name": "id", "type": "text", "pk": true, "nullable": false, "has_default": false},
                         {"name": "amount", "type": "numeric", "pk": false, "nullable": false, "has_default": false}]},
            {"schema": "public", "name": "notes", "view": false,
             "fks": [{"column": "claim", "schema": "public", "table": "claims", "ref_column": "id"}],
             "columns": [{"name": "claim", "type": "text", "pk": false, "nullable": true, "has_default": false}]},
        ]});
        let p = vec![json!({"schema": "public", "table": "claims", "name": "own", "cmd": "select", "roles": "authenticated", "using": "true"})];
        let all = schema_text(&t, &p, 10_000);
        assert!(all.contains("table public.claims (id text primary key, amount numeric not null)"), "{all}");
        assert!(all.contains("claim references public.claims(id)"), "{all}");
        assert!(all.contains("policy \"own\" on public.claims for select to authenticated using (true)"), "{all}");
        let cut = schema_text(&t, &p, 70);
        assert!(cut.contains("1 more tables are left out"), "{cut}");
        assert!(!cut.contains("policy"), "{cut}");
    }

    #[test]
    fn requests_are_checked() {
        let h = HeaderMap::new();
        assert!(read(&h, br#"{"mode": "generate"}"#).is_err());
        assert!(read(&h, br#"{"mode": "explain", "prompt": "x"}"#).is_err());
        assert!(read(&h, br#"{"mode": "fix", "sql": "selec 1"}"#).is_err());
        assert!(read(&h, br#"{"mode": "nope", "prompt": "x"}"#).is_err());
        let r = read(&h, br#"{"prompt": "count claims", "stream": true}"#).unwrap();
        assert_eq!((r.mode, r.stream), (Mode::Generate, true));
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        assert!(read(&h, br#"{"mode": "explain", "sql": "select 1"}"#).unwrap().stream);
        assert!(user_prompt(Mode::Fix, "", Some("selec 1"), Some("syntax error")).contains("syntax error"));
    }
}
