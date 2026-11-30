//! The `chronobase` command: `init` a project, `start` the server, `migrate`, `keys`, `status`.

use cb_core::{Config, DbMode};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "chronobase", version, about = "The self-hostable backend for agents and agentic apps")]
struct Cli {
    /// The configuration file.
    #[arg(long, short, global = true, env = "CHRONOBASE_CONFIG", default_value = "chronobase.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a new chronobase.toml (and make the data folder's secrets).
    Init {
        /// Which database holds the data: postgres (yours) or chronos (bundled).
        #[arg(long, default_value = "postgres")]
        db: DbMode,
        /// Postgres mode: the database's URL (or set CHRONOBASE_DATABASE_URL later).
        #[arg(long)]
        database_url: Option<String>,
        /// Overwrite an existing chronobase.toml.
        #[arg(long)]
        force: bool,
    },
    /// Start the server (and, in chronos mode, the bundled engine).
    Start,
    /// Set up or update Chronobase's schemas in the database, then exit.
    Migrate,
    /// Print the API keys (anon for browsers, service_role for your servers), written at the last start.
    Keys,
    /// Ask a running Chronobase how it is.
    Status {
        #[arg(long, env = "CHRONOBASE_URL", default_value = "http://127.0.0.1:8000")]
        url: String,
    },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("CHRONOBASE_LOG").unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("chronobase: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("chronobase: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Init { db, database_url, force } => init(&cli.config, db, database_url, force),
        Command::Start => {
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            let mut running = chronobase::start(cfg).await?;
            eprintln!("chronobase: serving on http://{} ({} mode)", running.addr, running.app.mode.as_str());
            tokio::select! {
                _ = shutdown_signal() => eprintln!("chronobase: stopping"),
                _ = running.wait() => eprintln!("chronobase: the server ended"),
            }
            running.stop().await;
            Ok(ExitCode::SUCCESS)
        }
        Command::Migrate => {
            let mut cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            cfg.listen = "127.0.0.1:0".parse().expect("an address");
            let running = chronobase::start(cfg).await?;
            eprintln!("chronobase: the database is up to date");
            running.stop().await;
            Ok(ExitCode::SUCCESS)
        }
        Command::Keys => {
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            let path = chronobase::api_keys_path(&cfg.data);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e} (they are written when chronobase starts)", path.display()))?;
            println!("{}", text.trim());
            Ok(ExitCode::SUCCESS)
        }
        Command::Status { url } => status(&url).await,
    }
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
    cb_core::write_private(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!("chronobase: wrote {} ({} mode)", path.display(), mode.as_str());
    if let Ok(cfg) = Config::load(path) {
        cb_core::Secrets::load_or_create(&cfg.data)?;
        eprintln!("chronobase: secrets kept in {}", cb_core::Secrets::path(&cfg.data).display());
    }
    if mode == DbMode::Postgres && url.is_none() {
        eprintln!("chronobase: set database.url in {} or CHRONOBASE_DATABASE_URL, then `chronobase start`", path.display());
    } else {
        eprintln!("chronobase: next, `chronobase start`, then `chronobase keys` for the API keys");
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
