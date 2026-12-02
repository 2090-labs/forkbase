//! The `forkbase` command: `init` a project, `start` the server, `migrate`, `keys`, `status`, and `deploy` and
//! `invoke` functions (jobs).

use fb_core::{Config, DbMode};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "forkbase", version, about = "The self-hostable backend for agents and agentic apps")]
struct Cli {
    /// The configuration file.
    #[arg(long, short, global = true, env = "FORKBASE_CONFIG", default_value = "forkbase.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a new forkbase.toml (and make the data folder's secrets).
    Init {
        /// Which database holds the data: postgres (yours) or chronos (bundled).
        #[arg(long, default_value = "postgres")]
        db: DbMode,
        /// Postgres mode: the database's URL (or set FORKBASE_DATABASE_URL later).
        #[arg(long)]
        database_url: Option<String>,
        /// Overwrite an existing forkbase.toml.
        #[arg(long)]
        force: bool,
    },
    /// Start the server (and, in chronos mode, the bundled engine).
    Start,
    /// Set up or update Forkbase's schemas in the database, then exit.
    Migrate,
    /// Print the API keys (anon for browsers, service_role for your servers), written at the last start.
    Keys,
    /// Ask a running Forkbase how it is.
    Status {
        #[arg(long, env = "FORKBASE_URL", default_value = "http://127.0.0.1:8000")]
        url: String,
    },
    /// Deploy a function (a file, or a folder of files) to a running Forkbase: a new version each time.
    Deploy {
        /// A .ts, .js, .mjs or .py file, or a folder holding one (index.ts, main.py, ...).
        path: PathBuf,
        /// The function's name (default: the file's or folder's name).
        #[arg(long)]
        name: Option<String>,
        /// The file that is run, in a folder.
        #[arg(long)]
        entry: Option<String>,
        /// Each job works in a world of this agent's, and proposes its changes when it ends well.
        #[arg(long)]
        agent: Option<String>,
        /// Also run it on this schedule (cron, UTC: "*/5 * * * *", "@daily", "@every 10m").
        #[arg(long)]
        cron: Option<String>,
        #[arg(long)]
        timeout_s: Option<u64>,
        #[arg(long)]
        memory_mb: Option<u64>,
        #[arg(long)]
        max_attempts: Option<u64>,
        /// A variable for its processes, NAME=value (repeat it).
        #[arg(long = "env", value_name = "NAME=VALUE")]
        env: Vec<String>,
        #[command(flatten)]
        to: Target,
    },
    /// Start a job of a deployed function and print it (with --wait, once it has ended).
    Invoke {
        name: String,
        /// The job's payload, as JSON.
        #[arg(long, default_value = "null")]
        payload: String,
        /// Wait up to this many seconds for it to end.
        #[arg(long, default_value_t = 30)]
        wait: u64,
        #[command(flatten)]
        to: Target,
    },
    /// Let someone sign in to the dashboard with an email and a password (an admin, unless --role says otherwise).
    /// The password is read from standard input (one line), so it stays out of the shell's history. Run again to
    /// change it.
    Owner {
        #[arg(long)]
        email: String,
        /// viewer, operator or admin.
        #[arg(long, default_value = "admin")]
        role: String,
        #[command(flatten)]
        to: Target,
    },
}

/// Where a running Forkbase is, and its service key.
#[derive(clap::Args)]
struct Target {
    /// The server (default: server.listen from the configuration).
    #[arg(long, env = "FORKBASE_URL")]
    url: Option<String>,
    /// The service_role key (default: the one written in the data folder at the last start).
    #[arg(long, env = "FORKBASE_SERVICE_KEY", hide_env_values = true)]
    service_key: Option<String>,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FORKBASE_LOG").unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("forkbase: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("forkbase: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Init { db, database_url, force } => init(&cli.config, db, database_url, force),
        Command::Start => {
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            let mut running = forkbase::start(cfg).await?;
            eprintln!("forkbase: serving on http://{} ({} mode)", running.addr, running.app.mode.as_str());
            tokio::select! {
                _ = shutdown_signal() => eprintln!("forkbase: stopping"),
                _ = running.wait() => eprintln!("forkbase: the server ended"),
            }
            running.stop().await;
            Ok(ExitCode::SUCCESS)
        }
        Command::Migrate => {
            let mut cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            cfg.listen = "127.0.0.1:0".parse().expect("an address");
            let running = forkbase::start(cfg).await?;
            eprintln!("forkbase: the database is up to date");
            running.stop().await;
            Ok(ExitCode::SUCCESS)
        }
        Command::Keys => {
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            let path = forkbase::api_keys_path(&cfg.data);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e} (they are written when forkbase starts)", path.display()))?;
            println!("{}", text.trim());
            Ok(ExitCode::SUCCESS)
        }
        Command::Status { url } => status(&url).await,
        Command::Deploy { path, name, entry, agent, cron, timeout_s, memory_mb, max_attempts, env, to } => {
            let (url, key) = target(&cli.config, to)?;
            let (files, default_name) = read_function(&path)?;
            let name = name.unwrap_or(default_name);
            let mut vars = serde_json::Map::new();
            for e in env {
                let (k, v) = e.split_once('=').ok_or_else(|| format!("--env {e}: NAME=value"))?;
                vars.insert(k.to_string(), v.into());
            }
            let mut req = serde_json::json!({ "name": name, "files": files });
            for (k, v) in [("entry", entry.map(serde_json::Value::from)), ("agent", agent.map(Into::into)),
                           ("timeout_s", timeout_s.map(Into::into)), ("memory_mb", memory_mb.map(Into::into)),
                           ("max_attempts", max_attempts.map(Into::into))] {
                if let Some(v) = v {
                    req[k] = v;
                }
            }
            if !vars.is_empty() {
                req["env"] = vars.into();
            }
            let f = call(&url, &key, reqwest::Method::POST, "/jobs/v1/functions", Some(req)).await?;
            eprintln!("forkbase: deployed {} version {} ({}, {})", f["name"], f["version"], f["runtime"], f["entry"]);
            if let Some(w) = f["warning"].as_str() {
                eprintln!("forkbase: {w}");
            }
            if let Some(c) = cron {
                let s = call(&url, &key, reqwest::Method::POST, "/jobs/v1/schedules", Some(serde_json::json!({ "function": name, "cron": c }))).await?;
                eprintln!("forkbase: scheduled {} ({}), next at {} (Unix ms)", s["id"], s["cron"], s["next_at"]);
            }
            println!("{}", serde_json::to_string_pretty(&f).unwrap_or_default());
            Ok(ExitCode::SUCCESS)
        }
        Command::Owner { email, role, to } => owner(&cli.config, email, role, to).await,
        Command::Invoke { name, payload, wait, to } => {
            let (url, key) = target(&cli.config, to)?;
            let payload: serde_json::Value = serde_json::from_str(&payload).map_err(|e| format!("--payload: {e}"))?;
            let path = format!("/jobs/v1/functions/{name}/invoke?wait={}", wait.min(60));
            let job = call(&url, &key, reqwest::Method::POST, &path, Some(serde_json::json!({ "payload": payload }))).await?;
            println!("{}", serde_json::to_string_pretty(&job).unwrap_or_default());
            Ok(if job["status"] == "failed" { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
    }
}

/// The server's URL and the service key, from the flags, else the configuration and the data folder.
fn target(config: &std::path::Path, to: Target) -> Result<(String, String), String> {
    let cfg = Config::load(config).ok();
    let url = match (to.url, &cfg) {
        (Some(u), _) => u,
        (None, Some(c)) => format!("http://{}", forkbase::host_port(c.listen)),
        (None, None) => "http://127.0.0.1:8000".into(),
    };
    let key = match (to.service_key, &cfg) {
        (Some(k), _) => k,
        (None, Some(c)) => {
            let path = forkbase::api_keys_path(&c.data);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e} (pass --service-key, or start forkbase here first)", path.display()))?;
            let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            v["service_role"].as_str().ok_or("no service_role key in the keys file")?.to_string()
        }
        (None, None) => return Err("pass --service-key (or FORKBASE_SERVICE_KEY)".into()),
    };
    Ok((url.trim_end_matches('/').to_string(), key))
}

async fn call(url: &str, key: &str, m: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let mut r = reqwest::Client::new().request(m, format!("{url}{path}")).header("apikey", key).bearer_auth(key);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let res = r.send().await.map_err(|e| format!("{url}: {e}"))?;
    let status = res.status();
    let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        return Err(format!("{path}: {status}: {}", v["message"].as_str().unwrap_or(&v.to_string())));
    }
    Ok(v)
}

async fn owner(config: &std::path::Path, email: String, role: String, to: Target) -> Result<ExitCode, String> {
    let (url, key) = target(config, to)?;
    let email = email.trim().to_lowercase();
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprint!("password for {email} (shown as you type; pipe it in to hide it): ");
    }
    let mut password = String::new();
    std::io::stdin().read_line(&mut password).map_err(|e| format!("reading the password: {e}"))?;
    let password = password.trim_end_matches(['\n', '\r']).to_string();
    let list = call(&url, &key, reqwest::Method::GET, "/platform/v1/members", None).await?;
    let found = list["members"].as_array().into_iter().flatten().find(|m| m["email"].as_str() == Some(email.as_str()));
    match found {
        Some(m) => {
            let id = m["id"].as_str().unwrap_or_default();
            call(&url, &key, reqwest::Method::PUT, &format!("/platform/v1/members/{id}/password"), Some(serde_json::json!({ "password": password }))).await?;
            if m["role"].as_str() != Some(role.as_str()) {
                call(&url, &key, reqwest::Method::PATCH, &format!("/platform/v1/members/{id}"), Some(serde_json::json!({ "role": role }))).await?;
            }
            eprintln!("forkbase: {email}'s password is changed ({role})");
        }
        None => {
            call(&url, &key, reqwest::Method::POST, "/platform/v1/members", Some(serde_json::json!({ "email": email, "role": role, "password": password }))).await?;
            eprintln!("forkbase: {email} can sign in ({role})");
        }
    }
    eprintln!("forkbase: dashboard: {url}/dashboard/");
    Ok(ExitCode::SUCCESS)
}

/// A function's files: one file, or a folder's text files (not node_modules, .git, caches, dotfiles); and a name for
/// it from the path.
fn read_function(path: &std::path::Path) -> Result<(serde_json::Map<String, serde_json::Value>, String), String> {
    let stem = |p: &std::path::Path| {
        let s = p.file_stem().and_then(|s| s.to_str()).unwrap_or("function");
        let s: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        s.chars().take(63).collect::<String>()
    };
    let mut files = serde_json::Map::new();
    if path.is_file() {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.file_name().and_then(|n| n.to_str()).ok_or("a file name")?;
        files.insert(name.to_string(), text.into());
        return Ok((files, stem(path)));
    }
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') || matches!(n.as_str(), "node_modules" | "__pycache__" | "target" | "dist" | "venv") {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out)?;
            } else if let Ok(text) = std::fs::read_to_string(&p) {
                let rel = p.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                out.insert(rel, text.into());
            } else {
                eprintln!("forkbase: leaving out {} (not text)", p.display());
            }
        }
        Ok(())
    }
    walk(path, path, &mut files)?;
    if files.is_empty() {
        return Err(format!("{}: no files", path.display()));
    }
    let name = std::fs::canonicalize(path).ok().map(|p| stem(&p)).unwrap_or_else(|| "function".into());
    Ok((files, name))
}

fn init(path: &std::path::Path, mode: DbMode, url: Option<String>, force: bool) -> Result<ExitCode, String> {
    if path.exists() && !force {
        return Err(format!("{} is there already (--force to overwrite)", path.display()));
    }
    if mode == DbMode::Chronos && url.is_some() {
        return Err("--database-url is for postgres mode: chronos mode runs its own database".into());
    }
    let text = Config::template(mode, url.as_deref());
    // (owner-only: it may hold a database password)
    fb_core::write_private(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!("forkbase: wrote {} ({} mode)", path.display(), mode.as_str());
    if let Ok(cfg) = Config::load(path) {
        fb_core::Secrets::load_or_create(&cfg.data)?;
        eprintln!("forkbase: secrets kept in {}", fb_core::Secrets::path(&cfg.data).display());
    }
    if mode == DbMode::Postgres && url.is_none() {
        eprintln!("forkbase: set database.url in {} or FORKBASE_DATABASE_URL, then `forkbase start`", path.display());
    } else {
        eprintln!("forkbase: next, `forkbase start`, then `forkbase keys` for the API keys");
    }
    Ok(ExitCode::SUCCESS)
}

async fn status(url: &str) -> Result<ExitCode, String> {
    let url = format!("{}/health", url.trim_end_matches('/'));
    let res = reqwest::get(&url).await.map_err(|e| format!("{url}: {e}"))?;
    let ok = res.status().is_success();
    let body: serde_json::Value = res.json().await.map_err(|e| format!("{url}: {e}"))?;
    println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => return std::future::pending().await,
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
