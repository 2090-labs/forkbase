//! More projects in one install, in both database modes: a project is made, runs as a server of its own with a
//! database of its own, is reached through `/p/<name>`, keeps a member's role inside it, survives a restart, and is
//! deleted with its data (and, in postgres mode, its database).

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::Duration;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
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
    async fn sql(&self, at: &str, q: &str) -> (u16, Value) {
        self.svc(M::POST, &format!("{at}/platform/v1/sql"), Some(json!({ "query": q }))).await
    }
    async fn count(&self, at: &str, q: &str) -> i64 {
        let (s, v) = self.sql(at, q).await;
        assert_eq!(s, 200, "{q}: {v}");
        let first = &v["results"][0]["rows"][0];
        let n = first.as_object().and_then(|o| o.values().next().cloned()).or_else(|| first.get(0).cloned()).unwrap_or(Value::Null);
        n.as_i64().or_else(|| n.as_str().and_then(|s| s.parse().ok())).unwrap_or_else(|| panic!("{q}: {v}"))
    }
    /// The project's entry once it runs.
    async fn running(&self, name: &str) -> Value {
        let until = std::time::Instant::now() + Duration::from_secs(180);
        loop {
            let (s, v) = self.svc(M::GET, "/platform/v1/projects", None).await;
            assert_eq!(s, 200, "{v}");
            let p = v["projects"].as_array().unwrap().iter().find(|p| p["name"] == name).cloned().unwrap_or(Value::Null);
            if p["status"] == "running" {
                return p;
            }
            assert!(std::time::Instant::now() < until, "{name} never ran: {v}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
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
    let data = temp_dir("projects");
    let bin = env!("CARGO_BIN_EXE_forkbase");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_BIN", bin)]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    // a name of its own: other runs may share the test Postgres
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    let name = format!("shop-{nanos:x}");
    let at = format!("/p/{name}");

    let (s, v) = t.svc(M::GET, "/platform/v1/projects", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["enabled"].as_bool(), v["main"]["database"].as_str()), (Some(true), Some(mode.as_str())), "{v}");
    assert_eq!(v["projects"], json!([]), "{v}");
    assert_eq!(t.call(M::GET, "/platform/v1/projects", "", None).await.0, 401);

    // ---- made ----
    for bad in ["Shop", "main", "x", "a/b"] {
        let (s, v) = t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": bad }))).await;
        assert_eq!(s, 400, "{bad}: {v}");
    }
    let (s, v) = t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": name, "database": "mysql" }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": name }))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["database"], mode.as_str(), "{v}");
    assert!(v["url"].as_str().unwrap().ends_with(&at), "{v}");
    assert_eq!(t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": name }))).await.0, 409);
    let p = t.running(&name).await;
    assert_eq!(p["created_by"], "service key", "{p}");
    assert!(data.join("projects").join(&name).join("forkbase.toml").is_file());

    // reached through /p/<name>, a server of its own
    let (s, h) = t.call(M::GET, &format!("{at}/health"), "", None).await;
    assert_eq!((s, h["mode"].as_str()), (200, Some(mode.as_str())), "{h}");
    let (s, own) = t.svc(M::GET, &format!("{at}/platform/v1/project"), None).await;
    assert_eq!(s, 200, "{own}");
    let (_, main) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert_ne!(own["keys"]["anon"], main["keys"]["anon"], "a project has keys of its own");
    // its database is its own
    assert_eq!(t.sql(&at, "create table items (id int primary key, label text)").await.0, 200);
    assert_eq!(t.sql(&at, "insert into items values (1, 'a'), (2, 'b')").await.0, 200);
    assert_eq!(t.count(&at, "select count(*) from items").await, 2);
    assert_ne!(t.sql("", "select count(*) from items").await.0, 200, "the main project has no items");
    // a query string and a body go through; the project's own anon key is the project's to check
    let anon = own["keys"]["anon"].as_str().unwrap().to_string();
    let (s, rows) = t.svc(M::GET, &format!("{at}/rest/v1/items?select=id&order=id.desc"), None).await;
    assert_eq!((s, rows.clone()), (200, json!([{"id": 2}, {"id": 1}])), "{rows}");
    assert_eq!(t.call(M::POST, &format!("{at}/platform/v1/sql"), &anon, Some(json!({"query": "select 1"}))).await.0, 403);

    // ---- a member's role holds inside a project ----
    let add = |email: &str, role: &str| json!({ "email": email, "role": role });
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(add("vi@example.com", "viewer"))).await;
    assert_eq!(s, 201, "{v}");
    let viewer = v["key"].as_str().unwrap().to_string();
    let (_, a) = t.svc(M::POST, "/platform/v1/members", Some(add("ad@example.com", "admin"))).await;
    let admin = a["key"].as_str().unwrap().to_string();
    let (s, vp) = t.call(M::GET, &format!("{at}/platform/v1/project"), &viewer, None).await;
    assert_eq!(s, 200, "{vp}");
    assert!(vp["keys"]["service_role"].is_null(), "a viewer never sees the project's service key: {vp}");
    assert_eq!(t.call(M::POST, &format!("{at}/platform/v1/sql"), &viewer, Some(json!({"query": "delete from items"}))).await.0, 403);
    assert_eq!(t.call(M::POST, "/platform/v1/projects", &viewer, Some(json!({"name": "other"}))).await.0, 403);
    assert_eq!(t.call(M::DELETE, &format!("/platform/v1/projects/{name}"), &viewer, None).await.0, 403);
    assert_eq!(t.call(M::GET, "/platform/v1/projects", &viewer, None).await.0, 200);
    let (s, v) = t.call(M::POST, &format!("{at}/platform/v1/sql"), &admin, Some(json!({"query": "select count(*) from items"}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(t.count(&at, "select count(*) from items").await, 2, "the viewer changed nothing");
    // the main server's audit log has the project's path
    let (_, log) = t.svc(M::GET, "/platform/v1/audit", None).await;
    let text = log.to_string();
    assert!(text.contains(&format!("{at}/platform/v1/sql")), "{log}");
    // a project makes no projects of its own
    let (s, v) = t.svc(M::POST, &format!("{at}/platform/v1/projects"), Some(json!({"name": "inner"}))).await;
    assert_eq!(s, 400, "{v}");

    // ---- restarted, its data stays ----
    assert_eq!(t.svc(M::POST, &format!("/platform/v1/projects/{name}/restart"), None).await.0, 202);
    t.running(&name).await;
    assert_eq!(t.count(&at, "select count(*) from items").await, 2);

    // ---- deleted, with its data ----
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/projects/{name}"), None).await.0, 204);
    assert!(!data.join("projects").join(&name).exists());
    let (_, v) = t.svc(M::GET, "/platform/v1/projects", None).await;
    assert_eq!(v["projects"], json!([]), "{v}");
    assert_eq!(t.call(M::GET, &format!("{at}/health"), "", None).await.0, 404);
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/projects/{name}"), None).await.0, 404);
    if mode == DbMode::Postgres {
        let db = format!("fb_{}", name.replace('-', "_"));
        assert_eq!(t.count("", &format!("select count(*) from pg_database where datname = '{db}'")).await, 0);
    }

    // a project made last is started with the server, and stopped with it
    let (s, v) = t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": format!("{name}-b") }))).await;
    assert_eq!(s, 201, "{v}");
    t.running(&format!("{name}-b")).await;
    r.stop().await;
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_BIN", bin)]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    t.running(&format!("{name}-b")).await;
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/projects/{name}-b"), None).await.0, 204);
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_on_chronos() {
    flow(DbMode::Chronos).await;
}
