//! The REST schema cache under load, in both database modes: a cache that expires under 50 requests at once costs one
//! catalog read, served stale while it runs; a change made while a read is under way is seen as soon as the change
//! returns; a read that fails keeps the last schema and isn't retried by every request; a cold cache under 50 requests
//! at once is one read too.

use crate::common::*;
use fb_core::DbMode;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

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

async fn read(http: &reqwest::Client, r: &forkbase::Running, table: &str) -> u16 {
    http.get(format!("http://{}/rest/v1/{table}?select=id&limit=5", r.addr))
        .header("apikey", &r.keys.anon)
        .bearer_auth(&r.keys.anon)
        .send()
        .await
        .map(|x| x.status().as_u16())
        .unwrap_or(0)
}

/// `n` reads of `table` at once: their statuses.
async fn burst(r: &forkbase::Running, table: &str, n: usize) -> Vec<u16> {
    let http = reqwest::Client::new();
    futures_util::future::join_all((0..n).map(|_| read(&http, r, table))).await
}

async fn settle(rest: &fb_rest::Rest) {
    let until = Instant::now() + Duration::from_secs(20);
    while rest.schema_refreshing() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!rest.schema_refreshing(), "the background read never ended");
}

async fn schema_cache(r: &forkbase::Running) {
    let rest = &r.app.rest;
    let (s, v) = sql(r, "create table public.things (id integer primary key, v text); grant select on public.things to anon; \
                         insert into public.things select g, 'x' from generate_series(1, 50) g").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(burst(r, "things", 1).await, vec![200]);

    // (a) expiring under load: one read for all 50, which are answered from the stale cache
    // (counted from before the cache is aged: realtime's pending check may be the one that starts the read)
    let before = rest.schema_loads();
    rest.age_schema_for_test(Duration::from_secs(120)).await;
    let got = burst(r, "things", 50).await;
    assert!(got.iter().all(|s| *s == 200), "{got:?}");
    settle(rest).await;
    assert_eq!(rest.schema_loads() - before, 1, "one catalog read, not one per request");

    // (b) while that read is held, requests don't wait for it
    let point = rest.schema_load_point();
    let gate = fb_core::fault::pause(&point);
    rest.age_schema_for_test(Duration::from_secs(120)).await;
    let t0 = Instant::now();
    assert_eq!(burst(r, "things", 10).await, vec![200; 10]);
    assert!(t0.elapsed() < Duration::from_secs(3), "answered from the stale cache: {:?}", t0.elapsed());
    let until = Instant::now() + Duration::from_secs(10);
    while !gate.reached() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(gate.reached(), "the stale cache started a read");

    // (c) a change made while that read is held: its reload waits for the held read, then reads again, so the new
    // table is there as soon as the change returns (the held read began before the change, and doesn't count)
    let before = rest.schema_loads();
    let change = {
        let (addr, key) = (r.addr, r.keys.service_role.clone());
        tokio::spawn(async move {
            reqwest::Client::new()
                .post(format!("http://{addr}/platform/v1/sql"))
                .header("apikey", &key)
                .bearer_auth(&key)
                .json(&json!({ "query": "create table public.later_made (id integer primary key); grant select on public.later_made to anon" }))
                .send()
                .await
                .map(|x| x.status().as_u16())
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!change.is_finished(), "the change's reload waits for the read under way");
    gate.release();
    assert_eq!(change.await.unwrap().unwrap(), 200);
    assert_eq!(rest.schema_loads() - before, 1, "one more read, begun after the change");
    let n = rest.schema_loads();
    assert_eq!(burst(r, "later_made", 1).await, vec![200], "the new table is served at once");
    assert_eq!(rest.schema_loads(), n, "found in the cache, without another read");
    settle(rest).await;

    // (d) a read that fails keeps the last schema, and isn't tried again by every request
    let before = rest.schema_loads();
    let failing = fb_core::fault::fail(&point);
    rest.age_schema_for_test(Duration::from_secs(120)).await;
    assert_eq!(burst(r, "things", 5).await, vec![200; 5]);
    settle(rest).await;
    assert!(failing.hit(), "the background read ran and failed");
    assert_eq!(burst(r, "things", 30).await, vec![200; 30], "the last schema still serves");
    settle(rest).await;
    assert_eq!(rest.schema_loads() - before, 1, "no retry before the wait after a failure");
    let n = rest.schema_loads();
    assert_eq!(burst(r, "later_made", 1).await, vec![200], "a name the cache knows is served from it");
    assert_eq!(rest.schema_loads(), n);

    // (e) a cold cache: 50 requests at once share one read
    let before = rest.schema_loads();
    rest.forget_schema_for_test().await;
    let got = burst(r, "things", 50).await;
    assert!(got.iter().all(|s| *s == 200), "{got:?}");
    assert_eq!(rest.schema_loads() - before, 1, "one read for the cold start");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schema_cache_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("schema-cache-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    schema_cache(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schema_cache_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("schema-cache-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    schema_cache(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}
