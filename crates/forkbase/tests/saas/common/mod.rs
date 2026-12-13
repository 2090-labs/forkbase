//! What the tests share: a fake runtime (each "container" a small HTTP server on the project's port, with a
//! WebSocket echo), a clock the test moves, mail kept in memory, and a world of them behind the real router.
#![allow(dead_code)]

use bytes::Bytes;
use forkbase::saas::config::Config;
use forkbase::saas::runtime::{BoxFut, RunSpec, Runtime};
use forkbase::saas::service::{Clock, Cloud};
use forkbase::saas::store::Store;
use forkbase::saas::{archive, mail, router};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const MIN: u64 = 60;
pub const DAY: u64 = 86400;

pub struct ManualClock(pub AtomicU64);

impl Clock for ManualClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl ManualClock {
    pub fn advance(&self, s: u64) {
        self.0.fetch_add(s, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct Fake {
    pub running: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    pub starts: AtomicUsize,
    pub fail: AtomicBool,
    /// each start's settings, in order
    pub specs: Mutex<Vec<RunSpec>>,
}

/// A project's "container": `/health`, a WebSocket echo (`Upgrade: echo`), and `<ref> <path>` for anything else.
pub async fn project_server(listener: tokio::net::TcpListener, reference: String) {
    let mut conns = tokio::task::JoinSet::new();
    loop {
        let Ok((s, _)) = listener.accept().await else { continue };
        let reference = reference.clone();
        conns.spawn(async move {
            let svc = hyper::service::service_fn(move |mut req: Request<hyper::body::Incoming>| {
                let reference = reference.clone();
                async move {
                    let empty = || Full::new(Bytes::new());
                    if req.headers().contains_key(hyper::header::UPGRADE) {
                        let up = hyper::upgrade::on(&mut req);
                        tokio::spawn(async move {
                            if let Ok(u) = up.await {
                                let mut io = TokioIo::new(u);
                                let mut buf = [0u8; 64];
                                while let Ok(n) = io.read(&mut buf).await {
                                    if n == 0 || io.write_all(&buf[..n]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        });
                        let r = Response::builder()
                            .status(StatusCode::SWITCHING_PROTOCOLS)
                            .header("connection", "upgrade")
                            .header("upgrade", "echo")
                            .body(empty())
                            .unwrap();
                        return Ok::<_, std::convert::Infallible>(r);
                    }
                    if req.uri().path() == "/dashboard/" {
                        return Ok(Response::builder()
                            .header("content-type", "text/html; charset=utf-8")
                            .body(Full::new(Bytes::from_static(b"<html><head></head><body></body></html>")))
                            .unwrap());
                    }
                    if req.uri().path() == "/platform/v1/me" {
                        let ok = req.headers().get("apikey").is_some_and(|v| v == "svc")
                            && req.headers().get("authorization").is_some_and(|v| v == "Bearer svc");
                        return Ok(Response::builder().status(if ok { 200 } else { 401 }).body(empty()).unwrap());
                    }
                    if req.uri().path() == "/health" {
                        return Ok(Response::new(Full::new(Bytes::from_static(b"ok"))));
                    }
                    Ok(Response::new(Full::new(Bytes::from(format!(
                        "{reference} {}",
                        req.uri().path()
                    )))))
                }
            });
            let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(TokioIo::new(s), svc)
                .await;
        });
    }
}

impl Runtime for Fake {
    fn start<'a>(&'a self, spec: &'a RunSpec) -> BoxFut<'a, anyhow::Result<()>> {
        Box::pin(async move {
            if self.fail.load(Ordering::SeqCst) {
                anyhow::bail!("the image is broken");
            }
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.specs.lock().unwrap().push(spec.clone());
            // (what a project writes: a file in its data folder, made once)
            let marker = spec.data_dir.join("rows");
            if !marker.exists() {
                std::fs::write(&marker, format!("data of {}", spec.reference))?;
                let keys = serde_json::json!({ "anon": format!("anon-{}", spec.reference), "service_role": "svc" });
                std::fs::write(spec.data_dir.join("api-keys.json"), keys.to_string())?;
            }
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", spec.port)).await?;
            let h = tokio::spawn(project_server(listener, spec.reference.clone()));
            self.running.lock().unwrap().insert(spec.reference.clone(), h);
            Ok(())
        })
    }

    fn stop<'a>(&'a self, reference: &'a str) -> BoxFut<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let h = self.running.lock().unwrap().remove(reference);
            if let Some(h) = h {
                h.abort();
                let _ = h.await;
            }
            Ok(())
        })
    }

    fn containers(&self) -> BoxFut<'_, anyhow::Result<Vec<(String, bool)>>> {
        Box::pin(async move { Ok(self.running.lock().unwrap().keys().map(|r| (r.clone(), true)).collect()) })
    }

    fn prepare_dir<'a>(&'a self, dir: &'a Path) -> BoxFut<'a, anyhow::Result<()>> {
        Box::pin(async move { Ok(tokio::fs::create_dir_all(dir).await?) })
    }
}

impl Fake {
    pub fn is_running(&self, r: &str) -> bool {
        self.running.lock().unwrap().contains_key(r)
    }
}

#[derive(Default)]
pub struct Mails(pub Mutex<Vec<(String, String, String)>>);

impl mail::Mailer for Mails {
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, _body: &'a str) -> BoxFut<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push((to.to_string(), subject.to_string(), _body.to_string()));
            Ok(())
        })
    }
}

impl Mails {
    pub fn subjects(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().map(|(_, s, _)| s.clone()).collect()
    }
}

pub struct World {
    pub root: PathBuf,
    pub cloud: Arc<Cloud>,
    pub fake: Arc<Fake>,
    pub clock: Arc<ManualClock>,
    pub mails: Arc<Mails>,
    pub router: u16,
}

/// The test config, with `top` (top-level settings) and `tables` (more tables) added.
pub fn config(root: &Path, port_base: u16, top: &str, tables: &str) -> Config {
    let text = format!(
        r#"{top}
base_domain = "test.local"
admin_token_file = "/nonexistent"
data_root = "{root}/data"
state_db = "{root}/state.db"
port_base = {port_base}
port_count = 8
wake_timeout_s = 10
create_timeout_s = 10
{console}
[archive]
kind = "dir"
dir = "{root}/archive"
{tables}
"#,
        root = root.display(),
        console = if top.contains("console_url") {
            ""
        } else {
            "console_url = \"https://console.test\""
        }
    );
    let c: Config = toml::from_str(&text).unwrap();
    c.check().unwrap();
    c
}

pub async fn world(tag: &str, port_base: u16) -> World {
    world_with(tag, port_base, "", "").await
}

pub async fn world_with(tag: &str, port_base: u16, top: &str, tables: &str) -> World {
    let root = std::env::temp_dir().join(format!("fbcloud-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data")).unwrap();
    let (fake, clock, mails) = (
        Arc::new(Fake::default()),
        Arc::new(ManualClock(AtomicU64::new(1_800_000_000))),
        Arc::new(Mails::default()),
    );
    let c = config(&root, port_base, top, tables);
    let cloud = Cloud::new(
        c.clone(),
        Store::open(&c.state_db).unwrap(),
        fake.clone(),
        Arc::from(archive::from_config(&c.archive)),
        mails.clone(),
        clock.clone(),
    );
    cloud.reconcile().await.unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router = l.local_addr().unwrap().port();
    tokio::spawn(router::serve(l, cloud.clone()));
    World {
        root,
        cloud,
        fake,
        clock,
        mails,
        router,
    }
}

impl World {
    /// GET `path` on `host` through the router: (status, body).
    pub async fn get(&self, host: &str, path: &str, accept: &str) -> (StatusCode, String) {
        let client: hyper_util::client::legacy::Client<_, Full<Bytes>> =
            hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build_http();
        let req = Request::get(format!("http://127.0.0.1:{}{path}", self.router))
            .header("host", host)
            .header("accept", accept)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = client.request(req).await.unwrap();
        let status = resp.status();
        (
            status,
            String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned(),
        )
    }

    pub fn state(&self, r: &str) -> String {
        let p = self.cloud.get(r).unwrap().unwrap();
        self.cloud.describe(&p)["state"].as_str().unwrap().to_string()
    }
}
