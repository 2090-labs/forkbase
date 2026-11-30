//! Chronobase brought up for real, in both database modes.
//!
//! - Postgres mode needs a Postgres 16: `CHRONOBASE_TEST_PG` (a URL whose user may create databases), else
//!   `postgres://127.0.0.1:5416/postgres` (the reference server ctest uses) when it answers. Each test makes a
//!   database of its own and drops it.
//! - Chronos mode needs the `chronos` engine: `CHRONOBASE_CHRONOS_BIN`, else the first on PATH.
//!
//! A test whose server isn't there says so and passes, unless `CHRONOBASE_E2E_REQUIRED=1` (set for releases).

use cb_core::{Config, DbMode};
use cb_db::tokio_postgres::{self, NoTls};
use serde_json::Value;
use std::path::PathBuf;

fn required() -> bool {
    std::env::var("CHRONOBASE_E2E_REQUIRED").is_ok_and(|v| v == "1")
}

fn skip(why: &str) {
    assert!(!required(), "CHRONOBASE_E2E_REQUIRED=1 but {why}");
    eprintln!("SKIPPED: {why}");
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(cb_core::id(&format!("cb-e2e-{tag}-")));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn get(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let res = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

async fn health(addr: std::net::SocketAddr) -> (u16, Value) {
    let (s, t) = get(addr, "/health").await;
    (s, serde_json::from_str(&t).unwrap())
}

/// A database of its own on the test Postgres, dropped when this is dropped.
struct PgDb {
    admin: String,
    name: String,
    url: String,
}

impl PgDb {
    async fn make() -> Option<PgDb> {
        let admin = std::env::var("CHRONOBASE_TEST_PG").unwrap_or_else(|_| "postgres://127.0.0.1:5416/postgres".into());
        let (client, conn) = match tokio_postgres::connect(&admin, NoTls).await {
            Ok(c) => c,
            Err(e) => {
                skip(&format!("no test Postgres at {admin}: {e}"));
                return None;
            }
        };
        tokio::spawn(conn);
        let name = cb_core::id("cb_test_");
        client.batch_execute(&format!("create database {name}")).await.unwrap();
        let url = rebuild(&admin, &name);
        Some(PgDb { admin, name, url })
    }
}

/// `url` with its database name replaced by `db`.
fn rebuild(url: &str, db: &str) -> String {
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

fn config(mode: DbMode, data: PathBuf, url: Option<String>) -> Config {
    let mut env = vec![
        ("CHRONOBASE_DATA".to_string(), data.display().to_string()),
        ("CHRONOBASE_LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("CHRONOBASE_DB".to_string(), mode.as_str().to_string()),
        ("CHRONOBASE_POOL_SIZE".to_string(), "4".to_string()),
    ];
    if let Some(u) = url {
        env.push(("CHRONOBASE_DATABASE_URL".to_string(), u));
    }
    if mode == DbMode::Chronos {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        env.push(("CHRONOBASE_CHRONOS_PG_LISTEN".to_string(), format!("127.0.0.1:{port}")));
        if let Ok(bin) = std::env::var("CHRONOBASE_CHRONOS_BIN") {
            env.push(("CHRONOBASE_CHRONOS_BIN".to_string(), bin));
        }
    }
    Config::from_parts(None, std::path::Path::new("chronobase.toml"), env, &data).unwrap()
}

#[tokio::test]
async fn postgres_mode_comes_up_and_keeps_its_instance() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("pg");
    let cfg = config(DbMode::Postgres, data.clone(), Some(pg.url.clone()));

    let first = chronobase::start(cfg.clone()).await.expect("started");
    let (status, h) = health(first.addr).await;
    assert_eq!(status, 200, "{h}");
    assert_eq!((h["status"].as_str(), h["mode"].as_str()), (Some("ok"), Some("postgres")));
    assert_eq!(h["database"]["kind"], "postgres");
    assert!(h["engine"].is_null(), "postgres mode runs no engine yet");
    let id = h["instance"].as_str().unwrap().to_string();
    assert!(id.starts_with("cbi_"));

    let (s, root) = get(first.addr, "/").await;
    assert_eq!(s, 200);
    assert!(root.contains("\"chronobase\""));
    let (s, m) = get(first.addr, "/metrics").await;
    assert_eq!(s, 200);
    assert!(m.contains("chronobase_database_up 1"), "{m}");
    first.stop().await;

    // a second start on the same database applies nothing again and keeps the instance
    let again = chronobase::start(cfg).await.expect("started again");
    let (_, h) = health(again.addr).await;
    assert_eq!(h["instance"].as_str(), Some(id.as_str()));
    again.stop().await;

    let (c, conn) = tokio_postgres::connect(&pg.url, NoTls).await.unwrap();
    tokio::spawn(conn);
    let n: i64 = c.query_one("select count(*) from chronobase.migrations", &[]).await.unwrap().get(0);
    assert_eq!(n as usize, cb_db::migrate::MIGRATIONS.len());
    // a database set up in postgres mode isn't taken for a chronos one
    c.batch_execute("update chronobase.instance set mode = 'chronos'").await.unwrap();
    let e = chronobase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.err().unwrap();
    assert!(e.contains("set up in chronos mode"), "{e}");
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn an_edited_migration_is_refused() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("pg-edit");
    let cfg = config(DbMode::Postgres, data.clone(), Some(pg.url.clone()));
    chronobase::start(cfg.clone()).await.expect("started").stop().await;
    let (c, conn) = tokio_postgres::connect(&pg.url, NoTls).await.unwrap();
    tokio::spawn(conn);
    c.batch_execute("update chronobase.migrations set hash = 'other' where version = 1").await.unwrap();
    let e = chronobase::start(cfg).await.err().unwrap();
    assert!(e.contains("never edited once shipped"), "{e}");
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn chronos_mode_runs_the_engine_and_apps_write_main() {
    let bin = std::env::var("CHRONOBASE_CHRONOS_BIN").ok().map(PathBuf::from);
    if let Err(e) = cb_engine::find_bin(bin.as_deref()) {
        return skip(&e);
    }
    let data = temp_dir("chronos");
    let cfg = config(DbMode::Chronos, data.clone(), None);

    let first = chronobase::start(cfg.clone()).await.expect("started");
    let (status, h) = health(first.addr).await;
    assert_eq!(status, 200, "{h}");
    assert_eq!(h["mode"], "chronos");
    assert_eq!(h["database"]["kind"], "chronos", "{h}");
    assert_eq!(h["engine"]["ok"], true, "{h}");
    let id = h["instance"].as_str().unwrap().to_string();

    // apps write main directly, as they would a Postgres
    let c = first.app.db.conn().await.unwrap();
    c.batch_execute("create table notes (id bigint primary key, body text not null)").await.unwrap();
    c.execute("insert into notes (id, body) values (1, 'hello')", &[]).await.unwrap();
    let body: String = c.query_one("select body from notes where id = 1", &[]).await.unwrap().get(0);
    assert_eq!(body, "hello");
    drop(c);
    first.stop().await;

    let again = chronobase::start(cfg).await.expect("started again on the same folder");
    let (_, h) = health(again.addr).await;
    assert_eq!(h["instance"].as_str(), Some(id.as_str()));
    let c = again.app.db.conn().await.unwrap();
    let n: i64 = c.query_one("select count(*) from notes", &[]).await.unwrap().get(0);
    assert_eq!(n, 1, "the data outlived the restart");
    drop(c);
    again.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn rebuild_swaps_the_database_name() {
    assert_eq!(rebuild("postgres://u@h:5416/postgres", "x"), "postgres://u@h:5416/x");
    assert_eq!(rebuild("postgres://u@h/postgres?sslmode=disable", "x"), "postgres://u@h/x?sslmode=disable");
}
