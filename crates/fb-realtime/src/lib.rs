//! Realtime at `/realtime/v1`: a WebSocket (`/realtime/v1/websocket?apikey=...&vsn=1.0.0`) speaking the Phoenix
//! channel protocol supabase-js uses, with
//!
//! - `postgres_changes`: inserts, updates and deletes of the tables that send changes, filtered (`col=eq.value`),
//!   and checked against the subscriber's row-level security before they are sent (see `socket`);
//! - `broadcast`: messages between the clients joined to one topic.
//!
//! A table sends changes once it has Forkbase's trigger (`forkbase.notify_change`): the tables in
//! `realtime.tables` get it at start, and the service key adds or removes it while running (`/realtime/v1/tables`).
//! Changes reach every Forkbase on the database through `LISTEN forkbase_changes`; while that connection is
//! down (it reconnects), changes are not sent: a client that must not miss any reads the table again on reconnect.

mod socket;

use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use fb_auth::{Caller, Role};
use fb_core::RealtimeConfig;
use fb_rest::Rest;
use fb_rest::error::{Res, RestError};
use fb_rest::schema::ident;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{RwLock, broadcast};

pub const PREFIX: &str = "/realtime/v1";
const CHANNEL: &str = "forkbase_changes";
const TRIGGER: &str = "forkbase_changes";

/// One row's change, as the trigger sent it.
#[derive(Debug, Clone)]
pub struct Change {
    pub schema: String,
    pub table: String,
    /// `INSERT`, `UPDATE` or `DELETE`.
    pub op: String,
    /// Unix milliseconds.
    pub at: i64,
    pub new: Option<Map<String, Value>>,
    pub old: Option<Map<String, Value>>,
    /// The row was too big for a notification: its values were left out.
    pub too_big: bool,
}

impl Change {
    fn parse(payload: &str) -> Option<Change> {
        let v: Value = serde_json::from_str(payload).ok()?;
        Some(Change {
            schema: v["schema"].as_str()?.to_string(),
            table: v["table"].as_str()?.to_string(),
            op: v["op"].as_str()?.to_string(),
            at: v["at"].as_i64().or_else(|| v["at"].as_f64().map(|f| f as i64)).unwrap_or(0),
            new: v["new"].as_object().cloned(),
            old: v["old"].as_object().cloned(),
            too_big: v["too_big"].as_bool().unwrap_or(false),
        })
    }
}

/// A broadcast from one socket to the others on its topic.
#[derive(Debug, Clone)]
pub(crate) struct Shout {
    pub from: u64,
    pub topic: String,
    pub payload: Value,
}

#[derive(Clone)]
pub struct Realtime {
    inner: Arc<Inner>,
}

struct Inner {
    rest: Rest,
    cfg: RealtimeConfig,
    changes: broadcast::Sender<Arc<Change>>,
    shouts: broadcast::Sender<Arc<Shout>>,
    /// The tables with the trigger, as `(schema, table)`.
    enabled: RwLock<BTreeSet<(String, String)>>,
    next_socket: std::sync::atomic::AtomicU64,
    /// The sockets open on this server, for the inspector.
    sockets: std::sync::Mutex<HashMap<u64, SocketInfo>>,
    /// The last `RECENT` changes heard and broadcasts sent: what and where, never the rows or payloads.
    recent: std::sync::Mutex<std::collections::VecDeque<Value>>,
    /// Changes heard since start.
    heard: std::sync::atomic::AtomicU64,
    /// Since start: sockets opened, messages sent to clients, messages clients sent.
    opened_total: std::sync::atomic::AtomicU64,
    sent_total: std::sync::atomic::AtomicU64,
    received_total: std::sync::atomic::AtomicU64,
}

/// This server's realtime counts, for the dashboard's reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Sockets open now.
    pub open: u64,
    /// Since start.
    pub opened: u64,
    pub sent: u64,
    pub received: u64,
}

/// How many recent messages the inspector keeps.
const RECENT: usize = 200;

/// An open socket, as the inspector shows it.
pub(crate) struct SocketInfo {
    role: &'static str,
    user: Option<String>,
    since: i64,
    topics: Vec<Value>,
    sent: Arc<std::sync::atomic::AtomicU64>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Realtime {
    pub fn new(rest: Rest, cfg: RealtimeConfig) -> Realtime {
        Realtime {
            inner: Arc::new(Inner {
                rest,
                cfg,
                changes: broadcast::channel(1024).0,
                shouts: broadcast::channel(1024).0,
                enabled: RwLock::new(BTreeSet::new()),
                next_socket: std::sync::atomic::AtomicU64::new(1),
                sockets: Default::default(),
                recent: Default::default(),
                heard: Default::default(),
                opened_total: Default::default(),
                sent_total: Default::default(),
                received_total: Default::default(),
            }),
        }
    }

    /// Every table change this server hears (the tables with the trigger), for other services: jobs' table triggers.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Change>> {
        self.inner.changes.subscribe()
    }

    pub(crate) fn rest(&self) -> &Rest {
        &self.inner.rest
    }

    /// Gives `realtime.tables` the trigger, then listens for changes (connected when this returns, so a change made
    /// after it is sent); the returned task keeps listening, reconnecting when the connection drops.
    pub async fn start(&self) -> Result<tokio::task::JoinHandle<()>, String> {
        for t in self.inner.cfg.tables.clone() {
            let (s, n) = self.name(&t);
            self.enable(&s, &n).await.map_err(|e| format!("realtime.tables {t}: {}", e.message))?;
        }
        self.refresh().await.map_err(|e| e.message)?;
        let first = self.inner.rest.db().listen(CHANNEL).await.map_err(|e| format!("listening for changes: {e}"))?;
        let me = self.clone();
        Ok(tokio::spawn(async move { me.listen(first).await }))
    }

    async fn listen(self, mut l: fb_db::Listening) {
        let mut wait = Duration::from_secs(1);
        loop {
            while let Some(n) = l.next().await {
                wait = Duration::from_secs(1);
                match Change::parse(&n.payload) {
                    Some(c) => {
                        self.inner.heard.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.note(json!({ "at": now_ms(), "kind": "change", "table": format!("{}.{}", c.schema, c.table),
                                          "op": c.op, "too_big": c.too_big }));
                        let _ = self.inner.changes.send(Arc::new(c));
                    }
                    None => tracing::warn!("realtime: a change that doesn't read: {}", n.payload),
                }
            }
            tracing::warn!("realtime: the connection for changes closed; connecting again (changes meanwhile are not sent)");
            loop {
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(30));
                match self.inner.rest.db().listen(CHANNEL).await {
                    Ok(x) => {
                        l = x;
                        break;
                    }
                    Err(e) => tracing::warn!("realtime: listening for changes: {e}"),
                }
            }
        }
    }

    /// `schema.table` or `table` (in the first served schema).
    fn name(&self, t: &str) -> (String, String) {
        match t.split_once('.') {
            Some((s, n)) => (s.to_string(), n.to_string()),
            None => (self.inner.rest.schemas()[0].clone(), t.to_string()),
        }
    }

    /// Reads which tables have the trigger.
    async fn refresh(&self) -> Res<()> {
        let c = self.inner.rest.db().conn().await.map_err(RestError::internal)?;
        let rows = c
            .query(
                "select n.nspname, c.relname from pg_trigger g join pg_class c on c.oid = g.tgrelid \
                 join pg_namespace n on n.oid = c.relnamespace where g.tgname = $1",
                &[&TRIGGER],
            )
            .await
            .map_err(|e| RestError::internal(fb_db::sql_words(&e)))?;
        *self.inner.enabled.write().await = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
        Ok(())
    }

    pub(crate) async fn is_enabled(&self, schema: &str, table: &str) -> bool {
        let key = (schema.to_string(), table.to_string());
        if self.inner.enabled.read().await.contains(&key) {
            return true;
        }
        // another Forkbase on this database may have added it
        let _ = self.refresh().await;
        self.inner.enabled.read().await.contains(&key)
    }

    pub(crate) async fn enabled_in(&self, schema: &str) -> Vec<String> {
        self.inner.enabled.read().await.iter().filter(|(s, _)| s == schema).map(|(_, t)| t.clone()).collect()
    }

    /// Gives `schema.table` the trigger (again, if it had it).
    pub async fn enable(&self, schema: &str, table: &str) -> Res<()> {
        if !self.inner.rest.schemas().iter().any(|s| s == schema) {
            return Err(RestError::parse(format!("schema {schema} is not served (rest.schemas)")));
        }
        let (_, t) = self.inner.rest.table(schema, table).await?;
        if t.view {
            return Err(RestError::parse(format!("{schema}.{table} is a view: changes come from tables")));
        }
        let tab = t.sql();
        let c = self.inner.rest.db().conn().await.map_err(RestError::internal)?;
        c.batch_execute(&format!(
            "drop trigger if exists {tr} on {tab}; create trigger {tr} after insert or update or delete on {tab} \
             for each row execute function forkbase.notify_change()",
            tr = ident(TRIGGER)
        ))
        .await
        .map_err(|e| RestError::from_sql(&e, Role::Service))?;
        self.inner.enabled.write().await.insert((schema.to_string(), table.to_string()));
        Ok(())
    }

    pub async fn disable(&self, schema: &str, table: &str) -> Res<()> {
        let (_, t) = self.inner.rest.table(schema, table).await?;
        let c = self.inner.rest.db().conn().await.map_err(RestError::internal)?;
        c.batch_execute(&format!("drop trigger if exists {} on {}", ident(TRIGGER), t.sql()))
            .await
            .map_err(|e| RestError::from_sql(&e, Role::Service))?;
        self.inner.enabled.write().await.remove(&(schema.to_string(), table.to_string()));
        Ok(())
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route(&format!("{PREFIX}/websocket"), get(upgrade))
            .route(&format!("{PREFIX}/tables"), get(list).post(add))
            .route(&format!("{PREFIX}/inspect"), get(inspect))
            .route(&format!("{PREFIX}/tables/{{name}}"), delete(remove))
            .with_state(self.clone())
            .layer(axum::middleware::from_fn_with_state(self.inner.rest.auth().clone(), fb_auth::cors))
    }

    pub(crate) fn socket_id(&self) -> u64 {
        self.inner.next_socket.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn changes(&self) -> broadcast::Receiver<Arc<Change>> {
        self.inner.changes.subscribe()
    }

    pub(crate) fn shouts(&self) -> broadcast::Receiver<Arc<Shout>> {
        self.inner.shouts.subscribe()
    }

    /// Sends a broadcast from the server to every client joined to `topic` (as `supabase.channel(topic)` names it):
    /// `{"type": "broadcast", "event": event, "payload": payload}`. Only to this server's clients.
    pub fn broadcast(&self, topic: &str, event: &str, payload: Value) {
        self.shout(Shout { from: 0, topic: format!("realtime:{topic}"), payload: json!({ "type": "broadcast", "event": event, "payload": payload }) });
    }

    pub(crate) fn shout(&self, s: Shout) {
        self.note(json!({ "at": now_ms(), "kind": "broadcast", "topic": s.topic, "event": s.payload["event"],
                          "bytes": s.payload.to_string().len() }));
        let _ = self.inner.shouts.send(Arc::new(s));
    }

    fn note(&self, v: Value) {
        let mut r = self.inner.recent.lock().unwrap();
        if r.len() >= RECENT {
            r.pop_back();
        }
        r.push_front(v);
    }

    /// A socket opened: the counter of messages sent to it.
    pub(crate) fn opened(&self, id: u64, c: &Caller) -> Arc<std::sync::atomic::AtomicU64> {
        let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let user = c.claims["email"].as_str().or(c.claims["sub"].as_str()).map(String::from);
        let info = SocketInfo { role: c.role.as_str(), user, since: now_ms(), topics: vec![], sent: sent.clone() };
        self.inner.opened_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.sockets.lock().unwrap().insert(id, info);
        sent
    }

    /// A socket's topics now: `[{name, role, user, listens}]`.
    pub(crate) fn set_topics(&self, id: u64, topics: Vec<Value>) {
        if let Some(s) = self.inner.sockets.lock().unwrap().get_mut(&id) {
            s.topics = topics;
        }
    }

    /// A message went to a client.
    pub(crate) fn count_sent(&self) {
        self.inner.sent_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// A client sent a message.
    pub(crate) fn count_received(&self) {
        self.inner.received_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Sockets open now, and what was opened, sent and received since start.
    pub fn counts(&self) -> Counts {
        use std::sync::atomic::Ordering::Relaxed;
        Counts {
            open: self.inner.sockets.lock().unwrap().len() as u64,
            opened: self.inner.opened_total.load(Relaxed),
            sent: self.inner.sent_total.load(Relaxed),
            received: self.inner.received_total.load(Relaxed),
        }
    }

    pub(crate) fn closed(&self, id: u64) {
        self.inner.sockets.lock().unwrap().remove(&id);
    }

    /// What the dashboard's realtime inspector shows: this server's sockets and their topics, the tables that send
    /// changes, and the last messages (where they went, not what they said).
    pub async fn inspect(&self) -> Res<Value> {
        self.refresh().await?;
        let sockets: Vec<Value> = {
            let s = self.inner.sockets.lock().unwrap();
            let mut v: Vec<Value> = s
                .iter()
                .map(|(id, i)| {
                    json!({ "id": id, "role": i.role, "user": i.user, "since": i.since, "topics": i.topics,
                            "sent": i.sent.load(std::sync::atomic::Ordering::Relaxed) })
                })
                .collect();
            v.sort_by_key(|x| x["since"].as_i64());
            v
        };
        let mut channels: std::collections::BTreeMap<String, u64> = Default::default();
        for s in &sockets {
            for t in s["topics"].as_array().into_iter().flatten() {
                *channels.entry(t["name"].as_str().unwrap_or_default().to_string()).or_default() += 1;
            }
        }
        let tables: Vec<String> = self.inner.enabled.read().await.iter().map(|(s, t)| format!("{s}.{t}")).collect();
        let recent: Vec<Value> = self.inner.recent.lock().unwrap().iter().cloned().collect();
        Ok(json!({
            "sockets": sockets,
            "channels": channels.into_iter().map(|(n, c)| json!({ "name": n, "sockets": c })).collect::<Vec<_>>(),
            "tables": tables,
            "recent": recent,
            "heard": self.inner.heard.load(std::sync::atomic::Ordering::Relaxed),
        }))
    }

    /// Who `apikey` (and an access token, if any) is.
    pub(crate) async fn caller(&self, apikey: &str, access_token: Option<&str>) -> Res<Caller> {
        let mut h = HeaderMap::new();
        h.insert("apikey", HeaderValue::from_str(apikey).map_err(|_| RestError::parse("the apikey is not valid"))?);
        if let Some(t) = access_token.filter(|t| !t.is_empty() && *t != apikey) {
            h.insert(
                axum::http::header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {t}")).map_err(|_| RestError::parse("the access token is not valid"))?,
            );
        }
        self.inner.rest.auth().caller(&h).await.map_err(RestError::from_auth)
    }
}

async fn upgrade(State(rt): State<Realtime>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let key = q
        .get("apikey")
        .cloned()
        .or_else(|| h.get("apikey").and_then(|v| v.to_str().ok()).map(String::from))
        .unwrap_or_default();
    let caller = match rt.caller(&key, None).await {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    if let Some(v) = q.get("vsn")
        && !v.starts_with("1.")
    {
        return RestError::parse(format!("protocol version {v} is not spoken here: use vsn=1.0.0")).into_response();
    }
    ws.max_message_size(1 << 20).on_upgrade(move |s| socket::run(rt, s, key, caller))
}

async fn service(rt: &Realtime, h: &HeaderMap) -> Res<()> {
    let c = rt.inner.rest.auth().caller(h).await.map_err(RestError::from_auth)?;
    if c.role != Role::Service {
        return Err(RestError::new(StatusCode::FORBIDDEN, "PGRST302", "this takes the service key"));
    }
    Ok(())
}

async fn list(State(rt): State<Realtime>, h: HeaderMap) -> Res<Json<Value>> {
    service(&rt, &h).await?;
    rt.refresh().await?;
    let t: Vec<String> = rt.inner.enabled.read().await.iter().map(|(s, t)| format!("{s}.{t}")).collect();
    Ok(Json(json!({ "tables": t })))
}

async fn inspect(State(rt): State<Realtime>, h: HeaderMap) -> Res<Json<Value>> {
    service(&rt, &h).await?;
    Ok(Json(rt.inspect().await?))
}

async fn add(State(rt): State<Realtime>, h: HeaderMap, body: axum::body::Bytes) -> Res<Response> {
    service(&rt, &h).await?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| RestError::parse(format!("the body is not JSON: {e}")))?;
    let name = v["table"].as_str().ok_or_else(|| RestError::parse("send {\"table\": \"schema.table\"}"))?;
    let (s, t) = rt.name(name);
    rt.enable(&s, &t).await?;
    Ok((StatusCode::CREATED, Json(json!({ "table": format!("{s}.{t}") }))).into_response())
}

async fn remove(State(rt): State<Realtime>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    service(&rt, &h).await?;
    let (s, t) = rt.name(&name);
    rt.disable(&s, &t).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_read_from_the_trigger() {
        let c = Change::parse(r#"{"schema":"public","table":"t","op":"UPDATE","at":1700000000123,"new":{"id":"a"},"old":{"id":"a"}}"#).unwrap();
        assert_eq!((c.op.as_str(), c.at, c.too_big), ("UPDATE", 1700000000123, false));
        assert_eq!(c.new.unwrap()["id"], "a");
        let c = Change::parse(r#"{"schema":"public","table":"t","op":"INSERT","at":1,"too_big":true}"#).unwrap();
        assert!(c.too_big && c.new.is_none());
        assert!(Change::parse("nope").is_none());
    }
}
