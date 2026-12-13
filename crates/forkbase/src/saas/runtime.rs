//! Native projects share the Forkbase binary. Docker is an optional isolation boundary.

use anyhow::{Context, Result, bail};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;
use tokio::process::Command;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The image's user (distroless `nonroot`): a project's data folder belongs to it.
pub const DATA_UID: u32 = 65532;

/// One start of a project's container.
#[derive(Clone, Debug)]
pub struct RunSpec {
    pub reference: String,
    /// Published on `127.0.0.1:<port>`, the container's 8000.
    pub port: u16,
    pub image: String,
    /// Mounted as `/data`.
    pub data_dir: PathBuf,
    pub memory_mb: u64,
    pub cpus: f64,
    pub pids: u32,
    pub env: Vec<(String, String)>,
    /// Names the container resolves to given addresses (`host.docker.internal` to where fbcloud takes its emails).
    pub hosts: Vec<(String, String)>,
}

pub trait Runtime: Send + Sync {
    /// Direct dispatch is available when this process owns the project's Axum service.
    fn routes(&self, _reference: &str) -> Option<axum::Router> {
        None
    }
    fn app(&self, _reference: &str) -> Option<crate::App> {
        None
    }
    fn native(&self) -> bool {
        false
    }
    /// Starts the project's container (one left from before is removed first).
    fn start<'a>(&'a self, spec: &'a RunSpec) -> BoxFut<'a, Result<()>>;
    /// Stops it cleanly (its engine gets 30 s to finish writing) and removes it. No container: nothing to do.
    fn stop<'a>(&'a self, reference: &'a str) -> BoxFut<'a, Result<()>>;
    /// The projects that have a container, and whether it runs.
    fn containers(&self) -> BoxFut<'_, Result<Vec<(String, bool)>>>;
    fn running<'a>(&'a self, reference: &'a str) -> BoxFut<'a, Result<bool>> {
        Box::pin(async move {
            Ok(self.containers().await?.iter().any(|(r, up)| r == reference && *up))
        })
    }
    /// Makes a project's data folder, owned by the image's user.
    fn prepare_dir<'a>(&'a self, dir: &'a Path) -> BoxFut<'a, Result<()>>;
}

pub fn container_name(reference: &str) -> String {
    format!("fb-{reference}")
}

/// Waits until `http://127.0.0.1:<port>/health` answers 200, up to `timeout`.
pub async fn wait_healthy(port: u16, timeout: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if health(port).await {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("not healthy on port {port} within {} s", timeout.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn health(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let go = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        s.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .ok()?;
        let mut buf = [0u8; 16];
        let n = s.read(&mut buf).await.ok()?;
        Some(buf[..n].starts_with(b"HTTP/1.1 200"))
    };
    tokio::time::timeout(Duration::from_secs(2), go)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// The Docker CLI on this machine.
pub struct Docker;

async fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker").args(args).output().await.context("running docker")?;
    if !out.status.success() {
        bail!(
            "docker {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Runtime for Docker {
    fn start<'a>(&'a self, s: &'a RunSpec) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            let name = container_name(&s.reference);
            let _ = docker(&["rm", "-f", &name]).await;
            let (publish, volume) = (
                format!("127.0.0.1:{}:8000", s.port),
                format!("{}:/data", s.data_dir.display()),
            );
            let (memory, cpus, pids) = (format!("{}m", s.memory_mb), format!("{}", s.cpus), s.pids.to_string());
            let label = format!("fbcloud.ref={}", s.reference);
            let mut args: Vec<String> = [
                "run",
                "-d",
                "--name",
                &name,
                "--restart",
                "no",
                "-p",
                &publish,
                "-v",
                &volume,
                "--memory",
                &memory,
                "--memory-swap",
                &memory,
                "--cpus",
                &cpus,
                "--pids-limit",
                &pids,
                "--init",
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--tmpfs",
                "/tmp:rw,size=64m",
                "--label",
                &label,
                "--log-opt",
                "max-size=10m",
                "--log-opt",
                "max-file=2",
            ]
            .map(String::from)
            .to_vec();
            // Pass secrets in the CLI environment, never in the process arguments.
            for (k, _) in &s.env {
                args.push("-e".into());
                args.push(k.clone());
            }
            for (name, ip) in &s.hosts {
                args.push("--add-host".into());
                args.push(format!("{name}:{ip}"));
            }
            args.push(s.image.clone());
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = Command::new("docker").args(&refs)
                .envs(s.env.iter().map(|(k,v)| (k,v))).output().await.context("starting tenant")?;
            if !output.status.success() {
                bail!("starting tenant: {}", String::from_utf8_lossy(&output.stderr).trim());
            }
            Ok(())
        })
    }

    fn stop<'a>(&'a self, reference: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            let name = container_name(reference);
            match docker(&["stop", "-t", "30", &name]).await {
                Ok(_) => {}
                Err(e) if e.to_string().contains("No such container") => return Ok(()),
                Err(e) => return Err(e),
            }
            match docker(&["rm", &name]).await {
                Err(e) if !e.to_string().contains("No such container") => Err(e),
                _ => Ok(()),
            }
        })
    }

    fn containers(&self) -> BoxFut<'_, Result<Vec<(String, bool)>>> {
        Box::pin(async move {
            let out = docker(&[
                "ps",
                "-a",
                "--filter",
                "label=fbcloud.ref",
                "--format",
                "{{.Label \"fbcloud.ref\"}} {{.State}}",
            ])
            .await?;
            Ok(out
                .lines()
                .filter_map(|l| l.split_once(' '))
                .map(|(r, s)| (r.to_string(), s.trim() == "running"))
                .collect())
        })
    }

    fn prepare_dir<'a>(&'a self, dir: &'a Path) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            tokio::fs::create_dir_all(dir)
                .await
                .with_context(|| format!("making {}", dir.display()))?;
            std::os::unix::fs::chown(dir, Some(DATA_UID), Some(DATA_UID))
                .with_context(|| format!("giving {} to uid {DATA_UID} (fbcloud runs as root)", dir.display()))?;
            Ok(())
        })
    }
}

#[derive(Default)]
pub struct Native {
    local_development: bool,
    apps: std::sync::Mutex<std::collections::HashMap<String, (crate::Running, axum::Router)>>,
}

impl Native {
    pub fn new(config: &super::config::Config) -> Result<Self> {
        config.check()?;
        Ok(Self { local_development: config.local_development, ..Self::default() })
    }
}

impl Runtime for Native {
    fn app(&self, reference: &str) -> Option<crate::App> {
        self.apps.lock().unwrap().get(reference).map(|(running, _)| running.app.clone())
    }

    fn native(&self) -> bool {
        true
    }

    fn routes(&self, reference: &str) -> Option<axum::Router> {
        self.apps.lock().unwrap().get(reference).map(|(_, routes)| routes.clone())
    }

    fn start<'a>(&'a self, spec: &'a RunSpec) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            // Config::from_parts never imports the operator's environment or another project's file.
            let dir = spec.data_dir.canonicalize()?;
            let pg = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
            let mut env = spec.env.clone();
            for (key, value) in &mut env {
                if key == "FORKBASE_OWNER_PASSWORD_FILE" {
                    *value = dir.join(".owner-password").display().to_string();
                }
            }
            env.extend([
                ("FORKBASE_LISTEN".into(), format!("127.0.0.1:{}", spec.port)),
                ("FORKBASE_DATA".into(), dir.display().to_string()),
                ("FORKBASE_CHRONOS_PG_LISTEN".into(), pg.to_string()),
                ("FORKBASE_PROJECTS".into(), "off".into()),
                ("FORKBASE_JOBS".into(), if self.local_development { "on" } else { "off" }.into()),
                ("FORKBASE_GATEWAY_ACTIONS".into(), "off".into()),
            ]);
            let mut config = fb_core::Config::from_parts(None, &dir.join("forkbase.toml"), env, &dir)?;
            config.branches = self.local_development;
            let app = crate::start(config).await.map_err(anyhow::Error::msg)?;
            let routes = crate::http::router(app.app.clone());
            self.apps.lock().unwrap().insert(spec.reference.clone(), (app, routes));
            Ok(())
        })
    }

    fn stop<'a>(&'a self, reference: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            let running = self.apps.lock().unwrap().remove(reference);
            if let Some((app, _)) = running {
                app.stop().await;
            }
            Ok(())
        })
    }

    fn containers(&self) -> BoxFut<'_, Result<Vec<(String, bool)>>> {
        Box::pin(async move { Ok(self.apps.lock().unwrap().keys().map(|r| (r.clone(), true)).collect()) })
    }

    fn prepare_dir<'a>(&'a self, dir: &'a Path) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            let mut builder = tokio::fs::DirBuilder::new();
            builder.mode(0o700).create(dir).await?;
            Ok(())
        })
    }
}
