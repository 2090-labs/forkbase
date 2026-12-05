//! More projects in one install, each with a database of its own (`/platform/v1/projects`).
//!
//! The server the operator started is the main project. Every other project is a Forkbase server of its own, run by
//! this one as a child process in `<data>/projects/<name>/` (its `forkbase.toml`, secrets, keys and, in chronos mode,
//! its engine). Its database is a chronos engine of its own, or, when this server runs on Postgres, a database
//! `fb_<name>` made on the same Postgres server. Children listen on 127.0.0.1 only, on a port picked at each start;
//! they are reached through this server at `/p/<name>/...`, which `proxy` forwards. A dashboard member, or this
//! server's service key, is forwarded as the child's service key (`team::gate` has checked the member's role against
//! the path inside the project first); any other caller (an app's anon key, a user's token) goes through untouched,
//! for the child to check. WebSockets (realtime) are not forwarded.
//!
//! Dev branches (`branches`) are run the same way, as `Kind::Branch`: in `<data>/branches/<name>/`, reached at
//! `/b/<name>/...`, a Postgres database `fb_br_<name>`.
//!
//! The list of projects is `<data>/projects/projects.json`. A child that ends is started again, waiting longer each
//! time (1 s to 60 s). `Projects::stop` ends them all when this server stops.

use crate::App;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get, post};
use fb_auth::{Fail, Res};
use fb_core::DbMode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PREFIX: &str = "/platform/v1";
/// Where a project's API is reached on this server.
pub const MOUNT: &str = "/p";
const MAX: usize = 50;

/// What a child server is: another project, or a dev branch of this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Project,
    Branch,
}

impl Kind {
    /// Its folder in the data folder.
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Project => "projects",
            Kind::Branch => "branches",
        }
    }

    /// Where its API is reached on this server.
    pub fn mount(self) -> &'static str {
        match self {
            Kind::Project => MOUNT,
            Kind::Branch => crate::branches::MOUNT,
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Kind::Project => "project",
            Kind::Branch => "branch",
        }
    }

    /// The Postgres database a child's data lives in.
    pub fn pg_name(self, name: &str) -> String {
        match self {
            Kind::Project => format!("fb_{}", name.replace('-', "_")),
            Kind::Branch => format!("fb_br_{}", name.replace('-', "_")),
        }
    }
}

/// The path a request makes inside a project or a branch: `/p/shop/rest/v1/x` (or `/b/dev/rest/v1/x`) is
/// `/rest/v1/x`; any other path is itself.
pub fn inner(path: &str) -> &str {
    let Some(rest) = path.strip_prefix("/p/").or_else(|| path.strip_prefix("/b/")) else { return path };
    match rest.find('/') {
        Some(i) => &rest[i..],
        None => "/",
    }
}

/// A project in `projects.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// `chronos` or `postgres`.
    pub database: String,
    pub created_at: i64,
    #[serde(default)]
    pub created_by: Option<String>,
    /// A branch: how its database began (`copy` of main's data, or main's `migrations` on an empty one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct List {
    projects: Vec<Entry>,
}

/// What a running child is doing.
#[derive(Debug, Clone, Default)]
struct Live {
    status: &'static str,
    port: u16,
    pid: Option<u32>,
    /// The child's service key, read once it answers.
    key: Option<String>,
    error: Option<String>,
    restarts: u32,
    since: i64,
}

struct Child {
    live: Arc<Mutex<Live>>,
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

/// How projects are made: from this server's configuration.
#[derive(Clone)]
pub struct Setup {
    /// Off in a project's own server (`FORKBASE_PROJECTS=off`): projects are made on the main one.
    pub enabled: bool,
    pub data: PathBuf,
    pub mode: DbMode,
    /// postgres mode: this server's database URL, whose server the projects' databases are made on.
    pub database_url: Option<String>,
    /// The forkbase program children run (`FORKBASE_BIN`, else this one).
    pub bin: Option<PathBuf>,
    /// The engine, when one is installed.
    pub chronos_bin: Option<PathBuf>,
    pub kind: Kind,
}

/// Work done on a child's folder and database after they are made and before it starts (a branch's copy of main).
pub type Prepare = std::pin::Pin<Box<dyn std::future::Future<Output = Res<()>> + Send>>;

pub struct Projects {
    setup: Setup,
    /// This server's address as apps reach it; a project's is `<external>/p/<name>`.
    external: Mutex<String>,
    children: Mutex<HashMap<String, Child>>,
    /// One create or delete at a time.
    changing: tokio::sync::Mutex<()>,
    http: reqwest::Client,
    /// What each project holds, `main` too, measured at most once a minute: walking an engine's folder is slow and
    /// the dashboard asks often.
    sizes: Mutex<Option<(std::time::Instant, HashMap<String, u64>)>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A project's name: lowercase letters, digits and `-`, starting with a letter, 2 to 32 long.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = (2..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.ends_with('-');
    if !ok {
        return Err("a project's name is 2 to 32 lowercase letters, digits and dashes, starting with a letter".into());
    }
    if name == "main" {
        return Err("main is the name of this server's own project".into());
    }
    Ok(())
}

/// `url` with its database name replaced by `db`.
pub(crate) fn with_database(url: &str, db: &str) -> String {
    let (head, query) = url.split_once('?').map_or((url, None), |(h, q)| (h, Some(q)));
    let scheme_end = head.find("://").map(|i| i + 3).unwrap_or(0);
    let base = match head[scheme_end..].find('/') {
        Some(i) => &head[..scheme_end + i],
        None => head,
    };
    match query {
        Some(q) => format!("{base}/{db}?{q}"),
        None => format!("{base}/{db}"),
    }
}

fn free_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("finding a free port: {e}"))?;
    l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

impl Projects {
    pub fn new(setup: Setup) -> Projects {
        Projects {
            setup,
            external: Mutex::new(String::new()),
            children: Mutex::new(HashMap::new()),
            changing: tokio::sync::Mutex::new(()),
            sizes: Mutex::new(None),
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()
                .expect("an HTTP client"),
        }
    }

    pub fn enabled(&self) -> bool {
        self.setup.enabled
    }

    pub fn kind(&self) -> Kind {
        self.setup.kind
    }

    fn folder(&self) -> PathBuf {
        self.setup.data.join(self.setup.kind.folder())
    }

    pub(crate) fn dir(&self, name: &str) -> PathBuf {
        self.folder().join(name)
    }

    fn list_path(&self) -> PathBuf {
        self.folder().join(format!("{}.json", self.setup.kind.folder()))
    }

    /// postgres: the URL of a child's own database.
    pub(crate) fn database_url_of(&self, name: &str) -> Option<String> {
        self.setup.database_url.as_deref().map(|u| with_database(u, &self.setup.kind.pg_name(name)))
    }

    /// Every entry in the list.
    pub(crate) fn list_entries(&self) -> Result<Vec<Entry>, String> {
        self.read()
    }

    /// The entry of `name`, if there is one.
    pub(crate) fn entry(&self, name: &str) -> Result<Option<Entry>, String> {
        Ok(self.read()?.into_iter().find(|e| e.name == name))
    }

    fn read(&self) -> Result<Vec<Entry>, String> {
        match std::fs::read(self.list_path()) {
            Ok(b) => serde_json::from_slice::<List>(&b).map(|l| l.projects).map_err(|e| format!("{}: {e}", self.list_path().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(format!("{}: {e}", self.list_path().display())),
        }
    }

    fn write(&self, list: Vec<Entry>) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(&List { projects: list }).map_err(|e| e.to_string())?;
        fb_core::write_private(&self.list_path(), &text).map_err(|e| format!("{}: {e}", self.list_path().display()))
    }

    /// Starts every project in the list (after this server listens, so `external` is known).
    pub fn start(self: &Arc<Self>, external: &str) {
        *self.external.lock().unwrap() = external.trim_end_matches('/').to_string();
        if !self.setup.enabled {
            return;
        }
        match self.read() {
            Ok(list) => {
                for e in list {
                    self.spawn(e);
                }
            }
            Err(e) => tracing::error!("projects: {e}"),
        }
    }

    /// Stops every project (each finishes its requests, as `forkbase stop` would).
    pub async fn stop(&self) {
        let children: Vec<Child> = self.children.lock().unwrap().drain().map(|(_, c)| c).collect();
        for c in &children {
            let _ = c.stop.send(true);
        }
        for c in children {
            let _ = tokio::time::timeout(Duration::from_secs(40), c.task).await;
        }
    }

    pub(crate) fn url_of(&self, name: &str) -> String {
        format!("{}{}/{name}", self.external.lock().unwrap(), self.setup.kind.mount())
    }

    /// The program children run.
    fn bin(&self) -> Result<PathBuf, String> {
        match &self.setup.bin {
            Some(b) => Ok(b.clone()),
            None => std::env::current_exe().map_err(|e| format!("finding the forkbase program: {e}")),
        }
    }

    /// Writes the child's `forkbase.toml` for this start: its ports change each time.
    fn configure(&self, e: &Entry, port: u16) -> Result<PathBuf, String> {
        let dir = self.dir(&e.name);
        std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        let mut t = toml::Table::new();
        t.insert("data".into(), ".".into());
        let mut server = toml::Table::new();
        server.insert("listen".into(), format!("127.0.0.1:{port}").into());
        t.insert("server".into(), server.into());
        let mut database = toml::Table::new();
        database.insert("mode".into(), e.database.clone().into());
        if e.database == "postgres" {
            let base = self.setup.database_url.as_deref().ok_or("a postgres project needs this server on Postgres")?;
            database.insert("url".into(), with_database(base, &self.setup.kind.pg_name(&e.name)).into());
        }
        t.insert("database".into(), database.into());
        let mut chronos = toml::Table::new();
        if let Some(b) = &self.setup.chronos_bin {
            chronos.insert("bin".into(), b.display().to_string().into());
        }
        chronos.insert("pg_listen".into(), format!("127.0.0.1:{}", free_port()?).into());
        t.insert("chronos".into(), chronos.into());
        let mut auth = toml::Table::new();
        auth.insert("external_url".into(), self.url_of(&e.name).into());
        t.insert("auth".into(), auth.into());
        let text = format!(
            "# Made by the main Forkbase server for the {} {:?}; written again at each start.\n{}",
            self.setup.kind.noun(),
            e.name,
            toml::to_string(&t).map_err(|err| err.to_string())?
        );
        let path = dir.join("forkbase.toml");
        // (the database URL can hold a password)
        fb_core::write_private(&path, text.as_bytes()).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(path)
    }

    /// Runs the project's server until stopped, starting it again when it ends.
    fn spawn(self: &Arc<Self>, e: Entry) {
        let live = Arc::new(Mutex::new(Live { status: "starting", since: now_ms(), ..Default::default() }));
        let (tx, rx) = tokio::sync::watch::channel(false);
        let me = self.clone();
        let l = live.clone();
        let name = e.name.clone();
        let task = tokio::spawn(async move { me.supervise(e, l, rx).await });
        if let Some(old) = self.children.lock().unwrap().insert(name, Child { live, stop: tx, task }) {
            let _ = old.stop.send(true);
        }
    }

    async fn supervise(self: Arc<Self>, e: Entry, live: Arc<Mutex<Live>>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut wait = 1u64;
        loop {
            if *stop.borrow() {
                break;
            }
            let ended = match self.run_once(&e, &live, &mut stop).await {
                Ok(true) => break,
                Ok(false) => "the project's server ended".to_string(),
                Err(err) => err,
            };
            tracing::warn!(project = %e.name, "{ended}; starting it again in {wait} s");
            {
                let mut l = live.lock().unwrap();
                l.status = "failed";
                l.key = None;
                l.pid = None;
                l.error = Some(ended);
                l.restarts += 1;
                l.since = now_ms();
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                _ = stop.changed() => break,
            }
            wait = (wait * 2).min(60);
            live.lock().unwrap().status = "starting";
        }
        let mut l = live.lock().unwrap();
        l.status = "stopped";
        l.key = None;
        l.pid = None;
    }

    /// One run of the child: Ok(true) when stopped on purpose, Ok(false) when it ended, Err when it failed.
    async fn run_once(&self, e: &Entry, live: &Arc<Mutex<Live>>, stop: &mut tokio::sync::watch::Receiver<bool>) -> Result<bool, String> {
        let port = free_port()?;
        let config = self.configure(e, port)?;
        let dir = self.dir(&e.name);
        let log_path = dir.join("forkbase.log");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|err| format!("{}: {err}", log_path.display()))?;
        let mut cmd = tokio::process::Command::new(self.bin()?);
        cmd.arg("--config").arg(&config).arg("start").current_dir(&dir);
        // the child reads its own file only: none of this server's settings (or secrets) go with it
        for (k, _) in std::env::vars() {
            if (k.starts_with("FORKBASE_") || k.starts_with("OTEL_")) && k != "FORKBASE_LOG" {
                cmd.env_remove(k);
            }
        }
        cmd.env("FORKBASE_PROJECTS", "off");
        cmd.stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(|err| err.to_string())?)
            .stderr(log)
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|err| format!("starting the project's server: {err}"))?;
        {
            let mut l = live.lock().unwrap();
            l.port = port;
            l.pid = child.id();
            l.status = "starting";
            l.since = now_ms();
        }
        let data = dir.clone();
        let ready = async {
            // the engine's first start makes its folder: allow it a while
            let until = tokio::time::Instant::now() + Duration::from_secs(180);
            loop {
                if tokio::time::Instant::now() > until {
                    return Err("the project's server did not answer within 3 minutes".to_string());
                }
                let ok = self
                    .http
                    .get(format!("http://127.0.0.1:{port}/health"))
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success());
                if ok {
                    let keys = std::fs::read(crate::api_keys_path(&data)).map_err(|err| format!("the project's keys: {err}"))?;
                    let keys: Value = serde_json::from_slice(&keys).map_err(|err| format!("the project's keys: {err}"))?;
                    return keys["service_role"].as_str().map(str::to_string).ok_or("the project's keys have no service_role".to_string());
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        };
        tokio::select! {
            r = ready => match r {
                Ok(key) => {
                    let mut l = live.lock().unwrap();
                    l.key = Some(key);
                    l.status = "running";
                    l.error = None;
                    l.since = now_ms();
                }
                Err(err) => {
                    let _ = child.kill().await;
                    return Err(err);
                }
            },
            s = child.wait() => {
                return Err(format!("the project's server ended while starting ({}); see {}", s.map(|s| s.to_string()).unwrap_or_default(), log_path.display()));
            }
            _ = stop.changed() => {
                terminate(&mut child).await;
                return Ok(true);
            }
        }
        tokio::select! {
            s = child.wait() => {
                Err(format!("the project's server ended ({}); see {}", s.map(|s| s.to_string()).unwrap_or_default(), log_path.display()))
            }
            _ = stop.changed() => {
                terminate(&mut child).await;
                Ok(true)
            }
        }
    }

    /// The projects, as the dashboard lists them.
    pub fn list(&self) -> Result<Vec<Value>, String> {
        let list = self.read()?;
        let children = self.children.lock().unwrap();
        Ok(list
            .into_iter()
            .map(|e| {
                let l = children.get(&e.name).map(|c| c.live.lock().unwrap().clone()).unwrap_or(Live { status: "stopped", ..Default::default() });
                json!({
                    "name": e.name,
                    "database": e.database,
                    "url": self.url_of(&e.name),
                    "status": l.status,
                    "error": l.error,
                    "restarts": l.restarts,
                    "since": l.since,
                    "created_at": e.created_at,
                    "created_by": e.created_by,
                    "keys_file": crate::api_keys_path(&self.dir(&e.name)).display().to_string(),
                })
            })
            .collect())
    }

    /// What each project holds, by name (`main` too): its folder, and its Postgres database. Measured again when a
    /// minute has passed or a project is new.
    async fn sizes(&self, app: &App, list: &[Value]) -> HashMap<String, u64> {
        if let Some((at, m)) = self.sizes.lock().unwrap().as_ref()
            && at.elapsed() < Duration::from_secs(60)
            && list.iter().all(|p| m.contains_key(p["name"].as_str().unwrap_or_default()))
        {
            return m.clone();
        }
        let names: Vec<String> = list.iter().map(|p| p["name"].as_str().unwrap_or_default().to_string()).collect();
        let dirs: Vec<PathBuf> = names.iter().map(|n| self.dir(n)).collect();
        let disk = tokio::task::spawn_blocking(move || dirs.iter().map(|d| folder_size(d)).collect::<Vec<u64>>()).await.unwrap_or_default();
        let kind = self.setup.kind;
        let pg: Vec<String> = list.iter().filter(|p| p["database"] == "postgres").map(|p| kind.pg_name(p["name"].as_str().unwrap_or_default())).collect();
        let db = if pg.is_empty() { HashMap::new() } else { self.pg_sizes(&pg).await.unwrap_or_default() };
        let mut m: HashMap<String, u64> = names.iter().zip(disk).map(|(n, d)| (n.clone(), d + db.get(&kind.pg_name(n)).copied().unwrap_or(0))).collect();
        m.insert("main".into(), main_size(app).await);
        *self.sizes.lock().unwrap() = Some((std::time::Instant::now(), m.clone()));
        m
    }

    async fn pg_sizes(&self, names: &[String]) -> Result<HashMap<String, u64>, String> {
        let c = self.pg().await?;
        let rows = c
            .query("select datname::text, pg_database_size(datname) from pg_database where datname = any($1)", &[&names])
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        Ok(rows.into_iter().map(|r| (r.get::<_, String>(0), r.get::<_, i64>(1).max(0) as u64)).collect())
    }

    /// The project's port and service key, while it runs.
    pub(crate) fn target(&self, name: &str) -> Result<(u16, String), Fail> {
        let noun = self.setup.kind.noun();
        let children = self.children.lock().unwrap();
        let Some(c) = children.get(name) else {
            return Err(Fail::not_found(format!("there is no {noun} {name:?}")));
        };
        let l = c.live.lock().unwrap();
        match (&l.key, l.status) {
            (Some(k), "running") => Ok((l.port, k.clone())),
            _ => Err(Fail::new(
                StatusCode::SERVICE_UNAVAILABLE,
                noun,
                match &l.error {
                    Some(e) if l.status == "failed" => format!("the {noun} {name} is not running: {e}"),
                    _ => format!("the {noun} {name} is {}: try again in a moment", l.status),
                },
            )),
        }
    }

    /// Waits until the child answers (at most `limit`): its port and service key.
    pub(crate) async fn wait_running(&self, name: &str, limit: Duration) -> Res<(u16, String)> {
        let until = tokio::time::Instant::now() + limit;
        loop {
            match self.target(name) {
                Ok(t) => return Ok(t),
                Err(f) if f.status == StatusCode::NOT_FOUND => return Err(f),
                Err(f) => {
                    let failed = self.children.lock().unwrap().get(name).is_some_and(|c| c.live.lock().unwrap().status == "failed");
                    if failed || tokio::time::Instant::now() > until {
                        return Err(f);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// A call to a running child's API with its own service key.
    pub(crate) async fn call(&self, name: &str, method: reqwest::Method, path: &str, body: Option<&Value>) -> Res<Value> {
        let (port, key) = self.target(name)?;
        let mut r = self.http.request(method, format!("http://127.0.0.1:{port}{path}")).header("apikey", &key).bearer_auth(&key).timeout(Duration::from_secs(660));
        if let Some(b) = body {
            r = r.json(b);
        }
        let noun = self.setup.kind.noun();
        let res = r.send().await.map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, noun, format!("the {noun} {name} did not answer: {e}")))?;
        let status = res.status();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let msg = v["message"].as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
            return Err(Fail::new(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY), noun, format!("the {noun} {name}: {path}: {msg}")));
        }
        Ok(v)
    }

    /// Makes a project: its folder, its database, and starts it.
    pub async fn create(self: &Arc<Self>, name: &str, database: Option<&str>, by: Option<String>) -> Res<Value> {
        self.create_with(name, database, by, None, None).await
    }

    /// Makes a child: its folder, its database, then `prepare` (a branch's copy), and starts it. When `prepare` fails,
    /// what was made is taken away again.
    pub async fn create_with(self: &Arc<Self>, name: &str, database: Option<&str>, by: Option<String>, from: Option<String>, prepare: Option<Prepare>) -> Res<Value> {
        let noun = self.setup.kind.noun();
        if !self.setup.enabled {
            return Err(Fail::bad(format!("a {noun} is made on the main server, not inside a project or a branch")));
        }
        check_name(name).map_err(Fail::bad)?;
        let database = database.unwrap_or(self.setup.mode.as_str());
        match database {
            "chronos" => {
                if self.setup.chronos_bin.is_none() {
                    return Err(Fail::bad("a chronos project needs the chronos engine installed (chronos.bin)"));
                }
            }
            "postgres" => {
                if self.setup.database_url.is_none() {
                    return Err(Fail::bad("a postgres project needs this server on Postgres (database.mode = \"postgres\")"));
                }
            }
            other => return Err(Fail::bad(format!("database {other:?}: chronos or postgres"))),
        }
        let _one = self.changing.lock().await;
        let mut list = self.read().map_err(Fail::internal)?;
        if list.iter().any(|e| e.name == name) {
            return Err(Fail::conflict(format!("there is a {noun} {name} already")));
        }
        if list.len() >= MAX {
            return Err(Fail::bad(format!("one install holds at most {MAX} of them ({noun})")));
        }
        if self.dir(name).exists() {
            return Err(Fail::conflict(format!("{} is there already: delete it, or pick another name", self.dir(name).display())));
        }
        let pg = self.setup.kind.pg_name(name);
        if database == "postgres" {
            let sql = format!("create database {pg}");
            self.admin_sql(&sql).await.map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "database", format!("making the database: {e}")))?;
        }
        if let Some(p) = prepare {
            if let Err(f) = p.await {
                self.undo_make(name, database == "postgres").await;
                return Err(f);
            }
        }
        let e = Entry { name: name.to_string(), database: database.to_string(), created_at: now_ms(), created_by: by, from };
        list.push(e.clone());
        self.write(list).map_err(Fail::internal)?;
        self.spawn(e);
        let out = self.list().map_err(Fail::internal)?.into_iter().find(|p| p["name"] == name).unwrap_or(Value::Null);
        Ok(out)
    }

    /// After a failed make: drops the database and deletes the folder, saying so when that fails too.
    async fn undo_make(&self, name: &str, postgres: bool) {
        if postgres {
            let sql = format!("drop database if exists {} with (force)", self.setup.kind.pg_name(name));
            if let Err(e) = self.admin_sql(&sql).await {
                tracing::error!(name, "dropping a half-made database: {e}");
            }
        }
        let dir = self.dir(name);
        if dir.exists()
            && let Err(e) = std::fs::remove_dir_all(&dir)
        {
            tracing::error!(name, "deleting a half-made folder {}: {e}", dir.display());
        }
    }

    /// Stops a child, makes its database again (postgres: dropped and made empty; chronos: its engine folder
    /// deleted), runs `prepare`, and starts it again. Its secrets (and so its keys' signing secret) stay.
    pub async fn reset(self: &Arc<Self>, name: &str, prepare: Option<Prepare>) -> Res<Entry> {
        let noun = self.setup.kind.noun();
        let _one = self.changing.lock().await;
        let Some(e) = self.read().map_err(Fail::internal)?.into_iter().find(|e| e.name == name) else {
            return Err(Fail::not_found(format!("there is no {noun} {name:?}")));
        };
        self.halt(name).await;
        if e.database == "postgres" {
            let pg = self.setup.kind.pg_name(name);
            self.admin_sql(&format!("drop database if exists {pg} with (force)"))
                .await
                .and(self.admin_sql(&format!("create database {pg}")).await)
                .map_err(|err| Fail::new(StatusCode::BAD_GATEWAY, "database", format!("making the database again: {err}")))?;
        } else {
            let db = self.dir(name).join("chronos").join("db");
            if db.exists() {
                std::fs::remove_dir_all(&db).map_err(|err| Fail::internal(format!("{}: {err}", db.display())))?;
            }
        }
        let prepared = match prepare {
            Some(p) => p.await,
            None => Ok(()),
        };
        // started again either way: a failed copy leaves an empty database, said so in the answer
        self.spawn(e.clone());
        prepared.map(|_| e)
    }

    pub async fn restart(self: &Arc<Self>, name: &str) -> Res<()> {
        let _one = self.changing.lock().await;
        let e = self.read().map_err(Fail::internal)?.into_iter().find(|e| e.name == name);
        let Some(e) = e else { return Err(Fail::not_found(format!("there is no {} {name:?}", self.setup.kind.noun()))) };
        self.halt(name).await;
        self.spawn(e);
        Ok(())
    }

    async fn halt(&self, name: &str) {
        let child = self.children.lock().unwrap().remove(name);
        if let Some(c) = child {
            let _ = c.stop.send(true);
            let _ = tokio::time::timeout(Duration::from_secs(40), c.task).await;
        }
    }

    /// Stops a project and deletes it: its folder, and its Postgres database.
    pub async fn delete(&self, name: &str) -> Res<()> {
        let _one = self.changing.lock().await;
        let mut list = self.read().map_err(Fail::internal)?;
        let Some(i) = list.iter().position(|e| e.name == name) else {
            return Err(Fail::not_found(format!("there is no {} {name:?}", self.setup.kind.noun())));
        };
        let e = list.remove(i);
        self.halt(name).await;
        if e.database == "postgres" {
            let sql = format!("drop database if exists {} with (force)", self.setup.kind.pg_name(name));
            self.admin_sql(&sql).await.map_err(|err| Fail::new(StatusCode::BAD_GATEWAY, "database", format!("dropping the database: {err}")))?;
        }
        let dir = self.dir(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|err| Fail::internal(format!("{}: {err}", dir.display())))?;
        }
        self.write(list).map_err(Fail::internal)?;
        Ok(())
    }

    /// A connection of its own to this server's Postgres (TLS as the server's own), closed when dropped.
    async fn pg(&self) -> Result<fb_db::tokio_postgres::Client, String> {
        let url = self.setup.database_url.as_deref().ok_or("no Postgres")?;
        let db = fb_db::Db::connect(url, 1).await.map_err(|e| e.to_string())?;
        db.own().await.map_err(|e| e.to_string())
    }

    /// A statement on this server's Postgres, outside a transaction (create and drop database need that).
    pub(crate) async fn admin_sql(&self, sql: &str) -> Result<(), String> {
        let c = self.pg().await?;
        c.batch_execute(sql).await.map_err(|e| fb_db::sql_words(&e))
    }
}

/// Bytes in a folder and its subfolders (links not followed).
fn folder_size(dir: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// SIGTERM, so the child stops its engine; killed after 30 s.
async fn terminate(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: kill(2) on our own child's pid
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        if tokio::time::timeout(Duration::from_secs(30), child.wait()).await.is_ok() {
            return;
        }
    }
    let _ = child.kill().await;
}

// ---- routes ----

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/projects"), get(list).post(create))
        .route(&format!("{PREFIX}/projects/{{name}}"), axum::routing::delete(delete))
        .route(&format!("{PREFIX}/projects/{{name}}/restart"), post(restart))
        .route(&format!("{MOUNT}/{{name}}"), any(proxy_root))
        .route(&format!("{MOUNT}/{{name}}/{{*rest}}"), any(proxy))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    crate::studio::service(&app, &h).await?;
    let mut projects = app.projects.list().map_err(Fail::internal)?;
    let sizes = app.projects.sizes(&app, &projects).await;
    for p in &mut projects {
        p["size_bytes"] = sizes.get(p["name"].as_str().unwrap_or_default()).copied().unwrap_or(0).into();
    }
    Ok(Json(json!({
        "enabled": app.projects.enabled(),
        "main": { "name": "main", "database": app.mode.as_str(), "url": app.external, "status": "running", "size_bytes": sizes.get("main").copied().unwrap_or(0) },
        "databases": {
            "chronos": app.projects.setup.chronos_bin.is_some(),
            "postgres": app.projects.setup.database_url.is_some(),
        },
        "projects": projects,
    })))
}

/// The main project's size: its data folder without the other projects', and its Postgres database.
async fn main_size(app: &App) -> u64 {
    let data = app.projects.setup.data.clone();
    let disk = tokio::task::spawn_blocking(move || folder_size(&data).saturating_sub(folder_size(&data.join("projects")))).await.unwrap_or(0);
    let mut db = 0;
    if app.mode == DbMode::Postgres
        && let Ok(c) = app.db.conn().await
        && let Ok(r) = c.query_one("select pg_database_size(current_database())", &[]).await
    {
        db = r.get::<_, i64>(0).max(0) as u64;
    }
    disk + db
}

#[derive(Deserialize)]
struct New {
    name: String,
    database: Option<String>,
}

async fn create(State(app): State<App>, h: HeaderMap, body: axum::body::Bytes) -> Res<impl IntoResponse> {
    crate::studio::service(&app, &h).await?;
    let n: New = serde_json::from_slice(&body).map_err(|e| Fail::bad(format!("send JSON {{\"name\": \"...\", \"database\": \"chronos\"}}: {e}")))?;
    let me = crate::team::me(&h);
    let by = me["email"].as_str().map(str::to_string).or_else(|| Some("service key".into()));
    let p = app.projects.create(n.name.trim(), n.database.as_deref(), by).await?;
    Ok((StatusCode::CREATED, Json(p)))
}

async fn restart(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    crate::studio::service(&app, &h).await?;
    app.projects.restart(&name).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn delete(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    crate::studio::service(&app, &h).await?;
    app.projects.delete(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn proxy_root(State(app): State<App>, Path(name): Path<String>, req: Request) -> Response {
    let set = app.projects.clone();
    forward(app, set, name, req).await.unwrap_or_else(|f| f.into_response())
}

async fn proxy(State(app): State<App>, Path((name, _rest)): Path<(String, String)>, req: Request) -> Response {
    let set = app.projects.clone();
    forward(app, set, name, req).await.unwrap_or_else(|f| f.into_response())
}

/// Headers that belong to one connection, not the request.
const HOP: &[&str] = &["connection", "keep-alive", "proxy-connection", "transfer-encoding", "te", "trailer", "upgrade", "host"];

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ").or(v.strip_prefix("bearer ")))
}

/// Forwards a request to the child `name` of `set` (a project or a branch).
pub(crate) async fn forward(app: App, set: Arc<Projects>, name: String, req: Request) -> Res<Response> {
    let noun = set.kind().noun();
    if req.headers().contains_key(header::UPGRADE) {
        return Err(Fail::new(
            StatusCode::NOT_IMPLEMENTED,
            noun,
            format!("realtime (WebSockets) is not forwarded to a {noun}: connect to its server directly"),
        ));
    }
    let (port, child_key) = set.target(&name)?;
    let (parts, body) = req.into_parts();
    let path = inner(parts.uri.path());
    let url = match parts.uri.query() {
        Some(q) => format!("http://127.0.0.1:{port}{path}?{q}"),
        None => format!("http://127.0.0.1:{port}{path}"),
    };
    let mut headers = parts.headers.clone();
    // the host the client addressed (S3 signatures sign it; the child is reached at 127.0.0.1)
    if !headers.contains_key("x-forwarded-host")
        && let Some(host) = parts.headers.get(header::HOST).cloned()
    {
        headers.insert("x-forwarded-host", host);
    }
    for h in HOP {
        headers.remove(*h);
    }
    headers.remove(header::CONTENT_LENGTH);
    // a member (swapped by the gate) or the owner: the project's own service key
    let ours = app.service_key.as_str();
    let apikey_ours = headers.get("apikey").and_then(|v| v.to_str().ok()) == Some(ours);
    let bearer_ours = bearer(&headers) == Some(ours);
    if apikey_ours || bearer_ours {
        let v = HeaderValue::from_str(&child_key).map_err(Fail::internal)?;
        headers.insert("apikey", v);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {child_key}")).map_err(Fail::internal)?);
    }
    // the gate's member header is not the project's to trust
    headers.remove(fb_core::MEMBER_HEADER);
    let res = set
        .http
        .request(parts.method.clone(), url)
        .headers(headers)
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .send()
        .await
        .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, noun, format!("the {noun} {name} did not answer: {e}")))?;
    let mut out = Response::builder().status(res.status().as_u16());
    for (k, v) in res.headers() {
        if !HOP.contains(&k.as_str()) {
            out = out.header(k, v);
        }
    }
    out.body(Body::from_stream(res.bytes_stream())).map_err(Fail::internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_inside_a_project() {
        assert_eq!(inner("/p/shop/rest/v1/items"), "/rest/v1/items");
        assert_eq!(inner("/p/shop"), "/");
        assert_eq!(inner("/p/shop/"), "/");
        assert_eq!(inner("/platform/v1/sql"), "/platform/v1/sql");
        assert_eq!(inner("/pages"), "/pages");
        assert_eq!(inner("/b/dev/rest/v1/items"), "/rest/v1/items");
        assert_eq!(inner("/branches"), "/branches");
    }

    #[test]
    fn names() {
        assert!(check_name("shop").is_ok());
        assert!(check_name("shop-2").is_ok());
        for bad in ["s", "Shop", "2shop", "shop-", "shop_x", "main", "a/b", &"x".repeat(33)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert_eq!(Kind::Project.pg_name("my-shop"), "fb_my_shop");
        assert_eq!(Kind::Branch.pg_name("my-dev"), "fb_br_my_dev");
    }

    #[test]
    fn database_urls() {
        assert_eq!(with_database("postgres://u:p@h:5432/app", "fb_x"), "postgres://u:p@h:5432/fb_x");
        assert_eq!(with_database("postgres://u:p@h/app?sslmode=require", "fb_x"), "postgres://u:p@h/fb_x?sslmode=require");
        assert_eq!(with_database("postgres://h:5432", "fb_x"), "postgres://h:5432/fb_x");
    }
}
