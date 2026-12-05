//! More projects in one install, in both database modes: a project is made, runs as a server of its own with a
//! database of its own, is reached through `/p/<name>`, keeps a member's role inside it, survives a restart, and is
//! deleted with its data (and, in postgres mode, its database). Then a project's realtime through `/p/<name>`, a
//! member's role per project, a domain and a port of its own, and a move by export and import.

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
        assert_eq!(s, 200, "{}{at} {q}: {v}", self.base);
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

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(base: &str, at: &str, key: &str) -> Result<Ws, String> {
    let url = format!("{}{at}/realtime/v1/websocket?apikey={key}&vsn=1.0.0", base.replacen("http://", "ws://", 1));
    tokio_tungstenite::connect_async(url).await.map(|(s, _)| s).map_err(|e| e.to_string())
}

/// A folder with supabase-js installed (`FORKBASE_TEST_SUPABASE_JS`, else installed once into
/// `~/.cache/forkbase-test/supabase-js` with npm). None, said so, when node or npm isn't there.
fn supabase_js() -> Option<std::path::PathBuf> {
    let node = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !node {
        skip("node is not installed (supabase-js)");
        return None;
    }
    let dir = match std::env::var_os("FORKBASE_TEST_SUPABASE_JS") {
        Some(d) => std::path::PathBuf::from(d),
        None => std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/forkbase-test/supabase-js"),
    };
    if !dir.join("node_modules/@supabase/supabase-js/package.json").is_file() {
        std::fs::create_dir_all(&dir).unwrap();
        let ok = std::process::Command::new("npm")
            .args(["install", "--no-audit", "--no-fund", "--silent", "--prefix"])
            .arg(&dir)
            .arg("@supabase/supabase-js@2")
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            skip("supabase-js could not be installed with npm");
            return None;
        }
    }
    Some(dir)
}

/// supabase-js, as an app uses it, against a project at `url`: `service` subscribes to inserts into `items`, two
/// clients on the project's `anon` key join a broadcast room; once all are subscribed `insert` runs, and one client
/// sends a broadcast the other must see. Answers what arrived.
async fn supabase_js_realtime(dir: &std::path::Path, url: &str, service: &str, anon: &str, insert: impl std::future::Future<Output = ()>) -> Value {
    use tokio::io::{AsyncBufReadExt, BufReader};
    const SCRIPT: &str = r#"
import { createClient } from "@supabase/supabase-js";
const [url, service, anon] = process.argv.slice(2);
const out = (o) => console.log(JSON.stringify(o));
// (supabase-js 2.120 asks for protocol 2.0.0 unless told; Forkbase speaks 1.0.0)
const opts = { auth: { persistSession: false, autoRefreshToken: false }, realtime: { vsn: "1.0.0" } };
const sb = createClient(url, service, opts), a = createClient(url, anon, opts), b = createClient(url, anon, opts);
const timer = setTimeout(() => { out({ error: "timeout", got }); process.exit(2); }, 30000);
const got = {};
const done = () => { if (got.change && got.broadcast) { clearTimeout(timer); out({ got }); process.exit(0); } };
const items = sb.channel("items").on("postgres_changes", { event: "INSERT", schema: "public", table: "items" }, (p) => { got.change = p.new; done(); });
const ra = a.channel("room", { config: { broadcast: { self: false } } });
const rb = b.channel("room", { config: { broadcast: { self: false } } }).on("broadcast", { event: "cursor" }, (p) => { got.broadcast = p.payload; done(); });
const sub = (c) => new Promise((ok, no) => c.subscribe((s, err) => {
  if (s === "SUBSCRIBED") ok();
  else if (s !== "SUBSCRIBED" && s !== "JOINING") no(new Error(`${s}: ${err?.message ?? ""}`));
}));
try { await Promise.all([sub(items), sub(ra), sub(rb)]); } catch (e) { out({ error: String(e) }); process.exit(3); }
out({ ready: true });
await ra.send({ type: "broadcast", event: "cursor", payload: { x: 3 } });
"#;
    let script = dir.join(format!("realtime-{}.mjs", std::process::id()));
    std::fs::write(&script, SCRIPT).unwrap();
    let mut child = tokio::process::Command::new("node")
        .arg(&script)
        .args([url, service, anon])
        .current_dir(dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut insert = Some(Box::pin(insert));
    let out = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(l) = lines.next_line().await.unwrap() {
            let v: Value = serde_json::from_str(&l).unwrap_or(Value::String(l));
            if v["ready"] == true {
                if let Some(i) = insert.take() {
                    i.await;
                }
                continue;
            }
            return v;
        }
        Value::Null
    })
    .await
    .expect("supabase-js took over a minute");
    let _ = child.wait().await;
    let _ = std::fs::remove_file(&script);
    out
}

async fn users(t: &T, at: &str) -> Vec<(String, String)> {
    let (s, v) = t.svc(M::GET, &format!("{at}/auth/v1/admin/users"), None).await;
    assert_eq!(s, 200, "{v}");
    let mut u: Vec<(String, String)> =
        v["users"].as_array().unwrap().iter().map(|u| (u["id"].as_str().unwrap().to_string(), u["email"].as_str().unwrap_or_default().to_string())).collect();
    u.sort();
    u
}

async fn object(t: &T, at: &str, path: &str) -> (u16, Vec<u8>) {
    let res = t.http.get(format!("{}{at}/storage/v1/object/{path}", t.base)).header("apikey", &t.service).bearer_auth(&t.service).send().await.unwrap();
    (res.status().as_u16(), res.bytes().await.unwrap().to_vec())
}

async fn more(mode: DbMode) {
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
    let Some(js) = supabase_js() else { return };
    let data = temp_dir("projects-more");
    let bin = env!("CARGO_BIN_EXE_forkbase");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_BIN", bin)]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    // two projects: `a` and `b`
    let a = format!("pa-{nanos:x}");
    let b = format!("pb-{nanos:x}");
    let (at_a, at_b) = (format!("/p/{a}"), format!("/p/{b}"));
    for n in [&a, &b] {
        let (s, v) = t.svc(M::POST, "/platform/v1/projects", Some(json!({ "name": n }))).await;
        assert_eq!(s, 201, "{v}");
    }
    for (n, at) in [(&a, &at_a), (&b, &at_b)] {
        t.running(n).await;
        assert_eq!(t.sql(at, "create table items (id int primary key, label text)").await.0, 200);
    }
    let keys = |at: String| {
        let t = &t;
        async move {
            let (_, own) = t.svc(M::GET, &format!("{at}/platform/v1/project"), None).await;
            (own["keys"]["anon"].as_str().unwrap().to_string(), own["keys"]["service_role"].as_str().unwrap().to_string())
        }
    };
    let (anon_a, service_a) = keys(at_a.clone()).await;
    let (anon_b, _) = keys(at_b.clone()).await;
    assert_ne!(anon_a, anon_b, "each project has its own keys");

    // ---- realtime through /p/<name>: supabase-js on the second project ----
    let (s, v) = t.svc(M::POST, &format!("{at_b}/realtime/v1/tables"), Some(json!({"table": "items"}))).await;
    assert_eq!(s, 201, "{v}");
    let url_b = format!("{}{at_b}", t.base);
    let got = supabase_js_realtime(&js, &url_b, &t.service, &anon_b, async {
        let (s, v) = t.svc(M::POST, &format!("{at_b}/rest/v1/items"), Some(json!({"id": 1, "label": "live"}))).await;
        assert_eq!(s, 201, "{v}");
    })
    .await;
    assert_eq!(got["got"]["change"]["label"], "live", "supabase-js saw the insert in {b}: {got}");
    assert_eq!(got["got"]["broadcast"]["x"], 3, "supabase-js clients on {b}'s anon key broadcast: {got}");
    // and the socket itself: the right project's keys only
    assert!(ws(&t.base, &at_b, &anon_b).await.is_ok(), "the project's anon key");
    assert!(ws(&t.base, &at_b, "not-a-key").await.is_err(), "a wrong key opens no socket");
    assert!(ws(&t.base, &at_b, &r.keys.anon).await.is_err(), "the host's anon key is not the project's");
    assert!(ws(&t.base, &at_b, &anon_a).await.is_err(), "another project's anon key is not this one's");

    // ---- a member's role per project: access to `a` only ----
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(json!({"email": "pv@example.com", "role": "viewer"}))).await;
    assert_eq!(s, 201, "{v}");
    let (id, member) = (v["id"].as_str().unwrap().to_string(), v["key"].as_str().unwrap().to_string());
    let sql = |q: &str| Some(json!({ "query": q }));
    assert_eq!(t.call(M::POST, &format!("{at_a}/platform/v1/sql"), &member, sql("select 1")).await.0, 403, "a viewer runs no SQL");
    let roles = format!("/platform/v1/members/{id}/projects");
    assert_eq!(t.svc(M::PUT, &roles, Some(json!({"projects": {"main": "admin"}}))).await.0, 400);
    assert_eq!(t.svc(M::PUT, &roles, Some(json!({"projects": {(a.clone()): "owner"}}))).await.0, 400);
    assert_eq!(t.call(M::PUT, &roles, &member, Some(json!({"projects": {(a.clone()): "admin"}}))).await.0, 403, "not their own");
    let (s, v) = t.svc(M::PUT, &roles, Some(json!({"projects": {(a.clone()): "admin", (b.clone()): "none"}}))).await;
    assert_eq!((s, &v["projects"][&a], &v["projects"][&b]), (200, &json!("admin"), &json!("none")), "{v}");
    let (s, v) = t.call(M::POST, &format!("{at_a}/platform/v1/sql"), &member, sql("select count(*) from items")).await;
    assert_eq!(s, 200, "an admin in {a}: {v}");
    assert_eq!(t.call(M::POST, "/platform/v1/sql", &member, sql("select 1")).await.0, 403, "still a viewer on main");
    for path in ["/platform/v1/project", "/rest/v1/items", "/auth/v1/admin/users", "/storage/v1/bucket"] {
        let (s, v) = t.call(M::GET, &format!("{at_b}{path}"), &member, None).await;
        assert_eq!(s, 403, "no access to {b}{path}: {v}");
    }
    let (s, v) = t.call(M::POST, &format!("{at_b}/platform/v1/sql"), &member, sql("select * from items")).await;
    assert_eq!(s, 403, "no reading {b} by SQL: {v}");
    assert_eq!(t.call(M::GET, &format!("{at_a}/rest/v1/items"), &member, None).await.0, 200, "{a} opens");
    let (s, me) = t.call(M::GET, "/platform/v1/me", &member, None).await;
    assert_eq!((s, &me["projects"][&a], &me["projects"][&b]), (200, &json!("admin"), &json!("none")), "{me}");
    let (_, v) = t.call(M::GET, "/platform/v1/projects", &member, None).await;
    let listed: Vec<&str> = v["projects"].as_array().unwrap().iter().filter_map(|p| p["name"].as_str()).collect();
    assert!(listed.contains(&a.as_str()) && !listed.contains(&b.as_str()), "a project they can't open isn't listed: {listed:?}");
    assert_eq!(t.call(M::GET, "/platform/v1/project", &member, None).await.0, 200, "main still opens");
    assert_eq!(t.svc(M::PUT, &roles, Some(json!({"projects": {}}))).await.0, 200);
    assert_eq!(t.call(M::GET, &format!("{at_b}/platform/v1/project"), &member, None).await.0, 200, "back to their own role");

    // ---- a domain of its own ----
    let host = format!("{a}.example.test");
    let patch = format!("/platform/v1/projects/{a}");
    assert_eq!(t.svc(M::PATCH, &patch, Some(json!({"domain": "not a domain"}))).await.0, 400);
    assert_eq!(t.call(M::PATCH, &patch, &member, Some(json!({"domain": host}))).await.0, 403);
    let (s, v) = t.svc(M::PATCH, &patch, Some(json!({"domain": host}))).await;
    assert_eq!((s, v["domain"].as_str(), v["url"].as_str()), (200, Some(host.as_str()), Some(format!("http://{host}").as_str())), "{v}");
    t.running(&a).await;
    assert_eq!(t.sql(&at_a, "insert into items values (1, 'one'), (2, 'two')").await.0, 200);
    assert_eq!(t.sql(&at_a, "grant select on items to anon").await.0, 200);
    let by_host = |path: &str, key: &str| t.http.get(format!("{}{path}", t.base)).header("host", format!("{host}:443")).header("apikey", key).bearer_auth(key);
    let res = by_host("/rest/v1/items?select=id&order=id", &anon_a).send().await.unwrap();
    let st = res.status().as_u16();
    let v: Value = res.json().await.unwrap();
    assert_eq!(st, 200, "{v}");
    assert_eq!(v, json!([{"id": 1}, {"id": 2}]), "{a}'s own table, by its host name, with its own anon key");
    let res = by_host("/rest/v1/items", &t.service).send().await.unwrap();
    assert_eq!(res.json::<Value>().await.unwrap().as_array().map(Vec::len), Some(2), "the host's service key works there too");
    assert_eq!(t.call(M::GET, "/rest/v1/items", &t.service, None).await.0, 404, "the main server's own routes are unchanged");
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/projects/{b}"), Some(json!({"domain": host}))).await.0, 409, "one project per domain");

    // ---- a port of its own ----
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(t.svc(M::PATCH, &patch, Some(json!({"listen": r.addr.to_string()}))).await.0, 409, "the main server's port");
    let (s, v) = t.svc(M::PATCH, &patch, Some(json!({"listen": port.to_string()}))).await;
    assert_eq!((s, v["listen"].as_str()), (200, Some(format!("127.0.0.1:{port}").as_str())), "a bare port, on the main server's address: {v}");
    assert_eq!(v["domain"].as_str(), Some(host.as_str()), "the domain stays: {v}");
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/projects/{b}"), Some(json!({"listen": port}))).await.0, 409, "one project per port");
    t.running(&a).await;
    let direct = T { base: format!("http://127.0.0.1:{port}"), http: reqwest::Client::new(), service: service_a.clone() };
    assert_eq!(direct.count("", "select count(*) from items").await, 2, "the project answers on its own port with its own key");
    assert_eq!(t.count(&at_a, "select count(*) from items").await, 2, "and through /p/<name> still");
    let (s, v) = t.svc(M::PATCH, &patch, Some(json!({"listen": null, "domain": null}))).await;
    assert_eq!((s, &v["listen"], &v["domain"]), (200, &Value::Null, &Value::Null), "{v}");
    t.running(&a).await;
    assert!(reqwest::get(format!("http://127.0.0.1:{port}/health")).await.is_err(), "the port is closed again");
    let res = by_host("/rest/v1/items", &t.service).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 404, "the host name is the main server's again");

    // ---- moved: exported and imported under another name, then compared ----
    let (s, v) = t.svc(M::POST, &format!("{at_a}/storage/v1/bucket"), Some(json!({"id": "docs", "name": "docs"}))).await;
    assert_eq!(s, 200, "{v}");
    let blob: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let res = t.http.post(format!("{}{at_a}/storage/v1/object/docs/q1/report.bin", t.base)).header("apikey", &t.service).bearer_auth(&t.service).header("content-type", "application/octet-stream").body(blob.clone()).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200, "{}", res.text().await.unwrap());
    let (s, v) = t.svc(M::POST, &format!("{at_a}/auth/v1/admin/users"), Some(json!({"email": "ann@example.com", "password": "ann's password", "email_confirm": true}))).await;
    assert_eq!(s, 201, "{v}");
    let export = format!("/platform/v1/projects/{a}/export");
    assert_eq!(t.svc(M::PUT, &roles, Some(json!({"projects": {(a.clone()): "admin"}}))).await.0, 200);
    assert_eq!(t.call(M::GET, &export, &member, None).await.0, 403, "an archive holds keys: admins of the install only");
    let res = t.http.get(format!("{}{export}", t.base)).header("apikey", &t.service).bearer_auth(&t.service).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let archive = res.bytes().await.unwrap();
    assert!(archive.len() > 1000 && archive[..2] == [0x1f, 0x8b], "a gzip file: {} bytes", archive.len());
    t.running(&a).await;
    assert_eq!(t.count(&at_a, "select count(*) from items").await, 2, "the project runs on after an export");
    let import = |q: String, key: &str, body: Vec<u8>| t.http.post(format!("{}/platform/v1/projects/import{q}", t.base)).header("apikey", key).bearer_auth(key).body(body);
    assert_eq!(import(String::new(), &t.service, archive.to_vec()).send().await.unwrap().status().as_u16(), 409, "its name is taken here");
    assert_eq!(import(String::new(), &t.service, b"not an archive".to_vec()).send().await.unwrap().status().as_u16(), 400);
    // (refused before the body is read, so the server drops that connection: a small body, on a client of its own)
    let res = reqwest::Client::new().post(format!("{}/platform/v1/projects/import", t.base)).header("apikey", &member).bearer_auth(&member).body(archive[..64].to_vec()).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 403, "admins of the install only");
    let moved = format!("{a}-m");
    let at_m = format!("/p/{moved}");
    let res = import(format!("?name={moved}"), &t.service, archive.to_vec()).send().await.unwrap();
    let st = res.status().as_u16();
    let v: Value = res.json().await.unwrap();
    assert_eq!((st, v["name"].as_str(), v["database"].as_str()), (201, Some(moved.as_str()), Some(mode.as_str())), "{v}");
    t.running(&moved).await;
    // the same tables, rows, storage objects and auth users
    let rows = |at: String| {
        let t = &t;
        async move {
            let (s, v) = t.call(M::GET, &format!("{at}/rest/v1/items?order=id"), &t.service, None).await;
            assert_eq!(s, 200, "{v}");
            v
        }
    };
    assert_eq!(rows(at_m.clone()).await, rows(at_a.clone()).await, "its rows came with it");
    assert_eq!(rows(at_m.clone()).await, json!([{"id": 1, "label": "one"}, {"id": 2, "label": "two"}]));
    let tables = "select table_name from information_schema.tables where table_schema = 'public' order by 1";
    assert_eq!(t.sql(&at_m, tables).await.1["results"][0]["rows"], t.sql(&at_a, tables).await.1["results"][0]["rows"], "the same tables");
    let (s, bytes) = object(&t, &at_m, "docs/q1/report.bin").await;
    assert_eq!((s, bytes.len()), (200, blob.len()));
    assert!(bytes == blob, "the storage object came with it, byte for byte");
    assert_eq!(object(&t, &at_m, "docs/q1/report.bin").await, object(&t, &at_a, "docs/q1/report.bin").await);
    let ua = users(&t, &at_a).await;
    assert!(ua.iter().any(|u| u.1 == "ann@example.com"), "{ua:?}");
    assert_eq!(users(&t, &at_m).await, ua, "the same auth users, ids and all");
    let (anon_m, _) = keys(at_m.clone()).await;
    assert_ne!(anon_m, anon_a, "keys name the project's URL: a new URL, new keys");
    let (s, v) = t.call(M::POST, &format!("{at_m}/auth/v1/token?grant_type=password"), &anon_m, Some(json!({"email": "ann@example.com", "password": "ann's password"}))).await;
    assert_eq!((s, v["user"]["email"].as_str()), (200, Some("ann@example.com")), "her password came with her: {v}");
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/projects/{moved}"), None).await.0, 204);
    if mode == DbMode::Postgres {
        let db = format!("fb_{}", moved.replace('-', "_"));
        assert_eq!(t.count("", &format!("select count(*) from pg_database where datname = '{db}'")).await, 0);
    }
    for n in [&a, &b] {
        assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/projects/{n}"), None).await.0, 204);
    }
    let (_, v) = t.svc(M::GET, &roles, None).await;
    assert_eq!(v["projects"], json!({}), "a deleted project's roles go with it: {v}");
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_more_on_postgres() {
    more(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_more_on_chronos() {
    more(DbMode::Chronos).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_on_chronos() {
    flow(DbMode::Chronos).await;
}
