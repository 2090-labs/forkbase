//! Multi-tenant Forkbase. One control plane, separate per-project application state.
pub mod accounts;
pub mod api;
pub mod archive;
pub mod clerk;
pub mod config;
pub mod console;
pub mod hooks;
pub mod mail;
pub(crate) mod mcp;
pub mod oauth;
pub mod router;
pub mod runtime;
pub mod service;
mod stdio;
pub mod store;
pub mod templates;
pub mod util;

use self::config::Config;
use self::service::{Cloud, SystemClock};
use self::store::Store;
use anyhow::{Context, Result, bail};

use hyper::Method;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "\
Forkbase multi-tenant service

usage: forkbase -c CONFIG saas <command>

  init                                     create a local configuration and private admin token
  serve                                    the console, tenant services and lifecycle scheduler
  create <name> --email E [--password-file F]
                                           a new project (the owner's password: from F, else one line on stdin)
  create <name> --org ID                   project in a local organization
  mcp-token --org ID --out FILE            private read-only token for a local client
  mcp-stdio --token-file FILE              connect a local MCP client over standard IO
  list [--owner E]                         projects, and their state
  get <ref>
  restore <ref>                            a paused project back
  sleep <ref> | pause <ref>                now, rather than when idle
  delete <ref>

CONFIG: -c, else $FORKBASE_CONFIG, else forkbase.toml
";

/// The value after `--name` in `args`, taking both out.
fn flag(args: &mut Vec<String>, name: &str) -> Result<Option<String>> {
    match args.iter().position(|a| a == name) {
        None => Ok(None),
        Some(i) => {
            let v = args.get(i + 1).with_context(|| format!("{name} needs a value"))?.clone();
            args.drain(i..i + 2);
            Ok(Some(v))
        }
    }
}

pub async fn run(path: PathBuf, mut args: Vec<String>) -> Result<()> {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "-h" | "--help") {
        print!("{USAGE}");
        return Ok(());
    }
    if args == ["init"] {
        return config::init(&path);
    }
    let config = Config::load(&path)?;
    let cmd = args.remove(0);
    if cmd == "serve" {
        return serve(config).await;
    }
    if cmd == "mcp-stdio" {
        let file = flag(&mut args, "--token-file")?.context("missing --token-file")?;
        return stdio::serve(&config, std::path::Path::new(&file)).await;
    }
    let token = config.admin_token()?;
    let call = |m: Method, p: String, b: Option<Value>| {
        let (addr, token) = (config.admin_listen.clone(), token.clone());
        async move { api::call(&addr, &token, m, &p, b).await }
    };
    let one = |args: &[String]| -> Result<String> {
        match args {
            [r] => Ok(r.clone()),
            _ => bail!("{cmd} needs a project's ref"),
        }
    };
    let out = match cmd.as_str() {
        "mcp-token" | "create" if args.iter().any(|a| a == "--org") && config.local_development => {
            let org: i64 = flag(&mut args, "--org")?.context("missing --org")?.parse()?;
            let endpoint = format!("/v1/local/organizations/{org}");
            if cmd == "mcp-token" {
                let path = PathBuf::from(flag(&mut args, "--out")?.context("missing --out")?);
                if path.try_exists()? {
                    bail!("choose a new token file");
                }
                let v = call(Method::POST, format!("{endpoint}/mcp-token"), None).await?;
                fb_core::write_private(&path, v["token"].as_str().context("missing token")?.as_bytes())?;
                return Ok(());
            }
            let [name] = args.as_slice() else {
                bail!("create needs a project name")
            };
            call(Method::POST, format!("{endpoint}/projects"), Some(json!({"name":name}))).await?
        }
        "create" => {
            let email = flag(&mut args, "--email")?.context("create needs --email")?;
            let password = match flag(&mut args, "--password-file")? {
                Some(f) => std::fs::read_to_string(&f).with_context(|| format!("reading {f}"))?,
                None => {
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line
                }
            };
            let [name] = args.as_slice() else {
                bail!("create needs one name")
            };
            let body =
                json!({ "name": name, "owner_email": email, "owner_password": password.trim_end_matches(['\r', '\n']) });
            call(Method::POST, "/v1/projects".into(), Some(body)).await?
        }
        "list" => {
            let q = match flag(&mut args, "--owner")? {
                Some(o) => format!("?owner_email={}", o.replace('@', "%40").replace('+', "%2B")),
                None => String::new(),
            };
            call(Method::GET, format!("/v1/projects{q}"), None).await?
        }
        "get" => call(Method::GET, format!("/v1/projects/{}", one(&args)?), None).await?,
        "restore" | "sleep" | "pause" => call(Method::POST, format!("/v1/projects/{}/{cmd}", one(&args)?), None).await?,
        "delete" => call(Method::DELETE, format!("/v1/projects/{}", one(&args)?), None).await?,
        _ => bail!("unknown command {cmd:?}\n\n{USAGE}"),
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

async fn serve(config: Config) -> Result<()> {
    let token = config.admin_token()?;
    tokio::fs::create_dir_all(&config.data_root)
        .await
        .with_context(|| format!("making {}", config.data_root.display()))?;
    if let Some(parent) = config.state_db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::os::unix::fs::OpenOptionsExt;
    // On macOS a file lock on SQLite's database itself conflicts with its WAL locks.
    let mut lock_path = config.state_db.as_os_str().to_owned();
    lock_path.push(".lock");
    let registry = std::fs::OpenOptions::new()
        .mode(0o600)
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    registry.try_lock().context("another server is using the project registry")?;
    let store = Store::open(&config.state_db)?;
    if config.runtime == config::RuntimeKind::Native {
        tracing::info!("native projects share this process; per-project OS resource limits require Docker");
    }
    let cloud = Cloud::new(
        config.clone(),
        store,
        match config.runtime {
            config::RuntimeKind::Native => Arc::new(runtime::Native::new(&config)?),
            config::RuntimeKind::Docker => Arc::new(runtime::Docker),
        },
        Arc::from(archive::from_config(&config.archive)),
        Arc::from(mail::from_config(&config.mail)),
        Arc::new(SystemClock),
    );
    cloud.reconcile().await.context("reconciling project state")?;
    if config.local_development {
        tracing::warn!("trusted local mode: branches and function workers run as the current OS user");
    }
    cloud.start_workers().await?;
    let routes = tokio::net::TcpListener::bind(&config.listen)
        .await
        .with_context(|| format!("listening on {}", config.listen))?;
    let admin = tokio::net::TcpListener::bind(&config.admin_listen)
        .await
        .with_context(|| format!("listening on {}", config.admin_listen))?;
    tracing::info!(router = %config.listen, admin = %config.admin_listen, console = %config.console_url, "Forkbase SaaS serving");
    let routes = tokio::spawn(router::serve(routes, cloud.clone()));
    let admin = tokio::spawn(api::serve(admin, cloud.clone(), token));
    let hooks = if let Some(addr) = &config.hooks_listen {
        let hooks = tokio::net::TcpListener::bind(addr)
            .await
            .with_context(|| format!("listening for projects' email hooks on {addr} (hooks_listen)"))?;
        Some(tokio::spawn(hooks::serve(hooks, cloud.clone())))
    } else {
        None
    };
    let sweeper = cloud.clone();
    let sweep = tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(60));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            sweeper.sweep().await;
        }
    });
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    routes.abort();
    admin.abort();
    if let Some(task) = hooks {
        task.abort();
    }
    sweep.abort();
    cloud.shutdown().await?;
    Ok(())
}
