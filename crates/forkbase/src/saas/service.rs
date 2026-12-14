//! Projects' lives: made, woken by a request, put to sleep when idle, paused into the archive when abandoned,
//! restored by their owner, deleted.
//!
//! Each project has a `Live`: its phase and in-flight requests in memory, for the router's fast path, and a lifecycle
//! lock held across every change of state (waking, sleeping, pausing, restoring, deleting), so that the router and the
//! sweeper never act on one project at once. A request holds a `Guard` until its response (or WebSocket) ends; a
//! project with one never sleeps.

use crate::saas::archive::{self, Archive};
use crate::saas::clerk::ClerkAuth;
use crate::saas::config::Config;
use crate::saas::mail::Mailer;
use crate::saas::runtime::{self, DATA_UID, RunSpec, Runtime};
use crate::saas::store::{NewProject, Project, State, Store};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    /// Seconds since 1970.
    fn now(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }
}

/// A project's phase, as the router sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Awake,
    Asleep,
    /// Waking, sleeping, pausing, restoring or being made: whoever holds the lifecycle lock is at it.
    Busy,
    Paused,
    Gone,
}

struct Inner {
    phase: Phase,
    inflight: u32,
    last_active: u64,
    /// `last_active` as the registry last got it.
    flushed: u64,
}

pub struct Live {
    reference: String,
    port: u16,
    inner: Mutex<Inner>,
    lifecycle: tokio::sync::Mutex<()>,
}

impl Live {
    fn new(reference: &str, port: u16, phase: Phase, last_active: u64) -> Arc<Live> {
        Arc::new(Live {
            reference: reference.to_string(),
            port,
            inner: Mutex::new(Inner {
                phase,
                inflight: 0,
                last_active,
                flushed: last_active,
            }),
            lifecycle: tokio::sync::Mutex::new(()),
        })
    }

    fn phase(&self) -> Phase {
        self.inner.lock().unwrap().phase
    }

    fn set_phase(&self, p: Phase) {
        self.inner.lock().unwrap().phase = p;
    }
}

/// A request on its way to a project: while it's held, the project stays awake.
pub struct Guard {
    live: Arc<Live>,
    clock: Arc<dyn Clock>,
    counts: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut g = self.live.inner.lock().unwrap();
        g.inflight = g.inflight.saturating_sub(1);
        if self.counts {
            g.last_active = g.last_active.max(self.clock.now());
        }
    }
}

/// What the router does with a request for a project.
pub enum Entry {
    /// Pass it to `127.0.0.1:<port>`.
    Go(u16, Guard),
    Paused,
    Unknown,
    /// It couldn't be woken (or is being changed): try again shortly.
    Unavailable(String),
}

/// A request that can't be done as asked (a bad name, email or password): the admin API's 422.
#[derive(Debug)]
pub struct Invalid(pub String);

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Invalid {}

/// A project just made, with its keys.
pub struct Created {
    pub project: Project,
    pub keys: Value,
}

type HourCounts = HashMap<(String, u64), (u64, u64)>;

pub struct Cloud {
    traffic: Mutex<HourCounts>,
    pub config: Config,
    pub clerk: Option<Arc<ClerkAuth>>,
    store: Mutex<Store>,
    runtime: Arc<dyn Runtime>,
    archive: Arc<dyn Archive>,
    mailer: Arc<dyn Mailer>,
    clock: Arc<dyn Clock>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    /// Sign-in tries, sign-ups, emails sent: by key (see `console`, `hooks`).
    pub limits: crate::saas::util::Limits,
}

const REF_LEN: usize = 20;
const OWNER_PASSWORD: &str = ".owner-password";
const ARCHIVE_TMP: &str = ".archive-tmp";
/// Where Forkbase keeps the project's anon and service keys, in its data folder.
const KEYS_FILE: &str = "api-keys.json";

impl Cloud {
    pub fn new(
        config: Config,
        store: Store,
        runtime: Arc<dyn Runtime>,
        archive: Arc<dyn Archive>,
        mailer: Arc<dyn Mailer>,
        clock: Arc<dyn Clock>,
    ) -> Arc<Cloud> {
        let clerk = config
            .clerk
            .as_ref()
            .map(|c| {
                Arc::new(
                    ClerkAuth::from_config(c)
                        .expect("invalid [clerk] configuration in saas.toml"),
                )
            });
        Arc::new(Cloud {
            config,
            clerk,
            store: Mutex::new(store),
            traffic: Default::default(),
            runtime,
            archive,
            mailer,
            clock,
            live: Mutex::new(HashMap::new()),
            limits: Default::default(),
        })
    }

    pub(crate) fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }

    pub(crate) fn app(&self, reference: &str) -> Option<crate::App> {
        self.runtime.app(reference)
    }

    pub(crate) fn routes(&self, reference: &str) -> Option<axum::Router> {
        self.runtime.routes(reference)
    }

    pub(crate) async fn shutdown(&self) -> Result<()> {
        if self.runtime.native() {
            for (reference, _) in self.runtime.containers().await? {
                self.runtime.stop(&reference).await?;
                self.store().set_state(&reference, State::Asleep)?;
            }
        }
        self.flush_traffic()
    }

    /// Resume scheduled work after a host reboot, without waiting for an HTTP request.
    pub async fn start_workers(&self) -> Result<()> {
        let projects = self.store().list(None)?;
        for project in projects {
            if project.state == State::Asleep
                && self.config.resident(&project.plan)
                && let Entry::Unavailable(reason) = self.enter(&project.reference, false).await
            {
                tracing::error!(reference = %project.reference, %reason, "could not resume worker");
            }
        }
        Ok(())
    }

    pub fn now(&self) -> u64 {
        self.clock.now()
    }

    pub(crate) fn mailer(&self) -> &dyn Mailer {
        &*self.mailer
    }

    fn live_of(&self, reference: &str) -> Option<Arc<Live>> {
        self.live.lock().unwrap().get(reference).cloned()
    }

    fn project(&self, reference: &str) -> Result<Project> {
        self.store()
            .get(reference)?
            .with_context(|| format!("no project {reference}"))
    }

    fn data_dir(&self, reference: &str) -> PathBuf {
        self.config.data_root.join(reference)
    }

    /// Puts the registry and the containers in line, at start: a project whose container is gone (the machine
    /// restarted) is asleep, a container no project should have is stopped, a project left half made has failed.
    pub async fn reconcile(&self) -> Result<()> {
        let projects = self.store().list(None)?;
        let containers: HashMap<String, bool> = self.runtime.containers().await?.into_iter().collect();
        let mut live = HashMap::new();
        for p in &projects {
            let r = &p.reference;
            if p.hook_secret.is_none() {
                self.store().set_hook_secret(r, &new_hook_secret())?;
            }
            let has = containers.contains_key(r);
            let running = containers.get(r).copied().unwrap_or(false);
            let phase = match p.state {
                State::Awake if running => Phase::Awake,
                State::Awake | State::Asleep => {
                    if has {
                        self.runtime.stop(r).await?;
                    }
                    if p.state == State::Awake {
                        self.store().set_state(r, State::Asleep)?;
                    }
                    Phase::Asleep
                }
                State::Paused => {
                    if has {
                        self.runtime.stop(r).await?;
                    }
                    // (a pause that stopped after the archive was made, or a restore before it finished: the archive
                    // is what counts)
                    let dir = self.data_dir(r);
                    if dir.exists() {
                        tokio::fs::remove_dir_all(&dir)
                            .await
                            .with_context(|| format!("removing {}", dir.display()))?;
                    }
                    Phase::Paused
                }
                State::Creating => {
                    if has {
                        self.runtime.stop(r).await?;
                    }
                    self.store().set_state(r, State::Failed)?;
                    continue;
                }
                State::Failed | State::Deleted => continue,
            };
            // (a password left by a first start that never finished)
            let _ = std::fs::remove_file(self.data_dir(r).join(OWNER_PASSWORD));
            live.insert(r.clone(), Live::new(r, p.port, phase, p.last_active));
        }
        for (r, _) in containers {
            // Other registries can share this Docker daemon.
            if projects.iter().any(|p| p.reference == r) && live.get(&r).is_none_or(|l| l.phase() != Phase::Awake) {
                tracing::warn!(reference = %r, "stopping a container no awake project has");
                self.runtime.stop(&r).await?;
            }
        }
        *self.live.lock().unwrap() = live;
        Ok(())
    }

    /// The project a request's Host names: `<ref>.<base_domain>` (any port ignored).
    pub fn reference_of(&self, host: &str) -> Option<String> {
        let host = host
            .rsplit_once(':')
            .map_or(host, |(h, p)| if p.bytes().all(|b| b.is_ascii_digit()) { h } else { host });
        let host = host.to_ascii_lowercase();
        let label = host.strip_suffix(&self.config.base_domain)?.strip_suffix('.')?;
        let ok = label.len() == REF_LEN && label.bytes().all(|b| b.is_ascii_lowercase());
        (ok && !self.config.reserved.iter().any(|r| r == label)).then(|| label.to_string())
    }

    fn try_go(&self, live: &Arc<Live>, counts: bool) -> Option<Guard> {
        let mut g = live.inner.lock().unwrap();
        if g.phase != Phase::Awake {
            return None;
        }
        g.inflight += 1;
        if counts {
            g.last_active = g.last_active.max(self.now());
        }
        Some(Guard {
            live: live.clone(),
            clock: self.clock.clone(),
            counts,
        })
    }

    /// A request for project `reference`: on to it if awake; woken first if asleep (the request waits); refused if
    /// paused or unknown. `counts`: whether it keeps the project awake (health checks don't).
    pub async fn enter(&self, reference: &str, counts: bool) -> Entry {
        let Some(live) = self.live_of(reference) else {
            return Entry::Unknown;
        };
        if let Some(g) = self.try_go(&live, counts) {
            return Entry::Go(live.port, g);
        }
        let _l = live.lifecycle.lock().await;
        if let Some(g) = self.try_go(&live, counts) {
            return Entry::Go(live.port, g);
        }
        match live.phase() {
            Phase::Paused => Entry::Paused,
            Phase::Gone => Entry::Unknown,
            Phase::Asleep => match self.wake_locked(&live).await {
                Ok(()) => match self.try_go(&live, counts) {
                    Some(g) => Entry::Go(live.port, g),
                    None => Entry::Unavailable("it went to sleep again".into()),
                },
                Err(e) => {
                    tracing::warn!(reference, error = %format!("{e:#}"), "wake failed");
                    Entry::Unavailable("it didn't wake".into())
                }
            },
            Phase::Awake | Phase::Busy => Entry::Unavailable("it is being changed".into()),
        }
    }

    /// The container's settings: the plan's, then those fbcloud sets itself (which win), then `extra`.
    fn spec(&self, p: &Project, extra: &[(&str, &str)]) -> RunSpec {
        let plan = self
            .config
            .plans
            .get(&p.plan)
            .or_else(|| self.config.plans.get("free"))
            .expect("checked at load");
        let mut env: BTreeMap<String, String> = plan.env.clone();
        env.entry("FORKBASE_GATEWAY_ACTIONS".into()).or_insert_with(|| "auto".into());
        // Only a loopback development installation can opt into a local integration receiver.
        let local_receiver = self.config.base_domain == "localhost"
            && self.config.listen.parse::<std::net::SocketAddr>().is_ok_and(|a| a.ip().is_loopback())
            && env.get("FORKBASE_ALLOW_PRIVATE_URLS").is_some_and(|v| v == "true");
        env.insert("FORKBASE_ALLOW_PRIVATE_URLS".into(), local_receiver.to_string());
        env.insert("FORKBASE_SAAS_TENANT".into(), "true".into());
        for (k, v) in [
            ("FORKBASE_DB", "chronos".to_string()),
            ("FORKBASE_LISTEN", "0.0.0.0:8000".to_string()),
            ("FORKBASE_EXTERNAL_URL", self.config.project_url(&p.reference)),
            ("FORKBASE_UPGRADES_CHECK", "0".to_string()),
            ("FORKBASE_PROJECTS", "off".to_string()),
        ] {
            env.insert(k.into(), v);
        }
        if self.config.runtime == super::config::RuntimeKind::Docker
            && let Some(secret) = &p.hook_secret
        {
            env.insert("FORKBASE_SAAS_MCP_KEY".into(), super::mcp::tenant_key(secret));
        }
        // its auth emails, through fbcloud (see `hooks`), signed with its own secret
        if let (Some(_), Some(secret)) = (&self.config.hooks_listen, &p.hook_secret) {
            env.insert(
                "FORKBASE_HOOK_SEND_EMAIL_URL".into(),
                format!(
                    "{}/v1/hooks/send-email/{}",
                    self.config.hooks_url.trim_end_matches('/'),
                    p.reference
                ),
            );
            env.insert("FORKBASE_HOOK_SEND_EMAIL_SECRET".into(), secret.clone());
        }
        for (k, v) in extra {
            env.insert((*k).into(), (*v).into());
        }
        RunSpec {
            reference: p.reference.clone(),
            port: p.port,
            image: self.config.runtime_images.get(&p.image).unwrap_or(&p.image).clone(),
            data_dir: self.data_dir(&p.reference),
            memory_mb: plan.memory_mb,
            cpus: plan.cpus,
            pids: plan.pids,
            env: env.into_iter().collect(),
            // (the address fbcloud takes emails on, as `host.docker.internal`: Docker's own host-gateway is another
            // machine on some hosts, Colima's Mac for one)
            hosts: self
                .config
                .hooks_listen
                .as_deref()
                .and_then(|a| a.rsplit_once(':'))
                .map(|(ip, _)| vec![("host.docker.internal".to_string(), ip.to_string())])
                .unwrap_or_default(),
        }
    }

    /// Starts an asleep project; the caller holds its lifecycle lock.
    async fn wake_locked(&self, live: &Arc<Live>) -> Result<()> {
        let p = self.project(&live.reference)?;
        live.set_phase(Phase::Busy);
        let began = Instant::now();
        let spec = self.spec(&p, &[]);
        let woke = async {
            self.runtime.start(&spec).await?;
            runtime::wait_healthy(p.port, Duration::from_secs(self.config.wake_timeout_s)).await
        }
        .await;
        match woke {
            Ok(()) => {
                self.store().set_state(&p.reference, State::Awake)?;
                live.set_phase(Phase::Awake);
                tracing::info!(reference = %p.reference, ms = began.elapsed().as_millis() as u64, "woke");
                Ok(())
            }
            Err(e) => {
                let _ = self.runtime.stop(&p.reference).await;
                live.set_phase(Phase::Asleep);
                Err(e)
            }
        }
    }

    /// Stops an awake project with no request in flight, idle `sleep_after_s` (or at once, with `force`). Whether it
    /// slept.
    pub async fn sleep(&self, reference: &str, force: bool) -> Result<bool> {
        let live = self.live_of(reference).with_context(|| format!("no project {reference}"))?;
        let _l = live.lifecycle.lock().await;
        let last = {
            let mut g = live.inner.lock().unwrap();
            let idle = self.now().saturating_sub(g.last_active);
            if g.phase != Phase::Awake || g.inflight > 0 || (!force && idle < self.config.sleep_after_s) {
                return Ok(false);
            }
            g.phase = Phase::Busy;
            g.last_active
        };
        if let Err(e) = self.runtime.stop(reference).await {
            live.set_phase(Phase::Awake);
            return Err(e);
        }
        let s = self.store();
        s.set_state(reference, State::Asleep)?;
        s.set_last_active(reference, last)?;
        drop(s);
        live.set_phase(Phase::Asleep);
        tracing::info!(reference, "asleep");
        Ok(true)
    }

    /// Archives an idle project and takes it off the server. Whether it paused.
    pub async fn pause(&self, reference: &str) -> Result<bool> {
        let live = self.live_of(reference).with_context(|| format!("no project {reference}"))?;
        let _l = live.lifecycle.lock().await;
        let was = {
            let mut g = live.inner.lock().unwrap();
            if !matches!(g.phase, Phase::Awake | Phase::Asleep) || g.inflight > 0 {
                return Ok(false);
            }
            let was = g.phase;
            g.phase = Phase::Busy;
            was
        };
        let p = self.project(reference)?;
        let key = format!("{reference}.tar.gz");
        let tmp = self.config.data_root.join(ARCHIVE_TMP);
        let file = tmp.join(&key);
        let paused = async {
            if was == Phase::Awake {
                self.runtime.stop(reference).await?;
                self.store().set_state(reference, State::Asleep)?;
            }
            tokio::fs::create_dir_all(&tmp).await?;
            archive::pack(&self.config.data_root, reference, &file).await?;
            self.archive.put(&file, &key).await?;
            // (the archive holds it now: only then is the data taken off the server)
            self.store().set_paused(reference, self.now(), &key)?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let _ = tokio::fs::remove_file(&file).await;
        if let Err(e) = paused {
            live.set_phase(Phase::Asleep);
            return Err(e);
        }
        live.set_phase(Phase::Paused);
        if let Err(e) = tokio::fs::remove_dir_all(self.data_dir(reference)).await {
            tracing::warn!(reference, error = %e, "the paused project's folder is still here (removed at the next start)");
        }
        tracing::info!(reference, "paused");
        self.tell(
            &p,
            &format!("Your Forkbase project {} is paused", p.name),
            &format!(
                "Your Forkbase project {} ({}) had no requests for {}, so it is paused. Its data is kept.\n\n\
                 Restore it any time at {}. A paused project is deleted after {}.",
                p.name,
                self.config.project_url(reference),
                span(self.config.pause_after_s),
                self.config.console_url,
                span(self.config.delete_after_s)
            ),
        )
        .await;
        Ok(true)
    }

    /// Brings a paused project back from the archive, and starts it.
    pub async fn restore(&self, reference: &str) -> Result<()> {
        let live = self.live_of(reference).with_context(|| format!("no project {reference}"))?;
        let _l = live.lifecycle.lock().await;
        match live.phase() {
            Phase::Paused => {}
            Phase::Awake | Phase::Asleep => return Ok(()),
            _ => return Err(Invalid(format!("project {reference} is being changed: try again shortly")).into()),
        }
        let p = self.project(reference)?;
        let key = p.archive_key.clone().context("a paused project with no archive")?;
        live.set_phase(Phase::Busy);
        let dir = self.data_dir(reference);
        let tmp = self.config.data_root.join(ARCHIVE_TMP);
        let file = tmp.join(&key);
        let restored = async {
            if dir.exists() {
                tokio::fs::remove_dir_all(&dir).await?;
            }
            tokio::fs::create_dir_all(&tmp).await?;
            self.archive.get(&key, &file).await?;
            archive::unpack(&file, &self.config.data_root).await?;
            if !self.runtime.native() {
                archive::give(&dir, DATA_UID);
            }
            self.quota(reference, p.id)?; // (tar doesn't keep a folder's XFS project: its cap goes back on)
            self.runtime.start(&self.spec(&p, &[])).await?;
            runtime::wait_healthy(p.port, Duration::from_secs(self.config.create_timeout_s)).await?;
            self.store().set_restored(reference, self.now())?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let _ = tokio::fs::remove_file(&file).await;
        if let Err(e) = restored {
            let _ = self.runtime.stop(reference).await;
            let _ = tokio::fs::remove_dir_all(&dir).await;
            live.set_phase(Phase::Paused);
            return Err(e);
        }
        {
            let mut g = live.inner.lock().unwrap();
            g.phase = Phase::Awake;
            g.last_active = self.now();
        }
        if let Err(e) = self.archive.delete(&key).await {
            tracing::warn!(reference, error = %format!("{e:#}"), "the restored project's archive is still there");
        }
        tracing::info!(reference, "restored");
        Ok(())
    }

    /// Deletes a project: its container, its data, its archive.
    pub async fn delete(&self, reference: &str) -> Result<()> {
        let Some(live) = self.live_of(reference) else {
            // (a project whose first start failed has nothing running and nothing archived)
            let p = self.project(reference)?;
            if matches!(p.state, State::Failed | State::Creating) {
                self.runtime.stop(reference).await?;
                let dir = self.data_dir(reference);
                if dir.exists() {
                    tokio::fs::remove_dir_all(&dir).await?;
                }
                self.store().set_state(reference, State::Deleted)?;
                return Ok(());
            }
            anyhow::bail!("project {reference} isn't loaded");
        };
        let _l = live.lifecycle.lock().await;
        let p = self.project(reference)?;
        live.set_phase(Phase::Busy);
        let gone = async {
            self.runtime.stop(reference).await?;
            let dir = self.data_dir(reference);
            if dir.exists() {
                tokio::fs::remove_dir_all(&dir).await?;
            }
            if let Some(k) = &p.archive_key {
                self.archive.delete(k).await?;
            }
            self.store().set_state(reference, State::Deleted)?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(e) = gone {
            live.set_phase(if p.state == State::Paused {
                Phase::Paused
            } else {
                Phase::Asleep
            });
            return Err(e);
        }
        live.set_phase(Phase::Gone);
        self.live.lock().unwrap().remove(reference);
        tracing::info!(reference, "deleted");
        Ok(())
    }

    /// A new project on the free plan, started, its owner made with `password`.
    /// Owner account and organization, or None for the admin API.
    pub async fn create(&self, name: &str, owner_email: &str, password: &str, owner: Option<(i64, i64)>) -> Result<Created> {
        let owner_account = owner.map(|(account, _)| account);
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(Invalid("a project's name is 1 to 64 characters".into()).into());
        }
        let email = owner_email.trim().to_ascii_lowercase();
        if !email.contains('@') || email.len() > 254 || email.contains(char::is_whitespace) {
            return Err(Invalid("an owner's email is an address such as you@example.com".into()).into());
        }
        if password.chars().count() < 8 {
            return Err(Invalid("the owner's password is 8 characters or more".into()).into());
        }
        // Reserve the port and the owner's quota slot under one registry lock.
        let now = self.now();
        let (reference, port, p) = {
            let s = self.store();
            if let Some((a, org)) = owner {
                if !s.organizations(a)?.iter().any(|o| o.id == org && o.owner == a) {
                    return Err(Invalid("Only the organization owner can create projects.".into()).into());
                }
                let have = s.quota_used(a)?;
                let limit = s.account_project_limit(a, self.config.max_projects_per_account);
                if have >= limit {
                    return Err(Invalid(format!(
                        "an account has at most {limit} projects: delete one to make another",
                    ))
                    .into());
                }
            }
            let reference = loop {
                let r = new_ref()?;
                if !self.config.reserved.contains(&r) && !s.ref_taken(&r)? {
                    break r;
                }
            };
            let port = s
                .free_port(self.config.port_base, self.config.port_count)?
                .context("this server has no room for another project")?;
            let p = s.insert(&NewProject {
                reference: &reference,
                name,
                owner_email: &email,
                plan: "free",
                port,
                image: &self.config.image,
                now,
                owner_account,
                org_id: owner.map(|(_, org)| org),
                hook_secret: &new_hook_secret(),
            })?;
            (reference, port, p)
        };
        let live = Live::new(&reference, port, Phase::Busy, now);
        let _l = live.lifecycle.lock().await;
        self.live.lock().unwrap().insert(reference.clone(), live.clone());
        let dir = self.data_dir(&reference);
        let made = async {
            self.runtime.prepare_dir(&dir).await?;
            self.quota(&reference, p.id)?;
            // the owner's password, read by the first start only, and gone once it's up
            let pw = dir.join(OWNER_PASSWORD);
            write_private(&pw, password)?;
            if !self.runtime.native() {
                let _ = std::os::unix::fs::chown(&pw, Some(DATA_UID), Some(DATA_UID));
            }
            let spec = self.spec(
                &p,
                &[
                    ("FORKBASE_OWNER_EMAIL", email.as_str()),
                    ("FORKBASE_OWNER_PASSWORD_FILE", "/data/.owner-password"),
                ],
            );
            self.runtime.start(&spec).await?;
            let up = runtime::wait_healthy(port, Duration::from_secs(self.config.create_timeout_s)).await;
            let _ = std::fs::remove_file(&pw);
            up?;
            // (the keys Forkbase made at its first start, in its data folder, as `forkbase keys` prints them)
            let keys = tokio::fs::read(dir.join(KEYS_FILE))
                .await
                .with_context(|| format!("reading {KEYS_FILE}"))?;
            serde_json::from_slice::<Value>(&keys).with_context(|| format!("{KEYS_FILE} isn't JSON"))
        }
        .await;
        match made {
            Ok(keys) => {
                self.store().set_state(&reference, State::Awake)?;
                live.set_phase(Phase::Awake);
                tracing::info!(%reference, owner = %email, "made");
                Ok(Created {
                    project: self.project(&reference)?,
                    keys,
                })
            }
            Err(e) => {
                let _ = self.runtime.stop(&reference).await;
                let _ = tokio::fs::remove_dir_all(&dir).await;
                self.store().set_state(&reference, State::Failed)?;
                live.set_phase(Phase::Gone);
                self.live.lock().unwrap().remove(&reference);
                Err(e.context(format!("making project {reference}")))
            }
        }
    }

    /// Caps the project's folder with an XFS project quota (id 1000 + its row id), where configured.
    fn quota(&self, reference: &str, id: i64) -> Result<()> {
        let (Some(mount), mb) = (&self.config.quota_mount, self.config.disk_quota_mb) else {
            return Ok(());
        };
        if mb == 0 {
            return Ok(());
        }
        let (pid, dir) = (1000 + id, self.data_dir(reference));
        for cmd in [
            format!("project -s -p {} {pid}", dir.display()),
            format!("limit -p bhard={mb}m {pid}"),
        ] {
            let out = std::process::Command::new("xfs_quota")
                .arg("-x")
                .arg("-c")
                .arg(&cmd)
                .arg(mount)
                .output();
            if !out.as_ref().is_ok_and(|o| o.status.success()) {
                anyhow::bail!("failed to apply XFS project quota for {reference}");
            }
        }
        Ok(())
    }

    // Keep request paths, payloads, identities and credentials out of usage history.
    pub(crate) fn record_response(&self, r: &str, error: bool) {
        let mut traffic = self.traffic.lock().unwrap();
        let counts = traffic.entry((r.to_owned(), self.now() / 3600)).or_default();
        counts.0 += 1;
        counts.1 += u64::from(error);
    }

    pub(crate) fn flush_traffic(&self) -> Result<()> {
        let store = self.store();
        let pending = std::mem::take(&mut *self.traffic.lock().unwrap());
        if let Err(e) = store.save_hours(&pending, self.now()) {
            let mut traffic = self.traffic.lock().unwrap();
            for (key, (n, errors)) in pending {
                let counts = traffic.entry(key).or_default();
                counts.0 += n;
                counts.1 += errors;
            }
            return Err(e);
        }
        Ok(())
    }

    /// One pass over every project: activity into the registry; idle projects to sleep, abandoned ones paused (their
    /// owner warned first); long-paused ones deleted (warned first).
    pub async fn sweep(&self) {
        if let Err(e) = self.flush_traffic() {
            tracing::warn!(error=%e, "saving traffic counters");
        }
        let _ = self.store().sweep_expired(self.now());
        let lives: Vec<Arc<Live>> = self.live.lock().unwrap().values().cloned().collect();
        for live in lives {
            if let Err(e) = self.sweep_one(&live).await {
                tracing::warn!(reference = %live.reference, error = %format!("{e:#}"), "sweep");
            }
        }
    }

    async fn sweep_one(&self, live: &Arc<Live>) -> Result<()> {
        let now = self.now();
        let r = live.reference.as_str();
        let (phase, inflight, last, flush) = {
            let mut g = live.inner.lock().unwrap();
            let flush = g.last_active > g.flushed;
            g.flushed = g.last_active;
            (g.phase, g.inflight, g.last_active, flush)
        };
        if flush {
            self.store().set_last_active(r, last)?;
        }
        let p = self.project(r)?;
        // A plan with resident workers must process jobs even without HTTP traffic.
        if self.config.resident(&p.plan) {
            if self.config.runtime == super::config::RuntimeKind::Docker && inflight == 0
                && let Ok(_lock) = live.lifecycle.try_lock()
            {
                // Recreate exited workers without the one-time owner password used at provisioning.
                if live.phase() == Phase::Awake && !self.runtime.running(r).await? {
                    self.store().set_state(r, State::Asleep)?;
                    live.set_phase(Phase::Asleep);
                }
                if live.phase() == Phase::Asleep {
                    self.wake_locked(live).await?;
                }
            }
            return Ok(());
        }
        let c = &self.config;
        match phase {
            Phase::Awake | Phase::Asleep => {
                let last = last.max(p.last_active);
                let idle = now.saturating_sub(last);
                // used since the warning: a new quiet spell, a new warning
                let mut warned = p.warned_pause_at;
                if warned.is_some_and(|w| w < last) {
                    self.store().set_warned_pause(r, None)?;
                    warned = None;
                }
                // (never paused without the owner told at least `warn_pause_before_s` before: a server that was down
                // through the warning's time warns now, and pauses that much later)
                if idle >= c.pause_after_s && inflight == 0 && warned.is_some_and(|w| now >= w + c.warn_pause_before_s) {
                    self.pause(r).await?;
                    return Ok(());
                }
                if warned.is_none() && idle + c.warn_pause_before_s >= c.pause_after_s {
                    let left = span(c.pause_after_s.saturating_sub(idle).max(c.warn_pause_before_s));
                    self.tell(
                        &p,
                        &format!("Your Forkbase project {} pauses in {left}", p.name),
                        &format!(
                            "Your Forkbase project {} ({}) has had no requests for {}. Free projects pause after {} \
                             without one: its data is kept, and you restore it at {}.\n\nTo keep it running, use it: \
                             any request to it counts.",
                            p.name,
                            c.project_url(r),
                            span(idle),
                            span(c.pause_after_s),
                            c.console_url
                        ),
                    )
                    .await;
                    self.store().set_warned_pause(r, Some(now))?;
                }
                if phase == Phase::Awake && idle >= c.sleep_after_s && inflight == 0 {
                    self.sleep(r, false).await?;
                }
            }
            Phase::Paused => {
                let since = now.saturating_sub(p.paused_at.unwrap_or(now));
                let told = p.warned_delete_at.is_some_and(|w| now >= w + c.warn_delete_before_s);
                if since >= c.delete_after_s && told {
                    self.delete(r).await?;
                    self.tell(
                        &p,
                        &format!("Your Forkbase project {} is deleted", p.name),
                        &format!(
                            "Your Forkbase project {} was paused for {} and is now deleted, with its data.",
                            p.name,
                            span(c.delete_after_s)
                        ),
                    )
                    .await;
                } else if p.warned_delete_at.is_none() && since + c.warn_delete_before_s >= c.delete_after_s {
                    let left = span(c.delete_after_s.saturating_sub(since).max(c.warn_delete_before_s));
                    self.tell(
                        &p,
                        &format!("Your Forkbase project {} will be deleted in {left}", p.name),
                        &format!(
                            "Your paused Forkbase project {} will be deleted, with its data, in {left}. Restore it \
                             at {} to keep it.",
                            p.name, c.console_url
                        ),
                    )
                    .await;
                    self.store().set_warned_delete(r, now)?;
                }
            }
            Phase::Busy | Phase::Gone => {}
        }
        Ok(())
    }

    async fn tell(&self, p: &Project, subject: &str, body: &str) {
        if let Err(e) = self.mailer.send(&p.owner_email, subject, body).await {
            tracing::warn!(reference = %p.reference, error = %format!("{e:#}"), "mail not sent");
        }
    }

    /// A project as the admin API shows it.
    pub fn describe(&self, p: &Project) -> Value {
        let (phase, last) = match self.live_of(&p.reference) {
            Some(l) => {
                let g = l.inner.lock().unwrap();
                (Some(g.phase), g.last_active.max(p.last_active))
            }
            None => (None, p.last_active),
        };
        let state = match phase {
            Some(Phase::Awake) => "awake",
            Some(Phase::Asleep) => "asleep",
            Some(Phase::Paused) => "paused",
            Some(Phase::Busy) => "busy",
            Some(Phase::Gone) => "deleted",
            None => p.state.as_str(),
        };
        json!({
            "ref": p.reference,
            "name": p.name,
            "owner_email": p.owner_email,
            "plan": p.plan,
            "state": state,
            "url": self.config.project_url(&p.reference),
            "dashboard_url": format!("{}/dashboard/", self.config.project_url(&p.reference)),
            "image": p.image,
            "created_at": p.created_at,
            "last_active": last,
            "paused_at": p.paused_at,
        })
    }

    pub fn get(&self, reference: &str) -> Result<Option<Project>> {
        self.store().get(reference)
    }

    pub fn list(&self, owner: Option<&str>) -> Result<Vec<Project>> {
        self.store().list(owner)
    }
}

/// A length of time as an owner reads it: "7 days", "1 day", "10 minutes".
pub fn span(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s >= 86400 => (s / 86400, "day"),
        s if s >= 3600 => (s / 3600, "hour"),
        s => ((s / 60).max(1), "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// A hook secret, as Standard Webhooks writes one: `v1,whsec_<base64 of 32 random bytes>`.
fn new_hook_secret() -> String {
    format!(
        "v1,whsec_{}",
        crate::saas::util::b64_encode(&crate::saas::util::random_bytes(32))
    )
}

/// A project's reference: 20 lowercase letters, from the system's random source.
fn new_ref() -> Result<String> {
    use std::io::Read;
    let mut b = [0u8; REF_LEN];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| (b'a' + x % 26) as char).collect())
}

/// Writes `text` to a new file only its owner (the image's user, where we may give it) can read.
fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn spans_read_as_owners_read_them() {
        assert_eq!(super::span(7 * 86400), "7 days");
        assert_eq!(super::span(86400), "1 day");
        assert_eq!(super::span(600), "10 minutes");
        assert_eq!(super::span(2 * 3600 + 5), "2 hours");
        assert_eq!(super::span(20), "1 minute");
    }
}
