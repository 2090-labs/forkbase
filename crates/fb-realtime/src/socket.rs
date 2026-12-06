//! One WebSocket: Phoenix messages, framed as the client's protocol version says (see `wire`): 1.0.0 objects
//! `{"topic", "event", "payload", "ref", "join_ref"}`, or 2.0.0 arrays `[join_ref, ref, topic, event, payload]` with
//! broadcasts as binary frames (supabase-js 2.120 and later, by default).
//!
//! - `heartbeat` on topic `phoenix`: answered; a socket silent for 60 s is closed.
//! - `phx_join` on `realtime:<name>`: `config.postgres_changes` lists what to receive (`event` `*`/`INSERT`/`UPDATE`/
//!   `DELETE`, `schema`, `table`, `filter`); the reply gives each an id, which the changes then carry.
//!   `access_token` (in the join, or sent later as event `access_token`) makes the subscriber that person.
//! - `broadcast`: sent on to the topic's other sockets (and back, with `config.broadcast.self`).
//! - `presence` (`{"type": "presence", "event": "track" | "untrack", "payload": state}`): the client's entry in the
//!   channel's presence, under `config.presence.key` (one made up when empty); `presence_state` follows the join
//!   reply, `presence_diff` every change, to everyone on the channel.
//! - `phx_leave`: the topic's subscriptions end, and its presence entry.
//!
//! `config.private: true` joins the private channel of that name: it takes a person's access token (or the service
//! key), and their policies on `realtime.messages` decide whether they may join, receive and send broadcasts and
//! presence (see `access`); they are asked again when a new access token comes.
//!
//! A change goes to a subscriber who may see it: the service key sees every change as written. Anyone else gets an
//! insert or update only if they can select that row now (by its primary key, under their role and policies), and
//! then the row as they read it now, only the columns they may select (never the values the trigger saw, which a
//! later change in the same transaction may have hidden from them); a delete comes as its primary key alone. A table
//! without a primary key sends its changes to the service key only. A topic whose token expires stops getting
//! changes (an `access_token` event with a fresh token continues it).

use crate::access::{self, Access};
use crate::presence::Channel;
use crate::wire::{self, Vsn};
use crate::{Change, Realtime, Shout};
use axum::extract::ws::{Message, WebSocket};
use fb_auth::{Caller, Role};
use fb_rest::Ran;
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
    /// What it listens to, as the join's reply said (for the inspector).
    listens: Vec<Value>,
    join_ref: Value,
    caller: Caller,
    bindings: Vec<Binding>,
    echo: bool,
    ack: bool,
    /// The private channel of this name.
    private: bool,
    /// What the person may do here (everything, on a public channel).
    access: Access,
    /// The key the client's presence is tracked under.
    presence_key: String,
}

impl Topic {
    fn channel(&self, name: &str) -> Channel {
        (name.to_string(), self.private)
    }
}

/// The topic `name` ends for this socket: its presence entry goes, the others are told.
fn left(rt: &Realtime, me: u64, name: &str, t: &Topic) {
    let ch = t.channel(name);
    if let Some(d) = rt.presences().untrack(&ch, me) {
        rt.presence_diff(&ch, &d);
    }
}

fn msg(vsn: Vsn, topic: &str, event: &str, payload: Value, r: &Value, join_ref: &Value) -> Message {
    wire::encode(vsn, topic, event, &payload, r, join_ref)
}

fn reply(vsn: Vsn, topic: &str, r: &Value, join_ref: &Value, ok: bool, response: Value) -> Message {
    msg(vsn, topic, "phx_reply", json!({"status": if ok { "ok" } else { "error" }, "response": response}), r, join_ref)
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
    let Some(v) = row.get(col) else { return false };
    let Some(have) = text(v) else { return false };
    // a number column compares as numbers (whole numbers exactly), anything else as text
    let number = v.is_number();
    let cmp = |want: &str| {
        if number {
            if let (Ok(a), Ok(b)) = (have.parse::<i128>(), want.parse::<i128>()) {
                return Some(a.cmp(&b));
            }
            if let (Ok(a), Ok(b)) = (have.parse::<f64>(), want.parse::<f64>()) {
                return a.partial_cmp(&b);
            }
        }
        Some(have.as_str().cmp(want))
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
    /// The change's event and table are this binding's (its filter is checked on the row the subscriber sees).
    fn covers(&self, c: &Change) -> bool {
        (self.event == "*" || self.event.eq_ignore_ascii_case(&c.op))
            && self.schema == c.schema
            && self.table.as_deref().is_none_or(|t| t == c.table)
    }

    fn passes(&self, row: Option<&Map<String, Value>>) -> bool {
        self.parsed.as_ref().is_none_or(|f| row.is_some_and(|r| passes(f, r)))
    }
}

/// The caller's token has run out (a caller without `exp` never does).
fn expired(caller: &Caller) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    caller.claims["exp"].as_i64().is_some_and(|e| e <= now)
}

/// Ends the topics whose token has expired, telling the client why.
fn end_expired(rt: &Realtime, vsn: Vsn, me: u64, topics: &mut HashMap<String, Topic>, out: &tokio::sync::mpsc::Sender<Message>) {
    topics.retain(|name, t| {
        if !expired(&t.caller) {
            return true;
        }
        let m = json!({"status": "error", "message": "the access token expired: send a new one with access_token and join again", "extension": "system"});
        let _ = out.try_send(msg(vsn, name, "system", m, &Value::Null, &t.join_ref));
        left(rt, me, name, t);
        false
    });
}

/// The socket's topics, as the inspector shows them.
fn described(topics: &HashMap<String, Topic>) -> Vec<Value> {
    let mut v: Vec<Value> = topics
        .iter()
        .map(|(n, t)| {
            json!({ "name": n, "role": t.caller.role.as_str(), "private": t.private,
                    "user": t.caller.claims["email"].as_str().or(t.caller.claims["sub"].as_str()),
                    "listens": t.listens })
        })
        .collect();
    v.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    v
}

pub(crate) async fn run(rt: Realtime, ws: WebSocket, apikey: String, base: Caller, vsn: Vsn) {
    let me = rt.socket_id();
    let sent = rt.opened(me, &base);
    let (mut sink, mut stream) = ws.split();
    let (out, mut out_rx) = tokio::sync::mpsc::channel::<Message>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if sink.send(m).await.is_err() {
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
                let v = match m {
                    Message::Text(t) => {
                        rt.count_received();
                        wire::decode_text(&t)
                    }
                    Message::Binary(b) if vsn == Vsn::V2 => {
                        rt.count_received();
                        wire::decode_binary(&b)
                    }
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Some(v) = v else { continue };
                let topic = v.topic;
                let (r, jr) = (v.r, v.join_ref);
                let p = &v.payload;
                let send = |s: Message| { let _ = out.try_send(s); };
                if v.binary.is_some() && v.event != "broadcast" {
                    send(reply(vsn, &topic, &r, &jr, false, json!({"reason": "only broadcasts may carry a binary payload"})));
                    continue;
                }
                match v.event.as_str() {
                    "heartbeat" => send(reply(vsn, &topic, &r, &jr, true, json!({}))),
                    "phx_join" => match join(&rt, &apikey, &base, &topic, p, &mut next_id).await {
                        Ok((t, response)) => {
                            if let Some(old) = topics.remove(&topic) {
                                left(&rt, me, &topic, &old);
                            }
                            send(reply(vsn, &topic, &r, &jr, true, response));
                            if t.access.read_presence {
                                let state = rt.presences().state(&t.channel(&topic));
                                send(msg(vsn, &topic, "presence_state", state, &Value::Null, &jr));
                            }
                            topics.insert(topic, Topic { join_ref: jr, ..t });
                            rt.set_topics(me, described(&topics));
                        }
                        Err(reason) => send(reply(vsn, &topic, &r, &jr, false, json!({"reason": reason}))),
                    },
                    "access_token" => {
                        let token = p["access_token"].as_str();
                        if let Some(t) = topics.get_mut(&topic) {
                            let now = match rt.caller(&apikey, token).await {
                                Ok(c) if t.private => match private_access(&rt, &c, &topic).await {
                                    Ok(a) => Ok((c, a)),
                                    Err(e) => Err(e),
                                },
                                Ok(c) => Ok((c, Access::ALL)),
                                Err(e) => Err(e.message),
                            };
                            match now {
                                Ok((c, a)) => {
                                    t.caller = c;
                                    if !a.write_presence && let Some(d) = rt.presences().untrack(&t.channel(&topic), me) {
                                        rt.presence_diff(&t.channel(&topic), &d);
                                    }
                                    t.access = a;
                                }
                                Err(e) => {
                                    send(msg(vsn, &topic, "system", json!({"status": "error", "message": e, "extension": "system"}), &Value::Null, &t.join_ref));
                                    if let Some(t) = topics.remove(&topic) {
                                        left(&rt, me, &topic, &t);
                                    }
                                    rt.set_topics(me, described(&topics));
                                }
                            }
                        }
                    }
                    "broadcast" => {
                        if let Some(t) = topics.get(&topic) {
                            if !t.access.write_broadcast {
                                if t.ack {
                                    send(reply(vsn, &topic, &r, &jr, false, json!({"reason": format!("Unauthorized: you may not send broadcasts to {}", subtopic(&topic))})));
                                }
                                continue;
                            }
                            rt.shout(Shout { from: if t.echo { 0 } else { me }, topic: topic.clone(), private: t.private, event: "broadcast", payload: p.clone(), binary: v.binary.clone() });
                            if t.ack {
                                send(reply(vsn, &topic, &r, &jr, true, json!({})));
                            }
                        }
                    }
                    "presence" => {
                        let Some(t) = topics.get(&topic) else {
                            send(reply(vsn, &topic, &r, &jr, false, json!({"reason": "join the channel before tracking presence"})));
                            continue;
                        };
                        let ch = t.channel(&topic);
                        let done = match p["event"].as_str().unwrap_or("") {
                            "untrack" => Ok(rt.presences().untrack(&ch, me)),
                            "track" if !t.access.write_presence => Err(format!("Unauthorized: you may not track presence on {}", subtopic(&topic))),
                            "track" => rt.presences().track(&ch, me, &t.presence_key, &p["payload"], rt.presence_limit()).map(Some),
                            other => Err(format!("presence event {other:?}: use track or untrack")),
                        };
                        match done {
                            Ok(d) => {
                                if let Some(d) = d {
                                    rt.presence_diff(&ch, &d);
                                }
                                send(reply(vsn, &topic, &r, &jr, true, json!({})));
                            }
                            Err(reason) => send(reply(vsn, &topic, &r, &jr, false, json!({"reason": reason}))),
                        }
                    }
                    "phx_leave" => {
                        if let Some(t) = topics.remove(&topic) {
                            left(&rt, me, &topic, &t);
                        }
                        rt.set_topics(me, described(&topics));
                        send(reply(vsn, &topic, &r, &jr, true, json!({})));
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
                let before = topics.len();
                end_expired(&rt, vsn, me, &mut topics, &out);
                if topics.len() != before {
                    rt.set_topics(me, described(&topics));
                }
                for (name, t) in &topics {
                    if !t.bindings.iter().any(|b| b.covers(&c)) {
                        continue;
                    }
                    let Some((data, row)) = shown(&rt, &t.caller, &c).await else { continue };
                    let ids: Vec<u64> =
                        t.bindings.iter().filter(|b| b.covers(&c) && b.passes(row.as_ref())).map(|b| b.id).collect();
                    if !ids.is_empty() && out.try_send(msg(vsn, name, "postgres_changes", json!({"ids": ids, "data": data}), &Value::Null, &t.join_ref)).is_ok() {
                        sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        rt.count_sent();
                    }
                }
            }
            s = shouts.recv() => {
                let s = match s {
                    Ok(s) => s,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("realtime: a slow socket missed {n} broadcasts");
                        continue;
                    }
                    Err(_) => break,
                };
                let Some(t) = topics.get(&s.topic) else { continue };
                let wanted = s.from != me
                    && t.private == s.private
                    && match s.event {
                        "presence_diff" => t.access.read_presence,
                        _ => t.access.read_broadcast,
                    };
                if !wanted {
                    continue;
                }
                let m = match s.event {
                    "broadcast" => wire::encode_broadcast(vsn, &s.topic, &s.payload, s.binary.as_ref(), &t.join_ref),
                    _ => Some(msg(vsn, &s.topic, s.event, s.payload.clone(), &Value::Null, &t.join_ref)),
                };
                if let Some(m) = m && out.try_send(m).is_ok() {
                    sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    rt.count_sent();
                }
            }
            _ = tick.tick() => {
                if heard.elapsed() > SILENCE {
                    break;
                }
                let before = topics.len();
                end_expired(&rt, vsn, me, &mut topics, &out);
                if topics.len() != before {
                    rt.set_topics(me, described(&topics));
                }
            }
        }
    }
    for (ch, d) in rt.presences().forget(me) {
        rt.presence_diff(&ch, &d);
    }
    rt.closed(me);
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
    let private = cfg["private"].as_bool() == Some(true);
    let caller = match p["access_token"].as_str() {
        Some(t) => rt.caller(apikey, Some(t)).await.map_err(|e| e.message)?,
        None => base.clone(),
    };
    let access = if private {
        private_access(rt, &caller, topic).await?
    } else {
        if caller.role != Role::Service && rt.private_only().await {
            return Err("only private channels are allowed here: join with config.private = true".into());
        }
        Access::ALL
    };
    let presence_key = match cfg["presence"]["key"].as_str().map(str::trim) {
        Some(k) if !k.is_empty() => {
            if k.len() > 256 {
                return Err("presence key: at most 256 characters".into());
            }
            k.to_string()
        }
        _ => fb_core::id(""),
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
        listens: echoed.clone(),
        join_ref: Value::Null,
        caller,
        bindings,
        echo: cfg["broadcast"]["self"].as_bool().unwrap_or(false),
        ack: cfg["broadcast"]["ack"].as_bool().unwrap_or(false),
        private,
        access,
        presence_key,
    };
    Ok((t, json!({"postgres_changes": echoed})))
}

/// `realtime:<name>` as `name`, what policies see as `realtime.topic()`.
fn subtopic(topic: &str) -> &str {
    topic.strip_prefix("realtime:").unwrap_or(topic)
}

/// What `caller` may do on the private channel `topic`; an error if they may not join it.
async fn private_access(rt: &Realtime, caller: &Caller, topic: &str) -> Result<Access, String> {
    let name = subtopic(topic);
    if caller.role == Role::Anon {
        return Err(format!("{name} is private: join with a person's access token (or the service key)"));
    }
    let a = access::authorize(rt, caller, name).await?;
    if !a.can_join() {
        return Err(format!("Unauthorized: You do not have permissions to read from this Channel topic: {name}"));
    }
    Ok(a)
}

/// The change as `caller` may see it (supabase-js's `data`), and the row its filters are checked on; or None.
async fn shown(rt: &Realtime, caller: &Caller, c: &Change) -> Option<(Value, Option<Map<String, Value>>)> {
    let mut new = c.new.clone();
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
        let only_key = |row: &Map<String, Value>| -> Map<String, Value> {
            row.iter().filter(|(k, _)| t.pk.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        old = old.as_ref().map(only_key);
        if c.op == "DELETE" && !keys_readable(rt, caller, &t).await {
            // a deleted row can't be checked against policies: its key goes only to those who may select the key
            return None;
        }
        if c.op != "DELETE" {
            if c.too_big {
                // nothing to find the row by: only the service key hears of it
                return None;
            }
            let row = new.as_ref()?;
            let key: Vec<(String, String)> =
                t.pk.iter().map(|k| Some((k.clone(), text(row.get(k)?)?))).collect::<Option<_>>()?;
            new = Some(read_as(rt, caller, &t, &key).await?);
        }
    }
    let row = if c.op == "DELETE" { old.clone() } else { new.clone() };
    let ty = c.op.clone();
    let (record, old_record) = (new.clone().map(Value::Object), old.clone().map(Value::Object));
    // `record` and `old_record` are what supabase-js reads (`payload.new` and `payload.old` come from them);
    // `new` and `old` stay for clients written against them
    let data = json!({
        "schema": c.schema,
        "table": c.table,
        "commit_timestamp": fb_auth::iso(c.at / 1000),
        "eventType": ty,
        "type": ty,
        "new": new.map(Value::Object).unwrap_or_else(|| json!({})),
        "old": old.map(Value::Object).unwrap_or_else(|| json!({})),
        "record": record,
        "old_record": old_record,
        "columns": [],
        "errors": errors,
    });
    Some((data, row))
}

/// Whether `caller` may select every primary-key column of `t`.
async fn keys_readable(rt: &Realtime, caller: &Caller, t: &fb_rest::schema::Table) -> bool {
    let st = fb_rest::sql::readable(t);
    let Ok(Ran::Rows(r)) = rt.rest().run(caller, &st.sql, &st.params, true).await else { return false };
    let Some(r) = r.first() else { return false };
    t.columns.iter().enumerate().filter(|(_, c)| t.pk.contains(&c.name)).all(|(i, _)| r.get::<_, bool>(i))
}

/// The row of `t` with primary key `key` as `caller` reads it now: under their policies, and only the columns they
/// may select. None if they can't see it.
async fn read_as(rt: &Realtime, caller: &Caller, t: &fb_rest::schema::Table, key: &[(String, String)]) -> Option<Map<String, Value>> {
    let rest = rt.rest();
    let first = |ran: Ran| -> Option<Map<String, Value>> {
        let Ran::Rows(r) = ran else { return None };
        let text: String = r.first()?.get(0);
        serde_json::from_str(&text).ok()
    };
    let warn = |e: fb_rest::RunError| {
        let e = e.rest(caller.role);
        if e.status.is_server_error() {
            tracing::warn!("realtime: reading a change for a subscriber: {}", e.message);
        }
    };
    let st = fb_rest::sql::row_json(t, key, None).ok()?;
    match rest.run(caller, &st.sql, &st.params, true).await {
        Ok(ran) => return first(ran),
        // some columns are not theirs to read: send the others
        Err(fb_rest::RunError::Sql(e)) if e.code().is_some_and(|c| c.code() == "42501") => {}
        Err(e) => {
            warn(e);
            return None;
        }
    }
    let st = fb_rest::sql::readable(t);
    let Ran::Rows(r) = rest.run(caller, &st.sql, &st.params, true).await.map_err(warn).ok()? else { return None };
    let r = r.first()?;
    let cols: Vec<String> =
        t.columns.iter().enumerate().filter(|(i, _)| r.get::<_, bool>(*i)).map(|(_, c)| c.name.clone()).collect();
    if cols.is_empty() {
        return None;
    }
    let st = fb_rest::sql::row_json(t, key, Some(&cols)).ok()?;
    rest.run(caller, &st.sql, &st.params, true).await.map_err(warn).ok().and_then(first)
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
        let row: Map<String, Value> =
            serde_json::from_str(r#"{"code": "001", "big": 9007199254740993}"#).unwrap();
        assert!(!passes(&parse_filter("code=eq.1").unwrap(), &row), "a text column compares as text");
        assert!(!passes(&parse_filter("big=eq.9007199254740992").unwrap(), &row), "big integers compare exactly");
        assert!(passes(&parse_filter("big=eq.9007199254740993").unwrap(), &row));
        assert!(parse_filter("room=like.a").is_err());
        assert!(parse_filter("nonsense").is_err());
    }

    #[test]
    fn a_token_past_its_exp_has_expired() {
        let at = |exp: Value| Caller { role: Role::Authenticated, claims: json!({"sub": "u", "exp": exp}) };
        assert!(expired(&at(json!(1))));
        assert!(!expired(&at(json!(i64::MAX))));
        assert!(!expired(&Caller { role: Role::Anon, claims: json!({}) }), "no exp, no end");
    }
}
