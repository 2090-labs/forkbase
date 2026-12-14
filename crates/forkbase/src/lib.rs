//! Forkbase: one process that serves the backend. `start` brings it up from a `Config`:
//!
//! 1. the data folder and its secrets;
//! 2. in chronos mode, the bundled engine (`fb_engine::Supervisor`), which then is the database;
//! 3. the database pool, and Forkbase's own schemas (`fb_db::migrate`);
//! 4. the services: auth (`fb_auth`), whose API keys are written to `<data>/api-keys.json`; the REST API
//!    (`fb_rest`), which makes the roles requests run as, and GraphQL over it (`fb_graphql`); realtime (`fb_realtime`), listening for changes;
//! 5. the HTTP server (`http`).
//!
//! `Running::stop` takes it down in the other order.

pub mod assist;
pub mod advisors;
pub mod eval_runs;
pub mod evals;
pub mod http;
pub mod mcp;
pub mod oauth;
pub mod projects;
pub mod reports;
pub mod branches;
#[cfg(unix)]
pub mod saas;
pub mod backups;
pub mod log_drains;
pub mod skills;
pub mod snippets;
pub mod studio;
pub mod team;
pub mod ops;
pub mod upgrade;
pub mod migrations;
pub mod memory;
pub mod vault;
pub mod vectors;

use fb_auth::{ApiKeys, Auth};
use fb_core::{Config, DbMode, Secrets};
use fb_db::Db;
use fb_engine::{Engine, Spec, Supervisor};
use std::net::SocketAddr;

/// What every request handler shares.
#[derive(Clone)]
pub struct App {
    pub db: Db,
    pub mode: DbMode,
    /// The bundled engine, in chronos mode.
    pub engine: Option<Engine>,
    pub instance: String,
    pub started: std::time::Instant,
    pub auth: Auth,
    pub rest: fb_rest::Rest,
    /// The GraphQL API, over the REST API's schema cache.
    pub graphql: fb_graphql::Graphql,
    pub realtime: fb_realtime::Realtime,
    pub storage: fb_storage::Storage,
    /// Agents' runs; None in postgres mode when no chronos engine is installed.
    pub agents: Option<fb_agents::Agents>,
    pub jobs: fb_jobs::Jobs,
    /// Connections and actions.
    pub gateway: fb_gateway::Gateway,
    /// Where this server is reached (`auth.external_url`): the OAuth issuer, approval links.
    pub external: String,
    /// The instance's secret OAuth requests are sealed with.
    pub oauth_secret: String,
    /// The last requests answered, for the dashboard's logs.
    pub requests: std::sync::Arc<studio::Requests>,
    /// Dashboard members looked up recently (see `team`).
    pub team: std::sync::Arc<team::Team>,
    /// The data folder: backups go in its `backups/`.
    pub data: std::path::PathBuf,
    /// postgres mode: the database URL, for `pg_dump` (its password is never shown).
    pub(crate) database_url: Option<String>,
    /// Where apps reach the database, as the dashboard shows it (no secrets).
    pub connection: serde_json::Value,
    /// The run ledger and its export.
    pub observe: fb_observe::Observe,
    /// This server's own address and service key: eval runs call its API as `forkbase eval` would.
    pub(crate) self_url: String,
    pub(crate) service_key: String,
    /// The address this server listens on (a project's own port, given bare, listens on its address too).
    pub(crate) listen: SocketAddr,
    /// Every setting the server runs with and where it came from (`GET /platform/v1/settings`).
    pub settings: std::sync::Arc<fb_core::Settings>,
    /// This install's other projects, each a server of its own (`projects`).
    pub projects: std::sync::Arc<projects::Projects>,
    /// This project's dev branches, each a server of its own (`branches`).
    pub branches: std::sync::Arc<projects::Projects>,
    /// Backups: made by hand or on `backups.schedule`, kept here or on S3 (`backups`).
    pub backups: std::sync::Arc<backups::Backups>,
    /// Newer releases: the last check, and an upgrade under way (`upgrade`).
    pub upgrades: std::sync::Arc<upgrade::Upgrades>,
}

/// Where the API keys are written for the operator (`forkbase keys`).
pub fn api_keys_path(data: &std::path::Path) -> std::path::PathBuf {
    data.join("api-keys.json")
}

/// A started Forkbase.
pub struct Running {
    pub addr: SocketAddr,
    pub app: App,
    /// The API keys: `anon` for browsers, `service_role` for the app's servers.
    pub keys: ApiKeys,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<()>,
    supervisor: Option<Supervisor>,
    pruning: tokio::task::JoinHandle<()>,
    listening: tokio::task::JoinHandle<()>,
    workers: Vec<tokio::task::JoinHandle<()>>,
}

impl Running {
    /// Stops serving (requests in flight finish), then stops the engine.
    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), &mut self.server).await;
        self.pruning.abort();
        self.listening.abort();
        for w in &self.workers {
            w.abort();
        }
        self.app.projects.stop().await;
        self.app.branches.stop().await;
        self.app.observe.drains().stop();
        // what the ledger holds is written before the database goes
        self.app.observe.flush().await;
        if let Some(a) = &self.app.agents {
            a.stop().await;
        }
        if let Some(sup) = &self.supervisor {
            sup.stop().await;
        }
    }

    /// Waits until the server ends (it ends only when stopped).
    pub async fn wait(&mut self) {
        let _ = (&mut self.server).await;
    }
}

/// The engine's folder and state inside the data folder.
fn engine_spec(cfg: &Config, secrets: &Secrets) -> Result<Spec, String> {
    Ok(Spec {
        bin: fb_engine::find_bin(cfg.chronos_bin.as_deref())?,
        folder: cfg.data.join("chronos").join("db"),
        state: cfg.data.join("chronos"),
        pg_listen: Some(cfg.chronos_pg_listen),
        admin_token: secrets.engine_admin_token.clone(),
        token: secrets.engine_token.clone(),
        open_main: true,
        source_file: None,
        refresh_every_s: 60,
    })
}

/// Chronos mode: the URL Forkbase connects to the engine with, as the database's own user (the admin token as the
/// password, proved with SCRAM), over TLS to a certificate the supervisor's own authority signed.
fn engine_url(cfg: &Config, secrets: &Secrets) -> String {
    let a = cfg.chronos_pg_listen;
    format!("postgres://forkbase:{}@{}/main?sslmode=require", secrets.engine_admin_token, host_port(a))
}

/// `a` as a URL's host and port: IPv6 in brackets, and a wildcard listener reached on its own family's loopback.
pub fn host_port(a: SocketAddr) -> String {
    let ip = match a.ip() {
        std::net::IpAddr::V4(v) if v.is_unspecified() => std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        std::net::IpAddr::V6(v) if v.is_unspecified() => std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, a.port()).to_string()
}

/// Brings Forkbase up (see the module's docs). In chronos mode a failure after the engine started stops it again.
pub async fn start(cfg: Config) -> Result<Running, String> {
    std::fs::create_dir_all(&cfg.data).map_err(|e| format!("the data folder {}: {e}", cfg.data.display()))?;
    let secrets = Secrets::load_or_create(&cfg.data)?;
    let (supervisor, engine, url, ca) = match cfg.mode {
        DbMode::Postgres => (None, None, cfg.database_url.clone().ok_or("postgres mode needs database.url")?, None),
        DbMode::Chronos => {
            let spec = engine_spec(&cfg, &secrets)?;
            tracing::info!(bin = %spec.bin.display(), folder = %spec.folder.display(), "starting the chronos engine");
            let engine = Engine::new();
            let sup = Supervisor::start(spec, engine.clone()).await?;
            let ca = sup.ca_pem().to_string();
            (Some(sup), Some(engine), engine_url(&cfg, &secrets), Some(ca))
        }
    };
    match bring_up(&cfg, &secrets, engine, &url, ca.as_deref()).await {
        Ok(Up { app, addr, keys, shutdown, server, pruning, listening, workers }) => {
            Ok(Running { addr, app, keys, shutdown: Some(shutdown), server, supervisor, pruning, listening, workers })
        }
        Err(e) => {
            if let Some(sup) = &supervisor {
                sup.stop().await;
            }
            Err(e)
        }
    }
}

struct Up {
    app: App,
    addr: SocketAddr,
    keys: ApiKeys,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
    pruning: tokio::task::JoinHandle<()>,
    listening: tokio::task::JoinHandle<()>,
    workers: Vec<tokio::task::JoinHandle<()>>,
}

async fn bring_up(
    cfg: &Config,
    secrets: &Secrets,
    engine: Option<Engine>,
    url: &str,
    ca: Option<&str>,
) -> Result<Up, String> {
    let db = match ca {
        Some(ca) => Db::connect_pinned(url, cfg.pool_size, ca).await,
        None => Db::connect(url, cfg.pool_size).await,
    }
    .map_err(|e| e.to_string())?;
    match (cfg.mode, db.kind()) {
        (DbMode::Postgres, fb_db::Kind::Chronos) => {
            tracing::warn!("database.url points at a Chronos engine: use chronos mode to have Forkbase run it")
        }
        (DbMode::Chronos, fb_db::Kind::Postgres) => return Err("chronos mode reached a Postgres, not the engine".into()),
        _ => {}
    }
    let applied = fb_db::migrate::run(&db).await.map_err(|e| e.to_string())?;
    if !applied.is_empty() {
        tracing::info!(?applied, "set up Forkbase's schemas");
    }
    // a dev branch's first start: its copy of main gives up main's credentials and outward effects first
    let fresh = cfg.data.join(branches::FRESH);
    if fresh.exists() {
        branches::scrub(&db).await.map_err(|e| format!("setting up this branch's copy of main: {e}"))?;
        std::fs::remove_file(&fresh).map_err(|e| format!("{}: {e}", fresh.display()))?;
        tracing::info!("this branch's copy of main is set up: its own keys, no sessions, schedules paused");
    }
    let instance = instance(&db, cfg.mode).await?;
    let listener =
        tokio::net::TcpListener::bind(cfg.listen).await.map_err(|e| format!("listening on {}: {e}", cfg.listen))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let mut auth_cfg = cfg.auth.clone();
    if auth_cfg.external_url.is_none() {
        auth_cfg.external_url = Some(format!("http://{}", host_port(addr)));
    }
    let auth = Auth::new(db.clone(), &auth_cfg, &secrets.jwt_secret)?;
    let keys = auth.prepare().await.map_err(|e| format!("auth keys: {}", e.message))?;
    let text = serde_json::to_vec_pretty(&keys).map_err(|e| e.to_string())?;
    let path = api_keys_path(&cfg.data);
    fb_core::write_private(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    let rest = fb_rest::Rest::new(db.clone(), auth.clone(), cfg.rest.clone());
    rest.prepare().await.map_err(|e| format!("the REST API: {e}"))?;
    let graphql = fb_graphql::Graphql::new(rest.clone());
    vault::prepare(&db).await.map_err(|e| format!("the vault: {e}"))?;
    memory::prepare(&db).await.map_err(|e| format!("memory: {e}"))?;
    let realtime = fb_realtime::Realtime::new(rest.clone(), cfg.realtime.clone());
    let listening = realtime.start().await.map_err(|e| format!("realtime: {e}"))?;
    let storage = fb_storage::Storage::new(db.clone(), auth.clone(), rest.clone(), cfg.storage.clone(), &secrets.jwt_secret)
        .map_err(|e| format!("storage: {e}"))?;
    storage.prepare().await.map_err(|e| format!("storage: {e}"))?;
    let observe = fb_observe::Observe::new(db.clone(), cfg.observe.clone()).map_err(|e| format!("observe: {e}"))?;
    let mut workers = observe.start().await;
    workers.push(storage.start());
    let agents =
        agents(cfg, secrets, &db, &auth, engine.clone(), auth_cfg.external_url.as_deref().unwrap_or_default(), &observe).await?;
    workers.extend(agents.as_ref().map(|a| a.start()).unwrap_or_default());
    let gateway = fb_gateway::Gateway::new(
        db.clone(),
        auth.clone(),
        agents.clone(),
        fb_gateway::Setup {
            cfg: cfg.gateway.clone(),
            secret: secrets.jwt_secret.clone(),
            policies: cfg.agents.policies.clone(),
            observe: observe.clone(),
        },
    );
    gateway.prepare().await.map_err(|e| format!("the gateway's prices: {e}"))?;
    workers.extend(gateway.start());
    let jobs = fb_jobs::Jobs::new(
        db.clone(),
        auth.clone(),
        agents.clone(),
        realtime.clone(),
        fb_jobs::Setup {
            cfg: cfg.jobs.clone(),
            secret: secrets.jwt_secret.clone(),
            data: cfg.data.clone(),
            base_url: format!("http://{}", host_port(addr)),
            observe: Some(observe.clone()),
            accounts: Some(gateway.accounts().clone()),
        },
    );
    workers.extend(jobs.start().await);
    let pruning = auth.start_pruning();
    let backups = backups::Backups::new(cfg.backups.clone(), cfg.mode, cfg.data.clone(), &cfg.storage).map_err(|e| format!("backups: {e}"))?;
    let child = |kind| projects::Setup {
        managed_tenant: cfg.gateway.managed_tenant,
        enabled: if kind == projects::Kind::Branch { cfg.branches } else { cfg.projects },
        data: cfg.data.clone(),
        mode: cfg.mode,
        database_url: (cfg.mode == DbMode::Postgres).then(|| url.to_string()),
        bin: cfg.bin.clone(),
        chronos_bin: fb_engine::find_bin(cfg.chronos_bin.as_deref()).ok(),
        kind,
    };
    let app = App {
        db,
        mode: cfg.mode,
        engine,
        instance,
        started: std::time::Instant::now(),
        auth,
        rest,
        graphql,
        realtime,
        storage,
        agents,
        jobs,
        gateway,
        external: auth_cfg.external_url.clone().unwrap_or_default().trim_end_matches('/').to_string(),
        oauth_secret: secrets.jwt_secret.clone(),
        requests: Default::default(),
        team: Default::default(),
        data: cfg.data.clone(),
        database_url: (cfg.mode == DbMode::Postgres).then(|| url.to_string()),
        connection: ops::connection(cfg, url, addr),
        observe,
        self_url: format!("http://{}", host_port(addr)),
        listen: addr,
        service_key: keys.service_role.clone(),
        settings: std::sync::Arc::new(cfg.settings.clone()),
        projects: std::sync::Arc::new(projects::Projects::new(child(projects::Kind::Project))),
        branches: std::sync::Arc::new(projects::Projects::new(child(projects::Kind::Branch))),
        backups: std::sync::Arc::new(backups),
        upgrades: std::sync::Arc::new(upgrade::Upgrades::new(cfg.upgrades.clone(), cfg.data.clone())),
    };
    if let Some(a) = &app.agents {
        // what runs stage in memory is applied, dropped and undone with them
        a.set_companion(std::sync::Arc::new(memory::runs::Runs(app.clone())));
    }
    workers.push(studio::start(&app));
    // a key rotation a stop or a crash left halfway carries on
    workers.push(vault::start(&app));
    team::first_owner(&app, cfg.owner.as_ref()).await.map_err(|e| format!("the dashboard sign-in: {e}"))?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let router = http::router(app.clone());
    let server = tokio::spawn(async move {
        let r = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = rx.await;
        });
        if let Err(e) = r.await {
            tracing::error!("the HTTP server: {e}");
        }
    });
    app.projects.start(&app.external);
    app.branches.start(&app.external);
    if let Err(e) = log_drains::load(&app).await {
        tracing::error!("log drains: {e}");
    }
    workers.extend(backups::Backups::start(&app));
    workers.extend(upgrade::Upgrades::start(&app));
    tracing::info!(%addr, mode = cfg.mode.as_str(), keys = %path.display(), "forkbase is serving");
    Ok(Up { app, addr, keys, shutdown: tx, server, pruning, listening, workers })
}

/// The agents service. Chronos mode: on the engine that is the database. Postgres mode: on an engine it attaches to
/// the app's Postgres, if a chronos engine is installed (else agents are off, and said so).
async fn agents(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    auth: &Auth,
    engine: Option<Engine>,
    external_url: &str,
    observe: &fb_observe::Observe,
) -> Result<Option<fb_agents::Agents>, String> {
    let mut spec = None;
    if cfg.mode == DbMode::Postgres {
        match engine_spec(cfg, secrets) {
            Ok(mut s) => {
                s.refresh_every_s = cfg.agents.refresh_every_s;
                spec = Some(s);
            }
            Err(e) => {
                tracing::warn!("agents are off: {e}");
                return Ok(None);
            }
        }
    }
    let setup = fb_agents::Setup {
        mode: cfg.mode,
        cfg: cfg.agents.clone(),
        engine,
        secret: secrets.jwt_secret.clone(),
        pg_host: host_port(cfg.chronos_pg_listen),
        external_url: external_url.to_string(),
        spec,
        database_url: cfg.database_url.clone(),
        observe: observe.clone(),
        actions: cfg.gateway.actions.clone(),
        require_action_targets: cfg.gateway.managed_tenant,
    };
    let a = fb_agents::Agents::new(db.clone(), auth.clone(), setup)?;
    a.prepare().await.map_err(|e| format!("agents: {e}"))?;
    Ok(Some(a))
}

/// This database's instance id, made on first start. A database set up in the other mode is refused. Two processes
/// starting together on a fresh database both try the insert; the row is one (`one`, unique), so both read the
/// winner's.
pub async fn instance(db: &Db, mode: DbMode) -> Result<String, String> {
    let c = db.conn().await.map_err(|e| e.to_string())?;
    let read = || async {
        let rows = c.query("select id, mode from forkbase.instance", &[]).await.map_err(|e| fb_db::sql_words(&e))?;
        Ok::<_, String>(rows.first().map(|r| (r.get::<_, String>(0), r.get::<_, String>(1))))
    };
    let (id, was) = match read().await? {
        Some(found) => found,
        None => {
            fb_core::fault::paused("forkbase.instance").await;
            c.execute("insert into forkbase.instance (id, mode) values ($1, $2) on conflict do nothing", &[&fb_core::id("fbi_"), &mode.as_str()])
                .await
                .map_err(|e| fb_db::sql_words(&e))?;
            read().await?.ok_or("the instance row was made but can't be read")?
        }
    };
    if was != mode.as_str() {
        return Err(format!("this database was set up in {was} mode; Forkbase is configured for {}", mode.as_str()));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::host_port;

    #[test]
    fn hosts_are_written_for_urls() {
        assert_eq!(host_port("0.0.0.0:5432".parse().unwrap()), "127.0.0.1:5432");
        assert_eq!(host_port("10.0.0.2:5432".parse().unwrap()), "10.0.0.2:5432");
        assert_eq!(host_port("[::]:5432".parse().unwrap()), "[::1]:5432");
        assert_eq!(host_port("[::1]:54329".parse().unwrap()), "[::1]:54329");
    }
}
