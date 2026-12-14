//! A project's whole life through the real router, with a fake runtime (each "container" a small HTTP server on the
//! project's port, with a WebSocket echo), a clock the test moves, and the archive in a folder.

use crate::common::*;
use forkbase::saas::runtime::Runtime;
use forkbase::saas::service::Cloud;
use forkbase::saas::store::Store;
use forkbase::saas::{archive, router};
use hyper::StatusCode;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_project_sleeps_wakes_pauses_restores_and_goes() {
    // Exercise a custom idle and retention policy independently of the deployment defaults.
    let w = world_with(
        "life",
        41200,
        "sleep_after_s = 900\npause_after_s = 604800\ndelete_after_s = 7776000\nwarn_pause_before_s = 172800\nwarn_delete_before_s = 864000",
        "",
    )
    .await;
    let made = w
        .cloud
        .create("My app", " Owner@Example.com ", "password123", None)
        .await
        .unwrap();
    let r = made.project.reference.clone();
    let host = format!("{r}.test.local");
    assert_eq!(r.len(), 20);
    assert_eq!(made.keys["anon"], format!("anon-{r}"));
    assert_eq!(made.project.owner_email, "owner@example.com");
    assert_eq!(w.state(&r), "awake");
    // the first start makes the owner, from a password file that's gone once it's up; the plan's settings apply
    let first = w.fake.specs.lock().unwrap()[0].clone();
    let env: HashMap<_, _> = first.env.iter().cloned().collect();
    assert_eq!(env["FORKBASE_OWNER_EMAIL"], "owner@example.com");
    assert_eq!(env["FORKBASE_EXTERNAL_URL"], format!("https://{r}.test.local"));
    assert_eq!(env["FORKBASE_JOBS"], "false");
    assert_eq!(env["FORKBASE_GATEWAY_ACTIONS"], "auto");
    assert_eq!(env["FORKBASE_SAAS_TENANT"], "true");
    assert_eq!(env["FORKBASE_ALLOW_PRIVATE_URLS"], "false");
    assert_eq!(env["FORKBASE_DB"], "chronos");
    assert!(!w.root.join("data").join(&r).join(".owner-password").exists());

    // through the router; unknown and reserved names aren't projects
    assert_eq!(
        w.get(&host, "/rest/v1/items", "*/*").await,
        (StatusCode::OK, format!("{r} /rest/v1/items"))
    );
    assert_eq!(
        w.get(&format!("{}:443", host.to_uppercase()), "/x", "*/*").await.0,
        StatusCode::OK
    );
    assert_eq!(
        w.get("abcdefghijklmnopqrst.test.local", "/", "*/*").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(w.get("www.test.local", "/", "*/*").await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.get(&format!("{r}.other.domain"), "/", "*/*").await.0, StatusCode::NOT_FOUND);

    // idle 10 minutes: awake; 16: asleep, its container gone
    w.clock.advance(10 * MIN);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "awake");
    w.clock.advance(6 * MIN);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "asleep");
    assert!(!w.fake.is_running(&r));

    // a request wakes it, and is answered; later starts don't make the owner again
    assert_eq!(w.get(&host, "/again", "*/*").await, (StatusCode::OK, format!("{r} /again")));
    assert_eq!(w.state(&r), "awake");
    assert_eq!(w.fake.starts.load(Ordering::SeqCst), 2);
    assert!(
        !w.fake.specs.lock().unwrap()[1]
            .env
            .iter()
            .any(|(k, _)| k.starts_with("FORKBASE_OWNER"))
    );

    // health checks don't keep it awake
    w.clock.advance(16 * MIN);
    assert_eq!(w.get(&host, "/health", "*/*").await.0, StatusCode::OK);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "asleep");

    // many requests at once to an asleep project: one wake, every one answered
    let before = w.fake.starts.load(Ordering::SeqCst);
    let w = Arc::new(w);
    let mut all = tokio::task::JoinSet::new();
    for i in 0..20 {
        let (w, host) = (w.clone(), host.clone());
        all.spawn(async move { w.get(&host, &format!("/n{i}"), "*/*").await.0 });
    }
    while let Some(s) = all.join_next().await {
        assert_eq!(s.unwrap(), StatusCode::OK);
    }
    assert_eq!(w.fake.starts.load(Ordering::SeqCst), before + 1);

    // an open WebSocket keeps it awake; closed, it sleeps
    let mut ws = tokio::net::TcpStream::connect(("127.0.0.1", w.router)).await.unwrap();
    ws.write_all(
        format!("GET /realtime HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut head = vec![0u8; 512];
    let n = ws.read(&mut head).await.unwrap();
    assert!(
        String::from_utf8_lossy(&head[..n]).starts_with("HTTP/1.1 101"),
        "{}",
        String::from_utf8_lossy(&head[..n])
    );
    w.clock.advance(30 * MIN);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "awake");
    ws.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    ws.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
    drop(ws);
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.clock.advance(16 * MIN);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "asleep");

    // five days quiet: warned; seven: paused only once the warning has had its two days
    w.clock.advance(5 * DAY);
    w.cloud.sweep().await;
    assert_eq!(w.mails.subjects(), ["Your Forkbase project My app pauses in 2 days"]);
    assert_eq!(w.state(&r), "asleep");
    w.clock.advance(DAY);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "asleep");
    w.clock.advance(DAY + 1);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "paused");
    assert!(!w.root.join("data").join(&r).exists(), "off the server");
    assert!(w.root.join("archive").join(format!("{r}.tar.gz")).exists());
    assert_eq!(w.mails.subjects().last().unwrap(), "Your Forkbase project My app is paused");
    let (s, body) = w.get(&host, "/rest/v1/items", "application/json").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        body.contains("project_paused") && body.contains("https://console.test"),
        "{body}"
    );
    let (s, page) = w.get(&host, "/", "text/html,*/*").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(page.contains("This project is paused"), "{page}");

    // restored: its data back, awake, the archive gone
    w.cloud.restore(&r).await.unwrap();
    assert_eq!(w.state(&r), "awake");
    assert_eq!(
        std::fs::read_to_string(w.root.join("data").join(&r).join("rows")).unwrap(),
        format!("data of {r}")
    );
    assert!(!w.root.join("archive").join(format!("{r}.tar.gz")).exists());
    assert_eq!(w.get(&host, "/back", "*/*").await, (StatusCode::OK, format!("{r} /back")));

    // abandoned again: warned, paused, warned of deletion at 80 days, deleted after 90
    w.clock.advance(6 * DAY);
    w.cloud.sweep().await;
    w.clock.advance(2 * DAY);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "paused");
    w.clock.advance(81 * DAY);
    w.cloud.sweep().await;
    assert_eq!(
        w.mails.subjects().last().unwrap(),
        "Your Forkbase project My app will be deleted in 10 days"
    );
    assert_eq!(w.state(&r), "paused");
    w.clock.advance(10 * DAY);
    w.cloud.sweep().await;
    assert_eq!(w.mails.subjects().last().unwrap(), "Your Forkbase project My app is deleted");
    assert_eq!(w.get(&host, "/", "*/*").await.0, StatusCode::NOT_FOUND);
    assert!(!w.root.join("archive").join(format!("{r}.tar.gz")).exists());
    assert!(w.cloud.list(None).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn public_tenants_keep_hosted_restrictions_and_respect_the_kill_switch() {
    let w = world_with(
        "hosted",
        41950,
        "",
        r#"[plans.free]
memory_mb = 512
cpus = 0.5
env = { FORKBASE_GATEWAY_ACTIONS = "off", FORKBASE_ALLOW_PRIVATE_URLS = "true", FORKBASE_SAAS_TENANT = "false" }"#,
    )
    .await;
    let project = w.cloud.create("Hosted", "tenant@example.test", "password123", None).await.unwrap();
    let spec = w.fake.specs.lock().unwrap()[0].clone();
    let env: HashMap<_, _> = spec.env.into_iter().collect();
    assert_eq!(env["FORKBASE_SAAS_TENANT"], "true");
    assert_eq!(env["FORKBASE_GATEWAY_ACTIONS"], "off");
    assert_eq!(env["FORKBASE_ALLOW_PRIVATE_URLS"], "false");
    w.cloud.delete(&project.project.reference).await.unwrap();
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_wake_is_retried_and_a_restart_puts_things_right() {
    let w = world("fail", 41300).await;
    let r = w
        .cloud
        .create("b", "b@example.com", "password123", None)
        .await
        .unwrap()
        .project
        .reference;
    let host = format!("{r}.test.local");
    w.cloud.sleep(&r, true).await.unwrap();
    // a wake that fails: 503 with Retry-After, still asleep; the next request wakes it
    w.fake.fail.store(true, Ordering::SeqCst);
    let (s, body) = w.get(&host, "/", "*/*").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(w.state(&r), "asleep");
    w.fake.fail.store(false, Ordering::SeqCst);
    assert_eq!(w.get(&host, "/", "*/*").await.0, StatusCode::OK);

    // fbcloud starting again on a machine whose containers are gone (a reboot): awake becomes asleep, woken on use
    let c = w.cloud.config.clone();
    let fresh = Arc::new(Fake::default());
    let again = Cloud::new(
        c.clone(),
        Store::open(&c.state_db).unwrap(),
        fresh.clone(),
        Arc::from(archive::from_config(&c.archive)),
        w.mails.clone(),
        w.clock.clone(),
    );
    w.fake.stop(&r).await.unwrap();
    again.reconcile().await.unwrap();
    let p = again.get(&r).unwrap().unwrap();
    assert_eq!(again.describe(&p)["state"], "asleep");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(router::serve(l, again.clone()));
    let w2 = World {
        root: w.root.clone(),
        cloud: again,
        fake: fresh,
        clock: w.clock.clone(),
        mails: w.mails.clone(),
        router: port,
    };
    assert_eq!(w2.get(&host, "/after", "*/*").await, (StatusCode::OK, format!("{r} /after")));

    // bad input is refused before anything is made
    for (n, e, pw) in [
        ("", "a@b.c", "password123"),
        ("x", "nope", "password123"),
        ("x", "a@b.c", "short"),
    ] {
        let err = w2.cloud.create(n, e, pw, None).await.err().unwrap();
        assert!(err.downcast_ref::<forkbase::saas::service::Invalid>().is_some(), "{err:#}");
    }
    assert_eq!(w2.cloud.list(None).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test]
async fn docker_workers_resume_without_traffic_and_respect_manual_pause() {
    let w = world_with(
        "resident",
        42050,
        "runtime = \"docker\"",
        "[plans.free]\nmemory_mb = 768\ncpus = 0.5\nsleeps = false\nenv = { FORKBASE_BRANCHES = \"true\", FORKBASE_JOBS = \"true\" }",
    ).await;
    let p = w.cloud.create("Worker", "worker@example.test", "password123", None).await.unwrap();
    let r = &p.project.reference;
    let env: std::collections::HashMap<_, _> = w.fake.specs.lock().unwrap()[0].env.clone().into_iter().collect();
    assert_eq!(env["FORKBASE_BRANCHES"], "true");
    assert_eq!(env["FORKBASE_PROJECTS"], "off");
    assert_eq!(env["FORKBASE_JOBS"], "true");
    assert_eq!(env["FORKBASE_SAAS_MCP_KEY"].len(), 64);
    w.clock.advance(8 * DAY);
    w.cloud.sweep().await;
    assert!(w.fake.is_running(r));
    w.fake.stop(r).await.unwrap();
    w.cloud.sweep().await;
    assert!(w.fake.is_running(r));
    w.cloud.sleep(r, true).await.unwrap();
    w.cloud.start_workers().await.unwrap();
    assert!(w.fake.is_running(r));
    assert!(w.cloud.pause(r).await.unwrap());
    w.cloud.start_workers().await.unwrap();
    w.cloud.sweep().await;
    assert!(!w.fake.is_running(r));
    w.cloud.delete(r).await.unwrap();
}
