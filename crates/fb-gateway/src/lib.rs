//! The gateway (`/gateway/v1`): what agents use through Forkbase instead of holding it themselves.
//!
//! - **Connections:** one sealed place for each credential (model providers, Slack, SMTP, HTTP APIs, MCP servers),
//!   used by name. Secrets are sealed with a key made from the instance's secret and never returned: a read shows
//!   `"••••" + the last 4`. A function sees a connection only if it is bound to it (`connections` when deployed), as
//!   `FORKBASE_CONNECTION_<NAME>` in its environment.
//! - **Actions:** effects on `slack.post`, `email.send` and `http.request` that a run queued with `NOTIFY ON MERGE`
//!   are sent by Forkbase once the run merges (never if it is rejected), with retries, and their result on the run.
//!
//! Every route takes the service key (the dashboard's admins reach it through the team gate).

mod actions;
mod connections;
mod net;
mod routes;
mod send;

pub use connections::{Connections, KINDS};

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use fb_agents::{Agents, Fail, Res};
use fb_auth::{Auth, Role};
use fb_core::GatewayConfig;
use fb_db::Db;
use std::path::PathBuf;
use std::sync::Arc;

pub const PREFIX: &str = "/gateway/v1";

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
    /// None when agents are off: there are no actions then.
    agents: Option<Agents>,
    observe: fb_observe::Observe,
    /// The policy files, for which connections they name.
    policies: PathBuf,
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
        let connections = Connections::new(db.clone(), &s.secret, s.cfg.allow_private_urls);
        Gateway {
            inner: Arc::new(Inner { db, auth, cfg: s.cfg, connections, agents, observe: s.observe, policies: s.policies }),
        }
    }

    pub(crate) fn db(&self) -> &Db {
        &self.inner.db
    }
    pub fn connections(&self) -> &Connections {
        &self.inner.connections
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

    /// The `/gateway/v1` routes.
    pub fn router(&self) -> Router {
        routes::router(self.clone())
    }

    /// The background work: the actions' executor, when agents are on and `gateway.actions` isn't off.
    pub fn start(&self) -> Vec<tokio::task::JoinHandle<()>> {
        if self.inner.agents.is_none() || self.inner.cfg.actions == "off" {
            return vec![];
        }
        vec![actions::start(self.clone())]
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
