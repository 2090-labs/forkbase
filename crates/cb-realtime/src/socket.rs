//! One WebSocket: Phoenix messages `{"topic", "event", "payload", "ref", "join_ref"}` (protocol 1.0.0, as
//! supabase-js sends them).
//!
//! - `heartbeat` on topic `phoenix`: answered; a socket silent for 60 s is closed.
//! - `phx_join` on `realtime:<name>`: `config.postgres_changes` lists what to receive (`event` `*`/`INSERT`/`UPDATE`/
//!   `DELETE`, `schema`, `table`, `filter`); the reply gives each an id, which the changes then carry.
//!   `access_token` (in the join, or sent later as event `access_token`) makes the subscriber that person.
//! - `broadcast`: sent on to the topic's other sockets (and back, with `config.broadcast.self`).
//! - `phx_leave`: the topic's subscriptions end.
//!
//! A change goes to a subscriber who may see it: the service key sees every change; anyone else gets an insert or
//! update only if they can select that row now (by its primary key, under their role and policies), and a delete
//! as its primary key alone. A table without a primary key sends its changes to the service key only.

use crate::{Change, Realtime, Shout};
use axum::extract::ws::{Message, WebSocket};
use cb_auth::{Caller, Role};
use cb_rest::Ran;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const SILENCE: Duration = Duration::from_secs(60);

struct Binding {
    id: u64,
    event: String,
    schema: String,
    /// None: every table of the schema that sends changes.
    table: Option<String>,
    parsed: Option<(String, String, Vec<String>)>,
}

struct Topic {
    join_ref: Value,
    caller: Caller,
    bindings: Vec<Binding>,
    echo: bool,
    ack: bool,
}

fn msg(topic: &str, event: &str, payload: Value, r: &Value, join_ref: &Value) -> String {
    json!({"topic": topic, "event": event, "payload": payload, "ref": r, "join_ref": join_ref}).to_string()
}

fn reply(topic: &str, r: &Value, join_ref: &Value, ok: bool, response: Value) -> String {
    msg(topic, "phx_reply", json!({"status": if ok { "ok" } else { "error" }, "response": response}), r, join_ref)
}

/// `col=op.value`: (column, op, values). Ops: eq, neq, lt, lte, gt, gte, in.
fn parse_filter(f: &str) -> Result<(String, String, Vec<String>), String> {
    let (col, spec) = f.split_once('=').ok_or_else(|| format!("filter {f:?}: write column=eq.value"))?;
    let (op, v) = spec.split_once('.').ok_or_else(|| format!("filter {f:?}: write column=eq.value"))?;
    let vals = match op {
        "eq" | "neq" | "lt" | "lte" | "gt" | "gte" => vec![v.to_string()],
        "in" => v
            .trim_start_matches('(')
            .trim_end_matches(')')
            .split(',')
            .map(|x| x.trim().trim_matches('"').to_string())
            .collect(),
        _ => return Err(format!("filter {f:?}: use eq, neq, lt, lte, gt, gte or in")),
    };
    if vals.len() > 100 {
        return Err("filter: at most 100 values".into());
    }
    Ok((col.trim().to_string(), op.to_string(), vals))
}

/// A JSON value as the text a filter compares with.
fn text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn passes(f: &(String, String, Vec<String>), row: &Map<String, Value>) -> bool {
    let (col, op, vals) = f;
    let Some(have) = row.get(col).and_then(text) else { return false };
    let cmp = |want: &str| match (have.parse::<f64>(), want.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b),
        _ => Some(have.as_str().cmp(want)),
    };
    use std::cmp::Ordering::*;
    match op.as_str() {
        "eq" => cmp(&vals[0]) == Some(Equal),
        "neq" => cmp(&vals[0]) != Some(Equal),
        "lt" => cmp(&vals[0]) == Some(Less),
        "lte" => matches!(cmp(&vals[0]), Some(Less | Equal)),
        "gt" => cmp(&vals[0]) == Some(Greater),
        "gte" => matches!(cmp(&vals[0]), Some(Greater | Equal)),
        "in" => vals.iter().any(|v| cmp(v) == Some(Equal)),
        _ => false,
    }
}

impl Binding {
    fn matches(&self, c: &Change) -> bool {
        (self.event == "*" || self.event.eq_ignore_ascii_case(&c.op))
            && self.schema == c.schema
            && self.table.as_deref().is_none_or(|t| t == c.table)
            && self.parsed.as_ref().is_none_or(|f| {
                let row = if c.op == "DELETE" { c.old.as_ref() } else { c.new.as_ref() };
                row.is_some_and(|r| passes(f, r))
            })
    }
}

pub(crate) async fn run(rt: Realtime, ws: WebSocket, apikey: String, base: Caller) {
    let me = rt.socket_id();
    let (mut sink, mut stream) = ws.split();
    let (out, mut out_rx) = tokio::sync::mpsc::channel::<String>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if sink.send(Message::Text(m.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let mut changes = rt.changes();
    let mut shouts = rt.shouts();
    let mut topics: HashMap<String, Topic> = HashMap::new();
    let mut next_id: u64 = 1;
    let mut heard = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            m = stream.next() => {
                let Some(Ok(m)) = m else { break };
                heard = Instant::now();
                let text = match m {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                let topic = v["topic"].as_str().unwrap_or("").to_string();
                let (r, jr) = (v["ref"].clone(), v["join_ref"].clone());
                let p = &v["payload"];
                let send = |s: String| { let _ = out.try_send(s); };
                match v["event"].as_str().unwrap_or("") {
                    "heartbeat" => send(reply(&topic, &r, &jr, true, json!({}))),
                    "phx_join" => match join(&rt, &apikey, &base, &topic, p, &mut next_id).await {
                        Ok((t, response)) => {
                            send(reply(&topic, &r, &jr, true, response));
                            topics.insert(topic, Topic { join_ref: jr, ..t });
                        }
                        Err(reason) => send(reply(&topic, &r, &jr, false, json!({"reason": reason}))),
                    },
                    "access_token" => {
                        let token = p["access_token"].as_str();
                        if let Some(t) = topics.get_mut(&topic) {
                            match rt.caller(&apikey, token).await {
                                Ok(c) => t.caller = c,
                                Err(e) => {
                                    send(msg(&topic, "system", json!({"status": "error", "message": e.message, "extension": "system"}), &Value::Null, &t.join_ref));
                                    topics.remove(&topic);
                                }
                            }
                        }
                    }
                    "broadcast" => {
                        if let Some(t) = topics.get(&topic) {
                            rt.shout(Shout { from: if t.echo { 0 } else { me }, topic: topic.clone(), payload: p.clone() });
                            if t.ack {
                                send(reply(&topic, &r, &jr, true, json!({})));
                            }
                        }
                    }
                    "presence" => send(reply(&topic, &r, &jr, true, json!({}))),
                    "phx_leave" => {
                        topics.remove(&topic);
                        send(reply(&topic, &r, &jr, true, json!({})));
                    }
                    _ => {}
                }
            }
            c = changes.recv() => {
                let c = match c {
                    Ok(c) => c,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("realtime: a slow socket missed {n} changes");
                        continue;
                    }
                    Err(_) => break,
                };
                for (name, t) in &topics {
                    let ids: Vec<u64> = t.bindings.iter().filter(|b| b.matches(&c)).map(|b| b.id).collect();
                    if ids.is_empty() {
                        continue;
                    }
                    if let Some(data) = shown(&rt, &t.caller, &c).await {
                        let _ = out.try_send(msg(name, "postgres_changes", json!({"ids": ids, "data": data}), &Value::Null, &t.join_ref));
                    }
                }
            }
            s = shouts.recv() => {
                let Ok(s) = s else { continue };
                if s.from != me && let Some(t) = topics.get(&s.topic) {
                    let _ = out.try_send(msg(&s.topic, "broadcast", s.payload.clone(), &Value::Null, &t.join_ref));
                }
            }
            _ = tick.tick() => {
                if heard.elapsed() > SILENCE {
                    break;
                }
            }
        }
    }
    drop(out);
    let _ = writer.await;
}

async fn join(
    rt: &Realtime,
    apikey: &str,
    base: &Caller,
    topic: &str,
    p: &Value,
    next_id: &mut u64,
) -> Result<(Topic, Value), String> {
    if !topic.starts_with("realtime:") {
        return Err("topics are realtime:<name>".into());
    }
    let cfg = &p["config"];
    if cfg["private"].as_bool() == Some(true) {
        return Err("private channels are not supported yet".into());
    }
    let caller = match p["access_token"].as_str() {
        Some(t) => rt.caller(apikey, Some(t)).await.map_err(|e| e.message)?,
        None => base.clone(),
    };
    let mut bindings = vec![];
    let mut echoed = vec![];
    for b in cfg["postgres_changes"].as_array().into_iter().flatten() {
        let event = b["event"].as_str().unwrap_or("*").to_string();
        if !matches!(event.to_ascii_uppercase().as_str(), "*" | "INSERT" | "UPDATE" | "DELETE") {
            return Err(format!("event {event:?}: use *, INSERT, UPDATE or DELETE"));
        }
        let schema = b["schema"].as_str().unwrap_or(&rt.rest().schemas()[0]).to_string();
        if !rt.rest().schemas().contains(&schema) {
            return Err(format!("schema {schema} is not served"));
        }
        let table = b["table"].as_str().filter(|t| *t != "*").map(String::from);
        match &table {
            Some(t) if !rt.is_enabled(&schema, t).await => {
                return Err(format!(
                    "{schema}.{t} doesn't send changes: add it to realtime.tables, or POST /realtime/v1/tables with the service key"
                ));
            }
            None if rt.enabled_in(&schema).await.is_empty() => {
                return Err(format!("no table in {schema} sends changes"));
            }
            _ => {}
        }
        let filter = b["filter"].as_str().map(String::from);
        let parsed = filter.as_deref().map(parse_filter).transpose()?;
        let id = *next_id;
        *next_id += 1;
        let mut e = json!({"id": id, "event": event, "schema": schema});
        if let Some(t) = b["table"].as_str() {
            e["table"] = json!(t);
        }
        if let Some(f) = &filter {
            e["filter"] = json!(f);
        }
        echoed.push(e);
        bindings.push(Binding { id, event, schema, table, parsed });
    }
    let t = Topic {
        join_ref: Value::Null,
        caller,
        bindings,
        echo: cfg["broadcast"]["self"].as_bool().unwrap_or(false),
        ack: cfg["broadcast"]["ack"].as_bool().unwrap_or(false),
    };
    Ok((t, json!({"postgres_changes": echoed})))
}

/// The change as `caller` may see it (supabase-js's `data`), or None.
async fn shown(rt: &Realtime, caller: &Caller, c: &Change) -> Option<Value> {
    let new = c.new.clone();
    let mut old = c.old.clone();
    let mut errors = Value::Null;
    if c.too_big {
        errors = json!(["the row is too big to send: read it from the table"]);
    }
    if caller.role != Role::Service {
        let (_, t) = rt.rest().table(&c.schema, &c.table).await.ok()?;
        if t.pk.is_empty() {
            return None;
        }
        let key_of = |row: &Map<String, Value>| -> Option<Vec<(String, String)>> {
            t.pk.iter().map(|k| Some((k.clone(), text(row.get(k)?)?))).collect()
        };
        let only_key = |row: &Map<String, Value>| -> Map<String, Value> {
            row.iter().filter(|(k, _)| t.pk.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        if c.op == "DELETE" {
            old = old.as_ref().map(only_key);
        } else {
            if c.too_big {
                // nothing to check the row by: only the service key hears of it
                return None;
            }
            let key = key_of(new.as_ref()?)?;
            let st = cb_rest::sql::visible(&t, &key).ok()?;
            match rt.rest().run(caller, &st.sql, &st.params, true).await {
                Ok(Ran::Rows(r)) if !r.is_empty() => {}
                Ok(_) => return None,
                Err(e) => {
                    let e = e.rest(caller.role);
                    if e.status.is_server_error() {
                        tracing::warn!("realtime: checking a change for a subscriber: {}", e.message);
                    }
                    return None;
                }
            }
            old = old.as_ref().map(only_key);
        }
    }
    let ty = c.op.clone();
    Some(json!({
        "schema": c.schema,
        "table": c.table,
        "commit_timestamp": cb_auth::iso(c.at / 1000),
        "eventType": ty,
        "type": ty,
        "new": new.map(Value::Object).unwrap_or_else(|| json!({})),
        "old": old.map(Value::Object).unwrap_or_else(|| json!({})),
        "columns": [],
        "errors": errors,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_compare_numbers_and_text() {
        let row: Map<String, Value> = serde_json::from_str(r#"{"n": 5, "room": "a", "x": null}"#).unwrap();
        assert!(passes(&parse_filter("n=gt.4").unwrap(), &row));
        assert!(!passes(&parse_filter("n=gt.10").unwrap(), &row), "5 < 10 as numbers, not text");
        assert!(passes(&parse_filter("room=eq.a").unwrap(), &row));
        assert!(passes(&parse_filter("room=in.(b,a)").unwrap(), &row));
        assert!(!passes(&parse_filter("x=eq.null").unwrap(), &row), "null matches nothing");
        assert!(parse_filter("room=like.a").is_err());
        assert!(parse_filter("nonsense").is_err());
    }
}
