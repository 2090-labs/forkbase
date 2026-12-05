//! Vault key rotation (`/platform/v1/vault/keys`), the same flow in both database modes: many secrets; only admins
//! and the service key see or start a rotation; a rotation stopped halfway (the server stopped mid-way, as in a crash)
//! is carried on by the next start and finishes; reads give every value all along; the old key ends retired with its
//! material gone; a secret its key can't open holds the rotation until it is dealt with.
//!
//! Values are checked inside the database (a count of rows whose value is the one expected), so no value is ever in
//! this test's output.

use crate::common::*;
use fb_core::{Config, DbMode};
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// More than two of the rotation's pages (`forkbase::vault::BATCH`).
const N: i64 = 250;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    fn of(r: &forkbase::Running) -> T {
        T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() }
    }
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", key).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let k = self.service.clone();
        self.call(m, path, &k, body).await
    }
    async fn sql(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        // the statement is not printed: some carry a test value
        assert_eq!(s, 200, "SQL failed: {}", v["message"]);
        v["results"].as_array().unwrap().last().cloned().unwrap_or(Value::Null)["rows"].clone()
    }
    async fn one(&self, q: &str) -> String {
        let rows = self.sql(q).await;
        match &rows[0][0] {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        }
    }
    /// How many of the test's secrets decrypt to the value they were made with (checked in SQL: no value comes back).
    async fn good(&self) -> i64 {
        self.one(
            "select count(*) from vault.decrypted_secrets \
             where name like 'rot\\_%' and decrypted_secret = 'value-' || substr(name, 5) || '-of-a-test-secret'",
        )
        .await
        .parse()
        .unwrap()
    }
    async fn keys(&self) -> Value {
        let (s, v) = self.svc(M::GET, "/platform/v1/vault/keys", None).await;
        assert_eq!(s, 200, "{v}");
        v
    }
    /// Waits until no worker here is rotating (nor about to: a start's worker looks for work once it is up); the
    /// progress then.
    async fn settled(&self) -> Value {
        let t0 = Instant::now();
        loop {
            let v = self.keys().await;
            let r = &v["rotation"];
            let waiting = r["state"] == "stopped" && r["finished_at"].is_null();
            if r["state"] != "running" && !waiting {
                return v;
            }
            assert!(t0.elapsed() < Duration::from_secs(300), "still rotating after 5 minutes: {}", v["rotation"]);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

fn by_status<'a>(v: &'a Value, status: &str) -> Vec<&'a Value> {
    v["keys"].as_array().unwrap().iter().filter(|k| k["status"] == status).collect()
}

async fn refused(t: &T) {
    let anon = t.svc(M::GET, "/platform/v1/project", None).await.1["keys"]["anon"].as_str().unwrap().to_string();
    let add = |email: &str, role: &str| json!({ "email": email, "role": role });
    let mut members = vec![];
    for (email, role) in [("rv@example.com", "viewer"), ("ro@example.com", "operator"), ("ra@example.com", "admin")] {
        let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(add(email, role))).await;
        assert!(v["key"].is_string(), "{s}: {v}");
        members.push(v["key"].as_str().unwrap().to_string());
    }
    let [viewer, operator, admin] = &members[..] else { unreachable!() };
    for k in [&anon, viewer, operator] {
        assert_eq!(t.call(M::GET, "/platform/v1/vault/keys", k, None).await.0, 403, "only admins and the service key see the keys");
        assert_eq!(t.call(M::POST, "/platform/v1/vault/keys/rotate", k, None).await.0, 403, "only admins and the service key rotate");
    }
    assert!(matches!(t.call(M::POST, "/platform/v1/vault/keys/rotate", "not-a-key", None).await.0, 401 | 403));
    let (s, v) = t.call(M::GET, "/platform/v1/vault/keys", admin, None).await;
    assert_eq!((s, v["rotation"]["state"].as_str()), (200, Some("idle")), "{v}");
    // nothing above began a rotation
    assert_eq!(by_status(&t.keys().await, "active").len(), 1);
    assert!(by_status(&t.keys().await, "retiring").is_empty());
}

/// Part one, on the first server: many secrets, a rotation begun and taken a page in, read in the middle.
async fn before_the_crash(r: &forkbase::Running) -> String {
    let t = T::of(r);
    t.sql(&format!(
        "select vault.create_secret('value-' || i || '-of-a-test-secret', 'rot_' || i, 'rotation test') from generate_series(1, {N}) as i"
    ))
    .await;
    assert_eq!(t.good().await, N);
    let v = t.keys().await;
    let old = by_status(&v, "active")[0]["id"].as_str().unwrap().to_string();
    assert_eq!(by_status(&v, "active")[0]["secrets"], N, "{v}");

    refused(&t).await;

    // the worker's own steps, by hand: begun, and one page of 60 done, then the server stops (as a crash would)
    let new = forkbase::vault::begin(&r.app.db).await.expect("begun");
    assert_ne!(new, old);
    assert!(matches!(forkbase::vault::begin(&r.app.db).await, Err(forkbase::vault::Refused::Busy)), "one rotation at a time");
    let b = forkbase::vault::reseal_batch(&r.app.db, "", 60).await.expect("a page");
    assert_eq!((b.resealed, b.unreadable.len()), (60, 0));
    // again from the start: those 60 are done already, so nothing is done twice
    let again = forkbase::vault::reseal_batch(&r.app.db, "", 60).await.expect("a page");
    assert_eq!(again.resealed, 60, "the next 60: the first are on the new key now, so not picked again");

    // reads in the middle: every value, from either key
    assert_eq!(t.good().await, N, "every secret decrypts while they are on two keys");
    let v = t.keys().await;
    assert_eq!(v["rotation"]["state"], "stopped", "begun, and no worker: {}", v["rotation"]);
    assert_eq!(v["rotation"]["remaining"], N - 120, "{v}");
    assert_eq!(by_status(&v, "retiring")[0]["id"], old.as_str());
    assert_eq!(by_status(&v, "active")[0]["id"], new.as_str());
    let moved = t.one(&format!("select id::text from vault.secrets where key_id = '{new}' limit 1")).await;
    let stayed = t.one(&format!("select id::text from vault.secrets where key_id = '{old}' limit 1")).await;
    for id in [&moved, &stayed] {
        let (s, v) = t.svc(M::POST, &format!("/platform/v1/vault/secrets/{id}/reveal"), None).await;
        assert_eq!(s, 200, "reveal during the rotation: {}", v["message"]);
        assert!(v["decrypted_secret"].as_str().is_some_and(|x| x.ends_with("-of-a-test-secret")), "reveal gave the value");
    }
    // a secret made or given a new value now is sealed with the new key
    let made = t.one("select vault.create_secret('value-made-of-a-test-secret', 'made_mid')::text").await;
    assert_eq!(t.one(&format!("select key_id::text from vault.secrets where id = '{made}'")).await, new);
    let n = t.one(&format!("select substr(name, 5) from vault.secrets where id = '{stayed}'")).await;
    t.sql(&format!("select vault.update_secret('{stayed}', 'value-{n}-of-a-test-secret')")).await;
    assert_eq!(t.one(&format!("select key_id::text from vault.secrets where id = '{stayed}'")).await, new, "a new value moves it");
    t.sql(&format!("delete from vault.secrets where id = '{made}'")).await;
    assert_eq!(t.good().await, N);
    old
}

/// Part two, on the next server (same database): it carries on by itself and finishes; then a rotation over the API,
/// read all along; then a secret its key can't open.
async fn after_the_restart(r: &forkbase::Running, first: &str) {
    let t = T::of(r);
    let v = t.settled().await;
    assert_eq!(v["rotation"]["state"], "idle", "the start carried on with the rotation and finished it: {}", v["rotation"]);
    assert_eq!(v["rotation"]["remaining"], 0);
    let retired = by_status(&v, "retired");
    assert_eq!(retired.len(), 1, "{v}");
    assert_eq!((retired[0]["id"].as_str(), retired[0]["secrets"].as_i64()), (Some(first), Some(0)), "{v}");
    assert!(retired[0]["retired_at"].is_i64(), "{v}");
    assert_eq!(by_status(&v, "active")[0]["secrets"], N, "{v}");
    assert_eq!(t.good().await, N, "every secret decrypts after the rotation");
    let left = t.one(&format!(
        "select octet_length(enc_ipad) + octet_length(enc_opad) + octet_length(mac_ipad) + octet_length(mac_opad) from vault.keys where id = '{first}'"
    ))
    .await;
    assert_eq!(left, "0", "a retired key's material is gone");

    // ---- over the API, with reads all the while ----
    let second = by_status(&v, "active")[0]["id"].as_str().unwrap().to_string();
    let (s, v) = t.svc(M::POST, "/platform/v1/vault/keys/rotate", None).await;
    assert_eq!((s, v["resumed"].as_bool()), (202, Some(false)), "{v}");
    let mut reads = 0;
    loop {
        let state = t.keys().await["rotation"]["state"].clone();
        assert_eq!(t.good().await, N, "every secret decrypts during the rotation (read {reads})");
        reads += 1;
        if state != "running" {
            break;
        }
    }
    let v = t.settled().await;
    assert_eq!(v["rotation"]["state"], "idle", "{}", v["rotation"]);
    assert_eq!(v["rotation"]["resealed"], N, "{}", v["rotation"]);
    assert_eq!(by_status(&v, "retired").len(), 2, "{v}");
    assert!(by_status(&v, "retired").iter().any(|k| k["id"] == second.as_str()));
    assert_eq!(by_status(&v, "active")[0]["secrets"], N);
    assert_eq!(t.good().await, N);
    // after it, a new one may begin
    let third = by_status(&v, "active")[0]["id"].as_str().unwrap().to_string();

    // ---- a secret its key can't open (changed outside the vault's functions) holds the old key retiring ----
    let (a, b) = (t.one("select id::text from vault.secrets where name = 'rot_1'").await, t.one("select id::text from vault.secrets where name = 'rot_2'").await);
    t.sql(&format!("update vault.secrets set secret = (select secret from vault.secrets where id = '{a}') where id = '{b}'")).await;
    let (s, v) = t.svc(M::POST, "/platform/v1/vault/keys/rotate", None).await;
    assert_eq!(s, 202, "{v}");
    let v = t.settled().await;
    assert_eq!(v["rotation"]["state"], "stopped", "{}", v["rotation"]);
    assert_eq!(v["rotation"]["unreadable"], json!([b]), "{}", v["rotation"]);
    assert!(v["rotation"]["error"].as_str().is_some_and(|e| e.contains("1 secret(s) can't be decrypted")), "{}", v["rotation"]);
    assert!(!v.to_string().contains("-of-a-test-secret"), "no value in the progress");
    let held = by_status(&v, "retiring");
    assert_eq!((held.len(), held[0]["id"].as_str(), held[0]["secrets"].as_i64()), (1, Some(third.as_str()), Some(1)), "{v}");
    assert_eq!(t.good().await, N - 1, "the rest decrypt");
    // dealt with (deleted here), then carried on: the same POST
    t.sql(&format!("delete from vault.secrets where id = '{b}'")).await;
    let (s, v) = t.svc(M::POST, "/platform/v1/vault/keys/rotate", None).await;
    assert_eq!((s, v["resumed"].as_bool()), (202, Some(true)), "{v}");
    let v = t.settled().await;
    assert_eq!(v["rotation"]["state"], "idle", "{}", v["rotation"]);
    assert_eq!(by_status(&v, "retired").len(), 3, "{v}");
    assert_eq!(by_status(&v, "active").len(), 1);
    assert_eq!(t.good().await, N - 1);
}

async fn flow(cfg: impl Fn() -> Config) {
    let r = forkbase::start(cfg()).await.expect("started");
    let first = before_the_crash(&r).await;
    r.stop().await;
    let r = forkbase::start(cfg()).await.expect("started again");
    after_the_restart(&r, &first).await;
    r.stop().await;
}

#[tokio::test]
async fn vault_rotation_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("vault-rot-pg");
    flow(|| config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn vault_rotation_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("vault-rot-chronos");
    flow(|| config(DbMode::Chronos, data.clone(), None)).await;
    let _ = std::fs::remove_dir_all(data);
}
