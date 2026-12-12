//! Realtime at `/realtime/v1`: a WebSocket (`/realtime/v1/websocket?apikey=...&vsn=2.0.0`, or `1.0.0`) speaking the Phoenix
//! channel protocol supabase-js uses, with
//!
//! - `postgres_changes`: inserts, updates and deletes of the tables that send changes, filtered (`col=eq.value`),
//!   and checked against the subscriber's row-level security before they are sent (see `socket`);
//! - `broadcast`: messages between the clients joined to one topic, from the database (`realtime.send`), and from
//!   `POST /realtime/v1/api/broadcast`;
//! - `presence`: who is on a channel (`track`/`untrack`, `presence_state` and `presence_diff`), see `presence`.
//!
//! A channel joined with `config.private: true` is private: row-level security policies on `realtime.messages`
//! decide who may join it, receive and send there (see `access`). `realtime.private_only` (or the dashboard) refuses
//! public channels.
//!
//! A table sends changes once it has Forkbase's trigger (`forkbase.notify_change`): the tables in
//! `realtime.tables` get it at start (one not made yet gets it once it is), and the service key adds or removes it
//! while running (`/realtime/v1/tables`).
//! Changes reach every Forkbase on the database through `LISTEN forkbase_changes`; while that connection is
//! down (it reconnects), changes are not sent: a client that must not miss any reads the table again on reconnect.

mod access;
mod presence;
mod socket;
mod wire;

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
/// How often the pending tables of `realtime.tables` (missing at start) are looked for in the schema cache.
const ADOPT_EVERY: Duration = Duration::from_secs(5);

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

/// A message to the sockets joined to a topic: a broadcast, or a presence diff.
#[derive(Debug, Clone)]
pub(crate) struct Shout {
    /// The socket that sent it (not sent back to it), or 0.
    pub from: u64,
    pub topic: String,
    /// For the private channel of that name (or the public one).
    pub private: bool,
    /// `broadcast` or `presence_diff`.
    pub event: &'static str,
    pub payload: Value,
    /// A broadcast's payload when a client sent it as bytes (protocol 2.0.0): `payload.payload` is then null.
    pub binary: Option<axum::body::Bytes>,
}

/// How long the `private_only` choice is kept before it is read again (another server may have changed it).
const SETTING_LIFE: Duration = Duration::from_secs(5);
/// How long `realtime.messages` keeps a row.
const KEEP_MS: i64 = 3 * 86_400_000;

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
    /// Tables in `realtime.tables` that didn't exist at start: each gets the trigger once it does (see `adopt`).
    pending: RwLock<BTreeSet<(String, String)>>,
    next_socket: std::sync::atomic::AtomicU64,
    /// The sockets open on this server, for the inspector.
    sockets: std::sync::Mutex<HashMap<u64, SocketInfo>>,
    /// The last `RECENT` changes heard and broadcasts sent: what and where, never the rows or payloads.
    recent: std::sync::Mutex<std::collections::VecDeque<Value>>,
    /// Changes heard since start.
    heard: std::sync::atomic::AtomicU64,
    presence: presence::Presences,
    /// The dashboard's `private_only` (None: the file's), and when it was read.
    private_only: std::sync::Mutex<(Option<bool>, Option<std::time::Instant>)>,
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

pub(crate) fn now_ms() -> i64 {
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
                pending: RwLock::new(BTreeSet::new()),
                next_socket: std::sync::atomic::AtomicU64::new(1),
                sockets: Default::default(),
                recent: Default::default(),
                heard: Default::default(),
                presence: Default::default(),
                private_only: std::sync::Mutex::new((None, None)),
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
    ///
    /// A table in `realtime.tables` that doesn't exist yet doesn't stop the start: it waits in `pending` and gets the
    /// trigger once it is made (on a subscription to it, or within `ADOPT_EVERY` of the schema cache seeing it), and its
    /// changes are sent from then on. A setting that can't work stops it: a schema `rest.schemas` doesn't serve, or a
    /// view (changes come from tables).
    pub async fn start(&self) -> Result<tokio::task::JoinHandle<()>, String> {
        for t in self.inner.cfg.tables.clone() {
            let (s, n) = self.name(&t);
            match self.enable(&s, &n).await {
                Ok(()) => {}
                Err(e) if e.code == "PGRST205" => {
                    tracing::warn!(
                        "realtime.tables {t}: there is no such table yet; its changes are sent once it is made"
                    );
                    self.inner.pending.write().await.insert((s, n));
                }
                Err(e) => return Err(format!("realtime.tables {t}: {}", e.message)),
            }
        }
        self.refresh().await.map_err(|e| e.message)?;
        self.grant().await?;
        self.read_private_only().await.map_err(|e| format!("realtime.settings: {e}"))?;
        let first = self.inner.rest.db().listen(CHANNEL).await.map_err(|e| format!("listening for changes: {e}"))?;
        let me = self.clone();
        Ok(tokio::spawn(async move { me.listen(first).await }))
    }

    /// Lets the API roles use `realtime.messages` (their policies decide what) and its functions.
    async fn grant(&self) -> Result<(), String> {
        let c = self.inner.rest.db().conn().await.map_err(|e| e.to_string())?;
        for q in [
            "grant usage on schema realtime to anon, authenticated, service_role",
            "grant select, insert on realtime.messages to anon, authenticated, service_role",
            "grant execute on function realtime.topic(), realtime.send(jsonb, text, text, boolean) to anon, authenticated, service_role",
        ] {
            if let Err(e) = c.batch_execute(q).await {
                tracing::warn!("{q}: {}", fb_db::sql_words(&e));
            }
        }
        Ok(())
    }

    /// Reads the dashboard's `private_only`, if it set one.
    async fn read_private_only(&self) -> Result<Option<bool>, String> {
        let c = self.inner.rest.db().conn().await.map_err(|e| e.to_string())?;
        let row = c
            .query_opt("select value from realtime.settings where name = 'private_only'", &[])
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        let v = match row {
            Some(r) => {
                let text: String = r.get(0);
                Some(serde_json::from_str::<bool>(&text).map_err(|_| format!("private_only is {text:?}, not true or false"))?)
            }
            None => None,
        };
        *self.inner.private_only.lock().unwrap() = (v, Some(std::time::Instant::now()));
        Ok(v)
    }

    /// Whether only private channels may be joined now.
    pub async fn private_only(&self) -> bool {
        let (v, at) = *self.inner.private_only.lock().unwrap();
        let v = if at.is_none_or(|t| t.elapsed() > SETTING_LIFE) {
            match self.read_private_only().await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("realtime: reading private_only: {e}");
                    v
                }
            }
        } else {
            v
        };
        v.unwrap_or(self.inner.cfg.private_only)
    }

    /// Sets `private_only` for every server on this database (None: back to the file's).
    pub async fn set_private_only(&self, v: Option<bool>) -> Res<()> {
        let c = self.inner.rest.db().conn().await.map_err(RestError::internal)?;
        let r = match v {
            Some(b) => {
                c.execute(
                    "insert into realtime.settings (name, value, updated_at) values ('private_only', $1, $2) \
                     on conflict (name) do update set value = excluded.value, updated_at = excluded.updated_at",
                    &[&b.to_string(), &now_ms()],
                )
                .await
            }
            None => c.execute("delete from realtime.settings where name = 'private_only'", &[]).await,
        };
        r.map_err(|e| RestError::from_sql(&e, Role::Service))?;
        *self.inner.private_only.lock().unwrap() = (v, Some(std::time::Instant::now()));
        Ok(())
    }

    pub(crate) fn presence_limit(&self) -> usize {
        self.inner.cfg.presence_limit
    }

    pub(crate) fn presences(&self) -> &presence::Presences {
        &self.inner.presence
    }

    /// A presence diff to the channel's sockets.
    pub(crate) fn presence_diff(&self, ch: &presence::Channel, d: &presence::Diff) {
        let _ = self.inner.shouts.send(Arc::new(Shout {
            from: 0,
            topic: ch.0.clone(),
            private: ch.1,
            event: "presence_diff",
            payload: d.payload(),
            binary: None,
        }));
    }

    /// A broadcast row from the database (`realtime.send`, an insert, the REST endpoint): to the channel's sockets.
    async fn from_database(&self, v: &Value) {
        let v = if v["too_big"].as_bool() == Some(true) {
            let Some(id) = v["id"].as_str() else { return };
            match self.read_message(id).await {
                Ok(Some(m)) => m,
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!("realtime: reading broadcast {id}: {e}");
                    return;
                }
            }
        } else {
            v.clone()
        };
        let Some(topic) = v["topic"].as_str() else { return };
        let payload = json!({ "type": "broadcast", "event": v["event"], "payload": v["payload"], "meta": { "id": v["id"] } });
        self.shout(Shout {
            from: 0,
            topic: format!("realtime:{topic}"),
            private: v["private"].as_bool().unwrap_or(false),
            event: "broadcast",
            payload,
            binary: None,
        });
    }

    async fn read_message(&self, id: &str) -> Result<Option<Value>, String> {
        let c = self.inner.rest.db().conn().await.map_err(|e| e.to_string())?;
        let r = c
            .query_opt("select id, topic, event, payload::text, private from realtime.messages where id = $1", &[&id])
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        Ok(r.map(|r| {
            let payload: Option<String> = r.get(3);
            json!({ "id": r.get::<_, String>(0), "topic": r.get::<_, String>(1), "event": r.get::<_, Option<String>>(2),
                    "payload": payload.and_then(|p| serde_json::from_str::<Value>(&p).ok()).unwrap_or(Value::Null),
                    "private": r.get::<_, bool>(4) })
        }))
    }

    /// Removes `realtime.messages` rows older than three days.
    async fn prune(&self) {
        let cut = now_ms() - KEEP_MS;
        match self.inner.rest.db().conn().await {
            Ok(c) => {
                if let Err(e) = c.execute("delete from realtime.messages where inserted_at < $1", &[&cut]).await {
                    tracing::warn!("realtime: removing old messages: {}", fb_db::sql_words(&e));
                }
            }
            Err(e) => tracing::warn!("realtime: removing old messages: {e}"),
        }
    }

    /// Sends the broadcasts `msgs` through the database (so every server's subscribers get them).
    async fn store(&self, msgs: &[(String, String, Value, bool)]) -> Res<()> {
        let mut c = self.inner.rest.db().conn().await.map_err(RestError::internal)?;
        let tx = c.transaction().await.map_err(|e| RestError::from_sql(&e, Role::Service))?;
        let at = now_ms();
        for (topic, event, payload, private) in msgs {
            tx.execute(
                "insert into realtime.messages (id, topic, extension, event, payload, private, inserted_at, updated_at) \
                 values ($1, $2, 'broadcast', $3, ($4::text)::jsonb, $5, $6, $6)",
                &[&fb_core::id("rtm_"), topic, event, &payload.to_string(), private, &at],
            )
            .await
            .map_err(|e| RestError::from_sql(&e, Role::Service))?;
        }
        tx.commit().await.map_err(|e| RestError::from_sql(&e, Role::Service))?;
        Ok(())
    }

    async fn listen(self, mut l: fb_db::Listening) {
        let mut wait = Duration::from_secs(1);
        let mut prune = tokio::time::interval(Duration::from_secs(3600));
        let mut adopt = tokio::time::interval(ADOPT_EVERY);
        loop {
            loop {
                let n = tokio::select! {
                    n = l.next() => n,
                    _ = prune.tick() => {
                        self.prune().await;
                        continue;
                    }
                    _ = adopt.tick() => {
                        self.adopt().await;
                        continue;
                    }
                };
                let Some(n) = n else { break };
                wait = Duration::from_secs(1);
                if let Ok(v) = serde_json::from_str::<Value>(&n.payload)
                    && v["kind"] == "broadcast"
                {
                    self.from_database(&v).await;
                    continue;
                }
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

    /// Gives the pending tables (in `realtime.tables`, missing at start) that the schema cache now has their trigger.
    /// Reads only the cache, which follows the catalog on its own: a waiting table costs no catalog reads.
    async fn adopt(&self) {
        if self.inner.pending.read().await.is_empty() {
            return;
        }
        let Ok(schema) = self.inner.rest.schema().await else { return };
        let ready: Vec<(String, String)> =
            self.inner.pending.read().await.iter().filter(|(s, t)| schema.table(s, t).is_some()).cloned().collect();
        for (s, t) in ready {
            self.adopt_one(&s, &t).await;
        }
    }

    /// The trigger for pending `schema.table`, now that it exists: true once it sends changes. A view (or another
    /// setting that can't work) is dropped from pending with a warning; a passing failure is tried again later.
    async fn adopt_one(&self, schema: &str, table: &str) -> bool {
        let key = (schema.to_string(), table.to_string());
        match self.enable(schema, table).await {
            Ok(()) => {
                self.inner.pending.write().await.remove(&key);
                tracing::info!("realtime.tables {schema}.{table}: made now; its changes are sent from here on");
                true
            }
            Err(e) if e.code == "PGRST205" => false,
            Err(e) if e.status.is_client_error() => {
                self.inner.pending.write().await.remove(&key);
                tracing::warn!("realtime.tables {schema}.{table}: {}; it won't send changes", e.message);
                false
            }
            Err(e) => {
                tracing::warn!("realtime.tables {schema}.{table}: giving it the trigger: {} (tried again)", e.message);
                false
            }
        }
    }

    pub(crate) async fn is_enabled(&self, schema: &str, table: &str) -> bool {
        let key = (schema.to_string(), table.to_string());
        if self.inner.enabled.read().await.contains(&key) {
            return true;
        }
        // a table of realtime.tables made since the start: its trigger now, so this subscription works at once
        if self.inner.pending.read().await.contains(&key) {
            return self.adopt_one(schema, table).await;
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
            .route(&format!("{PREFIX}/api/broadcast"), axum::routing::post(rest_broadcast))
            .route(&format!("{PREFIX}/settings"), get(settings).patch(change_settings))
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

    /// Sends a broadcast from the server to every client joined to the public channel `topic` (as
    /// `supabase.channel(topic)` names it): `{"type": "broadcast", "event": event, "payload": payload}`. Only to this
    /// server's clients.
    pub fn broadcast(&self, topic: &str, event: &str, payload: Value) {
        self.shout(Shout {
            from: 0,
            topic: format!("realtime:{topic}"),
            private: false,
            event: "broadcast",
            payload: json!({ "type": "broadcast", "event": event, "payload": payload }),
            binary: None,
        });
    }

    pub(crate) fn shout(&self, s: Shout) {
        self.note(json!({ "at": now_ms(), "kind": "broadcast", "topic": s.topic, "private": s.private,
                          "event": s.payload["event"],
                          "bytes": s.payload.to_string().len() + s.binary.as_ref().map_or(0, |b| b.len()) }));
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
        let mut channels: std::collections::BTreeMap<(String, bool), u64> = Default::default();
        for s in &sockets {
            for t in s["topics"].as_array().into_iter().flatten() {
                let key = (t["name"].as_str().unwrap_or_default().to_string(), t["private"].as_bool().unwrap_or(false));
                *channels.entry(key).or_default() += 1;
            }
        }
        let presence = self.inner.presence.counts();
        let tables: Vec<String> = self.inner.enabled.read().await.iter().map(|(s, t)| format!("{s}.{t}")).collect();
        let recent: Vec<Value> = self.inner.recent.lock().unwrap().iter().cloned().collect();
        Ok(json!({
            "sockets": sockets,
            "channels": channels
                .into_iter()
                .map(|((n, p), c)| {
                    let present = presence.get(&(n.clone(), p)).copied().unwrap_or(0);
                    json!({ "name": n, "private": p, "sockets": c, "presence": present })
                })
                .collect::<Vec<_>>(),
            "private_only": self.private_only().await,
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
    let vsn = match wire::Vsn::parse(q.get("vsn").map(String::as_str)) {
        Ok(v) => v,
        Err(e) => return RestError::parse(e).into_response(),
    };
    ws.max_message_size(1 << 20).on_upgrade(move |s| socket::run(rt, s, key, caller, vsn))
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
    let pending: Vec<String> = rt.inner.pending.read().await.iter().map(|(s, t)| format!("{s}.{t}")).collect();
    Ok(Json(json!({ "tables": t, "pending": pending })))
}

async fn inspect(State(rt): State<Realtime>, h: HeaderMap) -> Res<Json<Value>> {
    service(&rt, &h).await?;
    Ok(Json(rt.inspect().await?))
}

/// `GET /realtime/v1/settings`: `{"private_only", "private_only_source", "presence_limit"}`.
async fn settings(State(rt): State<Realtime>, h: HeaderMap) -> Res<Json<Value>> {
    service(&rt, &h).await?;
    let set = rt.read_private_only().await.map_err(RestError::internal)?;
    Ok(Json(json!({
        "private_only": set.unwrap_or(rt.inner.cfg.private_only),
        "private_only_source": if set.is_some() { "dashboard" } else { "file" },
        "presence_limit": rt.inner.cfg.presence_limit,
    })))
}

/// `PATCH /realtime/v1/settings` `{"private_only": true | false | null}` (null: back to the file's).
async fn change_settings(State(rt): State<Realtime>, h: HeaderMap, body: axum::body::Bytes) -> Res<Json<Value>> {
    service(&rt, &h).await?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| RestError::parse(format!("the body is not JSON: {e}")))?;
    let Some(m) = v.as_object() else { return Err(RestError::parse("send {\"private_only\": true}")) };
    if let Some(k) = m.keys().find(|k| *k != "private_only") {
        return Err(RestError::parse(format!("{k} is not a setting here: private_only only")));
    }
    match m.get("private_only") {
        Some(Value::Bool(b)) => rt.set_private_only(Some(*b)).await?,
        Some(Value::Null) => rt.set_private_only(None).await?,
        Some(_) => return Err(RestError::parse("private_only is true, false or null")),
        None => {}
    }
    settings(State(rt), h).await
}

/// The most messages one `POST /realtime/v1/api/broadcast` takes.
const REST_MESSAGES: usize = 100;

/// `POST /realtime/v1/api/broadcast` `{"messages": [{"topic", "event", "payload", "private"}]}`, as supabase-js sends
/// a channel's message before it has joined: 202. A private message needs the service key, or a person whose
/// insert policies on `realtime.messages` let them send to that topic; with `private_only`, a public one needs the
/// service key.
async fn rest_broadcast(State(rt): State<Realtime>, h: HeaderMap, body: axum::body::Bytes) -> Res<Response> {
    let caller = rt.inner.rest.auth().caller(&h).await.map_err(RestError::from_auth)?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| RestError::parse(format!("the body is not JSON: {e}")))?;
    let list = v["messages"].as_array().ok_or_else(|| RestError::parse("send {\"messages\": [{\"topic\", \"event\", \"payload\"}]}"))?;
    if list.is_empty() {
        return Err(RestError::parse("messages is empty"));
    }
    if list.len() > REST_MESSAGES {
        return Err(RestError::parse(format!("at most {REST_MESSAGES} messages at once")));
    }
    let forbidden = |m: String| RestError::new(StatusCode::FORBIDDEN, "42501", m);
    let mut msgs = vec![];
    for m in list {
        let topic = m["topic"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| RestError::parse("each message needs a topic"))?;
        let topic = topic.strip_prefix("realtime:").unwrap_or(topic).to_string();
        let event = m["event"].as_str().filter(|e| !e.is_empty()).ok_or_else(|| RestError::parse("each message needs an event"))?;
        let private = m["private"].as_bool().unwrap_or(false);
        if private {
            if caller.role == Role::Anon {
                return Err(forbidden(format!("{topic} is private: send a person's access token, or the service key")));
            }
            if !access::may_send(&rt, &caller, &topic).await.map_err(RestError::internal)? {
                return Err(forbidden(format!("Unauthorized: you may not send to the private channel {topic}")));
            }
        } else if caller.role != Role::Service && rt.private_only().await {
            return Err(forbidden("only private channels are allowed here: send with \"private\": true".into()));
        }
        msgs.push((topic, event.to_string(), m["payload"].clone(), private));
    }
    rt.store(&msgs).await?;
    Ok(StatusCode::ACCEPTED.into_response())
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
