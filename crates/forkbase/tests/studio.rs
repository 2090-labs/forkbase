//! The dashboard and what it calls (`/platform/v1`), end to end in both database modes: the project, its tables,
//! SQL as the owner (results per statement, errors with their position, rows capped), the request log, the pages
//! themselves with their headers, who may call any of it, and the run diff views the approvals inbox shows.


use fb_core::DbMode;
use crate::common::*;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
        if let Some(k) = key {
            r = r.header("apikey", k).bearer_auth(k);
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
        self.call(m, path, Some(&self.service.clone()), body).await
    }
    async fn sql(&self, q: &str) -> (u16, Value) {
        self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await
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
    let data = temp_dir("studio");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 2\nmax_deletes = 0\n").unwrap();
    let cfg = config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()));
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let anon = r.keys.anon.clone();

    // only the service key: no key, the anon key, a user's session all get no further
    assert_eq!(t.call(M::GET, "/platform/v1/project", None, None).await.0, 401);
    assert_eq!(t.call(M::GET, "/platform/v1/project", Some(&anon), None).await.0, 403);
    assert_eq!(t.call(M::POST, "/platform/v1/sql", Some(&anon), Some(json!({"query": "select 1"}))).await.0, 403);
    assert_eq!(t.call(M::GET, "/platform/v1/logs", Some(&anon), None).await.0, 403);

    // the project
    let (s, p) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["mode"], mode.as_str(), "{p}");
    assert_eq!(p["keys"]["anon"], anon.as_str());
    assert_eq!(p["database"]["ok"], true, "{p}");
    assert_eq!(p["agents"], true, "{p}");
    assert_eq!(p["counts"]["tables"], 0, "{p}");

    // the settings the server runs with, each with its source; secrets only say whether they are set
    assert_eq!(t.call(M::GET, "/platform/v1/settings", Some(&anon), None).await.0, 403);
    let (s, st) = t.svc(M::GET, "/platform/v1/settings", None).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["mode"], mode.as_str(), "{st}");
    let item = |sec: &str, key: &str| -> Value {
        st["settings"].as_array().unwrap().iter().find(|i| i["section"] == sec && i["key"] == key).cloned().unwrap_or(Value::Null)
    };
    let pool = item("database", "pool_size");
    assert_eq!((&pool["source"], &pool["var"], &pool["value"]), (&json!("env"), &json!("FORKBASE_POOL_SIZE"), &json!(4)), "{st}");
    assert_eq!(item("rest", "max_rows")["source"], "default", "{st}");
    assert_eq!(item("agents", "undo_window")["vars"], json!(["FORKBASE_UNDO_WINDOW"]), "{st}");
    let url = item("database", "url");
    assert_eq!(url["value"], json!({"secret": true, "set": mode == DbMode::Postgres}), "{st}");
    if let Some(pg) = &pg {
        assert!(!st.to_string().contains(&pg.url), "the database URL is never shown");
    }
    assert!(item("auth", "external_url")["value"].as_str().is_some_and(|u| u.starts_with("http://")), "{st}");

    // SQL as the owner: a statement each, in order; the REST schema reloads after
    let (s, q) = t
        .sql(
            "create table public.claims (id text primary key, amount numeric not null, status text not null default 'open'); \
             insert into public.claims (id, amount) values ('c1', 10), ('c2', 20), ('c3', 30); \
             select id, amount from public.claims order by id",
        )
        .await;
    assert_eq!(s, 200, "{q}");
    let res = q["results"].as_array().unwrap();
    assert_eq!(res.len(), 3, "{q}");
    assert_eq!(res[1]["count"], 3, "insert says how many rows: {q}");
    assert_eq!(res[2]["columns"].as_array().unwrap().len(), 2, "{q}");
    assert_eq!(res[2]["rows"], json!([["c1", "10"], ["c2", "20"], ["c3", "30"]]), "{q}");
    assert_eq!(res[2]["truncated"], false);
    let (s, rest) = t.call(M::GET, "/rest/v1/claims?select=id", Some(&t.service.clone()), None).await;
    assert_eq!((s, rest.as_array().map(|a| a.len())), (200, Some(3)), "the new table is served: {rest}");

    // the table editor quotes key values in filters: a key with spaces or quotes matches only itself
    t.sql(r#"insert into public.claims (id, amount) values (' c1', 1), ('"c1"', 2), ('a\b"', 3)"#).await;
    for (key, want) in [(" c1", "1"), ("\"c1\"", "2"), ("c1", "10"), ("a\\b\"", "3")] {
        let q = format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""));
        let url = format!("/rest/v1/claims?select=amount&id=eq.{}", url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>());
        let (s, got) = t.call(M::GET, &url, Some(&t.service.clone()), None).await;
        assert_eq!(s, 200, "{key:?}: {got}");
        assert_eq!(got.as_array().map(|a| a.len()), Some(1), "{key:?} matches one row: {got}");
        assert_eq!(got[0]["amount"].to_string().trim_matches('"'), want, "{key:?}: {got}");
    }
    t.sql(r#"delete from public.claims where id in (' c1', '"c1"', 'a\b"')"#).await;

    // more than 1,000 rows: the first 1,000, said so
    let (s, q) = t.sql("select g from generate_series(1, 1500) g").await;
    assert_eq!(s, 200, "{q}");
    assert_eq!((q["results"][0]["rows"].as_array().unwrap().len(), &q["results"][0]["truncated"]), (1000, &json!(true)));

    // an error: the database's own words, code and position
    let (s, e) = t.sql("select nope from public.claims").await;
    assert_eq!(s, 400, "{e}");
    assert_eq!(e["error"], "sql");
    assert_eq!(e["code"], "42703", "{e}");
    assert!(e["message"].as_str().unwrap().contains("nope"), "{e}");
    assert!(e["position"].as_u64().is_some(), "{e}");
    assert_eq!(t.svc(M::POST, "/platform/v1/sql", Some(json!({"query": "  "}))).await.0, 400);
    // the database itself stops a statement at 60 s, so a slow write never commits after the editor gave up
    let (s, to) = t.sql("show statement_timeout").await;
    assert_eq!(s, 200, "{to}");
    assert_eq!(to["results"][0]["rows"][0][0], "1min", "{to}");
    // an unqualified name is a served table, never one in Forkbase's own `forkbase` schema (the chronos-mode role
    // is named forkbase, so the default "$user", public put it there, out of REST's sight)
    let (s, q) = t.sql("create table items (id int primary key, name text); insert into items values (1, 'a')").await;
    assert_eq!(s, 200, "{q}");
    let (s, w) = t.sql("select table_schema from information_schema.tables where table_name = 'items' and table_schema <> 'memory'").await;
    assert_eq!((s, &w["results"][0]["rows"]), (200, &json!([["public"]])), "{w}");
    let (s, items) = t.call(M::GET, "/rest/v1/items?select=id", Some(&t.service.clone()), None).await;
    assert_eq!((s, items.as_array().map(|a| a.len())), (200, Some(1)), "an unqualified table is served: {items}");
    t.sql("drop table items").await;

    // tables, with columns, the key and foreign keys
    t.sql("create table public.notes (id int primary key, claim text references public.claims(id))").await;
    let (s, tb) = t.svc(M::GET, "/platform/v1/tables", None).await;
    assert_eq!(s, 200, "{tb}");
    let tables = tb["tables"].as_array().unwrap();
    let claims = tables.iter().find(|x| x["name"] == "claims").unwrap_or_else(|| panic!("{tb}"));
    assert_eq!(claims["schema"], "public");
    assert_eq!(claims["pk"], json!(["id"]), "{claims}");
    let cols: Vec<&str> = claims["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(cols, ["id", "amount", "status"]);
    let status = &claims["columns"][2];
    assert_eq!((&status["nullable"], &status["has_default"]), (&json!(false), &json!(true)), "{status}");
    let notes = tables.iter().find(|x| x["name"] == "notes").unwrap();
    assert_eq!(notes["fks"].as_array().unwrap().len(), 1, "{notes}");
    assert!(!tables.iter().any(|x| x["schema"] == "auth" || x["schema"] == "forkbase"), "only the served schemas: {tb}");
    let (_, p) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert_eq!(p["counts"]["tables"], 2, "{p}");

    // the request log: newest first, paths without query strings, not its own calls
    let (s, lg) = t.svc(M::GET, "/platform/v1/logs?limit=50", None).await;
    assert_eq!(s, 200, "{lg}");
    let reqs = lg["requests"].as_array().unwrap();
    let paths: Vec<&str> = reqs.iter().map(|x| x["path"].as_str().unwrap()).collect();
    assert!(paths.contains(&"/rest/v1/claims"), "{paths:?}");
    assert!(!paths.iter().any(|p| p.contains('?') || p.starts_with("/platform/v1/logs")), "{paths:?}");
    let seqs: Vec<u64> = reqs.iter().map(|x| x["seq"].as_u64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] > w[1]), "newest first: {seqs:?}");
    let denied = reqs.iter().find(|x| x["path"] == "/platform/v1/project" && x["status"] == 403);
    assert!(denied.is_some(), "the anon key's refusal is logged: {lg}");
    let (_, after) = t.svc(M::GET, &format!("/platform/v1/logs?after={}", seqs[0]), None).await;
    assert!(after["requests"].as_array().unwrap().iter().all(|x| x["seq"].as_u64().unwrap() > seqs[0]), "{after}");

    // the pages: no key needed (they hold no data), locked down by their headers
    let res = t.http.get(format!("{}/dashboard/", t.base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let csp = res.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(csp.contains("frame-ancestors 'none'") && csp.contains("connect-src 'self'"), "{csp}");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let html = res.text().await.unwrap();
    assert!(html.to_lowercase().starts_with("<!doctype html>"), "{}", &html[..html.len().min(200)]);
    if forkbase::studio::built() {
        let res = t.http.get(format!("{}/dashboard/agents/approvals/", t.base)).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(t.http.get(format!("{}/dashboard/nope/", t.base)).send().await.unwrap().status().as_u16(), 404);
    } else {
        assert!(html.contains("not built"), "{html}");
    }
    let (_, root) = t.call(M::GET, "/", None, None).await;
    assert_eq!(root["dashboard"], "/dashboard", "{root}");

    // the run diff views the approvals inbox shows: rows, the SQL a merge applies, counts per table
    let (s, ag) = t.svc(M::POST, "/agents/v1/agents", Some(json!({"name": "triage", "policy": "careful"}))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();
    let (s, run) = t.call(M::POST, "/agents/v1/runs", Some(&cba), Some(json!({"intent": "close c1, drop c3"}))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let cbr = run["token"].as_str().unwrap().to_string();
    for (q, p) in [("update claims set status = 'closed' where id = $1", "c1"), ("delete from claims where id = $1", "c3")] {
        let (s, x) = t.call(M::POST, &format!("/agents/v1/runs/{id}/sql"), Some(&cbr), Some(json!({"sql": q, "params": [p]}))).await;
        assert_eq!(s, 200, "{x}");
    }
    let (s, pr) = t.call(M::POST, &format!("/agents/v1/runs/{id}/propose"), Some(&cbr), None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    let (s, rows) = t.svc(M::GET, &format!("/agents/v1/runs/{id}/changes"), None).await;
    assert_eq!((s, rows["changes"].as_array().map(|a| a.len())), (200, Some(2)), "{rows}");
    let (s, sum) = t.svc(M::GET, &format!("/agents/v1/runs/{id}/changes?view=summary"), None).await;
    assert_eq!(s, 200, "{sum}");
    assert_eq!(sum["total"], 2, "{sum}");
    let c = sum["summary"].as_array().unwrap().iter().find(|x| x["table"].as_str().is_some_and(|n| n.ends_with("claims"))).cloned();
    let c = c.unwrap_or_else(|| panic!("{sum}"));
    assert_eq!((&c["deleted"], &c["updated"], &c["inserted"]), (&json!(1), &json!(1), &json!(0)), "{sum}");
    let (s, sq) = t.svc(M::GET, &format!("/agents/v1/runs/{id}/changes?view=sql"), None).await;
    assert_eq!(s, 200, "{sq}");
    let text = sq["sql"].as_str().map(str::to_lowercase).unwrap_or_else(|| sq["sql"].to_string().to_lowercase());
    assert!(text.contains("delete") && text.contains("update"), "{sq}");
    assert_eq!(t.svc(M::GET, &format!("/agents/v1/runs/{id}/changes?view=nope"), None).await.0, 400);
    let (_, p) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert_eq!(p["counts"]["held"], 1, "{p}");

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn studio_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn studio_on_chronos() {
    flow(DbMode::Chronos).await;
}
