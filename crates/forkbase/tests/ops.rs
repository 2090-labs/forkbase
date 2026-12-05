//! The dashboard's operations pages end to end, in both database modes: the database's objects, how to connect
//! (with no secret in it), backups (checkpoints, restore and engine backups in chronos mode; a `pg_dump` download in
//! postgres mode), the realtime inspector, and the team: members with roles, what each role may do, the service key
//! kept from members below admin, who decided a run, the audit log, and keys taken back.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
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
        assert_eq!(s, 200, "{q}: {v}");
        v
    }
    async fn count(&self, q: &str) -> i64 {
        let v = self.sql(q).await;
        let rows = &v["results"][0]["rows"];
        let first = &rows[0];
        let n = first.as_object().and_then(|o| o.values().next().cloned()).or_else(|| first.get(0).cloned()).unwrap_or(Value::Null);
        n.as_i64().or_else(|| n.as_str().and_then(|s| s.parse().ok())).unwrap_or_else(|| panic!("{q}: {v}"))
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
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return;
    }
    let data = temp_dir("ops");
    let cfg = config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()));
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let anon = r.keys.anon.clone();

    t.sql(
        "create table public.teams (id int primary key, name text not null); \
         create table public.players (id int primary key, team int not null references public.teams(id), name text not null); \
         create index players_name on public.players (name); \
         create view public.rosters as select t.name as team, p.name from public.players p join public.teams t on t.id = p.team; \
         insert into public.teams values (1, 'red'); insert into public.players values (1, 1, 'ana'), (2, 1, 'bo')",
    )
    .await;

    // ---- the database's objects ----
    assert_eq!(t.call(M::GET, "/platform/v1/database", &anon, None).await.0, 403);
    let (s, d) = t.svc(M::GET, "/platform/v1/database?schema=public", None).await;
    assert_eq!(s, 200, "{d}");
    assert_eq!(d["schema"], "public");
    for k in ["indexes", "views", "functions", "triggers", "enums", "roles"] {
        assert!(d[k].is_array(), "{k}: {}", d[k]);
    }
    assert!(d["schemas"].as_array().unwrap().iter().any(|s| s == "public" || s["name"] == "public"), "{}", d["schemas"]);
    let names = |k: &str| d[k].as_array().unwrap().iter().filter_map(|x| x["name"].as_str().map(String::from)).collect::<Vec<_>>();
    assert!(names("indexes").iter().any(|n| n == "players_name"), "{}", d["indexes"]);
    assert!(names("views").iter().any(|n| n == "rosters"), "{}", d["views"]);

    // ---- how to connect: never a secret ----
    let (s, c) = t.svc(M::GET, "/platform/v1/connection", None).await;
    assert_eq!(s, 200, "{c}");
    assert_eq!(c["mode"], mode.as_str());
    let text = c.to_string();
    assert!(!text.contains(&t.service) && !text.contains(&anon), "{text}");
    let url = c["database"]["url"].as_str().unwrap();
    if mode == DbMode::Chronos {
        assert!(url.contains("ENGINE_TOKEN"), "{url}");
    }

    // ---- backups ----
    let (s, b) = t.svc(M::GET, "/platform/v1/backups", None).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["mode"], mode.as_str(), "{b}");
    match mode {
        DbMode::Chronos => {
            let (s, cp) = t.svc(M::POST, "/platform/v1/backups/checkpoints", Some(json!({"name": "before-bo-leaves"}))).await;
            assert_eq!(s, 201, "{cp}");
            t.sql("delete from public.players where id = 2").await;
            assert_eq!(t.count("select count(*) from public.players").await, 1);
            // a restore needs confirm: true
            assert_eq!(t.svc(M::POST, "/platform/v1/backups/restore", Some(json!({"checkpoint": "before-bo-leaves"}))).await.0, 400);
            let (s, rs) = t.svc(M::POST, "/platform/v1/backups/restore", Some(json!({"checkpoint": "before-bo-leaves", "confirm": true}))).await;
            assert_eq!(s, 200, "{rs}");
            assert_eq!(t.count("select count(*) from public.players").await, 2, "bo is back");
            let (_, b) = t.svc(M::GET, "/platform/v1/backups", None).await;
            assert!(b["checkpoints"].as_array().unwrap().iter().any(|c| c["name"] == "before-bo-leaves"), "{b}");
            // a backup of the engine's folder, while it serves
            let (s, bk) = t.svc(M::POST, "/platform/v1/backups", None).await;
            assert_eq!(s, 201, "{bk}");
            let name = bk["name"].as_str().unwrap();
            assert!(data.join("backups").join(name).is_dir(), "{bk}");
            assert!(bk["files"].as_u64().unwrap_or(0) > 0, "{bk}");
            let (_, b) = t.svc(M::GET, "/platform/v1/backups", None).await;
            assert!(b["backups"].as_array().unwrap().iter().any(|x| x["name"] == name), "{b}");
            // deleted: only a listed backup, never a path out of backups/
            assert_eq!(t.svc(M::DELETE, "/platform/v1/backups/%2e%2e", None).await.0, 404);
            assert_eq!(t.svc(M::DELETE, "/platform/v1/backups/nope", None).await.0, 404);
            assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/backups/{name}"), None).await.0, 204);
            assert!(!data.join("backups").join(name).exists());
            assert!(data.join("chronos").is_dir(), "the engine's folder stays");
            // a dump is postgres mode's
            assert_eq!(t.svc(M::GET, "/platform/v1/backups/dump", None).await.0, 409);
        }
        DbMode::Postgres => {
            // a pg_dump backup when the tools are here (see ops_more), said plainly when not
            let tools = b["pg_dump"]["path"].is_string();
            let (s, bk) = t.svc(M::POST, "/platform/v1/backups", None).await;
            assert_eq!(s, if tools { 201 } else { 501 }, "{bk}");
            if tools {
                assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/backups/{}", bk["name"].as_str().unwrap()), None).await.0, 204);
            }
            assert_eq!(t.svc(M::POST, "/platform/v1/backups/restore", Some(json!({"at": "1 minute ago", "confirm": true}))).await.0, 409);
            let res = t.http.get(format!("{}/platform/v1/backups/dump", t.base)).header("apikey", &t.service).bearer_auth(&t.service).send().await.unwrap();
            match res.status().as_u16() {
                200 => {
                    let body = res.bytes().await.unwrap();
                    assert!(body.starts_with(b"PGDMP"), "a custom-format dump");
                }
                501 => assert!(b["pg_dump"]["error"].is_string(), "{b}"),
                s => panic!("dump: {s} {}", res.text().await.unwrap()),
            }
        }
    }

    // ---- the realtime inspector ----
    assert_eq!(t.call(M::GET, "/realtime/v1/inspect", &anon, None).await.0, 403);
    let (s, rt) = t.svc(M::GET, "/realtime/v1/inspect", None).await;
    assert_eq!(s, 200, "{rt}");
    for k in ["sockets", "channels", "tables", "recent"] {
        assert!(rt[k].is_array(), "{k}: {rt}");
    }
    assert!(rt["heard"].is_u64(), "{rt}");

    // ---- the team ----
    let add = |email: &str, role: &str| json!({ "email": email, "role": role });
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(add("vi@example.com", "viewer"))).await;
    assert_eq!(s, 201, "{v}");
    let viewer = v["key"].as_str().unwrap().to_string();
    assert!(viewer.starts_with("fbtm_"), "{v}");
    assert_eq!(t.svc(M::POST, "/platform/v1/members", Some(add("vi@example.com", "admin"))).await.0, 409);
    let (_, o) = t.svc(M::POST, "/platform/v1/members", Some(add("op@example.com", "operator"))).await;
    let operator = o["key"].as_str().unwrap().to_string();
    let op_id = o["id"].as_str().unwrap().to_string();
    let (_, a) = t.svc(M::POST, "/platform/v1/members", Some(add("ad@example.com", "admin"))).await;
    let admin = a["key"].as_str().unwrap().to_string();
    let admin_id = a["id"].as_str().unwrap().to_string();
    let (_, list) = t.svc(M::GET, "/platform/v1/members", None).await;
    assert_eq!(list["members"].as_array().unwrap().len(), 3, "{list}");
    assert!(!list.to_string().contains("fbtm_"), "no key in the list: {list}");

    // who is calling
    let (s, me) = t.call(M::GET, "/platform/v1/me", &viewer, None).await;
    assert_eq!((s, me["kind"].as_str(), me["role"].as_str(), me["email"].as_str()), (200, Some("member"), Some("viewer"), Some("vi@example.com")), "{me}");
    let (_, me) = t.svc(M::GET, "/platform/v1/me", None).await;
    assert_eq!(me["kind"], "service");

    // a viewer reads, and changes nothing; the service key isn't theirs to see
    let (s, p) = t.call(M::GET, "/platform/v1/project", &viewer, None).await;
    assert_eq!(s, 200, "{p}");
    assert!(p["keys"]["service_role"].is_null(), "{p}");
    assert_eq!(p["me"]["role"], "viewer", "{p}");
    assert_eq!(t.call(M::GET, "/platform/v1/tables", &viewer, None).await.0, 200);
    assert_eq!(t.call(M::GET, "/rest/v1/players?select=*", &viewer, None).await.0, 200);
    assert_eq!(t.call(M::POST, "/platform/v1/sql", &viewer, Some(json!({"query": "select 1"}))).await.0, 403);
    assert_eq!(t.call(M::GET, "/platform/v1/members", &viewer, None).await.0, 403);
    assert_eq!(t.call(M::POST, "/rest/v1/teams", &viewer, Some(json!({"id": 2, "name": "blue"}))).await.0, 403);
    // an admin sees it
    let (_, p) = t.call(M::GET, "/platform/v1/project", &admin, None).await;
    assert_eq!(p["keys"]["service_role"], t.service.as_str());
    assert_eq!(t.call(M::POST, "/platform/v1/sql", &admin, Some(json!({"query": "select 1"}))).await.0, 200);

    // a run held for a person: a viewer can't decide it, an operator can, and the run names them
    let (s, ag) = t.svc(M::POST, "/agents/v1/agents", Some(json!({"name": "cleaner"}))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();
    let (s, run) = t.call(M::POST, "/agents/v1/runs", &cba, Some(json!({"intent": "remove bo"}))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let cbr = run["token"].as_str().unwrap().to_string();
    let (s, q) = t.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), &cbr, Some(json!({"sql": "delete from players where id = $1", "params": [2]}))).await;
    assert_eq!(s, 200, "{q}");
    let (s, pr) = t.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), &cbr, None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    assert_eq!(t.call(M::POST, &format!("/agents/v1/runs/{id}/approve"), &viewer, None).await.0, 403);
    // a viewer may try a policy against it
    let (s, ck) = t.call(M::POST, "/agents/v1/policies/check", &viewer, Some(json!({"run": id, "policy": {"max_rows": 10}}))).await;
    assert_ne!(s, 403, "{ck}");
    // a client can't name itself a member
    let forged = t
        .http
        .post(format!("{}/agents/v1/runs/{id}/approve", t.base))
        .header("apikey", &viewer)
        .bearer_auth(&viewer)
        .header(fb_core::MEMBER_HEADER, json!({"id": "x", "email": "boss@example.com", "role": "admin"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status().as_u16(), 403);
    let (s, ap) = t.call(M::POST, &format!("/agents/v1/runs/{id}/approve"), &operator, None).await;
    assert_eq!((s, ap["status"].as_str()), (200, Some("merged")), "{ap}");
    let (_, got) = t.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
    assert_eq!(got["decided_by"], "op@example.com", "{got}");
    // an operator still can't change the team or run SQL
    assert_eq!(t.call(M::POST, "/platform/v1/members", &operator, Some(add("x@example.com", "admin"))).await.0, 403);
    assert_eq!(t.call(M::POST, "/platform/v1/sql", &operator, Some(json!({"query": "select 1"}))).await.0, 403);

    // an admin can't lower or remove themself
    assert_eq!(t.call(M::PATCH, &format!("/platform/v1/members/{admin_id}"), &admin, Some(json!({"role": "viewer"}))).await.0, 400);
    assert_eq!(t.call(M::DELETE, &format!("/platform/v1/members/{admin_id}"), &admin, None).await.0, 400);

    // the audit log: who did what, refusals included
    let (s, log) = t.svc(M::GET, "/platform/v1/audit?limit=200", None).await;
    assert_eq!(s, 200, "{log}");
    let entries = log["entries"].as_array().unwrap();
    let has = |actor: &str, path: &str, status: u16| {
        entries.iter().any(|e| e["actor"] == actor && e["path"].as_str().is_some_and(|p| p.ends_with(path)) && e["status"] == status)
    };
    assert!(has("op@example.com", &format!("/runs/{id}/approve"), 200), "{log}");
    assert!(has("vi@example.com", &format!("/runs/{id}/approve"), 403), "{log}");
    assert!(has("vi@example.com", "/platform/v1/sql", 403), "{log}");
    assert!(has("service key", "/platform/v1/members", 201), "{log}");
    let (_, mine) = t.svc(M::GET, "/platform/v1/audit?actor=op@example.com", None).await;
    assert!(mine["entries"].as_array().unwrap().iter().all(|e| e["actor"] == "op@example.com"), "{mine}");
    assert_eq!(t.call(M::GET, "/platform/v1/audit", &viewer, None).await.0, 200, "the log is readable by every member");

    // keys taken back: a new key ends the old one, turning off ends it, and so does removing
    let (s, nk) = t.call(M::POST, &format!("/platform/v1/members/{op_id}/key"), &admin, None).await;
    assert_eq!(s, 200, "{nk}");
    let operator2 = nk["key"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::GET, "/platform/v1/me", &operator, None).await.0, 401);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &operator2, None).await.0, 200);
    assert_eq!(t.call(M::PATCH, &format!("/platform/v1/members/{op_id}"), &admin, Some(json!({"disabled": true}))).await.0, 200);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &operator2, None).await.0, 401);
    assert_eq!(t.call(M::PATCH, &format!("/platform/v1/members/{op_id}"), &admin, Some(json!({"disabled": false}))).await.0, 200);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &operator2, None).await.0, 200);
    let vi_id = list["members"].as_array().unwrap().iter().find(|m| m["email"] == "vi@example.com").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::DELETE, &format!("/platform/v1/members/{vi_id}"), &admin, None).await.0, 204);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &viewer, None).await.0, 401);
    assert_eq!(t.call(M::GET, "/platform/v1/me", "fbtm_nope", None).await.0, 401);

    // ---- signing in with an email and a password ----
    let (s, k) = t.call(M::GET, "/platform/v1/login", "", None).await;
    assert_eq!((s, k["password"].as_bool()), (200, Some(false)), "{k}");
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(json!({"email": "Owner@Example.com", "role": "admin", "password": "short"}))).await;
    assert_eq!(s, 400, "a short password is refused: {v}");
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(json!({"email": "Owner@Example.com", "role": "admin", "password": "correct horse battery"}))).await;
    assert_eq!((s, v["password"].as_bool()), (201, Some(true)), "{v}");
    assert!(!v.to_string().contains("correct horse"), "the password never comes back: {v}");
    let owner_id = v["id"].as_str().unwrap().to_string();
    let (_, k) = t.call(M::GET, "/platform/v1/login", "", None).await;
    assert_eq!(k["password"], true, "{k}");
    let login = |email: &str, pw: &str| json!({"email": email, "password": pw});
    let (s, bad) = t.call(M::POST, "/platform/v1/login", "", Some(login("owner@example.com", "wrong password"))).await;
    assert_eq!(s, 400, "{bad}");
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("nobody@example.com", "correct horse battery"))).await.0, 400);
    let (s, l) = t.call(M::POST, "/platform/v1/login", "", Some(login(" OWNER@example.com ", "correct horse battery"))).await;
    assert_eq!((s, l["member"]["role"].as_str()), (200, Some("admin")), "{l}");
    let session = l["token"].as_str().unwrap().to_string();
    assert!(session.starts_with("fbts_"), "{l}");
    // a session works like an admin's key, service key included
    let (s, me) = t.call(M::GET, "/platform/v1/me", &session, None).await;
    assert_eq!((s, me["email"].as_str()), (200, Some("owner@example.com")), "{me}");
    let (_, p) = t.call(M::GET, "/platform/v1/project", &session, None).await;
    assert_eq!(p["keys"]["service_role"], t.service.as_str());
    let (_, list) = t.svc(M::GET, "/platform/v1/members", None).await;
    assert!(list["members"].as_array().unwrap().iter().any(|m| m["id"] == owner_id.as_str() && m["password"] == true), "{list}");
    // signing out ends it
    assert_eq!(t.call(M::POST, "/platform/v1/logout", &session, None).await.0, 204);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &session, None).await.0, 401);
    // a new password ends every sign-in, and the old password stops working
    let (_, l) = t.call(M::POST, "/platform/v1/login", "", Some(login("owner@example.com", "correct horse battery"))).await;
    let session = l["token"].as_str().unwrap().to_string();
    assert_eq!(t.svc(M::PUT, &format!("/platform/v1/members/{owner_id}/password"), Some(json!({"password": "a newer password"}))).await.0, 204);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &session, None).await.0, 401);
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("owner@example.com", "correct horse battery"))).await.0, 400);
    let (s, l) = t.call(M::POST, "/platform/v1/login", "", Some(login("owner@example.com", "a newer password"))).await;
    assert_eq!(s, 200, "{l}");
    let session = l["token"].as_str().unwrap().to_string();
    // turning someone off ends their sign-in and refuses their password
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/members/{owner_id}"), Some(json!({"disabled": true}))).await.0, 200);
    assert_eq!(t.call(M::GET, "/platform/v1/me", &session, None).await.0, 401);
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("owner@example.com", "a newer password"))).await.0, 400);
    // too many wrong passwords lock the address for a while
    let (_, v) = t.svc(M::POST, "/platform/v1/members", Some(json!({"email": "lock@example.com", "role": "viewer", "password": "the real one"}))).await;
    assert_eq!(v["password"], true, "{v}");
    for _ in 0..10 {
        assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("lock@example.com", "guess guess"))).await.0, 400);
    }
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("lock@example.com", "the real one"))).await.0, 429);

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_on_chronos() {
    flow(DbMode::Chronos).await;
}

/// The dashboard's first sign-in made at start: from `forkbase init`'s file (a hash) and from FORKBASE_OWNER_*
/// variables; a restart with another password leaves the one in force alone.
async fn first_owner(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return;
    }
    let data = temp_dir("owner");
    std::fs::create_dir_all(&data).unwrap();
    let hash = fb_auth::hash_password("battery staple".into()).await.unwrap();
    let pending = data.join(forkbase::team::PENDING_OWNER);
    std::fs::write(&pending, json!({ "email": "bo@example.test", "hash": hash }).to_string()).unwrap();
    let vars = [("FORKBASE_OWNER_EMAIL", "Ada@Example.test"), ("FORKBASE_OWNER_PASSWORD", "correct horse")];
    let url = pg.as_ref().map(|p| p.url.clone());
    let r = forkbase::start(config_with(mode, data.clone(), url.clone(), None, &vars)).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    assert!(!pending.exists(), "the file is used once");
    let (_, k) = t.call(M::GET, "/platform/v1/login", "", None).await;
    assert_eq!(k["password"], true, "{k}");
    for (email, pw) in [("ada@example.test", "correct horse"), ("bo@example.test", "battery staple")] {
        let (s, l) = t.call(M::POST, "/platform/v1/login", "", Some(json!({ "email": email, "password": pw }))).await;
        assert_eq!((s, l["member"]["role"].as_str()), (200, Some("admin")), "{email}: {l}");
    }
    r.stop().await;

    // a restart never resets a password
    let vars = [("FORKBASE_OWNER_EMAIL", "ada@example.test"), ("FORKBASE_OWNER_PASSWORD", "another one")];
    let r = forkbase::start(config_with(mode, data.clone(), url, None, &vars)).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let login = |pw: &str| json!({ "email": "ada@example.test", "password": pw });
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("correct horse"))).await.0, 200);
    assert_eq!(t.call(M::POST, "/platform/v1/login", "", Some(login("another one"))).await.0, 400);
    let (_, list) = t.svc(M::GET, "/platform/v1/members", None).await;
    assert_eq!(list["members"].as_array().map(Vec::len), Some(2), "{list}");
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_owner_on_postgres() {
    first_owner(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_owner_on_chronos() {
    first_owner(DbMode::Chronos).await;
}
