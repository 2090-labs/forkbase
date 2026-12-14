//! Agents (`/agents/v1`): each run of an agent works in a world of its own, a copy-on-write branch of the app's data
//! kept by the bundled Chronos engine, and its changes reach the real data only by a merge its merge policy allows,
//! or one a person approves. A merged run can be undone.
//!
//! - **Who:** the service key manages everything. An agent (`POST /agents`) gets a `fba_` token, which starts its
//!   own runs and sees them. A run gets a `fbr_` token for itself, and a `database_url`: any Postgres driver connects
//!   to its world there, as an engine agent made for that run alone (its rights, its policy, its time limit).
//! - **Runs:** `POST /runs` (fork), work through `database_url` or `POST /runs/:id/sql`, `GET /runs/:id/changes`,
//!   `POST /runs/:id/propose` (merged, or held for a person, or a conflict), `approve`, `reject`, `undo`, `discard`.
//! - **Policies as code:** `policies/<name>.toml`, its keys the engine's merge-policy rules, applied at start.
//! - **Approvals:** a held run is announced by webhook (`run.held`), to Slack and by email, with a signed link to a
//!   page that shows the change and approves or rejects it.
//! - **Webhooks:** every event, signed (HMAC-SHA256), retried with backoff. Side effects a merge queues in the engine's
//!   outbox (`NOTIFY ON MERGE`) are sent as `effect.<channel>` events once the merge lands.
//!
//! In chronos mode the engine is the database. In postgres mode Forkbase attaches an engine to the app's
//! Postgres (its `public` tables with a primary key): merges are written back there, in one checked transaction. A
//! table made later is taken by attaching again, once no run is open (`workspace`).

pub mod account_actions;
pub mod accounts;
pub mod actions;
mod checkpoints;
mod conversations;
pub mod companion;
mod declared;
pub mod guardrails;
mod ledger;
mod notify;
mod policies;
mod routes;
mod runs;
mod trials;
pub mod usage;
mod workspace;

pub use trials::{TrialSpec, compare, restore_rows, split_key};

pub use notify::signature;
pub use companion::{Companion, RunInfo};

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fb_auth::keys::Sealer;
use fb_auth::{Auth, Role};
use fb_core::{AgentsConfig, DbMode};
use fb_db::Db;
use fb_engine::{Engine, EngineError};
use serde_json::{Value, json};
use std::sync::Arc;

pub const PREFIX: &str = "/agents/v1";

/// Forkbase's own schemas: an agent never changes them, and in chronos mode never reads their values.
pub const SYSTEM_SCHEMAS: [&str; 10] = ["auth", "storage", "forkbase", "agents", "jobs", "mcp", "observe", "gateway", "realtime", "memory"];

/// An error as the API sends it: `{"code", "message", ...}`.
#[derive(Debug, Clone)]
pub struct Fail {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Option<Value>,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Fail {
        Fail { status, code, message: message.into(), extra: None }
    }
    pub fn bad(message: impl Into<String>) -> Fail {
        Fail::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    pub fn forbidden(message: impl Into<String>) -> Fail {
        Fail::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    pub fn not_found(message: impl Into<String>) -> Fail {
        Fail::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Fail {
        Fail::new(StatusCode::CONFLICT, code, message)
    }
    pub fn internal(e: impl std::fmt::Display) -> Fail {
        tracing::error!("agents: {e}");
        Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "something went wrong on the server: try again")
    }
    pub fn with(mut self, extra: Value) -> Fail {
        self.extra = Some(extra);
        self
    }
}

impl From<EngineError> for Fail {
    fn from(e: EngineError) -> Fail {
        let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY);
        let (status, code) = match e.status {
            0 | 503 => (StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable"),
            s if s >= 500 => (StatusCode::BAD_GATEWAY, "engine"),
            _ => (status, "engine"),
        };
        let mut f = Fail::new(status, code, e.message.clone());
        if e.code.is_some() || e.conflicts.is_some() {
            f.extra = Some(json!({ "sqlstate": e.code, "conflicts": e.conflicts }));
        }
        f
    }
}

impl From<tokio_postgres::Error> for Fail {
    fn from(e: tokio_postgres::Error) -> Fail {
        Fail::internal(fb_db::sql_words(&e))
    }
}

impl From<fb_db::DbError> for Fail {
    fn from(e: fb_db::DbError) -> Fail {
        Fail::internal(e)
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let mut body = json!({ "code": self.code, "message": self.message });
        if let Some(Value::Object(m)) = self.extra {
            for (k, v) in m {
                if !v.is_null() {
                    body[k] = v;
                }
            }
        }
        (self.status, axum::Json(body)).into_response()
    }
}

/// An agent, as kept.
#[derive(Debug, Clone)]
pub struct AgentRow {
    pub id: String,
    pub name: String,
    pub policy: Option<String>,
}

/// Who is calling.
#[derive(Debug, Clone)]
pub enum Who {
    /// The service key: everything.
    Service,
    /// An agent's `fba_` token: its own runs.
    Agent(AgentRow),
    /// A run's `fbr_` token: that run only.
    Run(String),
}

/// The agents service. Cheap to clone.
#[derive(Clone)]
pub struct Agents {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    mode: DbMode,
    cfg: AgentsConfig,
    engine: Engine,
    sealer: Sealer,
    http: reqwest::Client,
    /// Where runs' `database_url` points: the engine's Postgres port.
    pg_host: String,
    /// This server's base URL, for approval links.
    external: String,
    /// Postgres mode: the attached engine.
    ws: Option<workspace::Workspace>,
    /// Chronos mode: Forkbase's own tables, which every policy holds for review.
    system_tables: tokio::sync::RwLock<Vec<String>>,
    /// The run ledger.
    observe: fb_observe::Observe,
    /// `gateway.actions`: auto, on or off.
    actions: String,
    require_action_targets: bool,
    /// Effects queued before this time (Unix ms, kept in `gateway.settings`) are never performed: an upgrade doesn't
    /// send what a webhook consumer may already have handled.
    actions_since: std::sync::atomic::AtomicI64,
    /// Tool calls each open run made on this server, for `max_tool_calls`.
    tool_calls: std::sync::Mutex<std::collections::HashMap<String, i64>>,
    /// What runs change beside their world (agent memory), set once at start.
    companion: std::sync::RwLock<Option<Arc<dyn Companion>>>,
}

/// What `Agents::new` needs beside the database and auth.
pub struct Setup {
    pub mode: DbMode,
    pub cfg: AgentsConfig,
    /// Chronos mode: the engine that is the database. Postgres mode: None (the service attaches its own).
    pub engine: Option<Engine>,
    /// The instance's secret: seals engine tokens and webhook secrets.
    pub secret: String,
    /// The engine's Postgres port, as clients reach it.
    pub pg_host: String,
    pub external_url: String,
    /// Postgres mode: how to run the engine (the folder and source file are chosen by the service).
    pub spec: Option<fb_engine::Spec>,
    /// Postgres mode: the app's database URL, written for the engine to a mode-600 file.
    pub database_url: Option<String>,
    /// The run ledger, where every step of every run is recorded.
    pub observe: fb_observe::Observe,
    /// `gateway.actions`: whether Forkbase performs effects on the built-in channels (auto, on, off).
    pub actions: String,
    /// On hosted projects, missing target lists require a human decision.
    pub require_action_targets: bool,
}

impl Agents {
    pub fn new(db: Db, auth: Auth, s: Setup) -> Result<Agents, String> {
        let (engine, ws) = match s.mode {
            DbMode::Chronos => (s.engine.ok_or("chronos mode needs the engine")?, None),
            DbMode::Postgres => {
                let engine = Engine::new();
                let spec = s.spec.ok_or("postgres mode needs the engine's spec")?;
                let url = s.database_url.ok_or("postgres mode needs database.url")?;
                let ws = workspace::Workspace::new(spec, &url, engine.clone())?;
                (engine, Some(ws))
            }
        };
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("forkbase/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Agents {
            inner: Arc::new(Inner {
                db,
                auth,
                mode: s.mode,
                cfg: s.cfg,
                engine,
                sealer: Sealer::from_secret(&format!("{}:agents", s.secret)),
                http,
                pg_host: s.pg_host,
                external: s.external_url.trim_end_matches('/').to_string(),
                ws,
                system_tables: tokio::sync::RwLock::new(vec![]),
                observe: s.observe,
                actions: s.actions,
                require_action_targets: s.require_action_targets,
                actions_since: std::sync::atomic::AtomicI64::new(i64::MAX),
                tool_calls: Default::default(),
                companion: std::sync::RwLock::new(None),
            }),
        })
    }

    /// Registers what runs change beside their world (agent memory). Once; a second call is ignored.
    pub fn set_companion(&self, c: Arc<dyn Companion>) {
        self.inner.companion.write().unwrap().get_or_insert(c);
    }
    pub(crate) fn companion(&self) -> Option<Arc<dyn Companion>> {
        self.inner.companion.read().unwrap().clone()
    }

    /// A run, for a service beside this one: its status, agent's name and policy.
    pub async fn run_info(&self, id: &str) -> Res<RunInfo> {
        let r = self.run(id).await?;
        let agent = match &r.agent_id {
            Some(a) => self.db().conn().await?.query("select name from agents.agents where id = $1", &[a]).await?.first().map(|r| r.get(0)),
            None => None,
        };
        let person = r.act_as.as_ref().and_then(crate::runs::person_of);
        Ok(RunInfo { id: r.id, status: r.status, agent, policy: r.policy.unwrap_or_else(|| self.cfg().default_policy.clone()), person })
    }

    /// The policy a run or agent without one keeps to (`agents.default_policy`).
    pub fn default_policy(&self) -> &str {
        &self.inner.cfg.default_policy
    }
    pub(crate) fn tool_calls(&self) -> &std::sync::Mutex<std::collections::HashMap<String, i64>> {
        &self.inner.tool_calls
    }
    pub(crate) fn db(&self) -> &Db {
        &self.inner.db
    }
    pub(crate) fn auth(&self) -> &Auth {
        &self.inner.auth
    }
    pub(crate) fn cfg(&self) -> &AgentsConfig {
        &self.inner.cfg
    }
    pub(crate) fn mode(&self) -> DbMode {
        self.inner.mode
    }
    pub fn engine(&self) -> &Engine {
        &self.inner.engine
    }
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.inner.http
    }
    pub(crate) fn sealer(&self) -> &Sealer {
        &self.inner.sealer
    }
    pub(crate) fn external(&self) -> &str {
        &self.inner.external
    }
    /// Where people reach this server (`server.external_url`), for links in messages.
    pub fn external_url(&self) -> &str {
        &self.inner.external
    }
    pub(crate) fn pg_host(&self) -> &str {
        &self.inner.pg_host
    }
    pub(crate) fn ws(&self) -> Option<&workspace::Workspace> {
        self.inner.ws.as_ref()
    }
    pub fn observe(&self) -> &fb_observe::Observe {
        &self.inner.observe
    }

    /// Readies the engine for agents. Chronos mode: masks Forkbase's own tables from agents, sets how far back
    /// merges can be undone, applies the policies. Postgres mode: serves the attached engine left by the last start,
    /// or else attaches one at the first run.
    pub async fn prepare(&self) -> Result<(), String> {
        self.prepare_actions().await.map_err(|e| format!("actions: {}", e.message))?;
        match self.mode() {
            DbMode::Chronos => {
                let tables = self.mask_system_tables().await?;
                *self.inner.system_tables.write().await = tables;
                let q = format!("alter system set history_retention = '{}'", self.cfg().undo_window.replace('\'', "''"));
                if let Err(e) = self.engine().sql(&q, vec![], None).await {
                    tracing::warn!("agents.undo_window {:?}: {}", self.cfg().undo_window, e.message);
                }
                self.sync_policies().await
            }
            DbMode::Postgres => self.ws().expect("postgres mode").resume(self).await.map_err(|e| e.message),
        }
    }

    /// Since when effects are performed: kept from the first start of a version with actions.
    async fn prepare_actions(&self) -> Res<()> {
        let c = self.db().conn().await?;
        c.execute(
            "insert into gateway.settings (key, value) values ('actions_since', $1) on conflict (key) do nothing",
            &[&now_ms().to_string()],
        )
        .await?;
        let rows = c.query("select value from gateway.settings where key = 'actions_since'", &[]).await?;
        let since = rows.first().and_then(|r| r.get::<_, String>(0).parse::<i64>().ok()).unwrap_or_else(now_ms);
        self.inner.actions_since.store(since, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Whether Forkbase performs an effect on a built-in channel queued at `queued` (Unix ms): `gateway.actions` is on,
    /// or auto with no webhook that hears it (a consumer of its own would send it twice).
    pub(crate) async fn performs(&self, channel: &str, queued: i64) -> Res<bool> {
        if !actions::built_in(channel) || queued < self.inner.actions_since.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(false);
        }
        match self.inner.actions.as_str() {
            "on" => Ok(true),
            "off" => Ok(false),
            // a write tool, or a request with a person's account, is made by Forkbase or by nobody: a webhook holds no
            // token for it
            _ if actions::tool_channel(channel).is_some() || actions::account_channel(channel) => Ok(true),
            _ => {
                let c = self.db().conn().await?;
                let kind = format!("effect.{channel}");
                for r in c.query("select events from agents.webhooks", &[]).await? {
                    let filters: Vec<String> = serde_json::from_str(&r.get::<_, String>(0)).unwrap_or_default();
                    if filters.iter().any(|f| notify::matches(f, &kind)) {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }

    /// Chronos mode: Forkbase's own tables, which every policy holds for review.
    pub(crate) async fn system_tables(&self) -> Vec<String> {
        self.inner.system_tables.read().await.clone()
    }

    /// Applies the policies in `agents.policies` (and the default one) to the engine.
    pub(crate) async fn sync_policies(&self) -> Result<(), String> {
        let system = self.inner.system_tables.read().await.clone();
        let names = policies::sync(self.engine(), self.cfg(), &system).await?;
        tracing::info!(?names, "agents: merge policies applied");
        Ok(())
    }

    /// Chronos mode: every column of Forkbase's own tables is masked (NULL) to agents, who then can't read
    /// accounts, sessions or secrets from a world. People and Forkbase itself read them as they are. Returns the
    /// tables, as `schema.table`.
    async fn mask_system_tables(&self) -> Result<Vec<String>, String> {
        let c = self.db().conn().await.map_err(|e| e.to_string())?;
        let rows = c
            .query(
                &format!(
                    "select table_schema, table_name, column_name from information_schema.columns \
                     where table_schema in ({}) order by 1, 2, 3",
                    SYSTEM_SCHEMAS.map(lit).join(", ")
                ),
                &[],
            )
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        let mut tables: Vec<String> = vec![];
        let mut failed = 0;
        for r in &rows {
            let (s, t, col): (String, String, String) = (r.get(0), r.get(1), r.get(2));
            let q = format!("alter table {}.{} alter column {} set masked with null", ident(&s), ident(&t), ident(&col));
            if let Err(e) = c.batch_execute(&q).await {
                failed += 1;
                tracing::debug!("{q}: {}", fb_db::sql_words(&e));
            }
            let name = format!("{s}.{t}");
            if !tables.contains(&name) {
                tables.push(name);
            }
        }
        if failed > 0 && failed == rows.len() {
            return Err("couldn't mask Forkbase's own tables from agents".into());
        }
        Ok(tables)
    }

    /// Who is calling: a `fba_` or `fbr_` token in `Authorization: Bearer`, or the service key.
    pub async fn who(&self, headers: &HeaderMap) -> Res<Who> {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let c = self.db().conn().await?;
        match bearer {
            Some(t) if t.starts_with("fba_") => {
                let rows = c
                    .query(
                        "select id, name, policy from agents.agents where token_hash = $1 and not disabled",
                        &[&fb_core::sha256_hex(t)],
                    )
                    .await?;
                let r = rows.first().ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the agent token is not valid"))?;
                Ok(Who::Agent(AgentRow { id: r.get(0), name: r.get(1), policy: r.get(2) }))
            }
            Some(t) if t.starts_with("fbr_") => {
                let rows = c.query("select id from agents.runs where token_hash = $1", &[&fb_core::sha256_hex(t)]).await?;
                let r = rows.first().ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the run token is not valid"))?;
                Ok(Who::Run(r.get(0)))
            }
            _ => {
                let caller = self
                    .auth()
                    .caller(headers)
                    .await
                    .map_err(|e| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", e.message))?;
                if caller.role == Role::Service {
                    Ok(Who::Service)
                } else {
                    Err(Fail::forbidden("agents are managed with the service key, an agent's token or a run's token"))
                }
            }
        }
    }

    /// Opens a run for `agent` as the service key does (`POST /runs`): its world, its `fbr_` token, its
    /// `database_url`. For jobs that work in a world.
    pub async fn open_run(&self, agent: &str, intent: &str, meta: Value) -> Res<Value> {
        self.create_run(&Who::Service, &json!({ "agent": agent, "intent": intent, "meta": meta })).await
    }

    /// Opens a live run for `agent` as `open_run` does, with `with`'s `act_as` (whom its merge is judged as) and
    /// `tenant` (`{column, value}`: the only rows it sees and changes).
    pub async fn open_run_with(&self, agent: &str, intent: &str, meta: Value, with: &Value) -> Res<Value> {
        let mut req = json!({ "agent": agent, "intent": intent, "meta": meta });
        for k in ["act_as", "tenant"] {
            if !with[k].is_null() {
                req[k] = with[k].clone();
            }
        }
        self.create_run(&Who::Service, &req).await
    }

    /// Opens a trial run for `agent` (`spec`: `{mode, setup, checks, replay_of}`): it never merges, sends nothing and
    /// records no events; proposing it keeps its snapshot and the policy's verdict, and discards it.
    pub async fn open_trial(&self, agent: &str, intent: &str, meta: Value, spec: &Value) -> Res<Value> {
        let mut req = spec.clone();
        req["agent"] = json!(agent);
        req["intent"] = json!(intent);
        req["meta"] = meta;
        self.create_run(&Who::Service, &req).await
    }

    /// A run's snapshot, as the service key sees it.
    pub async fn run_snapshot(&self, id: &str) -> Res<Value> {
        self.snapshot(&Who::Service, id).await
    }

    /// Proposes a run's changes as the service key does: the status (200 merged, 202 held, 409 conflict) and body.
    pub async fn propose_run(&self, id: &str) -> Res<(StatusCode, Value)> {
        self.propose(&Who::Service, id).await
    }

    /// The caller an agent's own token makes, by the agent's name: what MCP clients granted that agent act as.
    pub async fn as_agent(&self, name: &str) -> Res<Who> {
        Ok(Who::Agent(self.agent_named(name).await?))
    }

    /// The agents that aren't disabled: `(name, policy)`.
    pub async fn agent_names(&self) -> Res<Vec<(String, Option<String>)>> {
        let c = self.db().conn().await?;
        let rows = c.query("select name, policy from agents.agents where not disabled order by name", &[]).await?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Discards an open run.
    pub async fn discard_run(&self, id: &str) -> Res<Value> {
        self.discard(&Who::Service, id).await
    }

    /// A run's status (open, held, merged, ...).
    pub async fn run_status(&self, id: &str) -> Res<String> {
        Ok(self.run(id).await?.status)
    }

    /// Records an event (webhooks, the event log); for other services' events, such as `job.failed`.
    pub async fn emit_event(&self, kind: &str, run: Option<&str>, payload: Value) {
        self.emit(kind, run, payload).await
    }

    /// The `/agents/v1` routes.
    pub fn router(&self) -> Router {
        routes::router(self.clone())
    }

    /// The background work: webhook deliveries, the engine's outbox, expiring runs.
    pub fn start(&self) -> Vec<tokio::task::JoinHandle<()>> {
        vec![notify::start_deliveries(self.clone()), notify::start_effects(self.clone()), runs::start_expiry(self.clone())]
    }

    /// Stops the attached engine (postgres mode).
    pub async fn stop(&self) {
        // The companion holds an App clone. Release it when a hosted project sleeps.
        self.inner.companion.write().unwrap().take();
        if let Some(ws) = self.ws() {
            ws.stop().await;
        }
    }
}

impl Who {
    /// Who, as the ledger names them: `service`, `agent:<name>`, `run`.
    pub fn actor(&self) -> String {
        match self {
            Who::Service => "service".into(),
            Who::Agent(a) => format!("agent:{}", a.name),
            Who::Run(id) => format!("run:{id}"),
        }
    }
}

/// `x` as an SQL identifier, quoted.
pub(crate) fn ident(x: &str) -> String {
    format!("\"{}\"", x.replace('"', "\"\""))
}

/// `x` as an SQL string literal.
pub(crate) fn lit(x: &str) -> String {
    format!("'{}'", x.replace('\'', "''"))
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A name made of letters, digits and `_`, at most 63 long.
pub(crate) fn plain_name(x: &str) -> bool {
    !x.is_empty() && x.len() <= 63 && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenants_are_conditions() {
        let t = |v: Value| crate::runs::tenant_of(&Who::Service, &v);
        assert_eq!(t(json!({ "column": "user_id", "value": "a'b" })).unwrap().as_deref(), Some("user_id = 'a''b'"));
        assert_eq!(t(json!({ "column": "org_id", "value": 42 })).unwrap().as_deref(), Some("org_id = '42'"));
        assert_eq!(t(Value::Null).unwrap(), None);
        assert!(t(json!({ "column": "x; drop", "value": "1" })).is_err());
        assert!(t(json!({ "column": "user_id" })).is_err());
        assert!(crate::runs::tenant_of(&Who::Run("r".into()), &json!({ "column": "user_id", "value": "1" })).is_err());
    }

    #[test]
    fn names_and_literals_are_quoted() {
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(lit("it's"), "'it''s'");
        assert!(plain_name("careful_1") && !plain_name("a-b") && !plain_name(""));
    }

    #[test]
    fn engine_errors_keep_their_status() {
        let e = EngineError { status: 409, message: "x".into(), code: Some("40001".into()), conflicts: None };
        let f: Fail = e.into();
        assert_eq!(f.status, StatusCode::CONFLICT);
        let e = EngineError { status: 0, message: "down".into(), code: None, conflicts: None };
        assert_eq!(Fail::from(e).code, "engine_unavailable");
    }
}
