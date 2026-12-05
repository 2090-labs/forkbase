//! Jobs end to end in both database modes: deploying TypeScript, JavaScript and Python functions, invoking them
//! (now, delayed, once per idempotency key), the step journal across retries, durable sleeps, time limits, canceling,
//! schedules, table and event triggers, a function that works in an agent's world and proposes its changes, and who
//! may call what.


use fb_core::DbMode;
use crate::common::*;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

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
    async fn sql(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v
    }
    async fn deploy(&self, body: Value) -> Value {
        let (s, v) = self.svc(M::POST, "/jobs/v1/functions", Some(body)).await;
        assert!(s == 200 || s == 201, "{v}");
        v
    }
    async fn invoke(&self, name: &str, body: Value, wait: u64) -> (u16, Value) {
        self.svc(M::POST, &format!("/jobs/v1/functions/{name}/invoke?wait={wait}"), Some(body)).await
    }
    /// The job once it has ended (or after `secs`).
    async fn ended(&self, id: &str, secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let (s, j) = self.svc(M::GET, &format!("/jobs/v1/jobs/{id}"), None).await;
            assert_eq!(s, 200, "{j}");
            if matches!(j["status"].as_str(), Some("succeeded" | "failed" | "canceled")) || Instant::now() > until {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    /// The first job of `function` that matches `f`, waiting up to `secs` for one.
    async fn job_of(&self, function: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Option<Value> {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let (_, l) = self.svc(M::GET, &format!("/jobs/v1/jobs?function={function}"), None).await;
            if let Some(j) = l["jobs"].as_array().into_iter().flatten().find(|j| f(j)) {
                return Some(j.clone());
            }
            if Instant::now() > until {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

fn have(bin: &str) -> bool {
    let ok = std::process::Command::new(bin).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        skip(&format!("{bin} is not installed"));
    }
    ok
}

async fn flow(mode: DbMode) {
    if !have("node") || !have("python3") {
        return;
    }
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
    let data = temp_dir("jobs");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 5\nmax_deletes = 0\n").unwrap();
    let cfg = config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()));
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let anon = r.keys.anon.clone();

    // who: the service key manages jobs; a step needs a running job's token
    assert_eq!(t.call(M::GET, "/jobs/v1/functions", None, None).await.0, 401);
    assert_eq!(t.call(M::GET, "/jobs/v1/functions", Some(&anon), None).await.0, 403);
    assert_eq!(t.call(M::GET, "/jobs/v1/self/steps/x", Some(&anon), None).await.0, 401);
    let (s, rt) = t.svc(M::GET, "/jobs/v1/runtimes", None).await;
    assert_eq!(s, 200, "{rt}");
    assert!(rt["node"]["version"].is_string() && rt["python"]["version"].is_string(), "{rt}");

    // bad deploys
    for (body, why) in [
        (json!({ "name": "a b", "source": "x" }), "name"),
        (json!({ "name": "x" }), "code"),
        (json!({ "name": "x", "files": { "../a.js": "" } }), "path"),
        (json!({ "name": "x", "files": { "a.rb": "" } }), "runtime"),
        (json!({ "name": "x", "source": "x", "timeout_s": 999999 }), "limit"),
        (json!({ "name": "x", "source": "x", "env": { "PATH": "/" } }), "env"),
        (json!({ "name": "x", "source": "x", "agent": "nobody" }), "agent"),
    ] {
        let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(body)).await;
        assert_eq!(s, 400, "{why}: {v}");
    }
    // too big: past axum's 2 MB default body limit, the 5 MB check still answers, with its own error
    let big = format!("// {}\nexport default () => 1\n", "x".repeat(6 * 1024 * 1024));
    let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "big", "source": big }))).await;
    assert_eq!(s, 400, "{v}");
    assert!(v.to_string().contains("at most 5 MB"), "{v}");

    // TypeScript, a step, the output kept, a variable
    let f = t
        .deploy(json!({
            "name": "hello",
            "source": "import { step } from \"forkbase\";\n\
                       type P = { name: string };\n\
                       export default async function (p: P, ctx: any) {\n\
                         const n: number = await step(\"count\", () => 41);\n\
                         console.log(\"hello\", p.name, process.env.GREETING);\n\
                         return { greeting: `${process.env.GREETING} ${p.name}`, n: n + 1, attempt: ctx.job.attempt };\n\
                       }\n",
            "env": { "GREETING": "hi" },
        }))
        .await;
    assert_eq!(f["runtime"], "node", "{f}");
    assert_eq!(f["entry"], "index.ts", "{f}");
    assert_eq!(f["version"], 1);
    assert_eq!(f["env"], json!(["GREETING"]), "the values are never shown: {f}");
    let (s, j) = t.invoke("hello", json!({ "payload": { "name": "ada" } }), 30).await;
    assert_eq!(s, 202, "{j}");
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["result"], json!({ "greeting": "hi ada", "n": 42, "attempt": 1 }), "{j}");
    assert_eq!(j["steps"][0]["name"], "count", "{j}");
    assert!(j["attempt_log"][0]["logs"].as_str().unwrap().contains("hello ada hi"), "{j}");

    // a new version, and the function's code as deployed
    let f = t.deploy(json!({ "name": "hello", "source": "export default () => 'v2'" , "entry": "index.ts" })).await;
    assert_eq!(f["version"], 2, "{f}");
    let (_, g) = t.svc(M::GET, "/jobs/v1/functions/hello?version=1", None).await;
    assert!(g["files"]["index.ts"].as_str().unwrap().contains("step(\"count\""), "{g}");
    let (_, j) = t.invoke("hello", json!({}), 30).await;
    assert_eq!(j["result"], "v2", "{j}");

    // an event trigger: a job that fails starts the alarm
    t.deploy(json!({ "name": "alarm", "files": { "alarm.mjs": "export default (e) => ({ saw: e.type, job: e.data.job })" } })).await;
    let (s, trg) = t.svc(M::POST, "/jobs/v1/triggers", Some(json!({ "function": "alarm", "event": "job.failed" }))).await;
    assert_eq!(s, 201, "{trg}");

    // the step journal across retries: the step done in attempt 1 isn't run again in attempt 2
    t.deploy(json!({
        "name": "flaky",
        "files": { "index.mjs": "import { step } from \"@chronosdb/forkbase\";\n\
                   export default async (p, ctx) => {\n\
                     const a = await step(\"a\", () => ({ at: ctx.job.attempt }));\n\
                     if (ctx.job.attempt < 2) throw new Error(\"boom\");\n\
                     return { a, attempt: ctx.job.attempt };\n\
                   };\n" },
        "max_attempts": 3,
    }))
    .await;
    let (_, j) = t.invoke("flaky", json!({}), 0).await;
    let j = t.ended(j["id"].as_str().unwrap(), 60).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["result"], json!({ "a": { "at": 1 }, "attempt": 2 }), "{j}");
    assert_eq!(j["attempt_log"][0]["status"], "failed", "{j}");
    assert!(j["attempt_log"][0]["error"].as_str().unwrap().contains("boom"), "{j}");

    // Python, async, a step
    t.deploy(json!({
        "name": "pysum",
        "files": { "main.py": "import forkbase\n\
                    async def main(payload, ctx):\n\
                    \x20   n = forkbase.step('n', lambda: len(payload))\n\
                    \x20   print('summing', n)\n\
                    \x20   return {'sum': sum(payload), 'n': n, 'job': ctx.job['id']}\n" },
    }))
    .await;
    let (_, j) = t.invoke("pysum", json!({ "payload": [1, 2, 3] }), 30).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["result"]["sum"], 6, "{j}");
    assert_eq!(j["result"]["job"], j["id"], "{j}");
    assert!(j["attempt_log"][0]["logs"].as_str().unwrap().contains("summing 3"), "{j}");

    // a Python error fails the job (one attempt), and the alarm hears of it
    let f = t.deploy(json!({ "name": "pyfail", "source": "def main(p):\n    raise ValueError('nope')\n", "runtime": "python", "max_attempts": 1 })).await;
    assert_eq!(f["entry"], "main.py");
    let (_, j) = t.invoke("pyfail", json!({}), 30).await;
    assert_eq!(j["status"], "failed", "{j}");
    assert!(j["error"].as_str().unwrap().contains("ValueError: nope"), "{j}");
    assert!(j["attempt_log"][0]["logs"].as_str().unwrap().contains("Traceback"), "{j}");
    let failed_id = j["id"].as_str().unwrap().to_string();
    let a = t.job_of("alarm", 20, |a| a["status"] == "succeeded").await.expect("the alarm ran");
    assert_eq!(a["result"], json!({ "saw": "job.failed", "job": failed_id }), "{a}");
    assert!(a["source"].as_str().unwrap().starts_with("trigger:"), "{a}");

    // the time limit
    t.deploy(json!({ "name": "slow", "source": "export default () => new Promise(() => setInterval(() => {}, 1000))", "timeout_s": 1, "max_attempts": 1 })).await;
    let (_, j) = t.invoke("slow", json!({}), 30).await;
    assert_eq!(j["status"], "failed", "{j}");
    assert_eq!(j["error"], "timed out after 1 s", "{j}");

    // canceling a running job
    t.deploy(json!({ "name": "long", "source": "export default () => new Promise((r) => setTimeout(r, 60000))", "timeout_s": 120 })).await;
    let (_, j) = t.invoke("long", json!({}), 0).await;
    let id = j["id"].as_str().unwrap().to_string();
    let until = Instant::now() + Duration::from_secs(20);
    while t.svc(M::GET, &format!("/jobs/v1/jobs/{id}"), None).await.1["status"] != "running" && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let started = Instant::now();
    let (s, v) = t.svc(M::POST, &format!("/jobs/v1/jobs/{id}/cancel"), None).await;
    assert_eq!(s, 200, "{v}");
    let j = t.ended(&id, 15).await;
    assert_eq!(j["status"], "canceled", "{j}");
    assert!(started.elapsed() < Duration::from_secs(10));
    let (s, _) = t.svc(M::POST, &format!("/jobs/v1/jobs/{id}/cancel"), None).await;
    assert_eq!(s, 409, "a finished job can't be canceled");
    let (s, again) = t.svc(M::POST, &format!("/jobs/v1/jobs/{id}/retry"), None).await;
    assert_eq!(s, 202, "{again}");
    t.svc(M::POST, &format!("/jobs/v1/jobs/{}/cancel", again["id"].as_str().unwrap()), None).await;

    // a delay, and an idempotency key
    let (s, j) = t.invoke("hello", json!({ "delay_s": 2, "idempotency_key": "k1" }), 0).await;
    assert_eq!(s, 202, "{j}");
    assert_eq!(j["status"], "queued", "{j}");
    let (s, same) = t.invoke("hello", json!({ "idempotency_key": "k1" }), 0).await;
    assert_eq!(s, 200, "{same}");
    assert_eq!(same["id"], j["id"]);
    let j = t.ended(j["id"].as_str().unwrap(), 30).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert!(j["finished_at"].as_i64().unwrap() - j["created_at"].as_i64().unwrap() >= 2000, "{j}");

    // a durable sleep: the attempt ends, the job starts again after it, the step before it isn't run again
    t.deploy(json!({
        "name": "napper",
        "files": { "index.js": "import { step, sleep } from \"@chronosdb/forkbase\";\n\
                   export default async (p, ctx) => {\n\
                     const first = await step(\"first\", () => Date.now());\n\
                     await sleep(\"nap\", 1);\n\
                     return { first, after: Date.now() };\n\
                   };\n" },
    }))
    .await;
    let (_, j) = t.invoke("napper", json!({}), 0).await;
    let j = t.ended(j["id"].as_str().unwrap(), 30).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["attempts"], 1, "a sleep is not an attempt: {j}");
    assert_eq!(j["attempt_log"][0]["status"], "slept", "{j}");
    assert!(j["result"]["after"].as_i64().unwrap() - j["result"]["first"].as_i64().unwrap() >= 1000, "{j}");

    // a payload bigger than one environment variable may be (128 KiB on Linux) reaches the function
    t.deploy(json!({ "name": "size", "source": "export default (p) => p.blob.length", "entry": "index.js" })).await;
    let blob = "x".repeat(300_000);
    let (_, j) = t.invoke("size", json!({ "payload": { "blob": blob } }), 30).await;
    assert_eq!(j["status"], "succeeded", "{}", j["error"]);
    assert_eq!(j["result"], 300_000, "{}", j["error"]);

    // concurrency 1: the function's jobs never run at once
    t.deploy(json!({
        "name": "single",
        "concurrency": 1,
        "source": "export default async () => { await new Promise((r) => setTimeout(r, 700)); return Date.now(); }",
        "entry": "index.js",
    }))
    .await;
    let mut ids = vec![];
    for _ in 0..3 {
        let (_, j) = t.invoke("single", json!({}), 0).await;
        ids.push(j["id"].as_str().unwrap().to_string());
    }
    let mut spans = vec![];
    for id in &ids {
        let j = t.ended(id, 30).await;
        assert_eq!(j["status"], "succeeded", "{j}");
        let a = &j["attempt_log"][0];
        spans.push((a["started_at"].as_i64().unwrap(), a["ended_at"].as_i64().unwrap()));
    }
    spans.sort();
    for w in spans.windows(2) {
        assert!(w[1].0 >= w[0].1, "two jobs of a concurrency-1 function overlapped: {spans:?}");
    }

    // schedules
    let (s, v) = t.svc(M::POST, "/jobs/v1/schedules", Some(json!({ "function": "hello", "cron": "61 * * * *" }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, sch) = t.svc(M::POST, "/jobs/v1/schedules", Some(json!({ "function": "hello", "cron": "@every 5m", "payload": { "name": "cron" } }))).await;
    assert_eq!(s, 201, "{sch}");
    assert!(sch["next_at"].as_i64().unwrap() % 300_000 == 0, "{sch}");
    let sid = sch["id"].as_str().unwrap();
    let (s, j) = t.svc(M::POST, &format!("/jobs/v1/schedules/{sid}/run"), None).await;
    assert_eq!(s, 202, "{j}");
    assert_eq!(j["source"], format!("schedule:{sid}"));
    assert_eq!(t.ended(j["id"].as_str().unwrap(), 30).await["status"], "succeeded");
    let (_, v) = t.svc(M::PATCH, &format!("/jobs/v1/schedules/{sid}"), Some(json!({ "enabled": false }))).await;
    assert_eq!(v["enabled"], false, "{v}");
    let (_, l) = t.svc(M::GET, "/jobs/v1/schedules", None).await;
    assert_eq!(l["schedules"].as_array().unwrap().len(), 1, "{l}");

    // a table trigger: each insert starts a job with the row
    t.sql("create table public.orders (id text primary key, total numeric not null)").await;
    t.deploy(json!({ "name": "on_order", "source": "export default (c) => ({ op: c.type, id: c.record.id })" })).await;
    let (s, trg) = t.svc(M::POST, "/jobs/v1/triggers", Some(json!({ "function": "on_order", "table": "public.orders", "ops": ["insert"] }))).await;
    assert_eq!(s, 201, "{trg}");
    assert_eq!(trg["ops"], json!(["insert"]));
    t.sql("insert into public.orders values ('o1', 10)").await;
    t.sql("update public.orders set total = 11 where id = 'o1'").await;
    let j = t.job_of("on_order", 20, |j| j["status"] == "succeeded").await.expect("the trigger's job");
    assert_eq!(j["result"], json!({ "op": "INSERT", "id": "o1" }), "{j}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (_, l) = t.svc(M::GET, "/jobs/v1/jobs?function=on_order", None).await;
    assert_eq!(l["jobs"].as_array().unwrap().len(), 1, "updates aren't asked for: {l}");

    // an agent's function: its job works in a world, its changes merge by the agent's policy
    let (s, ag) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "clerk", "policy": "careful" }))).await;
    assert_eq!(s, 201, "{ag}");
    let f = t
        .deploy(json!({
            "name": "writer",
            "agent": "clerk",
            "source": "import { sql } from \"forkbase\";\n\
                       export default async (p, ctx) => {\n\
                         await sql(\"insert into public.orders values ($1, 99)\", [p.id]);\n\
                         return { run: ctx.run.id, url: ctx.run.database_url.startsWith(\"postgres://\") };\n\
                       };\n",
        }))
        .await;
    assert_eq!(f["agent"], "clerk", "{f}");
    let (_, j) = t.invoke("writer", json!({ "payload": { "id": "o2" } }), 60).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["result"]["url"], true, "{j}");
    assert_eq!(j["merge"]["status"], "merged", "{j}");
    assert_eq!(j["run"], j["result"]["run"], "{j}");
    let rows = t.sql("select total from public.orders where id = 'o2'").await;
    assert_eq!(rows["results"][0]["rows"][0][0], "99", "{rows}");
    // the merged insert reached the table trigger too: in postgres mode a merge is written to Postgres, which fires
    // the trigger; the engine applies a merge without running triggers, so chronos mode doesn't see it (nor does
    // realtime)
    if matches!(mode, DbMode::Postgres) {
        t.job_of("on_order", 20, |j| j["result"]["id"] == "o2").await.expect("the merge's insert started a job");
    }
    // a world whose change the policy holds: the job ends well, the change waits for a person
    t.deploy(json!({
        "name": "remover",
        "agent": "clerk",
        "source": "import { sql } from \"forkbase\";\nexport default async () => { await sql(\"delete from public.orders where id = 'o1'\"); return 1; };\n",
    }))
    .await;
    let (_, j) = t.invoke("remover", json!({}), 60).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["merge"]["status"], "held", "{j}");
    let (_, run) = t.svc(M::GET, &format!("/agents/v1/runs/{}", j["run"].as_str().unwrap()), None).await;
    assert_eq!(run["status"], "held", "{run}");

    // the jobs list: counts, and paging back
    let (_, l) = t.svc(M::GET, "/jobs/v1/jobs?limit=2", None).await;
    assert_eq!(l["jobs"].as_array().unwrap().len(), 2, "{l}");
    assert!(l["counts"]["succeeded"].as_i64().unwrap() >= 8, "{l}");
    let before = l["jobs"][1]["created_at"].as_i64().unwrap();
    let (_, older) = t.svc(M::GET, &format!("/jobs/v1/jobs?limit=500&before={before}"), None).await;
    assert!(older["jobs"].as_array().unwrap().iter().all(|j| j["created_at"].as_i64().unwrap() < before));
    let (_, fl) = t.svc(M::GET, "/jobs/v1/functions", None).await;
    let hello = fl["functions"].as_array().unwrap().iter().find(|f| f["name"] == "hello").unwrap().clone();
    assert!(hello["last_24h"]["succeeded"].as_i64().unwrap() >= 3, "{hello}");
    let (_, p) = t.svc(M::GET, "/platform/v1/project", None).await;
    assert!(p["counts"]["functions"].as_i64().unwrap() >= 9, "{p}");

    // deleting a function cancels its queued jobs and drops its schedules and triggers
    let (_, j) = t.invoke("hello", json!({ "delay_s": 3600 }), 0).await;
    let (s, _) = t.svc(M::DELETE, "/jobs/v1/functions/hello", None).await;
    assert_eq!(s, 200);
    let (_, j) = t.svc(M::GET, &format!("/jobs/v1/jobs/{}", j["id"].as_str().unwrap()), None).await;
    assert_eq!(j["status"], "canceled", "{j}");
    let (_, l) = t.svc(M::GET, "/jobs/v1/schedules", None).await;
    assert_eq!(l["schedules"], json!([]), "{l}");
    assert_eq!(t.svc(M::GET, "/jobs/v1/functions/hello", None).await.0, 404);

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_postgres_mode() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_chronos_mode() {
    flow(DbMode::Chronos).await;
}
