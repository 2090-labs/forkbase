//! Runs the bundled engine: `chronos serve <folder>` on loopback, started again if it stops (a second, then up to a
//! minute between tries), stopped with SIGTERM (then SIGKILL after 10 s) when Chronobase stops.
//!
//! Chronobase proves the engine it talks to is the one it started before it sends it anything: each start gets a port
//! of its own, picked then, and a TLS certificate of its own, signed by an authority made for this supervisor alone
//! (kept in memory, never written anywhere). The HTTP client and the database pool trust that authority only (see
//! `client::pinned_client`, `Supervisor::ca_pem`); it lasts as long as the supervisor, so a restarted engine is
//! trusted by connections made before it. The engine is
//! given only the environment it needs (see `clean_env`), never Chronobase's own secrets. Ported from
//! chronos-gateway's `supervisor.rs`, for one engine.

use crate::client::{Engine, Target};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// How to run the engine.
#[derive(Clone)]
pub struct Spec {
    /// The `chronos` program (see `find_bin`).
    pub bin: PathBuf,
    /// The engine's database folder (`chronos serve` makes it if it is new).
    pub folder: PathBuf,
    /// Where the supervisor keeps the engine's certificate, key and log (mode 600 files).
    pub state: PathBuf,
    /// The Postgres protocol's address; None: off.
    pub pg_listen: Option<SocketAddr>,
    /// The database's own user's token (`CHRONOS_ADMIN_TOKEN`).
    pub admin_token: String,
    /// The server token (`CHRONOS_TOKEN`): every other login must prove it, or be an agent's or a role's.
    pub token: String,
    /// Turn the engine's `protect_main` off before it serves, so clients write `main` as they would a Postgres
    /// (agents still work in worlds). The engine allows that only from its own shell, so it is done here.
    pub open_main: bool,
    /// Attach mode: a file (mode 600) holding the Postgres URL the folder is attached to (`CHRONOS_SOURCE_FILE`).
    /// The engine writes merges into main there and refreshes main from it every `refresh_every_s`.
    pub source_file: Option<PathBuf>,
    pub refresh_every_s: u64,
}

/// Attaches a new `folder` to the Postgres whose URL is in `source_file` (mode 600): `tables` (schema-less names in
/// `public`, each with a key) are copied, and merges into main are written back there. The folder must not exist.
pub async fn attach(bin: &Path, folder: &Path, source_file: &Path, tables: &[String]) -> Result<String, String> {
    if tables.is_empty() {
        return Err("no tables to attach".into());
    }
    let mut cmd = tokio::process::Command::new(bin);
    clean_env(&mut cmd);
    cmd.arg("attach")
        .arg(folder)
        .arg("--tables")
        .arg(tables.join(","))
        .arg("--yes")
        .env("CHRONOS_SOURCE_FILE", source_file)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(600), cmd.output())
        .await
        .map_err(|_| "attaching didn't finish within 10 minutes".to_string())?
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(format!("chronos attach: {}", text.trim())) }
}

/// Turns `protect_main` off in `folder`, through the engine's own shell (`chronos <folder>`, a statement on stdin).
pub async fn open_main(bin: &Path, folder: &Path) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut cmd = tokio::process::Command::new(bin);
    clean_env(&mut cmd);
    cmd.arg(folder)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(b"alter system set protect_main = off;\n").await.map_err(|e| e.to_string())?;
    }
    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .map_err(|_| "the engine's shell didn't finish within 60 s".to_string())?
        .map_err(|e| e.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() && text.contains("ALTER SYSTEM") {
        Ok(())
    } else {
        Err(format!("turning the engine's protect_main off: {}", text.trim()))
    }
}

impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spec")
            .field("bin", &self.bin)
            .field("folder", &self.folder)
            .field("pg_listen", &self.pg_listen)
            .finish_non_exhaustive()
    }
}

/// The `chronos` program: `configured` if given (it must exist), else `chronos` next to this program, else
/// `<prefix>/lib/chronobase/chronos` beside its `bin/`, else the first `chronos` on PATH.
pub fn find_bin(configured: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = configured {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(format!("the chronos engine {} isn't there (chronos.bin / CHRONOBASE_CHRONOS_BIN)", p.display()))
        };
    }
    let name = if cfg!(windows) { "chronos.exe" } else { "chronos" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for c in [dir.join(name), dir.join("../lib/chronobase").join(name)] {
                if c.is_file() {
                    return Ok(c);
                }
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let c = dir.join(name);
            if c.is_file() {
                return Ok(c);
            }
        }
    }
    Err("no chronos engine found: install it (https://github.com/2090-labs/Chronos-DB/releases), put it on PATH or \
         next to chronobase, or set CHRONOBASE_CHRONOS_BIN"
        .into())
}

/// What the engine's process keeps of Chronobase's environment: what a program needs to run, and the engine's own
/// `CHRONOS_` settings (its limits, `CHRONOS_KEY`) but those Chronobase sets itself. Never `CHRONOBASE_` settings,
/// database URLs, or anything else.
const KEPT: [&str; 16] = [
    "PATH", "HOME", "USER", "LOGNAME", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "SSL_CERT_FILE",
    "SSL_CERT_DIR", "RUST_LOG", "RUST_BACKTRACE", "SYSTEMROOT",
];

const NOT_KEPT: [&str; 10] = [
    "CHRONOS_ENGINE_URL", "CHRONOS_BIN", "CHRONOS_ADMIN_TOKEN", "CHRONOS_TOKEN", "CHRONOS_SOURCE_URL",
    "CHRONOS_SOURCE_FILE", "CHRONOS_TLS_CERT", "CHRONOS_TLS_KEY", "CHRONOS_TLS_CLIENT_CA", "CHRONOS_TLS_CLIENT_CERT",
];

/// Whether Chronobase's variable `name` is handed to the engine (see `KEPT`).
pub fn kept(name: &str) -> bool {
    KEPT.contains(&name) || (name.starts_with("CHRONOS_") && !NOT_KEPT.contains(&name) && !name.starts_with("CHRONOS_TEST_"))
}

fn clean_env(cmd: &mut tokio::process::Command) {
    cmd.env_clear();
    for (k, v) in std::env::vars_os() {
        if k.to_str().is_some_and(kept) {
            cmd.env(k, v);
        }
    }
}

/// The authority that signs the engine's certificates, for one supervisor's life: its key is only in memory.
pub struct Authority {
    cert: rcgen::Certificate,
    key: rcgen::KeyPair,
}

impl Authority {
    pub fn new() -> Result<Authority, String> {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
        let mk = || -> Result<Authority, rcgen::Error> {
            let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
            let mut ca = CertificateParams::new(Vec::<String>::new())?;
            ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
            ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            ca.distinguished_name.push(DnType::CommonName, format!("chronobase engine {}", cb_core::id("")));
            let cert = ca.self_signed(&key)?;
            Ok(Authority { cert, key })
        };
        mk().map_err(|e| format!("making the engine's authority: {e}"))
    }

    pub fn pem(&self) -> String {
        self.cert.pem()
    }

    /// A certificate for the loopback addresses and the database listener's own address, and its key (PEM).
    fn leaf(&self, pg_listen: Option<SocketAddr>) -> Result<(String, String), rcgen::Error> {
        use rcgen::{CertificateParams, DnType, KeyPair, SanType};
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut leaf = CertificateParams::new(Vec::<String>::new())?;
        leaf.subject_alt_names = cert_ips(pg_listen).into_iter().map(SanType::IpAddress).collect();
        leaf.distinguished_name.push(DnType::CommonName, "chronos engine");
        let leaf = leaf.signed_by(&key, &self.cert, &self.key)?;
        Ok((leaf.pem(), key.serialize_pem()))
    }
}

/// The addresses the engine's certificate names: both loopbacks (the HTTP client uses 127.0.0.1), and the database
/// listener's address when it is a specific one (the pool connects there).
fn cert_ips(pg_listen: Option<SocketAddr>) -> Vec<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let mut ips = vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)];
    if let Some(a) = pg_listen
        && !a.ip().is_unspecified()
        && !ips.contains(&a.ip())
    {
        ips.push(a.ip());
    }
    ips
}

/// A free loopback port now, and this start's certificate, signed by `ca` (written to `state`, mode 600).
fn listen_here(state: &Path, ca: &Authority, pg_listen: Option<SocketAddr>) -> Result<u16, String> {
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let (cert, key) = ca.leaf(pg_listen).map_err(|e| format!("making the engine's certificate: {e}"))?;
    for (name, text) in [("engine-tls.key", &key), ("engine-tls.pem", &cert)] {
        cb_core::write_private(&state.join(name), text.as_bytes()).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(port)
}

struct Shared {
    stopping: AtomicBool,
    /// The running engine's pid; 0: none.
    pid: AtomicU32,
}

/// The running engine. Dropping it doesn't stop the engine: call `stop`.
pub struct Supervisor {
    shared: Arc<Shared>,
    ca_pem: String,
    engine: Engine,
    task: tokio::task::JoinHandle<()>,
}

impl Supervisor {
    /// Starts the engine and waits (up to 60 s) until it answers; it is kept running until `stop`.
    pub async fn start(spec: Spec, engine: Engine) -> Result<Supervisor, String> {
        std::fs::create_dir_all(&spec.state).map_err(|e| format!("{}: {e}", spec.state.display()))?;
        if spec.admin_token.chars().count() < 24 || spec.token.chars().count() < 24 {
            return Err("the engine's tokens must be at least 24 characters".into());
        }
        if spec.open_main {
            open_main(&spec.bin, &spec.folder).await?;
        }
        let shared = Arc::new(Shared { stopping: AtomicBool::new(false), pid: AtomicU32::new(0) });
        let ca = Arc::new(Authority::new()?);
        let ca_pem = ca.pem();
        let task = tokio::spawn(keep_running(spec.clone(), engine.clone(), shared.clone(), ca));
        let sup = Supervisor { shared, ca_pem, engine: engine.clone(), task };
        for _ in 0..240 {
            if engine.healthy().await {
                return Ok(sup);
            }
            if sup.task.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        sup.stop().await;
        Err(format!(
            "the chronos engine didn't start within 60 s: see {}",
            spec.state.join("engine.log").display()
        ))
    }

    /// The authority the engine's certificates are signed by (PEM): trust it, and only it, to reach the engine.
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// The engine's pid, while it runs.
    pub fn pid(&self) -> Option<u32> {
        Some(self.shared.pid.load(Ordering::SeqCst)).filter(|p| *p != 0)
    }

    /// Stops the engine (SIGTERM: it closes its folder cleanly; SIGKILL after 10 s) and doesn't start it again.
    pub async fn stop(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        let pid = self.shared.pid.load(Ordering::SeqCst);
        if pid != 0 {
            signal(pid, Sig::Term);
            for _ in 0..100 {
                if self.shared.pid.load(Ordering::SeqCst) == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let pid = self.shared.pid.load(Ordering::SeqCst);
            if pid != 0 {
                tracing::warn!("the chronos engine didn't stop within 10 s: killing it");
                signal(pid, Sig::Kill);
                for _ in 0..50 {
                    if self.shared.pid.load(Ordering::SeqCst) == 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
        self.task.abort();
        self.engine.clear();
    }
}

enum Sig {
    Term,
    Kill,
}

#[allow(unused_variables)]
fn signal(pid: u32, sig: Sig) {
    #[cfg(unix)]
    // SAFETY: kill(2) takes any pid and signal; this pid is the engine's, which this process started and hasn't reaped
    unsafe {
        libc::kill(pid as libc::pid_t, match sig {
            Sig::Term => libc::SIGTERM,
            Sig::Kill => libc::SIGKILL,
        });
    }
}

/// On Linux, the engine is told to stop when Chronobase dies, however it dies.
#[allow(unused_variables)]
fn dies_with_parent(cmd: &mut tokio::process::Command) {
    #[cfg(target_os = "linux")]
    // SAFETY: prctl(PR_SET_PDEATHSIG) only sets a flag of the new process, between fork and exec
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

async fn keep_running(spec: Spec, engine: Engine, shared: Arc<Shared>, ca: Arc<Authority>) {
    let mut wait = 1;
    loop {
        if shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        let started = std::time::Instant::now();
        match run_once(&spec, &engine, &shared, &ca).await {
            Ok(status) if !shared.stopping.load(Ordering::SeqCst) => {
                tracing::warn!("the chronos engine stopped ({status}); starting it again in {wait} s")
            }
            Ok(_) => return,
            Err(e) => tracing::error!("the chronos engine: {e}"),
        }
        engine.clear();
        if started.elapsed() > Duration::from_secs(60) {
            wait = 1;
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(60);
    }
}

async fn run_once(spec: &Spec, engine: &Engine, shared: &Shared, ca: &Authority) -> Result<std::process::ExitStatus, String> {
    let port = listen_here(&spec.state, ca, spec.pg_listen)?;
    engine.set_pinned_target(Target { url: format!("https://127.0.0.1:{port}"), admin_token: spec.admin_token.clone() }, &ca.pem())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(spec.state.join("engine.log"))
        .map_err(|e| format!("engine.log: {e}"))?;
    let mut cmd = tokio::process::Command::new(&spec.bin);
    clean_env(&mut cmd);
    cmd.arg("serve")
        .arg(&spec.folder)
        .arg("--listen")
        .arg(format!("127.0.0.1:{port}"))
        .arg("--pg")
        .arg(spec.pg_listen.map_or("off".to_string(), |a| a.to_string()))
        .arg("--tls-cert")
        .arg(spec.state.join("engine-tls.pem"))
        .arg("--tls-key")
        .arg(spec.state.join("engine-tls.key"))
        .env("CHRONOS_ADMIN_TOKEN", &spec.admin_token)
        .env("CHRONOS_TOKEN", &spec.token);
    if let Some(f) = &spec.source_file {
        cmd.env("CHRONOS_SOURCE_FILE", f).arg("--refresh-every").arg(format!("{}s", spec.refresh_every_s.max(1)));
    }
    cmd
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .kill_on_drop(true);
    dies_with_parent(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", spec.bin.display()))?;
    shared.pid.store(child.id().unwrap_or(0), Ordering::SeqCst);
    let status = child.wait().await;
    shared.pid.store(0, Ordering::SeqCst);
    status.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_gets_none_of_chronobases_secrets() {
        for name in ["PATH", "HOME", "TMPDIR", "RUST_LOG", "CHRONOS_KEY", "CHRONOS_MAX_MEMORY_BYTES"] {
            assert!(kept(name), "{name}");
        }
        for name in [
            "CHRONOBASE_DATABASE_URL", "CHRONOBASE_JWT_SECRET", "DATABASE_URL", "AWS_SECRET_ACCESS_KEY", "OPENAI_API_KEY",
            "CHRONOS_ADMIN_TOKEN", "CHRONOS_TOKEN", "CHRONOS_SOURCE_URL", "CHRONOS_TEST_PG",
        ] {
            assert!(!kept(name), "{name}");
        }
        let mut cmd = tokio::process::Command::new("chronos");
        clean_env(&mut cmd);
        assert!(cmd.as_std().get_envs().all(|(k, v)| v.is_some() && k.to_str().is_some_and(kept)));
    }

    #[test]
    fn each_start_has_its_own_port_and_certificate() {
        let dir = std::env::temp_dir().join(cb_core::id("cb-engine-"));
        let ca = Authority::new().unwrap();
        let p1 = listen_here(&dir, &ca, None).unwrap();
        let c1 = std::fs::read_to_string(dir.join("engine-tls.pem")).unwrap();
        let p2 = listen_here(&dir, &ca, None).unwrap();
        let c2 = std::fs::read_to_string(dir.join("engine-tls.pem")).unwrap();
        assert!(p1 != 0 && p2 != 0);
        assert_ne!(c1, c2, "a certificate of its own each start");
        let ips = cert_ips(Some("[::1]:54329".parse().unwrap()));
        assert_eq!(ips.len(), 2, "::1 is named once");
        assert!(cert_ips(Some("10.1.2.3:5432".parse().unwrap())).contains(&"10.1.2.3".parse().unwrap()));
        assert_eq!(cert_ips(Some("0.0.0.0:5432".parse().unwrap())).len(), 2, "a wildcard is reached on loopback");
        assert_ne!(Authority::new().unwrap().pem(), ca.pem(), "an authority of its own each supervisor");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("engine-tls.key")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let keys = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("PRIVATE KEY")))
            .count();
        assert_eq!(keys, 1, "only the engine's own key is on disk");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_engine_is_named() {
        let e = find_bin(Some(Path::new("/nowhere/chronos"))).unwrap_err();
        assert!(e.contains("CHRONOBASE_CHRONOS_BIN"), "{e}");
    }

    #[tokio::test]
    async fn short_tokens_are_refused_before_anything_starts() {
        let spec = Spec {
            bin: PathBuf::from("/bin/false"),
            folder: std::env::temp_dir().join(cb_core::id("cb-f-")),
            state: std::env::temp_dir().join(cb_core::id("cb-s-")),
            pg_listen: None,
            admin_token: "short".into(),
            token: "x".repeat(40),
            open_main: true,
            source_file: None,
            refresh_every_s: 60,
        };
        let e = Supervisor::start(spec, Engine::new()).await.err().unwrap();
        assert!(e.contains("24 characters"));
    }
}
