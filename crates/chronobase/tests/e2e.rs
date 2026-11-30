//! Chronobase brought up for real, in both database modes (see `common` for what each needs).

mod common;

use cb_core::DbMode;
use cb_db::tokio_postgres::{self, NoTls};
use common::*;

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
    if !engine_here() {
        return;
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
