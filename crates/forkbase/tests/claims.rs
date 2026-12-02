//! The claims desk example (`examples/claims`) end to end, in both database modes: its app sets Forkbase up and runs,
//! and its own check (`test.mjs`) files claims, sees a small one merge on its own and a large one held, approves it,
//! and reads the ledger. Needs Node 22.

use crate::common::*;
use fb_core::DbMode;
use std::path::PathBuf;
use std::process::Stdio;

fn node() -> bool {
    let ok = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        skip("node is not installed");
    }
    ok
}

async fn flow(mode: DbMode) {
    if !node() {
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
    let data = temp_dir("claims");
    // postgres mode: the engine's copy of the data refreshes every second, and the app waits two before a job starts
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_REFRESH_EVERY_S", "1")]);
    let delay = if mode == DbMode::Postgres { "2" } else { "0" };
    let r = forkbase::start(cfg).await.unwrap();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/claims");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut app = tokio::process::Command::new("node")
        .arg("app/server.mjs")
        .current_dir(&example)
        .env("FORKBASE_URL", format!("http://{}", r.addr))
        .env("FORKBASE_SERVICE_KEY", &r.keys.service_role)
        .env("PORT", port.to_string())
        .env("CLAIMS_DELAY_S", delay)
        .env_remove("ANTHROPIC_API_KEY")
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let check = tokio::time::timeout(
        std::time::Duration::from_secs(240),
        tokio::process::Command::new("node").arg("test.mjs").arg(format!("http://127.0.0.1:{port}")).current_dir(&example).output(),
    )
    .await
    .expect("the claims check took over 4 minutes")
    .unwrap();
    let _ = app.kill().await;
    let out = String::from_utf8_lossy(&check.stdout);
    let err = String::from_utf8_lossy(&check.stderr);
    assert!(check.status.success() && out.contains("claims desk: all good"), "{mode:?}:\n{out}\n{err}");
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claims_example_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claims_example_on_chronos() {
    flow(DbMode::Chronos).await;
}
