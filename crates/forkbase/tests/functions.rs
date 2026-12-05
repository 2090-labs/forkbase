//! Functions called over HTTP (`/functions/v1/<name>`), the same flow in both database modes: who may call one
//! (`http` public or user, the service key always), the request a function sees (method, path, query, headers, the
//! caller, never their keys), its answer (JSON, `respond()` with a status and headers, text, nothing, a throw), a
//! function reading and writing as its caller under row-level security (`ctx.call`), Python, CORS, and turning it off.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

const SITE: &str = "http://app.test:3000";

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

struct Got {
    status: u16,
    job: Option<String>,
    headers: reqwest::header::HeaderMap,
    body: Value,
}

impl T {
    /// `method /functions/v1/<path>` with the anon key (or `key`) and `bearer`.
    async fn call(&self, method: M, path: &str, key: Option<&str>, bearer: Option<&str>, body: Option<Value>) -> Got {
        let mut r = self.http.request(method, format!("{}/functions/v1/{path}", self.base)).header("x-thing", "1");
        if let Some(k) = key {
            r = r.header("apikey", k);
        }
        if let Some(b) = bearer.or(key) {
            r = r.bearer_auth(b);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let job = headers.get("x-forkbase-job").map(|v| v.to_str().unwrap().to_string());
        let text = res.text().await.unwrap();
        let body = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
        Got { status, job, headers, body }
    }
    async fn anon(&self, path: &str, body: Option<Value>) -> Got {
        self.call(M::POST, path, Some(&self.anon.clone()), None, body).await
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn deploy(&self, body: Value) {
        let (s, v) = self.svc(M::POST, "/jobs/v1/functions", Some(body)).await;
        assert!(s == 200 || s == 201, "{v}");
    }
    async fn person(&self, email: &str) -> (String, String) {
        let r = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 201);
        let b: Value = r.json().await.unwrap();
        (b["access_token"].as_str().unwrap().to_string(), b["user"]["id"].as_str().unwrap().to_string())
    }
}

fn have(bin: &str) -> bool {
    let ok = std::process::Command::new(bin).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        skip(&format!("{bin} is not installed"));
    }
    ok
}

const HELLO: &str = r#"
import { respond } from "forkbase";
export default async function (payload, ctx) {
  const p = ctx.request.path;
  if (p === "/made") return respond({ made: payload }, { status: 201, headers: { "x-made": "yes", "access-control-allow-origin": "*" } });
  if (p === "/text") return respond("plain");
  if (p === "/none") return null;
  if (p === "/boom") throw new Error("boom: " + payload);
  return {
    payload,
    method: ctx.request.method,
    path: p,
    query: ctx.request.query,
    thing: ctx.request.headers["x-thing"] ?? null,
    keys: [ctx.request.headers.apikey, ctx.request.headers.authorization, process.env.FORKBASE_CALLER_TOKEN ? "token" : null].filter(Boolean).length,
    caller: ctx.caller,
  };
}
"#;

const MINE: &str = r#"
export default async function (payload, ctx) {
  if (payload && payload.title) {
    await ctx.call("POST", "/rest/v1/todos", { title: payload.title, owner: ctx.caller.user_id });
  }
  return await ctx.call("GET", "/rest/v1/todos?select=title&order=title");
}
"#;

const PY: &str = r#"
from forkbase import respond

def main(payload, ctx):
    return respond({"who": ctx.caller["role"], "path": ctx.request["path"], "payload": payload}, status=202)
"#;

async fn flow(r: &forkbase::Running) {
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, _) = t.person("bob@example.com").await;
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(&format!(
        "create table public.todos (title text primary key, owner text not null);
         insert into public.todos (owner, title) values ('{ann_id}', 'a0'), ('someone', 'x0');
         grant select, insert on public.todos to authenticated;
         alter table public.todos enable row level security;
         create policy own_read on public.todos for select to authenticated using (owner = auth.uid());
         create policy own_write on public.todos for insert to authenticated with check (owner = auth.uid());"
    ))
    .await
    .unwrap();
    drop(c);

    t.deploy(json!({ "name": "hello", "source": HELLO, "entry": "index.mjs", "http": "public" })).await;
    t.deploy(json!({ "name": "mine", "source": MINE, "entry": "index.mjs", "http": "user" })).await;
    t.deploy(json!({ "name": "private", "source": "export default () => 1;", "entry": "index.mjs" })).await;
    let (_, f) = t.svc(M::GET, "/jobs/v1/functions/hello", None).await;
    assert_eq!(f["http"], "public", "{f}");
    let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "bad", "source": "x", "http": "everyone" }))).await;
    assert_eq!(s, 400, "{v}");

    // ---- the request a function sees, called with the anon key ----
    let g = t.call(M::POST, "hello/a/b?x=1&y=two%20words", Some(&t.anon), None, Some(json!({ "n": 1 }))).await;
    assert_eq!(g.status, 200, "{}", g.body);
    assert!(g.job.as_deref().is_some_and(|j| j.starts_with("job_")));
    assert_eq!(g.body["payload"], json!({ "n": 1 }));
    assert_eq!((g.body["method"].as_str(), g.body["path"].as_str()), (Some("POST"), Some("/a/b")));
    assert_eq!(g.body["query"], json!({ "x": "1", "y": "two words" }));
    assert_eq!(g.body["thing"], "1");
    assert_eq!(g.body["keys"], 0, "the caller's keys never reach the function as headers, and anon has no token");
    assert_eq!(g.body["caller"]["role"], "anon");
    let g = t.call(M::GET, "hello", Some(&t.anon), None, None).await;
    assert_eq!((g.status, &g.body["payload"], g.body["path"].as_str()), (200, &Value::Null, Some("/")), "{}", g.body);

    // ---- answers ----
    let g = t.anon("hello/made", Some(json!("x"))).await;
    assert_eq!((g.status, &g.body), (201, &json!({ "made": "x" })), "{}", g.body);
    assert_eq!(g.headers["x-made"], "yes");
    assert!(g.headers.get("access-control-allow-origin").is_none_or(|v| v != "*"), "CORS stays the server's");
    let g = t.anon("hello/text", None).await;
    assert_eq!((g.status, &g.body), (200, &json!("plain")));
    assert!(g.headers["content-type"].to_str().unwrap().starts_with("text/plain"));
    assert_eq!(t.anon("hello/none", None).await.status, 204);
    let g = t.anon("hello/boom", Some(json!("why"))).await;
    assert_eq!((g.status, g.body["code"].as_str()), (500, Some("function_failed")), "{}", g.body);
    assert!(g.body["message"].as_str().unwrap().contains("boom: why"), "{}", g.body);
    let (_, job) = t.svc(M::GET, &format!("/jobs/v1/jobs/{}", g.job.unwrap()), None).await;
    assert_eq!((job["status"].as_str(), job["attempts"].as_i64(), job["source"].as_str()), (Some("failed"), Some(1), Some("http")), "a call is tried once: {job}");

    // ---- a signed-in person ----
    let g = t.call(M::POST, "hello", Some(&t.anon), Some(&ann), None).await;
    assert_eq!(g.status, 200, "{}", g.body);
    assert_eq!((g.body["caller"]["role"].as_str(), g.body["caller"]["user_id"].as_str()), (Some("authenticated"), Some(ann_id.as_str())));
    assert_eq!(g.body["caller"]["email"], "ann@example.com");
    assert_eq!(g.body["keys"], 1, "the token reaches the process only as its own variable");

    // ---- who may call ----
    assert_eq!(t.call(M::POST, "hello", None, None, None).await.status, 401, "no key");
    assert_eq!(t.call(M::POST, "hello", Some("not-a-key"), None, None).await.status, 401);
    let g = t.anon("mine", None).await;
    assert_eq!(g.status, 401, "a user function takes a person's token: {}", g.body);
    assert_eq!(t.anon("private", None).await.status, 404, "not callable over HTTP");
    assert_eq!(t.anon("nope", None).await.status, 404, "the same answer as for one that isn't callable");
    let g = t.call(M::POST, "private", Some(&t.service.clone()), None, None).await;
    assert_eq!((g.status, &g.body), (200, &json!(1)), "the service key calls any function: {}", g.body);

    // ---- as the caller, under row-level security ----
    let g = t.call(M::POST, "mine", Some(&t.anon), Some(&ann), Some(json!({ "title": "a1" }))).await;
    assert_eq!((g.status, &g.body), (200, &json!([{ "title": "a0" }, { "title": "a1" }])), "{}", g.body);
    let g = t.call(M::POST, "mine", Some(&t.anon), Some(&bob), Some(json!({ "title": "b1" }))).await;
    assert_eq!((g.status, &g.body), (200, &json!([{ "title": "b1" }])), "bob sees his own: {}", g.body);
    let g = t.call(M::POST, "hello/made", Some(&t.anon), Some(&bob), Some(json!(2))).await;
    assert_eq!(g.status, 201, "a user function's caller may call a public one too");

    // ---- Python ----
    if have("python3") {
        t.deploy(json!({ "name": "py", "source": PY, "runtime": "python", "http": "public" })).await;
        let g = t.anon("py/here", Some(json!({ "a": 1 }))).await;
        assert_eq!((g.status, &g.body), (202, &json!({ "who": "anon", "path": "/here", "payload": { "a": 1 } })), "{}", g.body);
    }

    // ---- CORS for apps in browsers ----
    let pre = t
        .http
        .request(M::OPTIONS, format!("{}/functions/v1/hello", t.base))
        .header("origin", SITE)
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(pre.status().as_u16(), 204);
    assert_eq!(pre.headers()["access-control-allow-origin"], SITE);

    // ---- turned off, disabled ----
    let (s, v) = t.svc(M::PATCH, "/jobs/v1/functions/hello", Some(json!({ "disabled": true }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(t.anon("hello", None).await.status, 503);
    let (s, v) = t.svc(M::PATCH, "/jobs/v1/functions/hello", Some(json!({ "disabled": false, "http": "off" }))).await;
    assert_eq!((s, &v["http"]), (200, &Value::Null), "{v}");
    assert_eq!(t.anon("hello", None).await.status, 404);

    // ---- no caller's request outlives its call ----
    let c = r.app.db.conn().await.unwrap();
    let left: i64 = c.query_one("select count(*) from jobs.requests", &[]).await.unwrap().get(0);
    assert_eq!(left, 0, "each request is taken by the attempt that answers it");
}

fn site_config(mode: DbMode, data: std::path::PathBuf, url: Option<String>) -> fb_core::Config {
    config_with(mode, data, url, Some(&format!("[auth]\nsite_url = \"{SITE}\"\n")), &[])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn functions_on_postgres() {
    if !have("node") {
        return;
    }
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("fnhttp-pg");
    let r = forkbase::start(site_config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn functions_on_chronos() {
    if !have("node") || !engine_here() {
        return;
    }
    let data = temp_dir("fnhttp-chronos");
    let r = forkbase::start(site_config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
