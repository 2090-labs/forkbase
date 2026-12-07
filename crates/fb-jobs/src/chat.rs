//! Chat (`/chat/v1`): threads between a signed-in person and a declared agent whose file says `chat:`.
//!
//! Each message a person sends is a job of that agent's, whose input is the thread so far. Its run acts as the person
//! (their role and claims judge what it merges) and is held to their rows: in its world it reads and changes only the
//! rows whose `chat.owner_column` holds their user id (tables without that column read whole). Their token is never
//! kept: the run keeps the claims it carried.
//!
//! The caller is the person (their access token: the thread's owner is their `sub`), or the service key with
//! `user_id` (a back end speaking for one of its people). `POST /threads/:id/messages` with
//! `Accept: text/event-stream` streams the turn as it happens (`message`, `text`, `tool`, `done`), step by step; without
//! it, it answers 202 and the reply is read from the thread. A reply whose changes wait for review is `held` until a
//! person decides; every change of a message's status is broadcast on realtime topic `thread:<id>` (ids and status
//! only).

use crate::{Fail, Jobs, Res, now_ms};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use fb_auth::Role;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::time::{Duration, Instant};

pub const PREFIX: &str = "/chat/v1";
const MAX_CONTENT: usize = 20_000;
/// How long a stream follows a turn before it ends with the message as it is then (the client reads the rest from the
/// thread, or opens the message's stream again).
const STREAM_FOR: Duration = Duration::from_secs(600);

pub fn router(j: Jobs) -> Router {
    let p = PREFIX;
    Router::new()
        .route(&format!("{p}/threads"), post(create_thread).get(list_threads))
        .route(&format!("{p}/threads/{{id}}"), get(get_thread).delete(delete_thread))
        .route(&format!("{p}/threads/{{id}}/messages"), post(send))
        .route(&format!("{p}/threads/{{id}}/messages/{{mid}}/stream"), get(stream_again))
        .with_state(j)
}

type Out = Result<Response, Fail>;

fn body(b: &axum::body::Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))
}

/// Whom a request speaks for.
struct Person {
    user_id: String,
    /// Their token's claims (the service key's say-so: `{sub, role}`).
    claims: Value,
}

const MSG_COLS: &str = "id, thread_id, seq, role, content, status, job_id, run_id, error, created_at, updated_at";

fn show_message(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "thread_id": r.get::<_, String>(1), "seq": r.get::<_, i64>(2),
        "role": r.get::<_, String>(3), "content": r.get::<_, String>(4), "status": r.get::<_, String>(5),
        "job_id": r.get::<_, Option<String>>(6), "run_id": r.get::<_, Option<String>>(7),
        "error": r.get::<_, Option<String>>(8), "created_at": r.get::<_, i64>(9), "updated_at": r.get::<_, i64>(10),
    })
}

fn show_thread(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "agent": r.get::<_, String>(1), "user_id": r.get::<_, String>(2),
        "title": r.get::<_, Option<String>>(3), "created_at": r.get::<_, i64>(4), "updated_at": r.get::<_, i64>(5),
    })
}

/// Assistant statuses that end a turn; `held` ends it too, though it changes again once someone decides.
fn settled(status: &str) -> bool {
    status != "working"
}

impl Jobs {
    async fn person(&self, h: &HeaderMap, given: Option<&str>) -> Res<Person> {
        let caller = self.inner.auth.caller(h).await.map_err(|e| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", e.message))?;
        match caller.role {
            Role::Authenticated => {
                let sub = caller.user_id().ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the access token has no sub"))?.to_string();
                if given.is_some_and(|g| g != sub) {
                    return Err(Fail::forbidden("user_id is the service key's to give: a person chats as themself"));
                }
                Ok(Person { user_id: sub, claims: caller.claims })
            }
            Role::Service => {
                let uid = given.filter(|u| !u.is_empty() && u.len() <= 200).ok_or_else(|| {
                    Fail::bad("user_id: whom the service key speaks for (the person's id, as their token's sub would be)")
                })?;
                Ok(Person { user_id: uid.to_string(), claims: json!({ "sub": uid, "role": "authenticated" }) })
            }
            Role::Anon => Err(Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "chat is for a signed-in person: send their access token")),
        }
    }

    /// A thread of `p`'s (or not found: another person's thread is not shown to exist).
    async fn thread_of(&self, p: &Person, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c
            .query("select id, agent, user_id, title, created_at, updated_at from chat.threads where id = $1 and user_id = $2", &[&id, &p.user_id])
            .await?;
        rows.first().map(show_thread).ok_or_else(|| Fail::not_found(format!("no thread {id}")))
    }

    /// The agent's file's `chat:` setting, or why it can't be chatted with.
    async fn chat_setting(&self, agent: &str) -> Res<crate::agent::def::Chat> {
        let f = self.function(agent).await.map_err(|_| Fail::not_found(format!("no declared agent {agent}")))?;
        if f.runtime != "agent" {
            return Err(Fail::bad(format!("{agent} is a function, not a declared agent")));
        }
        if f.disabled {
            return Err(Fail::conflict("disabled", format!("{agent} is disabled")));
        }
        let (files, _, _) = self.files(&f, None).await?;
        let d = crate::agent::def::parse(files.get(crate::agent::def::FILE).and_then(Value::as_str).unwrap_or_default(), &files)
            .map_err(|e| Fail::conflict("broken", format!("{agent}'s file: {e}")))?;
        d.chat.ok_or_else(|| Fail::bad(format!("{agent} isn't for chat: its file has no `chat:` setting")))
    }

    async fn message(&self, id: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c.query(&format!("select {MSG_COLS} from chat.messages where id = $1"), &[&id]).await?;
        rows.first().map(show_message).ok_or_else(|| Fail::not_found(format!("no message {id}")))
    }

    /// Sends `content` as `p` in thread `t`: the person's message, and the agent's, working, with its job queued.
    async fn send_turn(&self, p: &Person, t: &Value, content: &str) -> Res<(Value, Value)> {
        let agent = t["agent"].as_str().unwrap_or_default();
        let thread = t["id"].as_str().unwrap_or_default();
        let setting = self.chat_setting(agent).await?;
        let f = self.function(agent).await?;
        let (uid, aid, history) = {
            let c = self.db().conn().await?;
            let busy = c.query("select id from chat.messages where thread_id = $1 and status = 'working' limit 1", &[&thread]).await?;
            if !busy.is_empty() {
                return Err(Fail::conflict("busy", "the agent is still answering this thread's last message"));
            }
            // the thread so far: the person's messages, and the replies that stood (done, or held for review)
            let limit = setting.history as i64;
            let rows = c
                .query(
                    "select role, content from chat.messages where thread_id = $1 and (role = 'user' or status in ('done', 'held')) \
                     order by seq desc limit $2",
                    &[&thread, &limit],
                )
                .await?;
            let mut history: Vec<Value> = rows.iter().rev().map(|r| json!({ "role": r.get::<_, String>(0), "content": r.get::<_, String>(1) })).collect();
            history.push(json!({ "role": "user", "content": content }));
            let seq: i64 = c.query_one("select coalesce(max(seq), 0) from chat.messages where thread_id = $1", &[&thread]).await?.get(0);
            let now = now_ms();
            let (uid, aid) = (fb_core::id("msg_"), fb_core::id("msg_"));
            c.execute(
                "insert into chat.messages (id, thread_id, seq, role, content, status, created_at, updated_at) values ($1, $2, $3, 'user', $4, 'done', $5, $5)",
                &[&uid, &thread, &(seq + 1), &content, &now],
            )
            .await?;
            c.execute(
                "insert into chat.messages (id, thread_id, seq, role, content, status, created_at, updated_at) values ($1, $2, $3, 'assistant', '', 'working', $4, $4)",
                &[&aid, &thread, &(seq + 2), &now],
            )
            .await?;
            (uid, aid, history)
        };
        let with = json!({
            "act_as": { "role": "authenticated", "settings": {
                "request.jwt.claims": p.claims.to_string(), "request.jwt.claim.sub": p.user_id,
            } },
            "tenant": { "column": setting.owner_column, "value": p.user_id },
        });
        // no connection is held meanwhile: queuing wakes the worker, which needs some of its own
        let job = match self.enqueue_with(&f, &json!({ "messages": history, "memory": { "user_id": p.user_id, "thread": thread } }), &with, "chat").await {
            Ok(j) => j,
            Err(e) => {
                let c = self.db().conn().await?;
                let _ = c
                    .execute("update chat.messages set status = 'failed', error = $2, updated_at = $3 where id = $1", &[&aid, &e.message, &now_ms()])
                    .await;
                return Err(e);
            }
        };
        let now = now_ms();
        let title = t["title"].is_null().then(|| content.chars().take(80).collect::<String>());
        {
            let c = self.db().conn().await?;
            c.execute("update chat.messages set job_id = $2 where id = $1", &[&aid, &job["id"].as_str()]).await?;
            c.execute("update chat.threads set updated_at = $2, title = coalesce(title, $3) where id = $1", &[&thread, &now, &title]).await?;
        }
        self.inner.realtime.broadcast(&format!("thread:{thread}"), "message", json!({ "id": aid, "thread_id": thread, "status": "working" }));
        Ok((self.message(&uid).await?, self.message(&aid).await?))
    }

    /// Brings a working or held reply up to date with its job and its run. The message as it is now when it changed.
    pub(crate) async fn settle(&self, id: &str) -> Res<Option<Value>> {
        let m = self.message(id).await?;
        let status = m["status"].as_str().unwrap_or_default().to_string();
        let mut content: Option<String> = None;
        let mut run: Option<String> = m["run_id"].as_str().map(String::from);
        let mut error: Option<String> = None;
        let next: String = match status.as_str() {
            "working" => {
                let Some(job) = m["job_id"].as_str() else { return Ok(None) };
                let rows = {
                    let c = self.db().conn().await?;
                    c.query("select status, result, error, merge, agent_run from jobs.jobs where id = $1", &[&job]).await?
                };
                let Some(r) = rows.first() else {
                    let c = self.db().conn().await?;
                    let n = c
                        .execute(
                            "update chat.messages set status = 'failed', error = 'its job is gone', updated_at = $2 where id = $1 and status = 'working'",
                            &[&id, &now_ms()],
                        )
                        .await?;
                    drop(c);
                    return if n == 0 { Ok(None) } else { Ok(Some(self.message(id).await?)) };
                };
                let js: String = r.get(0);
                run = r.get::<_, Option<String>>(4).or(run);
                match js.as_str() {
                    "succeeded" => {
                        let result: Value = r.get::<_, Option<String>>(1).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                        content = Some(match result {
                            Value::String(s) => s,
                            Value::Null => String::new(),
                            v => serde_json::to_string_pretty(&v).unwrap_or_default(),
                        });
                        let merge: Value = r.get::<_, Option<String>>(3).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                        match merge["status"].as_str() {
                            Some("held") => "held".into(),
                            Some("conflict") | Some("error") => {
                                error = Some(format!("its changes weren't merged: {}", merge["message"].as_str().unwrap_or("a conflict")));
                                "failed".into()
                            }
                            _ => "done".into(),
                        }
                    }
                    "failed" => {
                        error = Some(r.get::<_, Option<String>>(2).unwrap_or_else(|| "its job failed".into()));
                        "failed".into()
                    }
                    "canceled" => {
                        error = Some("canceled".into());
                        "failed".into()
                    }
                    _ => return Ok(None),
                }
            }
            "held" => {
                let (Some(agents), Some(r)) = (self.agents(), run.as_deref()) else { return Ok(None) };
                match agents.run_status(r).await.ok().as_deref() {
                    Some("merged") => "done".into(),
                    Some("rejected") => "rejected".into(),
                    Some("expired") | Some("discarded") => "expired".into(),
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let n = {
            let c = self.db().conn().await?;
            c.execute(
                "update chat.messages set status = $3, content = coalesce($4, content), run_id = $5, error = coalesce($6, error), \
                 updated_at = $7 where id = $1 and status = $2",
                &[&id, &status, &next, &content, &run, &error, &now_ms()],
            )
            .await?
        };
        if n == 0 {
            return Ok(None);
        }
        let thread = m["thread_id"].as_str().unwrap_or_default();
        self.inner.realtime.broadcast(&format!("thread:{thread}"), "message", json!({ "id": id, "thread_id": thread, "status": next }));
        Ok(Some(self.message(id).await?))
    }

    /// Settles replies whose job or run moved on.
    async fn settle_all(&self) -> Res<()> {
        let rows = {
            let c = self.db().conn().await?;
            c.query("select id from chat.messages where status in ('working', 'held') order by updated_at limit 200", &[]).await?
        };
        for r in rows {
            let id: String = r.get(0);
            if let Err(e) = self.settle(&id).await {
                tracing::debug!(message = %id, "chat: settling a reply: {}", e.message);
            }
        }
        Ok(())
    }

    /// What a turn's steps say so far, from `seen` on: `(event, data)` for each new step.
    async fn new_steps(&self, job: &str, seen: &mut HashSet<String>) -> Res<Vec<(String, Value)>> {
        let c = self.db().conn().await?;
        let rows = c.query("select name, result from jobs.steps where job_id = $1 order by created_at, name", &[&job]).await?;
        let mut out = vec![];
        for r in rows {
            let name: String = r.get(0);
            if !seen.insert(name.clone()) {
                continue;
            }
            let v: Value = serde_json::from_str(&r.get::<_, String>(1)).unwrap_or(Value::Null);
            if name.starts_with("model.") {
                let msg = &v["message"];
                let text = match &msg["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(""),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    out.push(("text".into(), json!({ "step": name, "text": text })));
                }
            } else if name.starts_with("tool.") {
                out.push(("tool".into(), json!({ "step": name, "name": v["name"], "is_error": v["is_error"] })));
            }
        }
        Ok(out)
    }

    /// The SSE stream of reply `aid`: `message` (both messages, when `first` has them), each step as it is kept, then
    /// `done` with the reply as it is when its turn ends.
    fn stream(&self, first: Option<Value>, aid: String) -> Response {
        let j = self.clone();
        let (tx, rx) = tokio::sync::mpsc::channel::<Event>(64);
        tokio::spawn(async move {
            let ev = |name: &str, v: &Value| Event::default().event(name).data(v.to_string());
            if let Some(f) = first
                && tx.send(ev("message", &f)).await.is_err()
            {
                return;
            }
            let mut seen = HashSet::new();
            let started = Instant::now();
            loop {
                let m = match j.settle(&aid).await {
                    Ok(Some(m)) => m,
                    Ok(None) => match j.message(&aid).await {
                        Ok(m) => m,
                        Err(e) => {
                            let _ = tx.send(ev("error", &json!({ "message": e.message }))).await;
                            return;
                        }
                    },
                    Err(e) => {
                        let _ = tx.send(ev("error", &json!({ "message": e.message }))).await;
                        return;
                    }
                };
                if let Some(job) = m["job_id"].as_str()
                    && let Ok(steps) = j.new_steps(job, &mut seen).await
                {
                    for (name, data) in steps {
                        if tx.send(ev(&name, &data)).await.is_err() {
                            return;
                        }
                    }
                }
                if settled(m["status"].as_str().unwrap_or_default()) || started.elapsed() > STREAM_FOR {
                    let _ = tx.send(ev("done", &m)).await;
                    return;
                }
                if tx.is_closed() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        });
        let s = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (Ok::<_, Infallible>(e), rx)) });
        Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))).into_response()
    }
}

/// Settles replies in the background, so a held reply follows its review with no one watching.
pub(crate) fn start_settler(j: Jobs) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = j.settle_all().await {
                tracing::debug!("chat: {}", e.message);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

fn wants_stream(h: &HeaderMap, q: &HashMap<String, String>) -> bool {
    q.get("stream").is_some_and(|s| s == "true" || s == "1")
        || h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream"))
}

/// `POST /threads` `{agent, title?, user_id?}`.
async fn create_thread(State(j): State<Jobs>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let req = body(&b)?;
    let p = j.person(&h, req["user_id"].as_str()).await?;
    let agent = req["agent"].as_str().filter(|a| !a.is_empty()).ok_or_else(|| Fail::bad("agent: the declared agent to chat with"))?;
    j.chat_setting(agent).await?;
    let title = match &req["title"] {
        Value::Null => None,
        Value::String(t) if t.chars().count() <= 200 => Some(t.clone()),
        _ => return Err(Fail::bad("title: at most 200 characters")),
    };
    let id = fb_core::id("thr_");
    let now = now_ms();
    let c = j.db().conn().await?;
    c.execute(
        "insert into chat.threads (id, agent, user_id, title, created_at, updated_at) values ($1, $2, $3, $4, $5, $5)",
        &[&id, &agent, &p.user_id, &title, &now],
    )
    .await?;
    drop(c);
    let mut t = j.thread_of(&p, &id).await?;
    t["messages"] = json!([]);
    Ok((StatusCode::CREATED, Json(t)).into_response())
}

/// `GET /threads?agent=&user_id=`: the person's threads, the latest first.
async fn list_threads(State(j): State<Jobs>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    let p = j.person(&h, q.get("user_id").map(String::as_str)).await?;
    let agent = q.get("agent").cloned();
    let c = j.db().conn().await?;
    let rows = c
        .query(
            "select id, agent, user_id, title, created_at, updated_at from chat.threads where user_id = $1 \
             and ($2::text is null or agent = $2) order by updated_at desc limit 200",
            &[&p.user_id, &agent],
        )
        .await?;
    Ok(Json(json!({ "threads": rows.iter().map(show_thread).collect::<Vec<_>>() })).into_response())
}

/// `GET /threads/:id?user_id=`: the thread and its messages.
async fn get_thread(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let p = j.person(&h, q.get("user_id").map(String::as_str)).await?;
    let mut t = j.thread_of(&p, &id).await?;
    let c = j.db().conn().await?;
    let rows = c.query(&format!("select {MSG_COLS} from chat.messages where thread_id = $1 order by seq"), &[&id]).await?;
    t["messages"] = json!(rows.iter().map(show_message).collect::<Vec<_>>());
    Ok(Json(t).into_response())
}

/// `DELETE /threads/:id?user_id=`: the thread and its messages (runs and jobs stay, as history).
async fn delete_thread(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let p = j.person(&h, q.get("user_id").map(String::as_str)).await?;
    j.thread_of(&p, &id).await?;
    let c = j.db().conn().await?;
    c.execute("delete from chat.messages where thread_id = $1", &[&id]).await?;
    c.execute("delete from chat.threads where id = $1", &[&id]).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /threads/:id/messages` `{content, user_id?}`: 202 with `{message, reply}`, or the turn as an SSE stream.
async fn send(State(j): State<Jobs>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, b: axum::body::Bytes) -> Out {
    let req = body(&b)?;
    let p = j.person(&h, req["user_id"].as_str().or(q.get("user_id").map(String::as_str))).await?;
    let content = req["content"].as_str().map(str::trim).filter(|c| !c.is_empty()).ok_or_else(|| Fail::bad("content: the message's text"))?;
    if content.len() > MAX_CONTENT {
        return Err(Fail::bad(format!("content: at most {} KB", MAX_CONTENT / 1000)));
    }
    let t = j.thread_of(&p, &id).await?;
    let (mine, reply) = j.send_turn(&p, &t, content).await?;
    let both = json!({ "message": mine, "reply": reply });
    if wants_stream(&h, &q) {
        let aid = reply["id"].as_str().unwrap_or_default().to_string();
        return Ok(j.stream(Some(both), aid));
    }
    Ok((StatusCode::ACCEPTED, Json(both)).into_response())
}

/// `GET /threads/:id/messages/:mid/stream?user_id=`: a reply's turn as an SSE stream again (after a dropped
/// connection): its steps so far, then the rest as they come, then `done`.
async fn stream_again(State(j): State<Jobs>, h: HeaderMap, Path((id, mid)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>) -> Out {
    let p = j.person(&h, q.get("user_id").map(String::as_str)).await?;
    j.thread_of(&p, &id).await?;
    let m = j.message(&mid).await?;
    if m["thread_id"] != json!(id) || m["role"] != "assistant" {
        return Err(Fail::not_found(format!("no reply {mid} in thread {id}")));
    }
    Ok(j.stream(None, mid))
}
