//! Operations end to end, in both database modes: backups made, listed, downloaded, deleted and (postgres mode)
//! restored in place after a safety backup; log drains added, tested, delivering, paused and deleted, their secrets
//! never shown or kept in clear; dev branches made from main (a copy, or main's migrations), reached at `/b/<name>`
//! with keys of their own, merged back, reset and deleted.
//!
//! The parts that need `pg_dump`/`pg_restore` say so and are skipped when those aren't installed.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    fn new(r: &forkbase::Running) -> T {
        T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() }
    }

    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).timeout(Duration::from_secs(600));
        if !key.is_empty() {
            r = r.header("apikey", key).bearer_auth(key);
        }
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

    async fn ok(&self, m: M, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.svc(m, path, body).await;
        assert!((200..300).contains(&s), "{path}: {s} {v}");
        v
    }

    async fn sql(&self, at: &str, q: &str) {
        let (s, v) = self.svc(M::POST, &format!("{at}/platform/v1/sql"), Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
    }

    async fn count(&self, at: &str, q: &str) -> i64 {
        let (s, v) = self.svc(M::POST, &format!("{at}/platform/v1/sql"), Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        let first = &v["results"][0]["rows"][0];
        let n = first.as_object().and_then(|o| o.values().next().cloned()).or_else(|| first.get(0).cloned()).unwrap_or(Value::Null);
        n.as_i64().or_else(|| n.as_str().and_then(|s| s.parse().ok())).unwrap_or_else(|| panic!("{q}: {v}"))
    }

    async fn bytes(&self, path: &str) -> (u16, Vec<u8>) {
        let res = self.http.get(format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service).send().await.unwrap();
        (res.status().as_u16(), res.bytes().await.unwrap().to_vec())
    }
}

async fn pg_tools(t: &T) -> bool {
    let v = t.ok(M::GET, "/platform/v1/backups", None).await;
    if v["mode"] != "postgres" {
        return true;
    }
    let ok = v["pg_dump"]["path"].is_string() && v["pg_restore"]["path"].is_string();
    if !ok {
        skip(&format!("pg_dump/pg_restore not usable here ({} / {}): their parts are left out", v["pg_dump"], v["pg_restore"]));
    }
    ok
}

// ---- backups ----

async fn backups(r: &forkbase::Running, mode: DbMode) {
    let t = T::new(r);
    let v = t.ok(M::GET, "/platform/v1/backups", None).await;
    assert_eq!(v["schedule"]["schedule"], "0 3 * * *", "{v}");
    assert!(v["schedule"]["next_at"].as_i64().is_some_and(|n| n > 0), "the schedule's next time is known: {v}");
    assert_eq!(v["schedule"]["retain"], 3);
    let (s, e) = t.svc(M::POST, "/platform/v1/backups/restore", Some(json!({ "backup": "x" }))).await;
    assert_eq!(s, 400, "a restore needs confirm: {e}");
    let (s, _) = t.svc(M::DELETE, "/platform/v1/backups/..%2Fsecrets.json", None).await;
    assert_eq!(s, 404, "a name is never a path");
    if !pg_tools(&t).await {
        let (s, e) = t.svc(M::POST, "/platform/v1/backups", None).await;
        assert_eq!(s, 501, "no tools is said plainly: {e}");
        return;
    }
    t.sql("", "create table public.kept (id integer primary key)").await;
    t.sql("", "insert into public.kept values (1)").await;
    let b = t.ok(M::POST, "/platform/v1/backups", None).await;
    let name = b["name"].as_str().unwrap().to_string();
    assert_eq!(b["kind"], "manual", "{b}");
    assert_eq!(b["location"], "local");
    assert!(b["bytes"].as_u64().unwrap() > 0, "{b}");
    let list = t.ok(M::GET, "/platform/v1/backups", None).await;
    assert!(list["backups"].as_array().unwrap().iter().any(|x| x["name"] == name.as_str()), "{list}");

    let (s, body) = t.bytes(&format!("/platform/v1/backups/{name}/download")).await;
    assert_eq!(s, 200);
    match mode {
        DbMode::Postgres => assert!(body.starts_with(b"PGDMP"), "a custom-format dump"),
        DbMode::Chronos => assert!(body.starts_with(&[0x1f, 0x8b]), "a gzipped tar of the folder"),
    }

    t.sql("", "insert into public.kept values (2)").await;
    match mode {
        DbMode::Postgres => {
            let v = t.ok(M::POST, "/platform/v1/backups/restore", Some(json!({ "backup": name, "confirm": true }))).await;
            let safety = v["safety_backup"].as_str().unwrap().to_string();
            assert!(safety.ends_with("-pre-restore"), "{v}");
            assert_eq!(t.count("", "select count(*) from public.kept").await, 1, "the database is back as the backup holds it");
            // the server still serves: its keys and schema are the restored ones
            let (s, v) = t.call(M::GET, "/rest/v1/kept?select=id", &t.service, None).await;
            assert_eq!((s, v.clone()), (200, json!([{ "id": 1 }])), "{v}");
            let list = t.ok(M::GET, "/platform/v1/backups", None).await;
            let kinds: Vec<&str> = list["backups"].as_array().unwrap().iter().filter_map(|x| x["kind"].as_str()).collect();
            assert!(kinds.contains(&"pre-restore"), "{list}");
            let (s, _) = t.svc(M::DELETE, &format!("/platform/v1/backups/{safety}"), None).await;
            assert_eq!(s, 204);
        }
        DbMode::Chronos => {
            let (s, e) = t.svc(M::POST, "/platform/v1/backups/restore", Some(json!({ "backup": name, "confirm": true }))).await;
            assert_eq!(s, 409, "a folder is restored with the server stopped: {e}");
        }
    }
    let (s, _) = t.svc(M::DELETE, &format!("/platform/v1/backups/{name}"), None).await;
    assert_eq!(s, 204);
    let (s, _) = t.svc(M::GET, &format!("/platform/v1/backups/{name}/download"), None).await;
    assert_eq!(s, 404);
}

// ---- log drains ----

/// A local HTTP receiver: each request's head (lowercased) and body.
async fn receiver() -> (u16, Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let got: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::default();
    let g = got.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let g = g.clone();
            tokio::spawn(async move {
                let mut buf = vec![];
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                g.lock().unwrap().push((head, buf[head_end..].to_vec()));
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
            });
        }
    });
    (port, got)
}

async fn log_drains(r: &forkbase::Running) {
    let t = T::new(r);
    let (port, got) = receiver().await;
    let (s, e) = t.svc(M::POST, "/platform/v1/log-drains", Some(json!({ "name": "bad", "kind": "carrier-pigeon", "url": "http://x" }))).await;
    assert_eq!(s, 400, "{e}");
    let (s, d) = t
        .svc(
            M::POST,
            "/platform/v1/log-drains",
            Some(json!({
                "name": "hook", "kind": "http", "url": format!("http://127.0.0.1:{port}/logs"),
                "headers": { "x-drain-secret": "hush-123" }, "sources": ["api", "database"], "batch_size": 5,
            })),
        )
        .await;
    assert_eq!(s, 201, "{d}");
    let id = d["id"].as_str().unwrap().to_string();
    let list = t.ok(M::GET, "/platform/v1/log-drains", None).await;
    assert_eq!(list["drains"][0]["headers"], json!(["x-drain-secret"]), "{list}");
    assert!(!list.to_string().contains("hush-123"), "a header's value is never shown");
    let c = r.app.db.conn().await.unwrap();
    let kept: Option<String> = c.query_one("select secret from forkbase.log_drains where id = $1", &[&id]).await.unwrap().get(0);
    assert!(!kept.unwrap_or_default().contains("hush-123"), "kept sealed");
    drop(c);

    let v = t.ok(M::POST, &format!("/platform/v1/log-drains/{id}/test"), None).await;
    assert_eq!(v["ok"], true, "{v}");
    {
        let g = got.lock().unwrap();
        let (head, body) = g.last().expect("the test event arrived");
        assert!(head.contains("x-drain-secret: hush-123"), "its headers go with it");
        assert!(String::from_utf8_lossy(body).contains("\"source\":\"test\""), "{}", String::from_utf8_lossy(body));
    }

    // a request and a database error, delivered within a few seconds
    let before = got.lock().unwrap().len();
    let _ = t.call(M::GET, "/rest/v1/no_such_table", &t.service, None).await;
    // (REST refuses an unknown table from its schema cache with PostgREST's own PGRST205, as PostgREST does: that is
    // an api event, not a database one. A statement the database itself refuses is.)
    let (s, e) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "select * from public.no_such_table" }))).await;
    assert_eq!(s, 400, "{e}");
    let until = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let all: String = got.lock().unwrap()[before..].iter().map(|(_, b)| String::from_utf8_lossy(b).to_string()).collect();
        if all.contains("\"source\":\"api\"") && all.contains("\"source\":\"database\"") {
            assert!(all.contains("no_such_table"), "{all}");
            break;
        }
        assert!(std::time::Instant::now() < until, "events never arrived: {all}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let list = t.ok(M::GET, "/platform/v1/log-drains", None).await;
    assert!(list["drains"][0]["status"]["sent"].as_u64().unwrap() >= 2, "{list}");
    assert_eq!(list["drains"][0]["status"]["state"], "delivering");

    let v = t.ok(M::PATCH, &format!("/platform/v1/log-drains/{id}"), Some(json!({ "paused": true }))).await;
    assert_eq!(v["status"]["state"], "paused", "{v}");
    let (s, _) = t.svc(M::DELETE, &format!("/platform/v1/log-drains/{id}"), None).await;
    assert_eq!(s, 204);
    assert_eq!(t.ok(M::GET, "/platform/v1/log-drains", None).await["drains"], json!([]));
}

// ---- branches ----

impl T {
    async fn branch_running(&self, name: &str) -> Value {
        let until = std::time::Instant::now() + Duration::from_secs(240);
        loop {
            let (s, v) = self.svc(M::GET, &format!("/platform/v1/branches/{name}"), None).await;
            assert_eq!(s, 200, "{v}");
            if v["status"] == "running" {
                return v;
            }
            assert!(v["status"] != "failed", "{name} failed: {v}");
            assert!(std::time::Instant::now() < until, "{name} never ran: {v}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

async fn branches(r: &forkbase::Running) {
    let t = T::new(r);
    let copy = pg_tools(&t).await;
    t.ok(M::POST, "/platform/v1/migrations", Some(json!({ "version": "1", "name": "items", "sql": "create table public.items (id integer primary key, name text)" }))).await;
    t.sql("", "insert into public.items values (1, 'main row')").await;

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    let name = format!("dev-{nanos:x}");
    let at = format!("/b/{name}");
    let from = if copy { "copy" } else { "migrations" };
    let (s, e) = t.svc(M::POST, "/platform/v1/branches", Some(json!({ "name": "Bad Name" }))).await;
    assert_eq!(s, 400, "{e}");
    let (s, b) = t.svc(M::POST, "/platform/v1/branches", Some(json!({ "name": name, "from": from }))).await;
    assert_eq!(s, 201, "{b}");
    assert_eq!((b["from"].as_str(), b["parent"].as_str()), (Some(from), Some("main")), "{b}");
    t.branch_running(&name).await;
    let list = t.ok(M::GET, "/platform/v1/branches", None).await;
    assert!(list["branches"].as_array().unwrap().iter().any(|x| x["name"] == name.as_str()), "{list}");

    // its data: main's rows (a copy) or main's tables, empty (migrations)
    assert_eq!(t.count(&at, "select count(*) from public.items").await, if copy { 1 } else { 0 });
    if copy {
        assert_eq!(t.count(&at, "select count(*) from auth.keys").await, 1, "one signing key, its own");
        assert_eq!(t.count(&at, "select count(*) from jobs.schedules where enabled").await, 0);
    }
    t.sql(&at, "insert into public.items values (2, 'branch row')").await;
    assert_eq!(t.count("", "select count(*) from public.items").await, 1, "main doesn't see the branch's writes");

    // keys of its own: refused on main, and main's anon key refused there
    let k = t.ok(M::GET, &format!("/platform/v1/branches/{name}/keys"), None).await;
    let (bs, ba) = (k["service_role"].as_str().unwrap().to_string(), k["anon"].as_str().unwrap().to_string());
    assert_ne!(bs, t.service);
    let (s, v) = t.call(M::GET, &format!("{at}/rest/v1/items?select=id&order=id"), &bs, None).await;
    assert_eq!(s, 200, "{v}");
    let (s, _) = t.call(M::GET, "/rest/v1/items?select=id", &bs, None).await;
    assert_eq!(s, 401, "a branch's key is refused on main");
    // realtime through /b/<name> too: the branch's anon key opens its socket, main's doesn't
    let socket = |key: &str| tokio_tungstenite::connect_async(format!("{}{at}/realtime/v1/websocket?apikey={key}&vsn=1.0.0", t.base.replacen("http://", "ws://", 1)));
    assert!(socket(&ba).await.is_ok(), "the branch's realtime, through /b/{name}");
    assert!(socket(&r.keys.anon).await.is_err(), "main's anon key is not the branch's");
    let (s, _) = t.call(M::GET, &format!("{at}/rest/v1/items?select=id"), &r.keys.anon, None).await;
    assert_eq!(s, 401, "main's anon key is refused on a branch");
    let (s, _) = t.call(M::GET, "/rest/v1/items?select=id", &ba, None).await;
    assert_eq!(s, 401);

    // a migration on the branch, merged into main
    t.ok(M::POST, &format!("{at}/platform/v1/migrations"), Some(json!({ "version": "2", "name": "price", "sql": "alter table public.items add column price integer" }))).await;
    let tried = t.ok(M::POST, &format!("/platform/v1/branches/{name}/merge"), Some(json!({ "dry_run": true }))).await;
    assert_eq!(tried["merged"][0]["status"], "tried", "{tried}");
    assert_eq!(t.count("", "select count(*) from forkbase.app_migrations").await, 1, "a dry run changes nothing");
    let merged = t.ok(M::POST, &format!("/platform/v1/branches/{name}/merge"), None).await;
    assert_eq!(merged["merged"][0]["status"], "applied", "{merged}");
    assert_eq!(merged["already_on_main"], json!(["1"]));
    assert_eq!(t.count("", "select count(*) from information_schema.columns where table_name = 'items' and column_name = 'price'").await, 1);
    let again = t.ok(M::POST, &format!("/platform/v1/branches/{name}/merge"), None).await;
    assert_eq!(again["merged"], json!([]), "{again}");
    // the merge is kept: on the migration (from which branch, by whom) and on the branch (when, how many times)
    let migs = t.ok(M::GET, "/platform/v1/migrations", None).await;
    let m = |v: &str| migs["migrations"].as_array().unwrap().iter().find(|m| m["version"] == v).cloned().unwrap_or_else(|| panic!("{migs}"));
    assert_eq!((m("2")["merged_from"].as_str(), m("2")["applied_by"].as_str()), (Some(name.as_str()), Some("service_role")), "{migs}");
    assert!(m("1")["merged_from"].is_null(), "pushed to main, not merged: {migs}");
    let b = t.ok(M::GET, &format!("/platform/v1/branches/{name}"), None).await;
    let merged_at = b["merged_at"].as_i64().unwrap_or_else(|| panic!("no merged_at: {b}"));
    assert!(merged_at >= m("2")["applied_at"].as_i64().unwrap(), "{b}");
    assert_eq!(b["merges"], 1, "a merge with nothing to merge isn't counted: {b}");

    // reset: made again from main
    let (s, e) = t.svc(M::POST, &format!("/platform/v1/branches/{name}/reset"), None).await;
    assert_eq!(s, 400, "reset needs confirm: {e}");
    t.ok(M::POST, &format!("/platform/v1/branches/{name}/reset"), Some(json!({ "confirm": true }))).await;
    t.branch_running(&name).await;
    assert_eq!(t.count(&at, "select count(*) from public.items").await, if copy { 1 } else { 0 }, "the branch's own row is gone");
    assert_eq!(t.count(&at, "select count(*) from forkbase.app_migrations").await, 2, "main's migrations, the merged one too");

    let (s, _) = t.svc(M::DELETE, &format!("/platform/v1/branches/{name}"), None).await;
    assert_eq!(s, 204);
    let (s, _) = t.svc(M::GET, &format!("/platform/v1/branches/{name}"), None).await;
    assert_eq!(s, 404);
    // still in the history: deleted, when and by whom, with when it was made and merged
    let list = t.ok(M::GET, "/platform/v1/branches", None).await;
    assert!(!list["branches"].as_array().unwrap().iter().any(|x| x["name"] == name.as_str()), "{list}");
    let gone = list["deleted"].as_array().unwrap().iter().find(|x| x["name"] == name.as_str()).cloned().unwrap_or_else(|| panic!("{list}"));
    assert_eq!((gone["status"].as_str(), gone["from"].as_str(), gone["deleted_by"].as_str()), (Some("deleted"), Some(from), Some("service key")), "{gone}");
    assert_eq!(gone["merged_at"].as_i64(), Some(merged_at), "{gone}");
    assert!(gone["deleted_at"].as_i64().unwrap() >= merged_at && gone["created_at"].as_i64().unwrap() <= merged_at, "{gone}");
    let (s, _) = t.svc(M::GET, &format!("{at}/rest/v1/items"), None).await;
    assert_eq!(s, 404);
}

async fn flow(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return;
    }
    let data = temp_dir("ops-more");
    let bin = env!("CARGO_BIN_EXE_forkbase");
    let cfg = config_with(
        mode,
        data.clone(),
        pg.as_ref().map(|p| p.url.clone()),
        None,
        &[("FORKBASE_BIN", bin), ("FORKBASE_BACKUP_SCHEDULE", "0 3 * * *"), ("FORKBASE_BACKUP_RETAIN", "3")],
    );
    let r = forkbase::start(cfg).await.unwrap();
    backups(&r, mode).await;
    log_drains(&r).await;
    branches(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_more_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_more_on_chronos() {
    flow(DbMode::Chronos).await;
}
