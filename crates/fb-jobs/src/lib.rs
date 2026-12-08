//! Jobs (`/jobs/v1`): functions deployed in TypeScript, JavaScript or Python, run as jobs.
//!
//! - **Functions:** `POST /functions` deploys files (a new version each time) with an entry, limits (time, memory,
//!   attempts, how many at once), variables (sealed) and, optionally, an agent: each job of an agent's function works
//!   in a world of its own (`DATABASE_URL`, `sql()`), and proposes its changes when it ends well.
//! - **Jobs:** started by `POST /functions/:name/invoke` (now, after a delay, at a time, once per idempotency key), by a
//!   schedule (cron, UTC), or by a trigger (a table's inserts, updates and deletes; Forkbase's events, such as
//!   `run.held` or `job.failed`). A job that fails is tried again with backoff up to its attempts.
//! - **Steps:** a function's `step(name, fn)` keeps what `fn` returned; a later attempt of the job gets it back without
//!   running `fn` again. `sleep(name, seconds)` ends the attempt and starts the job again later, steps kept.
//! - **Running:** each attempt is a process (`node`, `python3`) in a fresh folder, with only its own variables, killed
//!   at its time limit; memory is capped (Node's heap; Python's address space on Linux). The end of its output is kept.
//!   This runs code the service key's holder deployed: it is isolation from mistakes, not a sandbox for strangers.
//! - **HTTP:** a function deployed with `http` (`public` or `user`) is called at `/functions/v1/<name>` by apps; see
//!   [`http`].

pub mod agent;
mod chat;
mod cron;
pub mod http;
mod routes;
mod run;
mod store;
mod triggers;

pub use cron::Cron;
pub use fb_agents::{Fail, Res};

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use fb_agents::Agents;
use fb_auth::keys::Sealer;
use fb_auth::{Auth, Role};
use fb_core::JobsConfig;
use fb_db::Db;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PREFIX: &str = "/jobs/v1";

/// A runtime found on this machine.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub bin: PathBuf,
    pub version: String,
    pub major: u32,
    pub minor: u32,
}

/// The jobs service. Cheap to clone.
#[derive(Clone)]
pub struct Jobs {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    cfg: JobsConfig,
    agents: Option<Agents>,
    realtime: fb_realtime::Realtime,
    sealer: Sealer,
    /// The gateway's connections a function is bound to, given to its attempts.
    connections: fb_gateway::Connections,
    /// The tool gateway, for declared agents' `tools.mcp`.
    tools: fb_gateway::Tools,
    /// This process, as a job's `worker`.
    worker: String,
    /// Where a job's process reaches this server.
    base_url: String,
    /// Declared agents' model calls, to this server's own model gateway.
    http: reqwest::Client,
    work: PathBuf,
    node: Option<Runtime>,
    python: Option<Runtime>,
    slots: Arc<tokio::sync::Semaphore>,
    /// Trial jobs' own slots (`jobs.trial_workers`): an eval suite never holds back live work.
    trial_slots: Arc<tokio::sync::Semaphore>,
    wake: tokio::sync::Notify,
    triggers: tokio::sync::RwLock<Vec<store::Trigger>>,
    /// Log drains: each attempt's end goes to the ones that take `functions`.
    observe: Option<fb_observe::Observe>,
    /// The gateway's accounts, for declared agents' `account` tools.
    accounts: Option<fb_gateway::Accounts>,
}

/// What `Jobs::new` needs beside the database and the other services.
pub struct Setup {
    pub cfg: JobsConfig,
    /// The instance's secret: seals functions' variables and worlds' credentials.
    pub secret: String,
    /// The data folder: attempts run in `jobs/work` inside it.
    pub data: PathBuf,
    /// This server's address as a job's process reaches it (`http://127.0.0.1:8000`).
    pub base_url: String,
    /// For the log drains (None: no attempt is logged there).
    pub observe: Option<fb_observe::Observe>,
    /// People's linked accounts, for declared agents' `tools: - account:` (None: those tools are refused).
    pub accounts: Option<fb_gateway::Accounts>,
}

impl Jobs {
    pub fn new(db: Db, auth: Auth, agents: Option<Agents>, realtime: fb_realtime::Realtime, s: Setup) -> Jobs {
        let node = find_runtime(s.cfg.node_bin.as_deref(), "node");
        let python = find_runtime(s.cfg.python_bin.as_deref(), "python3");
        match (&node, &python) {
            (None, None) => tracing::warn!("jobs: no node or python3 found: functions can be deployed but not run here"),
            _ => tracing::info!(
                node = node.as_ref().map(|r| r.version.as_str()),
                python = python.as_ref().map(|r| r.version.as_str()),
                "jobs: runtimes"
            ),
        }
        let slots = Arc::new(tokio::sync::Semaphore::new(s.cfg.workers));
        let trial_slots = Arc::new(tokio::sync::Semaphore::new(s.cfg.trial_workers.max(1)));
        let connections = fb_gateway::Connections::new(db.clone(), &s.secret, false);
        let tools = fb_gateway::Tools::new(db.clone(), connections.clone());
        Jobs {
            inner: Arc::new(Inner {
                db,
                auth,
                agents,
                realtime,
                sealer: Sealer::from_secret(&format!("{}:jobs", s.secret)),
                tools,
                connections,
                worker: fb_core::id("wrk_"),
                base_url: s.base_url.trim_end_matches('/').to_string(),
                http: reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_default(),
                work: s.data.join("jobs").join("work"),
                node,
                python,
                slots,
                trial_slots,
                wake: tokio::sync::Notify::new(),
                triggers: tokio::sync::RwLock::new(vec![]),
                observe: s.observe,
                accounts: s.accounts,
                cfg: s.cfg,
            }),
        }
    }

    pub(crate) fn db(&self) -> &Db {
        &self.inner.db
    }
    pub(crate) fn cfg(&self) -> &JobsConfig {
        &self.inner.cfg
    }
    pub(crate) fn agents(&self) -> Option<&Agents> {
        self.inner.agents.as_ref()
    }
    pub(crate) fn observe(&self) -> Option<&fb_observe::Observe> {
        self.inner.observe.as_ref()
    }
    pub(crate) fn sealer(&self) -> &Sealer {
        &self.inner.sealer
    }
    pub(crate) fn tools(&self) -> &fb_gateway::Tools {
        &self.inner.tools
    }
    pub(crate) fn accounts(&self) -> Option<&fb_gateway::Accounts> {
        self.inner.accounts.as_ref()
    }
    pub(crate) fn connections(&self) -> &fb_gateway::Connections {
        &self.inner.connections
    }
    pub(crate) fn runtime(&self, name: &str) -> Option<&Runtime> {
        match name {
            "node" => self.inner.node.as_ref(),
            "python" => self.inner.python.as_ref(),
            _ => None,
        }
    }

    /// Something is due: the worker looks now rather than at its next tick.
    pub(crate) fn wake(&self) {
        self.inner.wake.notify_one();
    }

    /// The service key, or else a refusal.
    pub(crate) async fn service(&self, headers: &HeaderMap) -> Res<()> {
        let caller = self
            .inner
            .auth
            .caller(headers)
            .await
            .map_err(|e| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", e.message))?;
        if caller.role == Role::Service {
            Ok(())
        } else {
            Err(Fail::forbidden("jobs are managed with the service key"))
        }
    }

    /// The running job a `fbj_` token in `Authorization: Bearer` belongs to: (job id, attempt).
    pub(crate) async fn job_of_token(&self, headers: &HeaderMap) -> Res<(String, i32)> {
        let t = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|t| t.starts_with("fbj_"))
            .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "send the job's token (FORKBASE_JOB_TOKEN)"))?;
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select id, attempts from jobs.jobs where token_hash = $1 and status = 'running'",
                &[&fb_core::sha256_hex(t)],
            )
            .await?;
        let r = rows
            .first()
            .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the job token is not valid (the attempt ended?)"))?;
        Ok((r.get(0), r.get(1)))
    }

    /// The `/jobs/v1` routes, and chat's (`/chat/v1`).
    pub fn router(&self) -> Router {
        routes::router(self.clone()).merge(chat::router(self.clone())).merge(http::router(self.clone()))
    }

    /// The background work: the worker (when `jobs.enabled`), schedules, triggers, leases and clean-up.
    pub async fn start(&self) -> Vec<tokio::task::JoinHandle<()>> {
        if let Err(e) = self.load_triggers().await {
            tracing::warn!("jobs: reading triggers: {}", e.message);
        }
        let _ = std::fs::remove_dir_all(&self.inner.work);
        let mut tasks = vec![
            triggers::start_schedules(self.clone()),
            triggers::start_table_triggers(self.clone()),
            triggers::start_sweeps(self.clone()),
            chat::start_settler(self.clone()),
        ];
        if self.agents().is_some() {
            tasks.push(triggers::start_event_triggers(self.clone()));
        }
        if self.cfg().enabled {
            tasks.push(run::start_worker(self.clone()));
        }
        tasks
    }

    /// How many functions are deployed, for the dashboard's overview.
    pub async fn function_count(&self) -> Option<i64> {
        let c = self.db().conn().await.ok()?;
        c.query_one("select count(*) from jobs.functions", &[]).await.ok().map(|r| r.get(0))
    }
}

/// `bin` (absolute or a name on PATH) if it runs, with its version.
fn find_runtime(given: Option<&Path>, default: &str) -> Option<Runtime> {
    let name = given.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(default));
    let bin = if name.components().count() > 1 {
        name
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&name)).find(|p| p.is_file())?
    };
    let out = std::process::Command::new(&bin).arg("--version").output().ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    // "v22.11.0" or "Python 3.12.4"
    let v = text.split_whitespace().last()?.trim_start_matches('v').to_string();
    let mut n = v.split('.').map(|x| x.parse::<u32>().ok());
    let (major, minor) = (n.next()??, n.next().flatten().unwrap_or(0));
    Some(Runtime { bin, version: v, major, minor })
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A name made of letters, digits, `_` and `-`, at most 63 long.
pub(crate) fn plain_name(x: &str) -> bool {
    !x.is_empty() && x.len() <= 63 && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}
