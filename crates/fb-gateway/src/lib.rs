//! The gateway (`/gateway/v1`): what agents use through Forkbase instead of holding it themselves.
//!
//! - **Connections:** one sealed place for each credential (model providers, Slack, SMTP, HTTP APIs, MCP servers),
//!   used by name. Secrets are sealed with a key made from the instance's secret and never returned: a read shows
//!   `"••••" + the last 4`. A function sees a connection only if it is bound to it (`connections` when deployed), as
//!   `FORKBASE_CONNECTION_<NAME>` in its environment.
//! - **Actions:** effects on `slack.post`, `email.send` and `http.request` that a run queued with `NOTIFY ON MERGE`
//!   are sent by Forkbase once the run merges (never if it is rejected), with retries, and their result on the run.
//!
//! - **Models:** `/llm/v1` passes Anthropic's Messages and OpenAI's Chat Completions to a connection with its key, for
//!   a run's or an agent's token, within the policy's `models` and budgets, and counts tokens and cost on the run
//!   from the price table (`/gateway/v1/prices`).
//!
//! - **Forkbase's own calls:** `Gateway::complete` asks a model connection directly, streamed, for the dashboard's SQL
//!   assistant: no run's policy or budget, nothing metered to a run.
//!
//! - **Accounts:** people link their own Google, Microsoft, GitHub and Slack accounts (or any OAuth 2 server's)
//!   through an OAuth connection; Forkbase keeps their tokens, sealed, refreshes them, and revokes them on unlink.
//!
//! Every `/gateway/v1` route takes the service key (the dashboard's admins reach it through the team gate), except
//! `/accounts`: a person manages their own accounts with their own token.

pub mod account_runs;
pub mod accounts;
mod actions;
mod complete;
mod connections;
mod guard;
mod llm;
mod net;
mod prices;
mod routes;
mod send;
mod slack;
pub mod tools;

pub use complete::{Answer, Ask, DEFAULT_ANTHROPIC_MODEL, MODEL_KINDS};
pub use accounts::Accounts;
pub use connections::{Connections, KINDS, OAUTH_KINDS};
pub use tools::Tools;

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use fb_agents::{Agents, Fail, Res};
use fb_auth::{Auth, Role};
use fb_core::GatewayConfig;
use fb_db::Db;
use std::path::PathBuf;
use std::sync::Arc;

pub const PREFIX: &str = "/gateway/v1";
/// The model gateway's prefix.
pub const LLM_PREFIX: &str = llm::PREFIX;

/// The gateway. Cheap to clone.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    cfg: GatewayConfig,
    connections: Connections,
    accounts: Accounts,
    tools: Tools,
    /// None when agents are off: there are no actions then.
    agents: Option<Agents>,
    observe: fb_observe::Observe,
    /// The policy files, for which connections they name.
    policies: PathBuf,
    /// Model calls in flight, and what they reserved of their budgets.
    in_flight: Arc<llm::InFlight>,
}

/// What `Gateway::new` needs beside the database and the other services.
pub struct Setup {
    pub cfg: GatewayConfig,
    /// The instance's secret: connections are sealed with a key made from it.
    pub secret: String,
    /// Where the policy files are (`agents.policies`).
    pub policies: PathBuf,
    pub observe: fb_observe::Observe,
}

impl Gateway {
    pub fn new(db: Db, auth: Auth, agents: Option<Agents>, s: Setup) -> Gateway {
        let mut connections = Connections::new(db.clone(), &s.secret, s.cfg.allow_private_urls);
        connections.managed = s.cfg.managed_tenant;
        let tools = Tools::new(db.clone(), connections.clone());
        let accounts = Accounts::new(db.clone(), connections.clone(), &s.secret, &s.cfg);
        Gateway {
            inner: Arc::new(Inner {
                db,
                auth,
                cfg: s.cfg,
                connections,
                accounts,
                tools,
                agents,
                observe: s.observe,
                policies: s.policies,
                in_flight: Default::default(),
            }),
        }
    }

    pub(crate) fn db(&self) -> &Db {
        &self.inner.db
    }
    pub fn connections(&self) -> &Connections {
        &self.inner.connections
    }
    /// People's own accounts.
    pub fn accounts(&self) -> &Accounts {
        &self.inner.accounts
    }
    pub(crate) fn auth(&self) -> &Auth {
        &self.inner.auth
    }
    /// The tool gateway.
    pub fn tools(&self) -> &Tools {
        &self.inner.tools
    }
    pub(crate) fn observe(&self) -> &fb_observe::Observe {
        &self.inner.observe
    }
    pub(crate) fn cfg(&self) -> &GatewayConfig {
        &self.inner.cfg
    }
    pub(crate) fn policies_dir(&self) -> &std::path::Path {
        &self.inner.policies
    }
    pub(crate) fn agents(&self) -> Option<&Agents> {
        self.inner.agents.as_ref()
    }
    pub(crate) fn in_flight(&self) -> Arc<llm::InFlight> {
        self.inner.in_flight.clone()
    }

    /// Writes the default prices of models (at start, after the migrations).
    pub async fn prepare(&self) -> Result<(), String> {
        self.seed_prices().await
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
            Err(Fail::forbidden("the gateway is managed with the service key"))
        }
    }

    /// The `/gateway/v1` routes, and the model gateway's `/llm/v1`.
    pub fn router(&self) -> Router {
        routes::router(self.clone()).merge(llm::router(self.clone()))
    }

    /// The background work: the actions' executor, when agents are on and `gateway.actions` isn't off.
    pub fn start(&self) -> Vec<tokio::task::JoinHandle<()>> {
        if self.inner.agents.is_none() {
            return vec![];
        }
        // the Slack app: held runs posted for approval, and its Socket Mode connection
        let mut v = vec![slack::start(self.clone()), slack::start_socket(self.clone()), tools::start(self.inner.tools.clone())];
        if self.inner.cfg.actions != "off" {
            v.push(actions::start(self.clone()));
        }
        v
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
