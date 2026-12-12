//! Realtime tables that don't exist yet, in both database modes: `realtime.tables` naming one doesn't stop the start;
//! the table sends changes once it is made (on a subscription, or by itself); a setting that can't work (a schema not
//! served, a view) still stops the start.

use crate::common::*;
use fb_core::DbMode;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

async fn sql(r: &forkbase::Running, q: &str) -> (u16, Value) {
    let key = &r.keys.service_role;
    let res = reqwest::Client::new()
        .post(format!("http://{}/platform/v1/sql", r.addr))
        .header("apikey", key)
        .bearer_auth(key)
        .json(&json!({ "query": q }))
        .send()
        .await
        .unwrap();
    let s = res.status().as_u16();
    (s, res.json().await.unwrap_or(Value::Null))
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn wait(s: &mut Ws, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let m = tokio::time::timeout_at(deadline, s.next()).await.unwrap_or_else(|_| panic!("no {what} within 10 s"));
        let Some(Ok(Message::Text(t))) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        if want(&v) {
            return v;
        }
    }
}

async fn tables(r: &forkbase::Running) -> Value {
    let key = &r.keys.service_role;
    reqwest::Client::new()
        .get(format!("http://{}/realtime/v1/tables", r.addr))
        .header("apikey", key)
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn realtime_pending(r: &forkbase::Running) {
    let t = tables(r).await;
    assert_eq!(t["pending"], json!(["public.later", "public.later_bg"]), "{t}");

    // made by hand (no reload): a subscription gives it the trigger at once
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.later (id text primary key, v text); grant select on public.later to anon")
        .await
        .unwrap();
    let (mut s, _) = tokio_tungstenite::connect_async(format!("ws://{}/realtime/v1/websocket?apikey={}&vsn=1.0.0", r.addr, r.keys.anon))
        .await
        .unwrap();
    let join = json!({"topic": "realtime:later", "event": "phx_join", "ref": "1", "join_ref": "1",
        "payload": {"config": {"postgres_changes": [{"event": "INSERT", "schema": "public", "table": "later"}]}}});
    s.send(Message::Text(join.to_string().into())).await.unwrap();
    let reply = wait(&mut s, "join reply", |v| v["event"] == "phx_reply").await;
    assert_eq!(reply["payload"]["status"], "ok", "{reply}");
    c.execute("insert into public.later (id, v) values ('a', 'made after the start')", &[]).await.unwrap();
    let ch = wait(&mut s, "the change", |v| v["event"] == "postgres_changes").await;
    let row = &ch["payload"]["data"]["record"];
    assert_eq!(row["id"], "a", "{ch}");

    // made through the SQL editor, nobody subscribed: it gets the trigger by itself, within a few seconds
    let (st, v) = sql(r, "create table public.later_bg (id text primary key)").await;
    assert_eq!(st, 200, "{v}");
    let until = Instant::now() + Duration::from_secs(15);
    let mut t = tables(r).await;
    while t["pending"] != json!([]) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(250)).await;
        t = tables(r).await;
    }
    assert_eq!(t["pending"], json!([]), "{t}");
    let on: Vec<&str> = t["tables"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(on.contains(&"public.later") && on.contains(&"public.later_bg"), "{t}");
}

const PENDING: &str = "[realtime]\ntables = [\"public.later\", \"public.later_bg\"]\n";

async fn both(mode: DbMode, url: Option<String>, tag: &str) {
    let data = temp_dir(tag);
    let r = forkbase::start(config_with(mode, data.clone(), url.clone(), Some(PENDING), &[]))
        .await
        .expect("a missing realtime table doesn't stop the start");
    realtime_pending(&r).await;
    r.stop().await;

    // a setting that can't work still stops it (the same data folder: its secrets are the ones the database's keys
    // were made with)
    let bad = "[realtime]\ntables = [\"nowhere.thing\"]\n";
    let e = forkbase::start(config_with(mode, data.clone(), url, Some(bad), &[])).await.err().expect("refused");
    assert!(e.contains("realtime.tables nowhere.thing") && e.contains("not served"), "{e}");
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn realtime_pending_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    both(DbMode::Postgres, Some(pg.url.clone()), "rt-pending-pg").await;
    // and a view, which can't send changes (a database of its own, for a data folder of its own)
    let Some(pg) = PgDb::make().await else { return };
    let (c, conn) = fb_db::tokio_postgres::connect(&pg.url, fb_db::tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c.batch_execute("create table public.base (id text primary key); create view public.seen as select * from public.base")
        .await
        .unwrap();
    let data = temp_dir("rt-pending-pg-view");
    let e = forkbase::start(config_with(DbMode::Postgres, data.clone(), Some(pg.url.clone()), Some("[realtime]\ntables = [\"public.seen\"]\n"), &[]))
        .await
        .err()
        .expect("a view is refused");
    assert!(e.contains("realtime.tables public.seen") && e.contains("view"), "{e}");
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn realtime_pending_on_chronos() {
    if !engine_here() {
        return;
    }
    both(DbMode::Chronos, None, "rt-pending-chronos").await;
}
