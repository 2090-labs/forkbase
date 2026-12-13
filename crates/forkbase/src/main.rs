//! The `forkbase` command: `init` a project, `start` the server, `migrate`, `keys`, `status`, `upgrade`, `deploy`
//! and `invoke` functions (jobs), and `try`, `eval` and `replay` agent functions without merging anything.

use fb_core::{Config, DbMode};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "forkbase", version, about = "The backend for products that run themselves")]
struct Cli {
    /// The configuration file.
    #[arg(long, short, global = true, env = "FORKBASE_CONFIG", default_value = "forkbase.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the multi-tenant console or administer a running SaaS installation.
    #[cfg(unix)]
    Saas {
        /// serve, list, get, create, restore, sleep, pause or delete.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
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
    Start {
        /// Keep running after this command returns (and after the terminal closes): output goes to
        /// `<data>/forkbase.log`; stop it with `forkbase stop`.
        #[arg(long, short = 'b')]
        background: bool,
    },
    /// Stop the Forkbase started here (from the process id in `<data>/forkbase.pid`).
    Stop,
    /// Remove Forkbase from this machine: stops the Forkbase started here, then deletes the `forkbase` binary and the
    /// `chronos` engine beside it. Projects (and their data) stay; with --purge, this folder's data folder goes too.
    Uninstall {
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
        /// Also delete this project's data folder (its database, files and keys) and forkbase.toml.
        #[arg(long)]
        purge: bool,
    },
    /// Move this install to the newest release (or --version): download and check it, back up the database, put the
    /// new binaries in place (the old ones kept), and restart the Forkbase here on them. A start that fails goes back.
    /// With --url, ask that server to upgrade itself instead.
    Upgrade {
        /// Only say what is installed, what runs and what is out.
        #[arg(long)]
        check: bool,
        /// A release (1.2.0 or v1.2.0) instead of the newest.
        #[arg(long)]
        version: Option<String>,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
        /// Don't back up the database first.
        #[arg(long)]
        no_backup: bool,
        /// The largest step taken: a newer release past it is only reported (for a scheduled `upgrade --yes`).
        #[arg(long, value_parser = ["patch", "minor", "major"], default_value = "major")]
        max_step: String,
        /// Put back the binaries the last upgrade replaced, and restart the Forkbase here on them.
        #[arg(long, conflicts_with_all = ["check", "version"])]
        rollback: bool,
        #[command(flatten)]
        to: Target,
    },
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
        /// A .ts, .js, .mjs or .py file, or a folder holding one (index.ts, main.py, ...); or a declared agent's .md
        /// file (deployed under the name in its frontmatter, with the output schema it names).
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
        /// Who may call it at /functions/v1/<name>: public (any API key), user (a signed-in person) or off.
        #[arg(long, value_parser = ["public", "user", "off"])]
        http: Option<String>,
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
    /// Run an agent function once as a dry run: in a world that never merges and sends nothing. Prints what it
    /// changed, the effects it queued and what its merge policy would decide.
    Try {
        name: String,
        /// The job's payload, as JSON.
        #[arg(long, default_value = "null")]
        payload: String,
        /// SQL run first, in a world of its own the dry run's world is forked from (repeat it).
        #[arg(long = "setup-sql", value_name = "SQL")]
        setup_sql: Vec<String>,
        /// Run this version of its code (default: the deployed one).
        #[arg(long)]
        version: Option<u32>,
        /// Wait up to this many seconds for it to end.
        #[arg(long, default_value_t = 120)]
        wait: u64,
        #[command(flatten)]
        to: Target,
    },
    /// Run eval suites (`evals/*.toml`): each case is a trial of an agent function, its expectations checked.
    /// Exits 1 when a case fails.
    Eval {
        /// Suite files, or folders of them.
        #[arg(default_value = "evals")]
        paths: Vec<PathBuf>,
        /// Also write the outcomes as JUnit XML here, for CI.
        #[arg(long)]
        junit: Option<PathBuf>,
        /// The longest one run of a case may take, in seconds.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Save the suites on the server (the dashboard's Evals pages run them there) instead of running them here.
        #[arg(long)]
        push: bool,
        #[command(flatten)]
        to: Target,
    },
    /// Run a past run's job again as a trial (its changed rows put back as they were before it) and compare the two.
    Replay {
        /// The run to replay (a job's run).
        run: String,
        /// Run this version of the function (default: the deployed one).
        #[arg(long)]
        version: Option<u32>,
        /// Columns left out of the comparison (repeat it, or comma-separated).
        #[arg(long, value_delimiter = ',')]
        ignore: Vec<String>,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        #[command(flatten)]
        to: Target,
    },
    /// Let someone sign in to the dashboard with an email and a password (an admin, unless --role says otherwise).
    /// The password is read from standard input (one line), so it stays out of the shell's history. Run again to
    /// change it. Needs the server running (`forkbase start`); the service key is read from the data folder.
    #[command(visible_alias = "reset")]
    Owner {
        #[arg(long)]
        email: String,
        /// viewer, operator or admin.
        #[arg(long, default_value = "admin")]
        role: String,
        #[command(flatten)]
        to: Target,
    },
    /// This install's projects: each has its own database, keys, users and storage, reached at `/p/<name>`.
    Project {
        #[command(subcommand)]
        what: ProjectCmd,
    },
    /// Dev branches of this project: each a copy of main (or main's migrations on an empty database) with its own
    /// keys, reached at `/b/<name>`.
    Branch {
        #[command(subcommand)]
        what: BranchCmd,
    },
    /// Your app's migrations: SQL files in `migrations/`, applied in order by `migration push`.
    Migration {
        #[command(subcommand)]
        what: MigrationCmd,
    },
    /// The vault's keys: list them, or rotate to a new one (admins; needs the server running).
    Vault {
        #[command(subcommand)]
        what: VaultCmd,
    },
    /// Generate code from the database: `forkbase gen types > database.types.ts`.
    Gen {
        #[command(subcommand)]
        what: GenCmd,
    },
}

#[derive(clap::Subcommand)]
enum MigrationCmd {
    /// Write an empty migration, `migrations/<UTC timestamp>_<name>.sql`, and print its path.
    New {
        /// letters, digits, _ and -
        name: String,
        /// The migrations folder (default: `migrations` beside the configuration file).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Each migration here and on the server: applied, pending, changed since it ran, or only on the server.
    List {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[command(flatten)]
        to: Target,
    },
    /// Apply the pending migrations in order, each in a transaction; stop at the first that fails.
    Push {
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Run each pending migration and roll it back: what would fail, without changing anything.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        to: Target,
    },
}

#[derive(clap::Subcommand)]
enum VaultCmd {
    /// Each key's id, status (active, retiring, retired) and how many secrets it seals, and the rotation's progress.
    Keys {
        #[command(flatten)]
        to: Target,
    },
    /// Make a new active key and seal every secret again with it, in the background; the old key is retired once no
    /// secret uses it. Run it again to carry on with a rotation that stopped.
    Rotate {
        /// Return at once instead of waiting for it to finish.
        #[arg(long)]
        no_wait: bool,
        #[command(flatten)]
        to: Target,
    },
}

#[derive(clap::Subcommand)]
enum GenCmd {
    /// The served schemas as TypeScript types for supabase-js (`createClient<Database>(...)`), on standard output.
    Types {
        /// typescript (the only one, for now).
        #[arg(long, default_value = "typescript")]
        lang: String,
        /// Schemas, comma-separated (default: every schema the REST API serves).
        #[arg(long)]
        schema: Option<String>,
        /// Write to this file instead of standard output.
        #[arg(long, short)]
        out: Option<PathBuf>,
        #[command(flatten)]
        to: Target,
    },
}

#[derive(clap::Subcommand)]
enum BranchCmd {
    /// Every branch, with its state and URL.
    List {
        #[command(flatten)]
        to: Target,
    },
    /// Make a branch and start it.
    Create {
        name: String,
        /// copy (main's data, the default) or migrations (an empty database, then main's migrations).
        #[arg(long, default_value = "copy")]
        from: String,
        #[command(flatten)]
        to: Target,
    },
    /// Stop a branch and delete it: its database, files and keys.
    Delete {
        name: String,
        /// Don't ask.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        to: Target,
    },
    /// Make the branch's database again from main, as it was made (its data and users are replaced, its keys change).
    Reset {
        name: String,
        /// Don't ask.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        to: Target,
    },
    /// Apply the branch's migrations that main doesn't have to main, in order.
    Merge {
        name: String,
        /// Run each on main and roll it back: what would fail, without changing anything.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        to: Target,
    },
}

#[derive(clap::Subcommand)]
enum ProjectCmd {
    /// Every project, with its state and URL.
    List {
        #[command(flatten)]
        to: Target,
    },
    /// Make a project and start it.
    Create {
        name: String,
        /// chronos or postgres (default: this server's mode).
        #[arg(long)]
        db: Option<String>,
        #[command(flatten)]
        to: Target,
    },
    /// Stop a project and delete it: its database, files and keys.
    Delete {
        name: String,
        /// Don't ask.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        to: Target,
    },
    /// Give a project a domain or a port of its own (it restarts with them).
    Set {
        name: String,
        /// Requests to this host name go to the project.
        #[arg(long, conflicts_with = "no_domain")]
        domain: Option<String>,
        /// Take the project's domain away.
        #[arg(long)]
        no_domain: bool,
        /// A port (or address:port) the project also answers on, without /p/<name>.
        #[arg(long, conflicts_with = "no_listen")]
        listen: Option<String>,
        /// Take the project's own port away.
        #[arg(long)]
        no_listen: bool,
        #[command(flatten)]
        to: Target,
    },
    /// Pack a project into a .tar.gz (database, keys, secrets and files) to move it to another install.
    Export {
        name: String,
        /// The file to write (default: forkbase-<name>.tar.gz here).
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        #[command(flatten)]
        to: Target,
    },
    /// Make a project from an export file and start it.
    Import {
        file: std::path::PathBuf,
        /// Its name here (default: the name it was exported with).
        #[arg(long)]
        name: Option<String>,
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
        #[cfg(unix)]
        Command::Saas { args } => {
            forkbase::saas::run(cli.config, args).await.map_err(|e| format!("{e:#}"))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Init { db, database_url, force } => init(&cli.config, db, database_url, force).await,
        Command::Start { background: true } => background_start(&cli.config).await,
        Command::Stop => {
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            match stop_running(&cfg.data).await? {
                Some(pid) => eprintln!("forkbase: stopped (pid {pid})"),
                None => eprintln!("forkbase: not running here"),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Uninstall { yes, purge } => uninstall(&cli.config, yes, purge).await,
        Command::Start { background: false } => {
            use forkbase::upgrade::{self as up, AtStart};
            up::serve_restarts();
            let cfg = Config::load(&cli.config).map_err(|e| e.to_string())?;
            let pid_file = cfg.data.join(PID_FILE);
            let me = std::process::id() as i32;
            // (this process's own id is there after it restarted itself onto a new binary)
            if let Some(pid) = read_pid(&pid_file).filter(|p| *p != me && alive(*p)) {
                return Err(format!("Forkbase is running here already (pid {pid}); stop it with `forkbase stop`"));
            }
            let data = cfg.data.clone();
            let guard = up::at_start(&data);
            if let AtStart::RollBack(p, why) = &guard {
                eprintln!("forkbase: {why}: going back to {}", p.from);
                let exe = up::give_up(&data, p, why)?;
                release_pid(&pid_file);
                return Err(up::exec(&exe));
            }
            let mut running = match forkbase::start(cfg).await {
                Ok(r) => r,
                Err(e) => {
                    if let AtStart::Trying(p) = &guard {
                        eprintln!("forkbase: {} didn't start ({e}): going back to {}", p.to, p.from);
                        let exe = up::give_up(&data, p, &e).map_err(|g| format!("{e}\nforkbase: {g}"))?;
                        release_pid(&pid_file);
                        return Err(up::exec(&exe));
                    }
                    return Err(e);
                }
            };
            if let AtStart::Trying(p) = &guard {
                up::started(&data, p);
                eprintln!("forkbase: upgraded from {} to {}", p.from, p.to);
            }
            let _ = std::fs::create_dir_all(&data);
            let _ = std::fs::write(&pid_file, me.to_string());
            let _pid = RemoveOnDrop(pid_file.clone());
            eprintln!("forkbase: serving on http://{} ({} mode)", running.addr, running.app.mode.as_str());
            let restart = tokio::select! {
                _ = shutdown_signal() => { eprintln!("forkbase: stopping"); false }
                _ = running.wait() => { eprintln!("forkbase: the server ended"); false }
                _ = up::restart_requested() => { eprintln!("forkbase: restarting on the forkbase installed now"); true }
            };
            running.stop().await;
            if restart {
                // the same process id runs the program now on disk: the pid file stays right (and shows it is
                // alive to `forkbase upgrade` while it starts)
                let exe = up::exe()?;
                std::mem::forget(_pid);
                return Err(up::exec(&exe));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Upgrade { check, version, yes, no_backup, max_step, rollback, to } => {
            upgrade(&cli.config, UpgradeArgs { check, version, yes, no_backup, max_step, rollback }, to).await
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
        Command::Status { url } => status(&cli.config, &url).await,
        Command::Deploy { path, name, entry, agent, cron, timeout_s, memory_mb, max_attempts, http, env, to } => {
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
                           ("max_attempts", max_attempts.map(Into::into)), ("http", http.map(Into::into))] {
                if let Some(v) = v {
                    req[k] = v;
                }
            }
            if !vars.is_empty() {
                req["env"] = vars.into();
            }
            let f = call(&url, &key, reqwest::Method::POST, "/jobs/v1/functions", Some(req)).await?;
            eprintln!("forkbase: deployed {} version {} ({}, {})", f["name"], f["version"], f["runtime"], f["entry"]);
            if let Some(h) = f["http"].as_str() {
                eprintln!("forkbase: callable at {url}/functions/v1/{} ({h})", f["name"].as_str().unwrap_or_default());
            }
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
        Command::Project { what } => project(&cli.config, what).await,
        Command::Branch { what } => branch(&cli.config, what).await,
        Command::Migration { what } => migration(&cli.config, what).await,
        Command::Vault { what } => vault(&cli.config, what).await,
        Command::Gen { what: GenCmd::Types { lang, schema, out, to } } => gen_types(&cli.config, &lang, schema, out, to).await,
        Command::Try { name, payload, setup_sql, version, wait, to } => {
            let (url, key) = target(&cli.config, to)?;
            let server = forkbase::evals::Server::new(&url, &key);
            let payload: serde_json::Value = serde_json::from_str(&payload).map_err(|e| format!("--payload: {e}"))?;
            let mut body = serde_json::json!({ "mode": "dry", "payload": payload });
            if !setup_sql.is_empty() {
                body["setup"] = serde_json::json!({ "sql": setup_sql });
            }
            if let Some(v) = version {
                body["version"] = v.into();
            }
            let job = server.trial(&name, body, std::time::Duration::from_secs(wait)).await?;
            let snap = server.snapshot(&job).await.unwrap_or(serde_json::Value::Null);
            print_trial(&job, &snap);
            Ok(if job["status"] == "succeeded" { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        Command::Eval { paths, junit, timeout, push, to } => {
            let suites = forkbase::evals::Suite::load(&paths)?;
            let (url, key) = target(&cli.config, to)?;
            let server = forkbase::evals::Server::new(&url, &key);
            if push {
                for s in &suites {
                    let name = forkbase::evals::suite_name(s);
                    let body = std::fs::read_to_string(&s.file).map_err(|e| format!("{}: {e}", s.file.display()))?;
                    server.call(reqwest::Method::PUT, &format!("/evals/v1/suites/{name}"), Some(serde_json::json!({ "body": body }))).await?;
                    println!("saved  {name}  ({} case(s), {})", s.cases.len(), s.file.display());
                }
                return Ok(ExitCode::SUCCESS);
            }
            let outcomes = forkbase::evals::run(&server, &suites, std::time::Duration::from_secs(timeout), |o| {
                let mark = if o.skipped { "skip" } else if o.ok() { "pass" } else { "FAIL" };
                println!("{mark}  {} / {}  ({}/{} runs, {:.1}s)", o.suite, o.case, o.passed, o.runs, o.seconds);
                for f in &o.failures {
                    println!("        {f}");
                }
            })
            .await;
            let failed = outcomes.iter().filter(|o| !o.ok()).count();
            println!("\n{} case(s), {} passed, {failed} failed", outcomes.len(), outcomes.len() - failed);
            if let Some(path) = junit {
                std::fs::write(&path, forkbase::evals::junit(&outcomes)).map_err(|e| format!("{}: {e}", path.display()))?;
                eprintln!("forkbase: wrote {}", path.display());
            }
            Ok(if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        Command::Replay { run, version, ignore, timeout, to } => {
            let (url, key) = target(&cli.config, to)?;
            let server = forkbase::evals::Server::new(&url, &key);
            let mut body = serde_json::json!({ "run": run });
            if let Some(v) = version {
                body["version"] = v.into();
            }
            let job = server.call(reqwest::Method::POST, "/jobs/v1/replay?wait=30", Some(body)).await?;
            let job = server.wait(job, std::time::Duration::from_secs(timeout)).await?;
            let snap = server.snapshot(&job).await.unwrap_or(serde_json::Value::Null);
            print_trial(&job, &snap);
            let Some(again) = job["run"].as_str() else { return Ok(ExitCode::FAILURE) };
            let path = format!("/agents/v1/compare?a={run}&b={again}&ignore={}", ignore.join(","));
            let cmp = server.call(reqwest::Method::GET, &path, None).await?;
            if cmp["same"] == true {
                println!("\nsame as {run}: the same rows, effects and verdict");
                return Ok(ExitCode::SUCCESS);
            }
            println!("\ndiffers from {run}:");
            for r in cmp["rows"].as_array().into_iter().flatten() {
                println!("  {}  {}: was {}  now {}", r["key"].as_str().unwrap_or("?"), r["columns"], r["a"], r["b"]);
            }
            for k in cmp["only_a"].as_array().into_iter().flatten() {
                println!("  {}  changed then, not now", k.as_str().unwrap_or("?"));
            }
            for k in cmp["only_b"].as_array().into_iter().flatten() {
                println!("  {}  changed now, not then", k.as_str().unwrap_or("?"));
            }
            if cmp["effects"]["same"] != true {
                println!("  effects: then {}  now {}", cmp["effects"]["a"], cmp["effects"]["b"]);
            }
            if cmp["would"]["a"]["decision"] != cmp["would"]["b"]["decision"] {
                println!("  verdict: then {}  now {}", cmp["would"]["a"]["decision"], cmp["would"]["b"]["decision"]);
            }
            Ok(ExitCode::FAILURE)
        }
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

/// A trial's job and snapshot, for a person.
fn print_trial(job: &serde_json::Value, snap: &serde_json::Value) {
    println!("job {} {} (run {})", job["id"].as_str().unwrap_or("?"), job["status"].as_str().unwrap_or("?"), job["run"].as_str().unwrap_or("none"));
    if let Some(e) = job["error"].as_str() {
        println!("  error: {e}");
    }
    if snap.is_null() {
        return;
    }
    let changes = snap["changes"].as_array().cloned().unwrap_or_default();
    println!("  {} row(s) changed{}", snap["total"], if snap["truncated"] == true { " (only the first kept)" } else { "" });
    for c in &changes {
        let what = match (c["before"].is_null(), c["after"].is_null()) {
            (true, _) => "insert",
            (_, true) => "delete",
            _ => "update",
        };
        println!("    {what} {}  {}", c["key"].as_str().unwrap_or("?"), if c["after"].is_null() { &c["before"] } else { &c["after"] });
    }
    for e in snap["effects"].as_array().into_iter().flatten() {
        println!("  would send {}  {}", e["channel"].as_str().unwrap_or("?"), e["payload"]);
    }
    let w = &snap["would"];
    match w["reasons"].as_str() {
        Some(r) => println!("  its policy would {}: {r}", w["decision"].as_str().unwrap_or("?")),
        None => println!("  its policy would {}", w["decision"].as_str().unwrap_or("?")),
    }
    for c in snap["checks"].as_array().into_iter().flatten() {
        match c["error"].as_str() {
            Some(e) => println!("  check {}: error: {e}", c["name"].as_str().unwrap_or("?")),
            None => println!("  check {}: {}", c["name"].as_str().unwrap_or("?"), c["rows"]),
        }
    }
    println!("  nothing was merged or sent");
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

fn print_keys(v: &serde_json::Value) {
    println!("{:<38} {:<9} {:>8}", "KEY", "STATUS", "SECRETS");
    for k in v["keys"].as_array().into_iter().flatten() {
        println!("{:<38} {:<9} {:>8}", k["id"].as_str().unwrap_or(""), k["status"].as_str().unwrap_or(""), k["secrets"]);
    }
    let r = &v["rotation"];
    println!("rotation: {} ({} to move)", r["state"].as_str().unwrap_or(""), r["remaining"]);
    if let Some(e) = r["error"].as_str() {
        println!("  {e}");
    }
}

async fn vault(config: &std::path::Path, what: VaultCmd) -> Result<ExitCode, String> {
    match what {
        VaultCmd::Keys { to } => {
            let (url, key) = target(config, to)?;
            print_keys(&call(&url, &key, reqwest::Method::GET, "/platform/v1/vault/keys", None).await?);
            Ok(ExitCode::SUCCESS)
        }
        VaultCmd::Rotate { no_wait, to } => {
            let (url, key) = target(config, to)?;
            let v = call(&url, &key, reqwest::Method::POST, "/platform/v1/vault/keys/rotate", None).await?;
            let resumed = v["resumed"].as_bool().unwrap_or(false);
            eprintln!("forkbase: {}", if resumed { "carrying on with the rotation that stopped" } else { "a new active key; moving the secrets to it" });
            if no_wait {
                print_keys(&v);
                return Ok(ExitCode::SUCCESS);
            }
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let v = call(&url, &key, reqwest::Method::GET, "/platform/v1/vault/keys", None).await?;
                match v["rotation"]["state"].as_str() {
                    Some("running") => continue,
                    Some("idle") => {
                        print_keys(&v);
                        eprintln!("forkbase: done; the old key is retired");
                        return Ok(ExitCode::SUCCESS);
                    }
                    _ => {
                        print_keys(&v);
                        return Err("the rotation stopped before it finished (see above); run `forkbase vault rotate` again".into());
                    }
                }
            }
        }
    }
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
    let list = call(&url, &key, reqwest::Method::GET, "/platform/v1/members", None).await.map_err(|e| {
        // a transport failure starts with the URL; an HTTP refusal starts with the path
        if e.starts_with(&format!("{url}: ")) {
            format!("{e}\nno Forkbase answered at {url}: start it first (`forkbase start`), then run this again")
        } else {
            e
        }
    })?;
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

async fn project(config: &std::path::Path, what: ProjectCmd) -> Result<ExitCode, String> {
    match what {
        ProjectCmd::List { to } => {
            let (url, key) = target(config, to)?;
            let v = call(&url, &key, reqwest::Method::GET, "/platform/v1/projects", None).await?;
            let main = &v["main"];
            println!("{:<20} {:<9} {:<9} {}", "NAME", "DATABASE", "STATUS", "URL");
            println!("{:<20} {:<9} {:<9} {}", "main", main["database"].as_str().unwrap_or(""), "running", main["url"].as_str().unwrap_or(""));
            for p in v["projects"].as_array().into_iter().flatten() {
                println!(
                    "{:<20} {:<9} {:<9} {}",
                    p["name"].as_str().unwrap_or(""),
                    p["database"].as_str().unwrap_or(""),
                    p["status"].as_str().unwrap_or(""),
                    p["url"].as_str().unwrap_or("")
                );
                if let Some(e) = p["error"].as_str() {
                    println!("  {e}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        ProjectCmd::Create { name, db, to } => {
            let (url, key) = target(config, to)?;
            let mut body = serde_json::json!({ "name": name });
            if let Some(db) = db {
                body["database"] = db.into();
            }
            let p = call(&url, &key, reqwest::Method::POST, "/platform/v1/projects", Some(body)).await?;
            eprintln!("forkbase: making {name} ({}); it starts in the background", p["database"].as_str().unwrap_or(""));
            // wait for it, so a script can use it next
            for _ in 0..600 {
                let v = call(&url, &key, reqwest::Method::GET, "/platform/v1/projects", None).await?;
                let p = v["projects"].as_array().into_iter().flatten().find(|p| p["name"] == name.as_str()).cloned().unwrap_or_default();
                match p["status"].as_str() {
                    Some("running") => {
                        eprintln!("forkbase: {name} is running at {}", p["url"].as_str().unwrap_or(""));
                        eprintln!("forkbase: its keys: {}", p["keys_file"].as_str().unwrap_or(""));
                        return Ok(ExitCode::SUCCESS);
                    }
                    Some("failed") => return Err(format!("{name} did not start: {}", p["error"].as_str().unwrap_or("see its forkbase.log"))),
                    _ => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
                }
            }
            Err(format!("{name} is still starting; see forkbase project list"))
        }
        ProjectCmd::Delete { name, yes, to } => {
            let (url, key) = target(config, to)?;
            if !yes {
                if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                    return Err("deleting a project can't be undone: pass --yes".into());
                }
                eprint!("Delete the project {name}, its database, files and keys? This can't be undone. Type its name to confirm: ");
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
                if line.trim() != name {
                    eprintln!("forkbase: not deleted");
                    return Ok(ExitCode::FAILURE);
                }
            }
            call(&url, &key, reqwest::Method::DELETE, &format!("/platform/v1/projects/{name}"), None).await?;
            eprintln!("forkbase: {name} is deleted");
            Ok(ExitCode::SUCCESS)
        }
        ProjectCmd::Set { name, domain, no_domain, listen, no_listen, to } => {
            let mut body = serde_json::Map::new();
            if let Some(d) = domain {
                body.insert("domain".into(), d.into());
            } else if no_domain {
                body.insert("domain".into(), serde_json::Value::Null);
            }
            if let Some(l) = listen {
                body.insert("listen".into(), l.into());
            } else if no_listen {
                body.insert("listen".into(), serde_json::Value::Null);
            }
            if body.is_empty() {
                return Err("pass --domain, --no-domain, --listen or --no-listen".into());
            }
            let (url, key) = target(config, to)?;
            let p = call(&url, &key, reqwest::Method::PATCH, &format!("/platform/v1/projects/{name}"), Some(body.into())).await?;
            eprintln!("forkbase: {name} restarted");
            if let Some(d) = p["domain"].as_str() {
                eprintln!("forkbase: domain: {d} (point its DNS at this server)");
            }
            if let Some(l) = p["listen"].as_str() {
                eprintln!("forkbase: own port: {l}");
            }
            eprintln!("forkbase: URL: {}", p["url"].as_str().unwrap_or(""));
            Ok(ExitCode::SUCCESS)
        }
        ProjectCmd::Export { name, out, to } => {
            use tokio::io::AsyncWriteExt;
            let (url, key) = target(config, to)?;
            let out = out.unwrap_or_else(|| format!("forkbase-{name}.tar.gz").into());
            eprintln!("forkbase: packing {name} (it stops for a moment while its database is copied)");
            let mut res = reqwest::Client::new()
                .get(format!("{url}/platform/v1/projects/{name}/export"))
                .header("apikey", &key)
                .bearer_auth(&key)
                .send()
                .await
                .map_err(|e| format!("{url}: {e}"))?;
            if !res.status().is_success() {
                let status = res.status();
                let v: serde_json::Value = res.json().await.unwrap_or_default();
                return Err(format!("export: {status}: {}", v["message"].as_str().unwrap_or(&v.to_string())));
            }
            let part = out.with_extension("part");
            let mut f = tokio::fs::File::create(&part).await.map_err(|e| format!("{}: {e}", part.display()))?;
            let mut n = 0u64;
            while let Some(chunk) = res.chunk().await.map_err(|e| format!("export: {e}"))? {
                n += chunk.len() as u64;
                f.write_all(&chunk).await.map_err(|e| format!("{}: {e}", part.display()))?;
            }
            f.flush().await.map_err(|e| e.to_string())?;
            std::fs::rename(&part, &out).map_err(|e| format!("{}: {e}", out.display()))?;
            eprintln!("forkbase: wrote {} ({n} bytes); it holds {name}'s keys and secrets, so keep it private", out.display());
            eprintln!("forkbase: on the other install: forkbase project import {}", out.display());
            Ok(ExitCode::SUCCESS)
        }
        ProjectCmd::Import { file, name, to } => {
            let (url, key) = target(config, to)?;
            let f = tokio::fs::File::open(&file).await.map_err(|e| format!("{}: {e}", file.display()))?;
            let mut u = reqwest::Url::parse(&format!("{url}/platform/v1/projects/import")).map_err(|e| e.to_string())?;
            if let Some(n) = &name {
                u.query_pairs_mut().append_pair("name", n);
            }
            let res = reqwest::Client::new()
                .post(u)
                .header("apikey", &key)
                .bearer_auth(&key)
                .header("content-type", "application/gzip")
                .body(reqwest::Body::from(f))
                .send()
                .await
                .map_err(|e| format!("{url}: {e}"))?;
            let status = res.status();
            let v: serde_json::Value = res.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("import: {status}: {}", v["message"].as_str().unwrap_or(&v.to_string())));
            }
            eprintln!("forkbase: {} imported and starting: {}", v["name"].as_str().unwrap_or(""), v["url"].as_str().unwrap_or(""));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Asks to type `name` before something that can't be undone; Ok(false) when not confirmed.
fn confirm_name(name: &str, question: &str) -> Result<bool, String> {
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Err("this can't be undone: pass --yes".into());
    }
    eprint!("{question} This can't be undone. Type its name to confirm: ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line.trim() == name)
}

async fn branch(config: &std::path::Path, what: BranchCmd) -> Result<ExitCode, String> {
    use reqwest::Method;
    match what {
        BranchCmd::List { to } => {
            let (url, key) = target(config, to)?;
            let v = call(&url, &key, Method::GET, "/platform/v1/branches", None).await?;
            println!("{:<20} {:<11} {:<9} {}", "NAME", "FROM", "STATUS", "URL");
            println!("{:<20} {:<11} {:<9} {}", "main", "", "running", v["main"]["url"].as_str().unwrap_or(""));
            for b in v["branches"].as_array().into_iter().flatten() {
                println!(
                    "{:<20} {:<11} {:<9} {}",
                    b["name"].as_str().unwrap_or(""),
                    b["from"].as_str().unwrap_or(""),
                    b["status"].as_str().unwrap_or(""),
                    b["url"].as_str().unwrap_or("")
                );
                if let Some(e) = b["error"].as_str() {
                    println!("  {e}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        BranchCmd::Create { name, from, to } => {
            let (url, key) = target(config, to)?;
            eprintln!("forkbase: making the branch {name} from main ({from})");
            let b = call(&url, &key, Method::POST, "/platform/v1/branches", Some(serde_json::json!({ "name": name, "from": from }))).await?;
            for m in b["migrations"].as_array().into_iter().flatten() {
                eprintln!("  {} {}: {}", m["version"].as_str().unwrap_or(""), m["name"].as_str().unwrap_or(""), m["status"].as_str().unwrap_or(""));
            }
            for _ in 0..600 {
                let v = call(&url, &key, Method::GET, &format!("/platform/v1/branches/{name}"), None).await?;
                match v["status"].as_str() {
                    Some("running") => {
                        eprintln!("forkbase: {name} is running at {}", v["url"].as_str().unwrap_or(""));
                        eprintln!("forkbase: its keys: {}", v["keys_file"].as_str().unwrap_or(""));
                        return Ok(ExitCode::SUCCESS);
                    }
                    Some("failed") => return Err(format!("{name} did not start: {}", v["error"].as_str().unwrap_or("see its forkbase.log"))),
                    _ => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
                }
            }
            Err(format!("{name} is still starting; see forkbase branch list"))
        }
        BranchCmd::Delete { name, yes, to } => {
            let (url, key) = target(config, to)?;
            if !yes && !confirm_name(&name, &format!("Delete the branch {name}, its database, files and keys?"))? {
                eprintln!("forkbase: not deleted");
                return Ok(ExitCode::FAILURE);
            }
            call(&url, &key, Method::DELETE, &format!("/platform/v1/branches/{name}"), None).await?;
            eprintln!("forkbase: {name} is deleted");
            Ok(ExitCode::SUCCESS)
        }
        BranchCmd::Reset { name, yes, to } => {
            let (url, key) = target(config, to)?;
            if !yes && !confirm_name(&name, &format!("Make the branch {name} again from main? Its data and users are replaced and its keys change."))? {
                eprintln!("forkbase: not reset");
                return Ok(ExitCode::FAILURE);
            }
            call(&url, &key, Method::POST, &format!("/platform/v1/branches/{name}/reset"), Some(serde_json::json!({ "confirm": true }))).await?;
            eprintln!("forkbase: {name} is made again from main; new keys in its keys file once it runs");
            Ok(ExitCode::SUCCESS)
        }
        BranchCmd::Merge { name, dry_run, to } => {
            let (url, key) = target(config, to)?;
            let v = call(&url, &key, Method::POST, &format!("/platform/v1/branches/{name}/merge"), Some(serde_json::json!({ "dry_run": dry_run }))).await?;
            let merged = v["merged"].as_array().cloned().unwrap_or_default();
            if merged.is_empty() {
                eprintln!("forkbase: main has every migration of {name}: nothing to merge");
            }
            for m in &merged {
                println!("{} {}: {}", m["version"].as_str().unwrap_or(""), m["name"].as_str().unwrap_or(""), m["status"].as_str().unwrap_or(""));
            }
            if let Some(behind) = v["main_only"].as_array().filter(|a| !a.is_empty()) {
                eprintln!("forkbase: main has {} migration(s) the branch doesn't; reset the branch to take them", behind.len());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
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
    if path.is_file() && path.extension().is_some_and(|e| e == "md") {
        return read_declared(path);
    }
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

/// A declared agent's file (`.md`): sent as `agent.md`, with the output schema file it names; its name is the one
/// in its frontmatter. Checked here first, so a mistake shows before anything is sent.
fn read_declared(path: &std::path::Path) -> Result<(serde_json::Map<String, serde_json::Value>, String), String> {
    use fb_jobs::agent::{def, yaml};
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (front, _) = def::split(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let v = yaml::parse(front).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut files = serde_json::Map::new();
    if let Some(schema) = v["output"]["schema"].as_str() {
        let rel = schema.trim_start_matches("./");
        let p = path.parent().unwrap_or(std::path::Path::new(".")).join(rel);
        let t = std::fs::read_to_string(&p).map_err(|e| format!("output.schema {}: {e}", p.display()))?;
        files.insert(rel.to_string(), t.into());
    }
    let d = def::parse(&text, &files).map_err(|e| format!("{}: {e}", path.display()))?;
    files.insert(def::FILE.to_string(), text.into());
    Ok((files, d.name))
}

async fn init(path: &std::path::Path, mode: DbMode, url: Option<String>, force: bool) -> Result<ExitCode, String> {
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
        // in a terminal: the dashboard's sign-in, made at the first start (elsewhere FORKBASE_OWNER_EMAIL and
        // FORKBASE_OWNER_PASSWORD do it, or `forkbase owner` once it runs)
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) && cfg.owner.is_none() {
            ask_owner(&cfg.data).await?;
        }
    }
    if mode == DbMode::Postgres && url.is_none() {
        eprintln!("forkbase: set database.url in {} or FORKBASE_DATABASE_URL, then `forkbase start`", path.display());
    } else {
        eprintln!("forkbase: next, `forkbase start`, then `forkbase keys` for the API keys");
    }
    Ok(ExitCode::SUCCESS)
}

/// Asks for the dashboard's sign-in (an email, a hidden password typed twice) and leaves it, hashed, for the first
/// start.
async fn ask_owner(data: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    eprintln!("forkbase: your dashboard sign-in (an admin), kept only in this project's database");
    let email = loop {
        eprint!("  Email: ");
        let _ = std::io::stderr().flush();
        let mut e = String::new();
        std::io::stdin().read_line(&mut e).map_err(|e| format!("reading the email: {e}"))?;
        let e = e.trim().to_lowercase();
        if e.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.')) && !e.contains(char::is_whitespace) {
            break e;
        }
        eprintln!("  the dashboard signs in with an email address: type one");
    };
    let password = loop {
        let p1 = read_hidden("  Password (8 or more characters): ")?;
        if p1.chars().count() < 8 {
            eprintln!("  at least 8 characters");
            continue;
        }
        if read_hidden("  The same password again: ")? == p1 {
            break p1;
        }
        eprintln!("  those two didn't match: once more");
    };
    let hash = fb_auth::hash_password(password).await.map_err(|e| e.message)?;
    let file = data.join(forkbase::team::PENDING_OWNER);
    std::fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    fb_core::write_private(&file, serde_json::json!({ "email": email, "hash": hash }).to_string().as_bytes())
        .map_err(|e| format!("{}: {e}", file.display()))?;
    eprintln!("forkbase: {email} signs in to the dashboard once Forkbase starts");
    Ok(())
}

/// One line from the terminal without showing it (`stty -echo` around the read).
fn read_hidden(prompt: &str) -> Result<String, String> {
    use std::io::Write;
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    let stty = |arg: &str| std::process::Command::new("stty").arg(arg).stdin(std::process::Stdio::inherit()).status();
    let hidden = stty("-echo").map(|s| s.success()).unwrap_or(false);
    let mut line = String::new();
    let r = std::io::stdin().read_line(&mut line);
    if hidden {
        let _ = stty("echo");
        eprintln!();
    }
    r.map_err(|e| format!("reading the password: {e}"))?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

async fn status(config: &std::path::Path, url: &str) -> Result<ExitCode, String> {
    let url = format!("{}/health", url.trim_end_matches('/'));
    let res = reqwest::get(&url).await.map_err(|e| format!("{url}: {e}"))?;
    let ok = res.status().is_success();
    let body: serde_json::Value = res.json().await.map_err(|e| format!("{url}: {e}"))?;
    println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
    // what the server's last look for releases found (kept in the data folder: no network here)
    if let Ok(cfg) = Config::load(config) {
        for n in forkbase::upgrade::status_note(&cfg.data, body["version"].as_str()) {
            eprintln!("forkbase: {n}");
        }
    }
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Removes the pid file when it holds this process's id (before running another program in its place).
fn release_pid(pid_file: &std::path::Path) {
    if read_pid(pid_file) == Some(std::process::id() as i32) {
        let _ = std::fs::remove_file(pid_file);
    }
}

struct UpgradeArgs {
    check: bool,
    version: Option<String>,
    yes: bool,
    no_backup: bool,
    max_step: String,
    rollback: bool,
}

/// Whether `step` (patch, minor, major) is within `--max-step`.
fn within(step: &str, max: &str) -> bool {
    let rank = |s: &str| ["patch", "minor", "major"].iter().position(|x| *x == s).unwrap_or(3);
    rank(step) <= rank(max)
}

fn confirm(question: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    eprint!("{question} [y/N] ");
    let mut a = String::new();
    let _ = std::io::stdin().read_line(&mut a);
    matches!(a.trim(), "y" | "Y" | "yes")
}

/// The Forkbase running from this folder's configuration: its URL, service key and version.
struct Here {
    url: String,
    key: String,
    version: Option<forkbase::upgrade::Version>,
}

async fn health_of(url: &str) -> Option<serde_json::Value> {
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build().ok()?;
    let res = http.get(format!("{url}/health")).send().await.ok()?;
    res.json().await.ok()
}

/// `forkbase upgrade`: here, the binaries beside this program and the server this folder's configuration runs; with
/// --url, that server upgrades itself.
async fn upgrade(config: &std::path::Path, a: UpgradeArgs, to: Target) -> Result<ExitCode, String> {
    use forkbase::upgrade::{self as up, Version};
    let cfg = Config::load(config).ok();
    let own_url = cfg.as_ref().map(|c| format!("http://{}", forkbase::host_port(c.listen)));
    if to.url.as_deref().is_some_and(|u| Some(u.trim_end_matches('/')) != own_url.as_deref()) {
        return upgrade_remote(config, a, to).await;
    }
    let ucfg = cfg.as_ref().map(|c| c.upgrades.clone()).unwrap_or_else(|| {
        let mut u = fb_core::UpgradesConfig::default();
        if let Ok(v) = std::env::var("FORKBASE_RELEASES_URL") {
            u.releases_url = v.trim().trim_end_matches('/').to_string();
        }
        if let Ok(v) = std::env::var("FORKBASE_ENGINE_RELEASES_URL") {
            u.engine_releases_url = v.trim().trim_end_matches('/').to_string();
        }
        u
    });
    if let Some(why) = up::not_here() {
        return Err(why);
    }
    let dir = up::install_dir()?;
    let installed = Version::current();
    let here = match &cfg {
        Some(_) => match target(config, Target { url: None, service_key: to.service_key.clone() }) {
            Ok((url, key)) => health_of(&url).await.map(|h| Here { version: h["version"].as_str().and_then(Version::parse), url, key }),
            Err(_) => None,
        },
        None => None,
    };
    let data = cfg.as_ref().map(|c| c.data.clone());

    if a.rollback {
        let prev = up::installed_version(&dir.join(".forkbase.prev")).await;
        let Some(prev) = prev else { return Err(format!("{} has nothing to go back to (no .forkbase.prev)", dir.display())) };
        if !confirm(&format!("Put back forkbase {prev} in {} (instead of {installed})?", dir.display()), a.yes) {
            eprintln!("forkbase: nothing changed");
            return Ok(ExitCode::from(1));
        }
        let back = up::roll_back(&dir)?;
        eprintln!("forkbase: put back {} in {}", back.join(" and "), dir.display());
        if let Some(d) = &data {
            up::clear_pending(d);
        }
        if let Some(b) = data.as_deref().and_then(up::read_last).and_then(|l| l["backup"].as_str().map(str::to_string)) {
            eprintln!("forkbase: if {prev} doesn't start on the database the newer version left, restore the backup {b} (see `forkbase` docs: backups)");
        }
        return match &here {
            Some(h) => restart_and_wait(h, &prev, data.as_deref(), None).await,
            None => {
                eprintln!("forkbase: start it with `forkbase start`");
                Ok(ExitCode::SUCCESS)
            }
        };
    }

    let src = up::Source::new(&ucfg);
    let rel = match &a.version {
        Some(v) => src.release(v).await?,
        None => src.latest().await?,
    };
    let running = here.as_ref().and_then(|h| h.version);
    println!("installed  forkbase {installed} in {}", dir.display());
    if let (Some(h), Some(r)) = (&here, running) {
        println!("running    {r} at {}", h.url);
    }
    println!("newest     {} (engine {}), notes: {}", rel.version, rel.engine_tag, rel.notes(&ucfg));
    let behind = running.filter(|r| *r < installed);
    if a.check {
        if rel.version > installed {
            println!("\n{} is out ({} step): `forkbase upgrade`", rel.version, installed.step(rel.version));
        } else if let Some(r) = behind {
            println!("\nup to date, but the server runs {r}: `forkbase upgrade` restarts it on {installed}");
        } else {
            println!("\nup to date");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if rel.version < installed {
        return Err(format!(
            "{} is older than the installed {installed}: `forkbase upgrade --rollback` goes back to the version before the last upgrade; for another, reinstall with the installer's --version",
            rel.version
        ));
    }
    if rel.version == installed {
        let (Some(h), Some(r)) = (&here, behind) else {
            println!("\nup to date");
            return Ok(ExitCode::SUCCESS);
        };
        // installed already (by another server's upgrade, or the installer): only the restart is left
        if !confirm(&format!("\nThe server here runs {r}. Restart it on {installed}?"), a.yes) {
            return Ok(ExitCode::from(1));
        }
        let backup = pre_upgrade_backup(h, &a, &ucfg).await?;
        if let Some(d) = &data {
            let p = up::Pending { from: r.to_string(), to: installed.to_string(), dir: dir.clone(), backup, by: "cli".into(), at: now_ms(), attempts: 0 };
            up::write_pending(d, &p)?;
        }
        return restart_and_wait(h, &installed.to_string(), data.as_deref(), Some(&dir)).await;
    }
    let step = installed.step(rel.version);
    println!();
    if a.version.is_none() && !within(step, &a.max_step) {
        println!("{} is a {step} release, past --max-step {}: not upgrading (`forkbase upgrade --version {}` does)", rel.version, a.max_step, rel.version);
        return Ok(ExitCode::SUCCESS);
    }
    if step == "major" {
        eprintln!("forkbase: {} is a major release: read its notes first ({})", rel.version, rel.notes(&ucfg));
    }
    if !confirm(&format!("Upgrade forkbase {installed} to {} ({step})?", rel.version), a.yes) {
        eprintln!("forkbase: nothing changed");
        return Ok(ExitCode::from(1));
    }
    let lock = up::Lock::take(&dir)?;
    let plan = up::stage(&src, &rel, &dir, &|m| eprintln!("  {m}")).await?;
    let backup = match &here {
        Some(h) => match pre_upgrade_backup(h, &a, &ucfg).await {
            Ok(b) => b,
            Err(e) => {
                plan.discard();
                return Err(e);
            }
        },
        None => None,
    };
    up::swap(&plan)?;
    drop(lock);
    for s in &plan.items {
        eprintln!("forkbase: {} {} -> {}", s.name, s.from.as_deref().unwrap_or("?"), s.to);
    }
    for n in &plan.notes {
        eprintln!("forkbase: note: {n}");
    }
    if let Some(d) = &data {
        let p = up::Pending { from: installed.to_string(), to: rel.version.to_string(), dir: dir.clone(), backup, by: "cli".into(), at: now_ms(), attempts: 0 };
        up::write_pending(d, &p)?;
    }
    match &here {
        Some(h) => restart_and_wait(h, &rel.version.to_string(), data.as_deref(), Some(&dir)).await,
        None => {
            eprintln!("forkbase: installed {}. Nothing runs from this folder: `forkbase start` runs it (its first start updates the database)", rel.version);
            eprintln!("forkbase: other servers of this install run the old version until they restart");
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The backup made before swapping, by the server here (unless --no-backup or `upgrades.backup = false`).
async fn pre_upgrade_backup(h: &Here, a: &UpgradeArgs, ucfg: &fb_core::UpgradesConfig) -> Result<Option<String>, String> {
    if a.no_backup || !ucfg.backup {
        eprintln!("forkbase: no backup first ({})", if a.no_backup { "--no-backup" } else { "upgrades.backup = false" });
        return Ok(None);
    }
    eprintln!("  backing up the database");
    match call(&h.url, &h.key, reqwest::Method::POST, "/platform/v1/backups", Some(serde_json::json!({ "kind": "pre-upgrade" }))).await {
        Ok(b) => {
            let name = b["name"].as_str().map(str::to_string);
            eprintln!("  backup {} made", name.as_deref().unwrap_or("?"));
            Ok(name)
        }
        Err(e) => Err(format!("the backup before upgrading failed, so nothing changed: {e} (--no-backup upgrades without one)")),
    }
}

/// Asks the server here to restart on the binary installed now, and waits for it to answer as `want`. When it comes
/// back as another version, its first start failed and it went back; when it doesn't come back, this goes back.
async fn restart_and_wait(h: &Here, want: &str, data: Option<&std::path::Path>, dir: Option<&std::path::Path>) -> Result<ExitCode, String> {
    use forkbase::upgrade as up;
    let hint = "restart it the way it was started: `forkbase stop && forkbase start --background` here, or `systemctl restart forkbase`";
    match call(&h.url, &h.key, reqwest::Method::POST, "/platform/v1/upgrade/restart", None).await {
        Ok(_) => {}
        Err(e) => {
            eprintln!("forkbase: {want} is installed, but the server didn't restart on it ({e}): {hint}");
            return Ok(ExitCode::SUCCESS);
        }
    }
    eprintln!("  restarting the server on {want}");
    let asked = std::time::Instant::now();
    while asked.elapsed() < std::time::Duration::from_secs(600) {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let Some(health) = health_of(&h.url).await else { continue };
        let fresh = health["uptime_s"].as_u64().is_some_and(|u| u <= asked.elapsed().as_secs());
        if !fresh {
            continue;
        }
        let version = health["version"].as_str().unwrap_or("?");
        if version == want {
            eprintln!("forkbase: {want} serves at {} ({})", h.url, health["status"].as_str().unwrap_or("?"));
            if let Some(b) = data.and_then(up::read_last).and_then(|l| l["backup"].as_str().map(str::to_string)) {
                eprintln!("forkbase: the backup made before it: {b}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        let why = data.and_then(up::read_last).and_then(|l| l["message"].as_str().or(l["error"].as_str()).map(str::to_string));
        return Err(format!("{want} didn't start, and the server went back to {version}{}", why.map(|w| format!(": {w}")).unwrap_or_default()));
    }
    // it never came back. Still alive: maybe a long first start (migrations); leave it. Gone: go back here.
    let pending = data.and_then(up::read_pending);
    let alive_now = data.and_then(|d| read_pid(&d.join(PID_FILE))).is_some_and(alive);
    if let (Some(d), Some(p), Some(_), false) = (data, &pending, dir, alive_now) {
        let r = up::give_up(d, p, &format!("Forkbase {want} didn't answer within 10 minutes"));
        return Err(match r {
            Ok(_) => format!("Forkbase {want} didn't answer within 10 minutes and isn't running; the old binaries are back: {hint} (its log: {})", d.join(LOG_FILE).display()),
            Err(e) => e,
        });
    }
    Err(format!("Forkbase {want} hasn't answered at {} in 10 minutes; see its log. `forkbase upgrade --rollback` goes back", h.url))
}

/// `forkbase upgrade --url ...`: that server upgrades itself (`POST /platform/v1/upgrade`).
async fn upgrade_remote(config: &std::path::Path, a: UpgradeArgs, to: Target) -> Result<ExitCode, String> {
    if a.rollback {
        return Err("--rollback is done on the server's machine: `forkbase upgrade --rollback` there".into());
    }
    let (url, key) = target(config, to)?;
    let s = call(&url, &key, reqwest::Method::GET, "/platform/v1/upgrade?refresh=1", None).await?;
    let latest = s["latest"]["version"].as_str().unwrap_or("?").to_string();
    println!("running    {} at {url}", s["version"].as_str().unwrap_or("?"));
    println!("newest     {latest}, notes: {}", s["latest"]["notes"].as_str().unwrap_or("?"));
    if let Some(e) = s["check_error"].as_str() {
        eprintln!("forkbase: looking for releases: {e}");
    }
    let want = a.version.clone().map(|v| v.trim_start_matches('v').to_string()).unwrap_or(latest);
    if a.check {
        println!("\n{}", if s["available"] == true { format!("{want} is out ({} step)", s["step"].as_str().unwrap_or("?")) } else { "up to date".into() });
        return Ok(ExitCode::SUCCESS);
    }
    if a.version.is_none() && s["available"] != true {
        println!("\nup to date");
        return Ok(ExitCode::SUCCESS);
    }
    let step = s["step"].as_str().unwrap_or("major");
    if a.version.is_none() && !within(step, &a.max_step) {
        println!("\n{want} is a {step} release, past --max-step {}: not upgrading", a.max_step);
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(why) = s["why_not"].as_str() {
        return Err(why.to_string());
    }
    if !confirm(&format!("Upgrade the server at {url} to {want}?"), a.yes) {
        return Ok(ExitCode::from(1));
    }
    let mut body = serde_json::json!({ "version": want });
    if a.no_backup {
        body["backup"] = false.into();
    }
    let asked_at = now_ms() - 60_000;
    call(&url, &key, reqwest::Method::POST, "/platform/v1/upgrade", Some(body)).await?;
    eprintln!("  the server is upgrading itself");
    let started = std::time::Instant::now();
    let mut said = String::new();
    while started.elapsed() < std::time::Duration::from_secs(600) {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let Some(h) = health_of(&url).await else { continue };
        if h["version"].as_str() == Some(want.as_str()) {
            eprintln!("forkbase: {want} serves at {url}");
            return Ok(ExitCode::SUCCESS);
        }
        let Ok(s) = call(&url, &key, reqwest::Method::GET, "/platform/v1/upgrade", None).await else { continue };
        match s["phase"].as_str() {
            Some(p) if p != said => {
                eprintln!("  {p}");
                said = p.to_string();
            }
            Some(_) => {}
            None => {
                // failed before the swap, or went back after it (an outcome written since this was asked)
                let last = &s["last"];
                let recent = last["ok"] == false && last["at"].as_i64().is_some_and(|t| t >= asked_at);
                if let Some(e) = s["error"].as_str().or(last["message"].as_str().filter(|_| recent)).or(last["error"].as_str().filter(|_| recent)) {
                    return Err(format!("the upgrade failed: {e}"));
                }
            }
        }
    }
    Err(format!("{url} isn't serving {want} after 10 minutes: see its log"))
}

const PID_FILE: &str = "forkbase.pid";
const LOG_FILE: &str = "forkbase.log";

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        // only our own: a second start that failed must not remove the first one's
        if read_pid(&self.0) == Some(std::process::id() as i32) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

fn read_pid(path: &std::path::Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok().filter(|p: &i32| *p > 0)
}

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}
#[cfg(not(unix))]
fn alive(_pid: i32) -> bool {
    false
}

/// `forkbase start --background`: the same `start`, as a process of its own (its own session, so closing the
/// terminal or Ctrl-C there leaves it running), output to `<data>/forkbase.log`; returns once it answers `/health`.
async fn background_start(config: &std::path::Path) -> Result<ExitCode, String> {
    let cfg = Config::load(config).map_err(|e| e.to_string())?;
    if let Some(pid) = read_pid(&cfg.data.join(PID_FILE)).filter(|p| alive(*p)) {
        eprintln!("forkbase: running already (pid {pid}) on http://{}", forkbase::host_port(cfg.listen));
        return Ok(ExitCode::SUCCESS);
    }
    std::fs::create_dir_all(&cfg.data).map_err(|e| format!("{}: {e}", cfg.data.display()))?;
    let log_path = cfg.data.join(LOG_FILE);
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let config = std::path::absolute(config).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--config").arg(&config).arg("start").stdin(std::process::Stdio::null()).stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe; it only detaches the child from this terminal's session
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("starting forkbase: {e}"))?;
    let url = format!("http://{}", forkbase::host_port(cfg.listen));
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(2)).build().map_err(|e| e.to_string())?;
    for _ in 0..360 {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("forkbase stopped while starting ({status}); see {}", log_path.display()));
        }
        if http.get(format!("{url}/health")).send().await.is_ok_and(|r| r.status().is_success()) {
            eprintln!("forkbase: serving on {url} in the background (pid {}); logs in {}", child.id(), log_path.display());
            eprintln!("forkbase: stop it with `forkbase stop` here");
            return Ok(ExitCode::SUCCESS);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    Err(format!("forkbase didn't answer on {url} within 3 minutes (pid {}); see {}", child.id(), log_path.display()))
}

/// Stops the Forkbase whose process id is in `<data>/forkbase.pid`: SIGTERM, then up to 30 seconds for it to stop
/// its engine and exit. The id it stopped, or None when nothing was running.
async fn stop_running(data: &std::path::Path) -> Result<Option<i32>, String> {
    let pid_file = data.join(PID_FILE);
    let Some(pid) = read_pid(&pid_file) else { return Ok(None) };
    if !alive(pid) {
        let _ = std::fs::remove_file(&pid_file);
        return Ok(None);
    }
    #[cfg(unix)]
    // SAFETY: a plain signal to a process id we wrote
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    for _ in 0..300 {
        if !alive(pid) {
            let _ = std::fs::remove_file(&pid_file);
            return Ok(Some(pid));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(format!("pid {pid} is still running after 30 seconds; stop it with `kill {pid}`"))
}

async fn uninstall(config: &std::path::Path, yes: bool, purge: bool) -> Result<ExitCode, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent().map(PathBuf::from).unwrap_or_default();
    let engine = dir.join("chronos");
    let mut gone: Vec<PathBuf> = vec![exe.clone()];
    if engine.is_file() {
        gone.push(engine);
    }
    let cfg = Config::load(config).ok();
    let project = cfg.as_ref().and_then(|_| std::path::absolute(config).ok());
    let mut purge_paths: Vec<PathBuf> = Vec::new();
    if purge {
        match (&cfg, &project) {
            (Some(c), Some(p)) => {
                purge_paths.push(c.data.clone());
                purge_paths.push(p.clone());
            }
            _ => return Err(format!("--purge: no project here ({} not found); run it in the project's folder", config.display())),
        }
    }
    eprintln!("forkbase uninstall removes:");
    for p in gone.iter().chain(&purge_paths) {
        eprintln!("  {}", p.display());
    }
    if let (Some(_), false) = (&cfg, purge) {
        let folder = project.as_ref().and_then(|p| p.parent()).map(|p| p.display().to_string()).unwrap_or_default();
        eprintln!("and keeps this project ({folder}): delete that folder yourself to remove its data, or add --purge");
    }
    if !yes {
        eprint!("Go ahead? [y/N] ");
        let mut a = String::new();
        let _ = std::io::stdin().read_line(&mut a);
        if !matches!(a.trim(), "y" | "Y" | "yes") {
            eprintln!("forkbase: nothing removed");
            return Ok(ExitCode::from(1));
        }
    }
    if let Some(c) = &cfg {
        if let Some(pid) = stop_running(&c.data).await? {
            eprintln!("forkbase: stopped the server here (pid {pid})");
        }
    }
    for p in &purge_paths {
        let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        if let Err(e) = r {
            eprintln!("forkbase: {}: {e}", p.display());
        }
    }
    for p in &gone {
        std::fs::remove_file(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    eprintln!("forkbase: uninstalled. If the installer added {} to your PATH, that line in your shell's startup file can go too.", dir.display());
    eprintln!("forkbase: other projects keep their folders; reinstall any time: curl -fsSL https://github.com/2090-labs/forkbase/releases/latest/download/install.sh | sh");
    Ok(ExitCode::SUCCESS)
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

// ---- migrations and types --------------------------------------------------------------------------------------

/// The migrations folder: `--dir`, else `migrations` beside the configuration file.
fn migrations_dir(config: &std::path::Path, dir: Option<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|| config.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).join("migrations"))
}

/// `YYYYMMDDhhmmss` in UTC for `secs` since 1970.
fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // days to a civil date (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// A migration file's name: `<digits>_<name>.sql`, as (version, name).
fn migration_file(file: &str) -> Option<(String, String)> {
    let stem = file.strip_suffix(".sql")?;
    let (v, n) = stem.split_once('_')?;
    let ok = !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_digit())
        && !n.is_empty() && n.len() <= 100 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ok.then(|| (v.to_string(), n.to_string()))
}

/// The folder's migrations in version order: (version, name, path). Other files are skipped; two files with one
/// version are an error.
fn local_migrations(dir: &std::path::Path) -> Result<Vec<(String, String, PathBuf)>, String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut out = vec![];
    for e in rd.flatten() {
        let file = e.file_name().to_string_lossy().to_string();
        if let Some((v, n)) = migration_file(&file) {
            out.push((v, n, e.path()));
        } else if file.ends_with(".sql") {
            eprintln!("forkbase: skipping {file}: a migration is named <digits>_<name>.sql");
        }
    }
    out.sort_by(|a, b| forkbase::migrations::by_version(&a.0, &b.0));
    for w in out.windows(2) {
        if forkbase::migrations::by_version(&w[0].0, &w[1].0).is_eq() {
            return Err(format!("{} and {} have the same version", w[0].2.display(), w[1].2.display()));
        }
    }
    Ok(out)
}

async fn migration(config: &std::path::Path, what: MigrationCmd) -> Result<ExitCode, String> {
    match what {
        MigrationCmd::New { name, dir } => {
            let dir = migrations_dir(config, dir);
            if migration_file(&format!("1_{name}.sql")).is_none() {
                return Err("the name: letters, digits, _ and -".into());
            }
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let path = dir.join(format!("{}_{name}.sql", utc_stamp(secs)));
            if path.exists() {
                return Err(format!("{} exists: wait a second and run it again", path.display()));
            }
            std::fs::write(&path, format!("-- {name}\n")).map_err(|e| format!("{}: {e}", path.display()))?;
            println!("{}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        MigrationCmd::List { dir, to } => {
            let dir = migrations_dir(config, dir);
            let local = local_migrations(&dir)?;
            let (url, key) = target(config, to)?;
            let remote = call(&url, &key, reqwest::Method::GET, "/platform/v1/migrations", None).await?;
            let applied: std::collections::HashMap<String, serde_json::Value> = remote["migrations"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| (m["version"].as_str().unwrap_or_default().to_string(), m.clone()))
                .collect();
            let mut seen = std::collections::HashSet::new();
            for (v, n, path) in &local {
                seen.insert(v.clone());
                let sql = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
                let state = match applied.get(v) {
                    None => "pending".to_string(),
                    Some(m) if m["checksum"].as_str() == Some(forkbase::migrations::checksum(&sql).as_str()) => {
                        format!("applied {}", m["applied_at"].as_i64().map(ago).unwrap_or_default())
                    }
                    Some(_) => "CHANGED since it was applied".to_string(),
                };
                println!("{v}  {n:<32} {state}");
            }
            for (v, m) in &applied {
                if !seen.contains(v) {
                    println!("{v}  {:<32} on the server only", m["name"].as_str().unwrap_or_default());
                }
            }
            if local.is_empty() && applied.is_empty() {
                eprintln!("forkbase: no migrations in {} (forkbase migration new <name>)", dir.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        MigrationCmd::Push { dir, dry_run, to } => {
            let dir = migrations_dir(config, dir);
            let local = local_migrations(&dir)?;
            let (url, key) = target(config, to)?;
            let remote = call(&url, &key, reqwest::Method::GET, "/platform/v1/migrations", None).await?;
            let applied: std::collections::HashMap<String, String> = remote["migrations"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| (m["version"].as_str().unwrap_or_default().to_string(), m["checksum"].as_str().unwrap_or_default().to_string()))
                .collect();
            let mut pending = vec![];
            for (v, n, path) in &local {
                let sql = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
                match applied.get(v) {
                    Some(sum) if *sum == forkbase::migrations::checksum(&sql) => {}
                    Some(_) => return Err(format!("{} changed after it was applied: put the change in a new migration", path.display())),
                    None => pending.push((v.clone(), n.clone(), sql)),
                }
            }
            if pending.is_empty() {
                eprintln!("forkbase: nothing to apply ({} applied)", applied.len());
                return Ok(ExitCode::SUCCESS);
            }
            for (v, n, sql) in pending {
                let body = serde_json::json!({ "version": v, "name": n, "sql": sql, "dry_run": dry_run });
                match call(&url, &key, reqwest::Method::POST, "/platform/v1/migrations", Some(body)).await {
                    Ok(r) => eprintln!("forkbase: {v}_{n}: {} in {} ms", r["status"].as_str().unwrap_or("done"), r["ms"]),
                    Err(e) => {
                        eprintln!("forkbase: {v}_{n} failed, nothing of it applied; later migrations not tried");
                        return Err(e);
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// "3 days ago" for a time in Unix ms.
fn ago(ms: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(ms);
    let s = (now - ms).max(0) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

async fn gen_types(config: &std::path::Path, lang: &str, schema: Option<String>, out: Option<PathBuf>, to: Target) -> Result<ExitCode, String> {
    let (url, key) = target(config, to)?;
    let mut path = format!("/platform/v1/types?lang={lang}");
    if let Some(s) = schema {
        path += &format!("&schemas={}", url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>());
    }
    let res = reqwest::Client::new()
        .get(format!("{url}{path}"))
        .header("apikey", &key)
        .bearer_auth(&key)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    let status = res.status();
    let text = res.text().await.map_err(|e| format!("{url}: {e}"))?;
    if !status.is_success() {
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        return Err(format!("{path}: {status}: {}", v["message"].as_str().unwrap_or(&text)));
    }
    match out {
        Some(p) => {
            std::fs::write(&p, &text).map_err(|e| format!("{}: {e}", p.display()))?;
            eprintln!("forkbase: wrote {}", p.display());
        }
        None => print!("{text}"),
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn stamps_and_files() {
        assert_eq!(utc_stamp(0), "19700101000000");
        assert_eq!(utc_stamp(1_764_936_000), "20251205120000");
        assert_eq!(utc_stamp(951_782_400), "20000229000000");
        assert_eq!(migration_file("20261205120000_add_todos.sql"), Some(("20261205120000".into(), "add_todos".into())));
        assert_eq!(migration_file("0001_init.sql"), Some(("0001".into(), "init".into())));
        assert_eq!(migration_file("notes.sql"), None);
        assert_eq!(migration_file("12_a b.sql"), None);
        assert_eq!(migration_file("x1_a.sql"), None);
    }
}
