//! Your app's migrations (`/platform/v1/migrations`) and types (`/platform/v1/types`), the same flow in both
//! database modes: applying one (served by REST at once), the same one again (nothing to do), one changed after it ran
//! (refused), one that fails (nothing of it stays), a dry run, one outside a transaction, who may; and the TypeScript
//! `Database` type of what they made.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    anon: String,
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
    async fn push(&self, version: &str, name: &str, sql: &str) -> (u16, Value) {
        self.call(M::POST, "/platform/v1/migrations", &self.service.clone(), Some(json!({ "version": version, "name": name, "sql": sql }))).await
    }
    async fn applied(&self) -> Vec<String> {
        let (s, v) = self.call(M::GET, "/platform/v1/migrations", &self.service.clone(), None).await;
        assert_eq!(s, 200, "{v}");
        v["migrations"].as_array().unwrap().iter().map(|m| m["version"].as_str().unwrap().to_string()).collect()
    }
}

const FIRST: &str = "create type mood as enum ('happy', 'sad');
create table todos (id integer primary key, title text not null, done boolean default false, mood mood not null, tags text[]);
grant select on todos to anon;
create view open_todos as select id, title from todos where not done;
create function todo_count() returns integer language sql stable as $$ select count(*)::integer from todos $$;";

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), anon: r.keys.anon.clone() };

    // ---- who ----
    assert_eq!(t.call(M::GET, "/platform/v1/migrations", &t.anon.clone(), None).await.0, 403);
    let (s, _) = t.call(M::POST, "/platform/v1/migrations", &t.anon.clone(), Some(json!({ "version": "1", "name": "x", "sql": "select 1" }))).await;
    assert_eq!(s, 403);
    assert_eq!(t.push("v1", "x", "select 1").await.0, 400, "a version is digits");
    assert_eq!(t.push("1", "a b", "select 1").await.0, 400, "a name is letters, digits, _ and -");
    assert!(t.applied().await.is_empty());

    // ---- applied, served at once ----
    let (s, v) = t.push("20261205000001", "todos", FIRST).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("applied")), "{v}");
    assert_eq!(v["transaction"], true);
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("insert into public.todos (id, title, mood) values (1, 'one', 'happy')").await.unwrap();
    drop(c);
    let (s, v) = t.call(M::GET, "/rest/v1/todos?select=id,title,done", &t.anon.clone(), None).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 1, "title": "one", "done": false }])), "REST serves it at once: {v}");

    // ---- again: nothing to do; changed: refused ----
    let (s, v) = t.push("20261205000001", "todos", FIRST).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("already_applied")), "{v}");
    let (s, v) = t.push("20261205000001", "todos", &format!("{FIRST}\n-- an edit")).await;
    assert_eq!((s, v["error"].as_str()), (409, Some("changed")), "{v}");

    // ---- a failure leaves nothing ----
    let (s, v) = t.push("20261205000002", "half", "create table half_done (id integer primary key);\nselect * from no_such_table;").await;
    assert_eq!((s, v["error"].as_str()), (400, Some("sql")), "{v}");
    assert!(v["message"].as_str().unwrap().contains("no_such_table"), "{v}");
    assert_eq!(v["code"], "42P01", "the SQLSTATE: {v}");
    let c = r.app.db.conn().await.unwrap();
    let n: i64 = c.query_one("select count(*) from information_schema.tables where table_name = 'half_done'", &[]).await.unwrap().get(0);
    assert_eq!(n, 0, "its first statement was rolled back");
    drop(c);
    assert_eq!(t.applied().await, vec!["20261205000001"]);

    // ---- a dry run ----
    let (s, v) = t
        .call(M::POST, "/platform/v1/migrations", &t.service.clone(), Some(json!({ "version": "20261205000003", "name": "notes", "sql": "create table notes (id integer primary key);", "dry_run": true })))
        .await;
    assert_eq!((s, v["status"].as_str()), (200, Some("tried")), "{v}");
    assert_eq!(t.applied().await, vec!["20261205000001"], "a dry run records nothing");
    let c = r.app.db.conn().await.unwrap();
    let n: i64 = c.query_one("select count(*) from information_schema.tables where table_name = 'notes'", &[]).await.unwrap().get(0);
    assert_eq!(n, 0, "and makes nothing");
    drop(c);

    // ---- outside a transaction, and in version order ----
    let (s, v) = t.push("9", "early", "-- forkbase:no-transaction\ncreate table early (id integer primary key);").await;
    assert_eq!((s, v["transaction"].as_bool()), (200, Some(false)), "{v}");
    assert_eq!(t.applied().await, vec!["9", "20261205000001"], "by version as a number");

    // ---- types ----
    let res = t.http.get(format!("{}/platform/v1/types", t.base)).header("apikey", &t.service).bearer_auth(&t.service).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));
    let ts = res.text().await.unwrap();
    for want in [
        "export type Database = {",
        "      todos: {",
        "          title: string\n",
        "          done: boolean | null\n",
        "          tags: string[] | null\n",
        "          done?: boolean | null\n",
        "    Views: {\n      open_todos: {",
        "      todo_count:\n        | { Args: Record<PropertyKey, never>; Returns: number }",
        "      early: {",
    ] {
        assert!(ts.contains(want), "missing {want:?} in:\n{ts}");
    }
    assert!(
        ts.contains("mood: Database[\"public\"][\"Enums\"][\"mood\"]") && ts.contains("mood: \"happy\" | \"sad\""),
        "the enum by name, with its values:\n{ts}"
    );
    assert_eq!(t.call(M::GET, "/platform/v1/types?lang=python", &t.service.clone(), None).await.0, 400);
    assert_eq!(t.call(M::GET, "/platform/v1/types?schemas=nope", &t.service.clone(), None).await.0, 400);
    assert_eq!(t.call(M::GET, "/platform/v1/types", &t.anon.clone(), None).await.0, 403);
}

#[tokio::test]
async fn migrations_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("migrations-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn migrations_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("migrations-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
