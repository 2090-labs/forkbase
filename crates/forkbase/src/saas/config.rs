//! SaaS settings: where projects live, how long they stay awake, what each plan gets.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    #[default]
    Native,
    Docker,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Native runs Forkbase apps in this process. Docker enables per-project OS isolation.
    #[serde(default)]
    pub runtime: RuntimeKind,
    /// Trusted localhost only. Functions run with the operator’s OS permissions.
    #[serde(default)]
    pub local_development: bool,
    /// Projects are reached at `<url_scheme>://<ref>.<base_domain>[:<url_port>]`.
    pub base_domain: String,
    /// `https` behind Cloudflare; `http` to try it on one machine (base_domain `localhost`).
    #[serde(default = "d_scheme")]
    pub url_scheme: String,
    /// The port in projects' URLs, when it isn't the scheme's own.
    #[serde(default)]
    pub url_port: Option<u16>,
    /// The router: what Caddy forwards every project's traffic to.
    #[serde(default = "d_listen")]
    pub listen: String,
    /// The admin API (create, list, restore, delete). Loopback only: the console and the CLI call it.
    #[serde(default = "d_admin_listen")]
    pub admin_listen: String,
    /// A file holding the admin API's bearer token.
    pub admin_token_file: PathBuf,
    /// Each project's data folder is `<data_root>/<ref>`, mounted as the container's `/data`.
    pub data_root: PathBuf,
    /// The project registry (SQLite).
    pub state_db: PathBuf,
    /// The Forkbase image new projects run. A project keeps the image it was made with until it's moved on.
    #[serde(default = "d_image")]
    pub image: String,
    /// Exact image substitutions for compatible runtime patches, including existing projects on wake.
    #[serde(default)]
    pub runtime_images: BTreeMap<String, String>,
    /// Each project's container is published on `127.0.0.1:<port>`, one port per project from this range.
    #[serde(default = "d_port_base")]
    pub port_base: u16,
    #[serde(default = "d_port_count")]
    pub port_count: u16,
    /// Awake with no request for this long: asleep (container stopped, data kept on disk).
    #[serde(default = "d_sleep")]
    pub sleep_after_s: u64,
    /// No request for this long: paused (data archived, then deleted from the server).
    #[serde(default = "d_pause")]
    pub pause_after_s: u64,
    /// Paused for this long: deleted, archive and all.
    #[serde(default = "d_delete")]
    pub delete_after_s: u64,
    /// The owner is told this long before a pause, and before a deletion.
    #[serde(default = "d_warn_pause")]
    pub warn_pause_before_s: u64,
    #[serde(default = "d_warn_delete")]
    pub warn_delete_before_s: u64,
    /// How long a request waits for an asleep project to wake.
    #[serde(default = "d_wake_timeout")]
    pub wake_timeout_s: u64,
    /// How long a new project may take to start (its first start makes its schemas).
    #[serde(default = "d_create_timeout")]
    pub create_timeout_s: u64,
    /// Where owners sign in and restore a paused project (named in pages and emails): the console's own URL,
    /// `https://<console_host>.<base_domain>`.
    #[serde(default = "d_console")]
    pub console_url: String,
    /// The console is served at `<console_host>.<base_domain>` (a reserved name, never a project's).
    #[serde(default = "d_console_host")]
    pub console_host: String,
    /// Projects an account may have (not deleted) at once.
    #[serde(default = "d_max_projects")]
    pub max_projects_per_account: usize,
    /// How long a console sign-in lasts.
    #[serde(default = "d_session_ttl")]
    pub session_ttl_s: u64,
    /// Where fbcloud takes projects' auth emails to send (their `send_email` hook): the Docker host's bridge address,
    /// which containers reach and the internet doesn't. None: projects' auth emails go to their own log.
    #[serde(default = "d_hooks_listen")]
    pub hooks_listen: Option<String>,
    /// That address as containers name it.
    #[serde(default = "d_hooks_url")]
    pub hooks_url: String,
    /// Auth emails a project may send an hour, and to one address.
    #[serde(default = "d_project_emails")]
    pub project_emails_per_hour: usize,
    #[serde(default = "d_recipient_emails")]
    pub emails_per_recipient_per_hour: usize,
    /// Names under `base_domain` that are never a project.
    #[serde(default = "d_reserved")]
    pub reserved: Vec<String>,
    /// A disk cap per project (XFS project quota on `quota_mount`); 0 or no mount: none.
    #[serde(default)]
    pub disk_quota_mb: u64,
    #[serde(default)]
    pub quota_mount: Option<PathBuf>,
    pub archive: ArchiveConfig,
    #[serde(default)]
    pub mail: MailConfig,
    #[serde(default)]
    pub clerk: Option<ClerkConfig>,
    /// Email addresses allowed to access the `/admin` operator panel on the console host.
    #[serde(default)]
    pub admin_emails: Vec<String>,
    #[serde(default = "d_plans")]
    pub plans: BTreeMap<String, Plan>,
}

/// Where paused projects go.
#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ArchiveConfig {
    /// `s3://<bucket>/<prefix><ref>.tar.gz`, through the AWS CLI with the server's role.
    S3 {
        bucket: String,
        #[serde(default = "d_prefix")]
        prefix: String,
    },
    /// A folder on this machine: for development.
    Dir { dir: PathBuf },
}

/// How owners are emailed (pause and deletion warnings).
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MailConfig {
    /// Written to the log only.
    #[default]
    Log,
    /// Sent through an SMTP server (SES), with curl.
    Smtp {
        /// `smtp://email-smtp.ap-south-1.amazonaws.com:587`
        url: String,
        user: String,
        password_file: PathBuf,
        /// `Forkbase <noreply@forkbase.tech>`
        from: String,
    },
}

/// Clerk authentication settings for the SaaS console.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct ClerkConfig {
    /// Clerk publishable key (`pk_test_...` or `pk_live_...`).
    pub publishable_key: String,
    /// Path to a file containing the Clerk secret key (`sk_test_...` or `sk_live_...`).
    pub secret_key_file: PathBuf,
}

/// What a project on a plan gets.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The container's memory cap (no swap past it).
    pub memory_mb: u64,
    /// The container's CPU share (1.0: one core).
    pub cpus: f64,
    /// The most processes it may run.
    #[serde(default = "d_pids")]
    pub pids: u32,
    /// Whether it sleeps and pauses when idle. A plan that doesn't stays awake.
    #[serde(default = "d_true")]
    pub sleeps: bool,
    /// Forkbase settings for the plan (`FORKBASE_JOBS = "false"`...). The ones `fbcloud` sets itself win.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn d_scheme() -> String {
    "https".into()
}
fn d_listen() -> String {
    "127.0.0.1:8080".into()
}
fn d_admin_listen() -> String {
    "127.0.0.1:8081".into()
}
fn d_image() -> String {
    "ghcr.io/2090-labs/forkbase:1.0.1".into()
}
fn d_port_base() -> u16 {
    20000
}
fn d_port_count() -> u16 {
    10000
}
fn d_sleep() -> u64 {
    6 * 3600
}
fn d_pause() -> u64 {
    7 * 86400
}
fn d_delete() -> u64 {
    7 * 86400
}
fn d_warn_pause() -> u64 {
    2 * 86400
}
fn d_warn_delete() -> u64 {
    3 * 86400
}
fn d_wake_timeout() -> u64 {
    60
}
fn d_create_timeout() -> u64 {
    180
}
fn d_console() -> String {
    String::new()
}
fn d_console_host() -> String {
    "app".into()
}
fn d_max_projects() -> usize {
    2
}
fn d_session_ttl() -> u64 {
    30 * 86400
}
fn d_hooks_listen() -> Option<String> {
    Some("127.0.0.1:8092".into())
}
fn d_hooks_url() -> String {
    "http://127.0.0.1:8092".into()
}
fn d_project_emails() -> usize {
    30
}
fn d_recipient_emails() -> usize {
    5
}
fn d_reserved() -> Vec<String> {
    [
        "www",
        "app",
        "api",
        "console",
        "dashboard",
        "docs",
        "admin",
        "mail",
        "status",
        "cloud",
        "blog",
        "auth",
    ]
    .map(String::from)
    .to_vec()
}
fn d_prefix() -> String {
    "archives/".into()
}
fn d_pids() -> u32 {
    512
}
fn d_true() -> bool {
    true
}
fn d_plans() -> BTreeMap<String, Plan> {
    let mut env = BTreeMap::new();
    // Jobs need an explicit resource plan. Managed actions use the project's credentials and policies.
    env.insert("FORKBASE_JOBS".into(), "false".into());
    env.insert("FORKBASE_GATEWAY_ACTIONS".into(), "auto".into());
    env.insert("FORKBASE_MAIL".into(), "log".into());
    BTreeMap::from([(
        "free".into(),
        Plan {
            memory_mb: 512,
            cpus: 0.5,
            pids: 512,
            sleeps: true,
            env,
        },
    )])
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut c: Config = toml::from_str(&text).with_context(|| format!("{}", path.display()))?;
        if c.console_url.is_empty() {
            c.console_url = c.project_url(&c.console_host);
        }
        if matches!(c.mail, MailConfig::Log) && c.base_domain != "localhost" {
            bail!("configure SMTP for a non-local console; log mail automatically verifies new accounts");
        }
        if c.runtime == RuntimeKind::Docker && c.hooks_url.starts_with("http://127.0.0.1:") {
            bail!("set hooks_listen and hooks_url to addresses reachable from project containers");
        }
        c.check()?;
        Ok(c)
    }

    pub fn resident(&self, plan: &str) -> bool {
        self.local_development || self.plans.get(plan).or_else(|| self.plans.get("free")).is_some_and(|p| !p.sleeps)
    }

    pub fn is_admin(&self, email: &str) -> bool {
        let e = email.trim();
        !e.is_empty() && self.admin_emails.iter().any(|a| a.trim().eq_ignore_ascii_case(e))
    }

    pub fn check(&self) -> Result<()> {
        if !self.admin_listen.parse::<std::net::SocketAddr>()?.ip().is_loopback() {
            bail!("admin_listen must use loopback");
        }
        if self.local_development
            && (self.runtime != RuntimeKind::Native
                || self.base_domain != "localhost"
                || !self.listen.parse::<std::net::SocketAddr>()?.ip().is_loopback())
        {
            bail!("local_development requires native mode on localhost with a loopback listener");
        }
        let d = &self.base_domain;
        if d.is_empty() || d.starts_with('.') || d.ends_with('.') || d.chars().any(|c| c.is_ascii_uppercase()) {
            bail!("base_domain {d:?}: a lowercase domain such as forkbase.tech");
        }
        if !matches!(self.url_scheme.as_str(), "http" | "https") {
            bail!("url_scheme: http or https");
        }
        if !self.reserved.contains(&self.console_host) {
            bail!(
                "reserved must name console_host ({:?}): the console's name is never a project's",
                self.console_host
            );
        }
        if !self.plans.contains_key("free") {
            bail!("plans: a plan named free is needed (new projects start on it)");
        }
        if self.port_count == 0 || u32::from(self.port_base) + u32::from(self.port_count) > 65535 {
            bail!("port_base + port_count must stay within 1..65535");
        }
        if self.sleep_after_s == 0 || self.pause_after_s <= self.sleep_after_s {
            bail!("sleep_after_s must be above 0 and below pause_after_s");
        }
        Ok(())
    }

    pub fn admin_token(&self) -> Result<String> {
        let t = std::fs::read_to_string(&self.admin_token_file)
            .with_context(|| format!("reading {}", self.admin_token_file.display()))?;
        let t = t.trim().to_string();
        if t.len() < 24 {
            bail!(
                "{}: the admin token must be 24 characters or more",
                self.admin_token_file.display()
            );
        }
        Ok(t)
    }

    /// The console's host name: `<console_host>.<base_domain>`.
    pub fn console_fqdn(&self) -> String {
        format!("{}.{}", self.console_host, self.base_domain)
    }

    pub fn project_url(&self, reference: &str) -> String {
        let port = self.url_port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{reference}.{}{port}", self.url_scheme, self.base_domain)
    }
}

pub fn init(path: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if path.try_exists()? {
        bail!("{} already exists", path.display());
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let root = parent.canonicalize()?.join(".forkbase-saas");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .with_context(|| format!("creating fresh state under {}", root.display()))?;
    let file = |p: &Path| std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p);
    let token = root.join("admin.token");
    file(&token)?.write_all(fb_core::token("fbs_").as_bytes())?;
    let local = toml::toml! {
        runtime = "native"
        local_development = true
        base_domain = "localhost"
        url_scheme = "http"
        url_port = 8080
        listen = "127.0.0.1:8080"
        console_url = "http://app.localhost:8080"
        admin_listen = "127.0.0.1:8081"
        hooks_listen = "127.0.0.1:8092"
        hooks_url = "http://127.0.0.1:8092"
        [archive]
        kind = "dir"
    };
    let mut local = toml::Value::Table(local);
    let value = |p: PathBuf| toml::Value::String(p.display().to_string());
    let t = local.as_table_mut().unwrap();
    t.insert("admin_token_file".into(), value(token));
    t.insert("state_db".into(), value(root.join("registry.sqlite")));
    t.insert("data_root".into(), value(root.join("projects")));
    t["archive"]
        .as_table_mut()
        .unwrap()
        .insert("dir".into(), value(root.join("archive")));
    file(path)?.write_all(toml::to_string_pretty(&local)?.as_bytes())?;
    println!(
        "Created {}. Start with forkbase -c {} saas serve",
        path.display(),
        path.display()
    );
    Ok(())
}
