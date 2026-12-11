//! What the end-to-end tests share: a Postgres database of their own, the engine, a configuration.
//!
//! - Postgres mode needs a Postgres 16: `FORKBASE_TEST_PG` (a URL whose user may create databases), else
//!   `postgres://127.0.0.1:5416/postgres` (the reference server ctest uses) when it answers. Each test makes a
//!   database of its own and drops it.
//! - Chronos mode needs the `chronos` engine: `FORKBASE_CHRONOS_BIN`, else the first on PATH.
//!
//! A test whose server isn't there says so and passes, unless `FORKBASE_E2E_REQUIRED=1` (set for releases).
#![allow(dead_code)]

use fb_core::{Config, DbMode};
use fb_db::tokio_postgres::{self, NoTls};
use serde_json::Value;
use std::path::PathBuf;

pub fn required() -> bool {
    std::env::var("FORKBASE_E2E_REQUIRED").is_ok_and(|v| v == "1")
}

pub fn skip(why: &str) {
    assert!(!required(), "FORKBASE_E2E_REQUIRED=1 but {why}");
    eprintln!("SKIPPED: {why}");
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(fb_core::id(&format!("fb-e2e-{tag}-")));
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub async fn get(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let res = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

pub async fn health(addr: std::net::SocketAddr) -> (u16, Value) {
    let (s, t) = get(addr, "/health").await;
    (s, serde_json::from_str(&t).unwrap())
}

/// A database of its own on the test Postgres, dropped when this is dropped.
pub struct PgDb {
    admin: String,
    name: String,
    pub url: String,
}

impl PgDb {
    pub async fn make() -> Option<PgDb> {
        let admin = std::env::var("FORKBASE_TEST_PG").unwrap_or_else(|_| "postgres://127.0.0.1:5416/postgres".into());
        let (client, conn) = match tokio_postgres::connect(&admin, NoTls).await {
            Ok(c) => c,
            Err(e) => {
                skip(&format!("no test Postgres at {admin}: {e}"));
                return None;
            }
        };
        tokio::spawn(conn);
        let name = fb_core::id("fb_test_");
        client.batch_execute(&format!("create database {name}")).await.unwrap();
        let url = rebuild(&admin, &name);
        Some(PgDb { admin, name, url })
    }
}

/// `url` with its database name replaced by `db`.
pub fn rebuild(url: &str, db: &str) -> String {
    let (head, query) = url.split_once('?').map_or((url, None), |(h, q)| (h, Some(q)));
    let base = head.rsplit_once('/').map_or(head, |(b, _)| b);
    match query {
        Some(q) => format!("{base}/{db}?{q}"),
        None => format!("{base}/{db}"),
    }
}

impl Drop for PgDb {
    fn drop(&mut self) {
        let (admin, name) = (self.admin.clone(), self.name.clone());
        // (a thread of its own: drop runs inside the test's runtime, which can't block on itself)
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                if let Ok((c, conn)) = tokio_postgres::connect(&admin, NoTls).await {
                    tokio::spawn(conn);
                    let _ = c.batch_execute(&format!("drop database if exists {name} with (force)")).await;
                }
            })
        })
        .join();
    }
}

pub fn config(mode: DbMode, data: PathBuf, url: Option<String>) -> Config {
    config_with(mode, data, url, None, &[])
}

/// `config` with a `forkbase.toml` text and more variables.
pub fn config_with(mode: DbMode, data: PathBuf, url: Option<String>, toml: Option<&str>, extra: &[(&str, &str)]) -> Config {
    // the servers' logs on stderr, for a test that fails: FORKBASE_TEST_LOG="warn,fb_agents=debug"
    if let Ok(f) = std::env::var("FORKBASE_TEST_LOG") {
        let _ = tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::new(f)).with_writer(std::io::stderr).try_init();
    }
    let mut env = vec![
        ("FORKBASE_DATA".to_string(), data.display().to_string()),
        ("FORKBASE_LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("FORKBASE_DB".to_string(), mode.as_str().to_string()),
        ("FORKBASE_POOL_SIZE".to_string(), "4".to_string()),
        // no test asks the network for releases
        ("FORKBASE_UPGRADES_CHECK".to_string(), "off".to_string()),
    ];
    if let Some(u) = url {
        env.push(("FORKBASE_DATABASE_URL".to_string(), u));
    }
    // the engine: the database in chronos mode, agents' worlds in postgres mode
    {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        env.push(("FORKBASE_CHRONOS_PG_LISTEN".to_string(), format!("127.0.0.1:{port}")));
        if let Ok(bin) = std::env::var("FORKBASE_CHRONOS_BIN") {
            env.push(("FORKBASE_CHRONOS_BIN".to_string(), bin));
        }
    }
    env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    Config::from_parts(toml, std::path::Path::new("forkbase.toml"), env, &data).unwrap()
}

/// Whether the engine is here for chronos-mode tests (if not: skipped, said why).
pub fn engine_here() -> bool {
    let bin = std::env::var("FORKBASE_CHRONOS_BIN").ok().map(PathBuf::from);
    match fb_engine::find_bin(bin.as_deref()) {
        Ok(_) => true,
        Err(e) => {
            skip(&e);
            false
        }
    }
}

/// The engine's version as `chronos --version` gives it ("chronos 0.9.2"), as numbers.
pub fn engine_version() -> Option<(u32, u32, u32)> {
    let bin = std::env::var("FORKBASE_CHRONOS_BIN").ok().map(PathBuf::from);
    let bin = fb_engine::find_bin(bin.as_deref()).ok()?;
    let out = std::process::Command::new(bin).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().nth(1)?;
    let mut n = v.split('.').map(|x| x.parse::<u32>().ok());
    Some((n.next()??, n.next()??, n.next()??))
}

/// Whether the engine is at least `min` (if not: skipped, said why).
pub fn engine_at_least(min: (u32, u32, u32)) -> bool {
    match engine_version() {
        Some(v) if v >= min => true,
        v => {
            skip(&format!("the chronos engine is {v:?}; this test needs {min:?} or later (FORKBASE_CHRONOS_BIN)"));
            false
        }
    }
}

/// A folder with supabase-js installed (`FORKBASE_TEST_SUPABASE_JS`, else installed once into
/// `~/.cache/forkbase-test/supabase-js` with npm; 2.120 or later). None, said so, when node or npm isn't there.
pub fn supabase_js() -> Option<std::path::PathBuf> {
    let node = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !node {
        skip("node is not installed (supabase-js)");
        return None;
    }
    let dir = match std::env::var_os("FORKBASE_TEST_SUPABASE_JS") {
        Some(d) => std::path::PathBuf::from(d),
        None => std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/forkbase-test/supabase-js"),
    };
    // 2.120 is the first to speak realtime protocol 2.0.0 by default: an older copy is replaced
    let pkg = dir.join("node_modules/@supabase/supabase-js/package.json");
    let version = std::fs::read_to_string(&pkg).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| {
        let parts: Vec<u32> = v["version"].as_str()?.split('.').take(2).filter_map(|p| p.parse().ok()).collect();
        Some((*parts.first()?, *parts.get(1)?))
    });
    if version.is_none_or(|v| v < (2, 120)) {
        std::fs::create_dir_all(&dir).unwrap();
        let ok = std::process::Command::new("npm")
            .args(["install", "--no-audit", "--no-fund", "--silent", "--prefix"])
            .arg(&dir)
            .arg("@supabase/supabase-js@^2.120.0")
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            skip("supabase-js could not be installed with npm");
            return None;
        }
    }
    Some(dir)
}
