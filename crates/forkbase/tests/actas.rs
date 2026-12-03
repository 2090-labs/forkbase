//! A run with `act_as` (a person's access token), on a table with a row-level security policy, in both database
//! modes: what the run reads in its world, and which of its writes merge.
//!
//! - Reads inside the world are NOT filtered: the run's engine agent reads every row (the docs say so).
//! - Writes are judged as the person's when they merge: the person's own row merges; another person's row (updated,
//!   deleted, or inserted under their name) never reaches main. Postgres mode: Postgres judges the write-back.
//!   Chronos mode: Forkbase runs the merge's SQL on main as the person first (the engine merges as itself).
//! - The same holds for a run held by its policy and approved by a person: the approval is judged against main as
//!   it is then.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    async fn agents(&self, m: M, path: &str, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let b = bearer.unwrap_or(&self.service);
        let mut r = self.http.request(m, format!("{}/agents/v1{path}", self.base)).header("apikey", &self.service).bearer_auth(b);
        if let Some(body) = body {
            r = r.json(&body);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    /// A person signed up: their access token and id.
    async fn person(&self, email: &str) -> (String, String) {
        let res = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        let v: Value = res.json().await.unwrap();
        (v["access_token"].as_str().unwrap().to_string(), v["user"]["id"].as_str().unwrap().to_string())
    }

    /// A run acting as the person whose token it is (made with the service key, as an app's server would).
    async fn run_as(&self, token: &str) -> (String, String) {
        let (s, run) = self.agents(M::POST, "/runs", None, Some(json!({"act_as": {"user_token": token}}))).await;
        assert_eq!(s, 201, "{run}");
        assert_eq!(run["act_as"], "authenticated", "{run}");
        (run["id"].as_str().unwrap().to_string(), run["token"].as_str().unwrap().to_string())
    }

    async fn sql(&self, id: &str, token: &str, sql: &str) -> Value {
        let (s, v) = self.agents(M::POST, &format!("/runs/{id}/sql"), Some(token), Some(json!({"sql": sql}))).await;
        assert_eq!(s, 200, "{sql}: {v}");
        v
    }
}

fn rows(v: &Value) -> Vec<Value> {
    v["results"].as_array().and_then(|r| r.last()).and_then(|r| r["rows"].as_array()).cloned().unwrap_or_default()
}

fn command(v: &Value) -> String {
    v["results"].as_array().and_then(|r| r.last()).and_then(|r| r["command"].as_str()).unwrap_or_default().to_string()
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
    let data = temp_dir("actas");
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.unwrap();
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (_bob, bob_id) = t.person("bob@example.com").await;
    let db = r.app.db.clone();
    let c = db.conn().await.unwrap();
    c.batch_execute(&format!(
        "create table public.notes (id int primary key, owner text not null, body text not null);
         grant select, insert, update, delete on public.notes to authenticated;
         alter table public.notes enable row level security;
         create policy own on public.notes for all to authenticated using (owner = auth.uid()) with check (owner = auth.uid());
         insert into public.notes values (1, '{ann_id}', 'ann''s'), (2, '{bob_id}', 'bob''s');"
    ))
    .await
    .unwrap();
    let body = |id: i32| {
        let db = db.clone();
        async move {
            let c = db.conn().await.unwrap();
            c.query_opt("select body from public.notes where id = $1", &[&id]).await.unwrap().map(|r| r.get::<_, String>(0))
        }
    };

    // 1. reads in the world are not filtered: a run acting as Ann sees Bob's row too
    let (id1, rt1) = t.run_as(&ann).await;
    let seen = rows(&t.sql(&id1, &rt1, "select id from notes order by id").await);
    assert_eq!(seen.len(), 2, "act_as doesn't filter reads in the world ({mode:?}): {seen:?}");
    // and it can change Bob's row in its world, but that change never merges
    assert_eq!(command(&t.sql(&id1, &rt1, "update notes set body = 'changed by ann' where id = 2").await), "UPDATE 1");
    let (s, pr) = t.agents(M::POST, &format!("/runs/{id1}/propose"), Some(&rt1), None).await;
    assert_ne!(s, 200, "a run acting as Ann merged a change to Bob's row ({mode:?}): {pr}");
    assert_ne!(pr["status"], "merged", "{pr}");
    assert_eq!(body(2).await.as_deref(), Some("bob's"), "Bob's row in main is unchanged ({mode:?})");
    let (_, g) = t.agents(M::GET, &format!("/runs/{id1}"), None, None).await;
    assert_ne!(g["status"], "merged", "{g}");
    if mode == DbMode::Chronos {
        assert_eq!(s, 403, "{pr}");
        assert!(pr["message"].as_str().unwrap_or_default().contains("may not make its changes"), "{pr}");
        assert_eq!(g["status"], "open", "refused, not taken: the run can still be discarded ({g})");
    }
    t.agents(M::POST, &format!("/runs/{id1}/discard"), None, None).await;

    // 2. a row inserted under Bob's name never merges either
    let (id2, rt2) = t.run_as(&ann).await;
    t.sql(&id2, &rt2, &format!("insert into notes values (3, '{bob_id}', 'forged')")).await;
    let (s, pr) = t.agents(M::POST, &format!("/runs/{id2}/propose"), Some(&rt2), None).await;
    assert_ne!(s, 200, "a row inserted as Bob merged ({mode:?}): {pr}");
    assert_eq!(body(3).await, None, "no forged row in main ({mode:?})");
    t.agents(M::POST, &format!("/runs/{id2}/discard"), None, None).await;

    // 3. Ann's own row merges
    let (id3, rt3) = t.run_as(&ann).await;
    t.sql(&id3, &rt3, "update notes set body = 'ann edited' where id = 1").await;
    let (s, pr) = t.agents(M::POST, &format!("/runs/{id3}/propose"), Some(&rt3), None).await;
    assert_eq!((s, pr["status"].as_str()), (200, Some("merged")), "Ann's own row ({mode:?}): {pr}");
    assert_eq!(body(1).await.as_deref(), Some("ann edited"));

    // 4. approval judges too, as main is when approved: Ann's delete of her own row is held by the default policy;
    // meanwhile the row becomes Bob's, so approving it can't merge
    let (id4, rt4) = t.run_as(&ann).await;
    assert_eq!(command(&t.sql(&id4, &rt4, "delete from notes where id = 1").await), "DELETE 1");
    let (s, pr) = t.agents(M::POST, &format!("/runs/{id4}/propose"), Some(&rt4), None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    c.execute("update public.notes set owner = $1 where id = 1", &[&bob_id]).await.unwrap();
    let (s, ap) = t.agents(M::POST, &format!("/runs/{id4}/approve"), None, None).await;
    assert_ne!(s, 200, "an approval merged a delete of what is now Bob's row, as Ann ({mode:?}): {ap}");
    assert_eq!(body(1).await.as_deref(), Some("ann edited"), "the row is still there ({mode:?})");
    let (_, g) = t.agents(M::GET, &format!("/runs/{id4}"), None, None).await;
    assert_eq!(g["status"], "held", "{g}");
    if mode == DbMode::Chronos {
        assert_eq!(s, 403, "{ap}");
    }
    assert_eq!(t.agents(M::POST, &format!("/runs/{id4}/reject"), None, None).await.0, 200);

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn act_as_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn act_as_on_chronos() {
    flow(DbMode::Chronos).await;
}
