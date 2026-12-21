//! Races and crash windows, each forced with a named fault point (`fb_core::fault`) and checked in both database
//! modes: a schedule's occurrence isn't lost to a crash between moving it on and queueing its job; two replacements
//! of one file at once leave no version's bytes behind; a run being made keeps its world through a re-attach; expiry
//! doesn't end a run that moved on since it was selected; two first starts on one database (or one data folder) agree
//! on one instance (and one set of secrets).

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    fn new(r: &forkbase::Running) -> T {
        T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() }
    }

    async fn call(&self, m: M, path: &str, bearer: Option<&str>, headers: &[(&str, &str)], body: Option<Vec<u8>>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.service);
        r = r.bearer_auth(bearer.unwrap_or(&self.service));
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(b) = body {
            r = r.body(b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let body = body.map(|b| b.to_string().into_bytes());
        self.call(m, path, None, &[("content-type", "application/json")], body).await
    }
}

/// Waits up to `secs` for `f`.
async fn until(what: &str, secs: u64, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "waited {secs} s for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A server in `mode` (None when its database isn't here: skipped), with its data folder and test database.
async fn server(mode: DbMode, tag: &str, extra: &[(&str, &str)]) -> Option<(forkbase::Running, std::path::PathBuf, Option<PgDb>)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return None;
    }
    let data = temp_dir(tag);
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, extra);
    let r = forkbase::start(cfg).await.expect("started");
    Some((r, data, pg))
}

// ---------------------------------------------------------------- jobs

/// A schedule's server stops between moving `next_at` on and queueing the job: neither happened, and the next pass
/// starts that occurrence, once.
async fn schedule_crash(mode: DbMode) {
    if std::process::Command::new("node").arg("--version").output().is_err() {
        return skip("node is not installed");
    }
    let Some((r, data, _pg)) = server(mode, "race-sched", &[]).await else { return };
    let t = T::new(&r);
    let (s, f) = t
        .svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "tick", "source": "export default async function () { return 1 }" })))
        .await;
    assert!(s == 200 || s == 201, "{f}");
    let (s, sch) = t.svc(M::POST, "/jobs/v1/schedules", Some(json!({ "function": "tick", "cron": "@every 5m" }))).await;
    assert_eq!(s, 201, "{sch}");
    let sid = sch["id"].as_str().unwrap().to_string();
    let due = 1_000_000i64; // long past
    let db = r.app.db.clone();
    let c = db.conn().await.unwrap();
    let crash = fb_core::fault::fail(&format!("jobs.schedule:{sid}"));
    c.execute("update jobs.schedules set next_at = $2 where id = $1", &[&sid, &due]).await.unwrap();
    until("the schedule pass to stop at the fault", 30, || crash.hit()).await;
    let next: i64 = c.query_one("select next_at from jobs.schedules where id = $1", &[&sid]).await.unwrap().get(0);
    assert_eq!(next, due, "the stop rolled the move back: the occurrence is still due");
    let jobs: i64 = c.query_one("select count(*) from jobs.jobs where source = $1", &[&format!("schedule:{sid}")]).await.unwrap().get(0);
    assert_eq!(jobs, 0);
    // the next pass starts it
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let n: i64 = c.query_one("select count(*) from jobs.jobs where source = $1", &[&format!("schedule:{sid}")]).await.unwrap().get(0);
        if n > 0 {
            break;
        }
        assert!(Instant::now() < end, "the occurrence was never started");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let row = c.query_one("select next_at from jobs.schedules where id = $1", &[&sid]).await.unwrap();
    assert!(row.get::<_, i64>(0) > due, "moved on with the job queued");
    let keys = c.query("select dedupe from jobs.jobs where source = $1", &[&format!("schedule:{sid}")]).await.unwrap();
    assert_eq!(keys.len(), 1, "started once");
    assert_eq!(keys[0].get::<_, String>(0), format!("schedule:{sid}:{due}"));
    drop(c);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedule_crash_on_postgres() {
    schedule_crash(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedule_crash_on_chronos() {
    schedule_crash(DbMode::Chronos).await;
}

/// An effect's event, its webhook delivery, its ledger entry and the job it starts are the run's, by the run's id: a job
/// started by an effect is one trigger deeper than the job whose run queued it, so a function that queues the effect it
/// is started by stops. What was kept under the world's name before is put right once, at the next start.
async fn effect_event_run(mode: DbMode) {
    let Some((r, data, pg)) = server(mode, "race-effect-run", &[]).await else { return };
    let t = T::new(&r);
    let got: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
    let g = got.clone();
    let hook = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |b: axum::body::Bytes| {
            g.lock().unwrap().push(serde_json::from_slice(&b).unwrap());
            async { "ok" }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, hook).await.unwrap() });

    let (s, v) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "create table public.orders (id int primary key)" }))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.svc(M::POST, "/agents/v1/webhooks", Some(json!({ "url": url, "events": ["effect.*"] }))).await;
    assert!(s == 200 || s == 201, "{v}");
    let (s, v) = t.svc(M::PUT, "/agents/v1/policies/dispatch", Some(json!({ "toml": "max_rows = 5\n" }))).await;
    assert!(s == 200 || s == 201, "{v}");
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "dispatcher", "policy": "dispatch" }))).await;
    assert_eq!(s, 201, "{v}");
    let (s, v) = t
        .svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "again", "source": "export default async function () { return 1 }" })))
        .await;
    assert!(s == 200 || s == 201, "{v}");
    let (s, trg) = t.svc(M::POST, "/jobs/v1/triggers", Some(json!({ "function": "again", "event": "effect.parcel" }))).await;
    assert!(s == 200 || s == 201, "{trg}");
    // the first pass over the events only notes where they are: let it
    tokio::time::sleep(Duration::from_secs(4)).await;

    let (s, run) = t.svc(M::POST, "/agents/v1/runs", Some(json!({ "agent": "dispatcher" }))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let world = id.replacen("run_", "world_", 1);
    let c = r.app.db.conn().await.unwrap();
    // the run is a job's, itself one trigger deep
    c.execute(
        "insert into jobs.jobs (id, function_id, function, version, status, payload, max_attempts, run_at, source, depth, dedupe, agent_run, \
         created_at, updated_at) values ($1, 'fn_x', 'x', 1, 'succeeded', '{}', 1, 1, 'api', 1, $1, $2, 1, 1)",
        &[&format!("job_of_{id}"), &id],
    )
    .await
    .unwrap();
    let (s, v) = t.svc(M::POST, &format!("/agents/v1/runs/{id}/sql"), Some(json!({ "sql": "notify on merge parcel, '{\"n\": 1}'" }))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.svc(M::POST, &format!("/agents/v1/runs/{id}/propose"), None).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("merged")), "{v}");

    until("the webhook", 90, || !got.lock().unwrap().is_empty()).await;
    let sent = got.lock().unwrap()[0].clone();
    assert_eq!((sent["type"].as_str(), sent["data"]["world"].as_str()), (Some("effect.parcel"), Some(world.as_str())), "{sent}");
    let source = format!("trigger:{}", trg["id"].as_str().unwrap());
    let end = Instant::now() + Duration::from_secs(60);
    let depth: i32 = loop {
        if let Some(row) = c.query("select depth from jobs.jobs where source = $1", &[&source]).await.unwrap().first() {
            break row.get(0);
        }
        assert!(Instant::now() < end, "the effect started no job");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let effects = |v: &Value, key: &str, what: &str| v[key].as_array().unwrap().iter().filter(|e| e[what] == "effect.parcel").count();
    let (_, events) = t.svc(M::GET, &format!("/agents/v1/events?run={id}"), None).await;
    let mut ledger = Value::Null;
    for _ in 0..50 {
        ledger = t.svc(M::GET, &format!("/agents/v1/runs/{id}/ledger"), None).await.1;
        if ledger.to_string().contains("effect.parcel") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        (sent["run"].as_str(), depth, effects(&events, "events", "type"), ledger.to_string().contains("effect.parcel")),
        (Some(id.as_str()), 2, 1, true),
        "the delivery's run, the started job's depth, the run's effect events, and whether its ledger has the effect"
    );

    // as an older version left them, on a database that version was started on last
    for q in [
        "update agents.events set run_id = $1 where run_id = $2 and type = 'effect.parcel'",
        "update observe.ledger set run_id = $1 where run_id = $2 and kind = 'effect.parcel'",
    ] {
        assert_eq!(c.execute(q, &[&world, &id]).await.unwrap(), 1, "{q}");
    }
    c.execute("delete from gateway.settings where key = 'effect_runs_named'", &[]).await.unwrap();
    drop(c);
    r.stop().await;
    let r = forkbase::start(config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[])).await.expect("started again");
    let c = r.app.db.conn().await.unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let mut left = vec![];
        for q in [
            "select count(*) from agents.events where run_id = $1 and type = 'effect.parcel'",
            "select count(*) from observe.ledger where run_id = $1 and kind = 'effect.parcel'",
        ] {
            left.push(c.query_one(q, &[&id]).await.unwrap().get::<_, i64>(0));
        }
        if left == [1, 1] {
            break;
        }
        assert!(Instant::now() < end, "the old event and ledger entry weren't put right: {left:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    drop(c);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn effect_event_run_on_postgres() {
    effect_event_run(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn effect_event_run_on_chronos() {
    effect_event_run(DbMode::Chronos).await;
}

// ---------------------------------------------------------------- storage

fn files_under(dir: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten().map(|e| if e.path().is_dir() { files_under(&e.path()) } else { 1 }).sum()
}

/// Two writes of one file at once (replacements of a file there, then upserts of a file not there yet): the second
/// waits for the first's row lock, each drops the version it really replaced, and only the last version's bytes stay.
async fn replace_race(mode: DbMode) {
    let Some((r, data, _pg)) = server(mode, "race-storage", &[]).await else { return };
    let t = T::new(&r);
    let (s, b) = t.svc(M::POST, "/storage/v1/bucket", Some(json!({ "id": "race" }))).await;
    assert_eq!(s, 200, "{b}");
    let objects = data.join("storage").join("objects");
    let put = |m: M, name: &'static str, body: &'static str, upsert: bool| {
        let t = T { base: t.base.clone(), http: t.http.clone(), service: t.service.clone() };
        tokio::spawn(async move {
            let mut h = vec![("content-type", "text/plain")];
            if upsert {
                h.push(("x-upsert", "true"));
            }
            t.call(m, &format!("/storage/v1/object/race/{name}"), None, &h, Some(body.as_bytes().to_vec())).await
        })
    };
    let read = |name: &'static str| {
        let t = T { base: t.base.clone(), http: t.http.clone(), service: t.service.clone() };
        async move { t.call(M::GET, &format!("/storage/v1/object/race/{name}"), None, &[], None).await }
    };

    // replacements: A stops holding the row's lock; B waits for it, then replaces A's version (not the first)
    let (s, v) = put(M::POST, "a.txt", "v0", false).await.unwrap();
    assert_eq!(s, 200, "{v}");
    let gate = fb_core::fault::pause("storage.record:race/a.txt");
    let a = put(M::PUT, "a.txt", "vA", false);
    until("A to hold the file's lock", 30, || gate.reached()).await;
    let b = put(M::PUT, "a.txt", "vB", false);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!b.is_finished(), "B waits for A's lock");
    gate.release();
    assert_eq!(a.await.unwrap().0, 200);
    assert_eq!(b.await.unwrap().0, 200);
    assert_eq!(read("a.txt").await.1, json!("vB"));
    assert_eq!(files_under(&objects), 1, "the first and A's versions were removed: no bytes without a row");

    // upserts of a file not there yet: A found none and stops; B makes it; A's upsert then meets B's file, rolls
    // back and tries again, replacing (and removing) B's version
    let gate = fb_core::fault::pause("storage.record:race/b.txt");
    let a = put(M::POST, "b.txt", "uA", true);
    until("A to read no file", 30, || gate.reached()).await;
    let (s, v) = put(M::POST, "b.txt", "uB", true).await.unwrap();
    assert_eq!(s, 200, "{v}");
    gate.release();
    assert_eq!(a.await.unwrap().0, 200);
    assert_eq!(read("b.txt").await.1, json!("uA"));
    assert_eq!(files_under(&objects), 2, "one version each for a.txt and b.txt");
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replace_race_on_postgres() {
    replace_race(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replace_race_on_chronos() {
    replace_race(DbMode::Chronos).await;
}

// ---------------------------------------------------------------- agents

/// Run A is being made (Postgres mode: on an attach) when a table is made and run B asks for an attach: the attach
/// A's world is made in stays until A's row is written, and A's world works after.
async fn reattach_race(mode: DbMode) {
    let Some((r, data, _pg)) = server(mode, "race-attach", &[]).await else { return };
    let t = T::new(&r);
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.items (id int primary key, name text); insert into public.items values (1, 'one')").await.unwrap();
    let intent = fb_core::id("race-");
    let gate = fb_core::fault::pause(&format!("agents.create_run:{intent}"));
    let a = {
        let t = T { base: t.base.clone(), http: t.http.clone(), service: t.service.clone() };
        let intent = intent.clone();
        tokio::spawn(async move { t.svc(M::POST, "/agents/v1/runs", Some(json!({ "intent": intent }))).await })
    };
    until("run A to be on its way", 60, || gate.reached()).await;
    c.batch_execute("create table public.more (id int primary key)").await.unwrap();
    let (s, b) = t.svc(M::POST, "/agents/v1/runs", Some(json!({ "intent": "run B" }))).await;
    assert_eq!(s, 201, "{b}");
    gate.release();
    let (s, a) = a.await.unwrap();
    assert_eq!(s, 201, "{a}");
    if mode == DbMode::Postgres {
        let epochs = c
            .query("select id, epoch from agents.runs where id in ($1, $2)", &[&a["id"].as_str().unwrap(), &b["id"].as_str().unwrap()])
            .await
            .unwrap();
        let e: Vec<Option<String>> = epochs.iter().map(|r| r.get(1)).collect();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0], e[1], "B kept A's attach while A was being made");
    }
    // A's world is there
    let token = a["token"].as_str().unwrap();
    let id = a["id"].as_str().unwrap();
    let (s, q) = t
        .call(M::POST, &format!("/agents/v1/runs/{id}/sql"), Some(token), &[("content-type", "application/json")],
              Some(json!({ "sql": "update items set name = 'uno' where id = 1" }).to_string().into_bytes()))
        .await;
    assert_eq!(s, 200, "{q}");
    drop(c);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reattach_race_on_postgres() {
    reattach_race(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reattach_race_on_chronos() {
    reattach_race(DbMode::Chronos).await;
}

/// Expiry selects an open run past its time; before it ends it, the run moves on (to held, as a proposal would):
/// expiry leaves it.
async fn expiry_race(mode: DbMode) {
    let Some((r, data, _pg)) = server(mode, "race-expiry", &[]).await else { return };
    let t = T::new(&r);
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.items (id int primary key)").await.unwrap();
    let (s, run) = t.svc(M::POST, "/agents/v1/runs", Some(json!({ "intent": "slow", "ttl_seconds": 1 }))).await;
    assert_eq!(s, 201, "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let gate = fb_core::fault::pause(&format!("agents.expire:{id}"));
    let agents = r.app.agents.clone().expect("agents");
    let sweep = tokio::spawn(async move { agents.expire().await });
    until("expiry to select the run", 30, || gate.reached()).await;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    c.execute("update agents.runs set status = 'held', updated_at = $2 where id = $1", &[&id, &now]).await.unwrap();
    gate.release();
    sweep.await.unwrap().map_err(|e| e.message).unwrap();
    let status: String = c.query_one("select status from agents.runs where id = $1", &[&id]).await.unwrap().get(0);
    assert_eq!(status, "held", "a run that moved on after it was selected isn't expired");
    drop(c);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expiry_race_on_postgres() {
    expiry_race(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expiry_race_on_chronos() {
    expiry_race(DbMode::Chronos).await;
}

// ---------------------------------------------------------------- startup

/// Two first starts on one database: the first reads no instance row and stops; the second makes one; the first's
/// insert then finds the row taken and reads the second's. One row, one id.
async fn instance_race(mode: DbMode) {
    let Some((r, data, _pg)) = server(mode, "race-instance", &[]).await else { return };
    let db = r.app.db.clone();
    let c = db.conn().await.unwrap();
    c.execute("delete from forkbase.instance", &[]).await.unwrap();
    let gate = fb_core::fault::pause("forkbase.instance");
    let first = {
        let db = db.clone();
        tokio::spawn(async move { forkbase::instance(&db, mode).await })
    };
    until("the first start to read no row", 30, || gate.reached()).await;
    let second = forkbase::instance(&db, mode).await.unwrap();
    gate.release();
    let first = first.await.unwrap().unwrap();
    assert_eq!(first, second, "both starts use one instance");
    let n: i64 = c.query_one("select count(*) from forkbase.instance", &[]).await.unwrap().get(0);
    assert_eq!(n, 1);
    let dup = c.execute("insert into forkbase.instance (id, mode) values ('fbi_second', $1)", &[&mode.as_str()]).await;
    assert!(dup.is_err(), "a second row is refused");
    drop(c);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instance_race_on_postgres() {
    instance_race(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instance_race_on_chronos() {
    instance_race(DbMode::Chronos).await;
}
