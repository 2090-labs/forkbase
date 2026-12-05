//! Postgres mode: the engine attached to the app's Postgres, where agents' worlds live.
//!
//! The engine copies the app's `public` tables that have a primary key into a folder of its own, serves worlds forked
//! from that copy, writes merges into main back to Postgres in one checked transaction, and refreshes main from
//! Postgres every `agents.refresh_every_s`. An attach takes a fixed set of tables, so when the app has made or
//! dropped one, the next run attaches again into a new folder (an "epoch") once no run of the old one is open or held:
//! merges made before can't be undone after that. Which folder is served is kept in `<data>/chronos/attached.json`,
//! so a restart serves the same one.

use crate::{Agents, Fail, Res};
use axum::http::StatusCode;
use fb_engine::{Engine, Spec, Supervisor};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Workspace {
    spec: Spec,
    engine: Engine,
    state: tokio::sync::Mutex<Option<Attached>>,
}

struct Attached {
    sup: Supervisor,
    tables: Vec<String>,
    epoch: String,
    /// Runs being made on this attach whose rows aren't in `agents.runs` yet: busy as an open run is.
    creating: Arc<AtomicUsize>,
}

/// A run being made on an attach: while it is held, that attach isn't replaced (its folder, and the run's world in
/// it, stays). Held from `ensure_for_run` until the run's row is written.
pub struct Creating {
    epoch: String,
    count: Arc<AtomicUsize>,
}

impl Creating {
    pub fn epoch(&self) -> &str {
        &self.epoch
    }
}

impl Drop for Creating {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Workspace {
    /// `spec.state` is where the engine's folders, source file and certificates go.
    pub fn new(mut spec: Spec, database_url: &str, engine: Engine) -> Result<Workspace, String> {
        std::fs::create_dir_all(&spec.state).map_err(|e| format!("{}: {e}", spec.state.display()))?;
        let source = spec.state.join("source.url");
        fb_core::write_private(&source, database_url.as_bytes()).map_err(|e| format!("{}: {e}", source.display()))?;
        spec.source_file = Some(source);
        spec.open_main = false;
        Ok(Workspace { spec, engine, state: tokio::sync::Mutex::new(None) })
    }

    fn record(&self) -> PathBuf {
        self.spec.state.join("attached.json")
    }

    fn folder(&self, epoch: &str) -> PathBuf {
        self.spec.state.join(format!("attach-{epoch}"))
    }

    /// The tables attached now, and the epoch; None before the first attach.
    pub async fn current(&self) -> Option<(String, Vec<String>)> {
        self.state.lock().await.as_ref().map(|a| (a.epoch.clone(), a.tables.clone()))
    }

    /// At start: serves the folder the last start attached, if it is still there. Otherwise the first run attaches.
    pub async fn resume(&self, agents: &Agents) -> Res<()> {
        let rec: Option<Value> = std::fs::read(self.record()).ok().and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(r) = rec {
            let epoch = r["epoch"].as_str().unwrap_or_default().to_string();
            let tables: Vec<String> =
                r["tables"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect();
            if !epoch.is_empty() && self.folder(&epoch).is_dir() {
                let mut st = self.state.lock().await;
                let sup = self.serve(&epoch).await.map_err(Fail::internal)?;
                *st = Some(Attached { sup, tables, epoch: epoch.clone(), creating: Default::default() });
                drop(st);
                agents.sync_policies().await.map_err(Fail::internal)?;
            }
        }
        Ok(())
    }

    /// The engine attached to the app's tables as they are now, attaching again if they changed and no run of the
    /// attach in use is open or held. Returns the epoch.
    pub async fn ensure(&self, agents: &Agents) -> Res<String> {
        Ok(self.ensure_for_run(agents).await?.epoch().to_string())
    }

    /// `ensure`, for a run about to be made: the attach it gives isn't replaced while the `Creating` is held, though
    /// the run has no row yet to count as busy.
    pub async fn ensure_for_run(&self, agents: &Agents) -> Res<Creating> {
        let tables = keyed_tables(agents).await?;
        let mut st = self.state.lock().await;
        let lease = |a: &Attached| {
            a.creating.fetch_add(1, Ordering::SeqCst);
            Creating { epoch: a.epoch.clone(), count: a.creating.clone() }
        };
        if let Some(a) = st.as_ref() {
            if a.tables == tables {
                return Ok(lease(a));
            }
            let creating = a.creating.load(Ordering::SeqCst);
            if creating > 0 {
                tracing::info!(creating, "agents: the app's tables changed; attaching again once the runs being made are made");
                return Ok(lease(a));
            }
            let c = agents.db().conn().await?;
            let busy: i64 = c
                .query_one("select count(*) from agents.runs where status in ('open', 'held', 'merging') and epoch = $1", &[&a.epoch])
                .await?
                .get(0);
            if busy > 0 {
                tracing::info!(busy, "agents: the app's tables changed; attaching again once its runs end");
                return Ok(lease(a));
            }
        }
        if tables.is_empty() {
            return Err(Fail::conflict(
                "no_tables",
                "the app has no table with a primary key in schema public for agents to work on: make one first",
            ));
        }
        let epoch = fb_core::id("");
        let folder = self.folder(&epoch);
        let source = self.spec.source_file.clone().expect("set in new");
        fb_engine::attach(&self.spec.bin, &folder, &source, &tables)
            .await
            .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "attach_failed", e))?;
        let old = st.take();
        if let Some(a) = &old {
            a.sup.stop().await;
        }
        let sup = match self.serve(&epoch).await {
            Ok(s) => s,
            Err(e) => return Err(Fail::internal(e)),
        };
        let rec = json!({ "epoch": epoch, "tables": tables });
        fb_core::write_private(&self.record(), rec.to_string().as_bytes()).map_err(Fail::internal)?;
        if let Some(a) = old {
            let _ = std::fs::remove_dir_all(self.folder(&a.epoch));
        }
        tracing::info!(?tables, %epoch, "agents: the engine is attached to the app's Postgres");
        let a = Attached { sup, tables, epoch, creating: Default::default() };
        let out = lease(&a);
        *st = Some(a);
        drop(st);
        agents.sync_policies().await.map_err(Fail::internal)?;
        Ok(out)
    }

    async fn serve(&self, epoch: &str) -> Result<Supervisor, String> {
        let mut spec = self.spec.clone();
        spec.folder = self.folder(epoch);
        Supervisor::start(spec, self.engine.clone()).await
    }

    pub async fn stop(&self) {
        if let Some(a) = self.state.lock().await.take() {
            a.sup.stop().await;
        }
    }
}

/// The app's tables in `public` with a primary key, by name.
async fn keyed_tables(agents: &Agents) -> Res<Vec<String>> {
    let c = agents.db().conn().await?;
    let rows = c
        .query(
            "select c.relname::text from pg_class c join pg_namespace n on n.oid = c.relnamespace \
             where n.nspname = 'public' and c.relkind = 'r' \
             and exists (select 1 from pg_index i where i.indrelid = c.oid and i.indisprimary) order by 1",
            &[],
        )
        .await?;
    Ok(rows.iter().map(|r| r.get::<_, String>(0)).collect())
}
