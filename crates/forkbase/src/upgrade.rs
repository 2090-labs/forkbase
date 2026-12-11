//! Upgrades: knowing a newer release is out, and moving this install to it, from `forkbase upgrade`, the dashboard,
//! or by itself (`upgrades.auto`).
//!
//! - **A release** is read from its own `install.sh` (`<releases_url>/latest/download/install.sh`, or
//!   `/download/<tag>/install.sh`): the installer names its Forkbase version and the engine version it was tested
//!   with, so an upgrade installs the same pair the installer would.
//! - **Staging**: each binary is downloaded, checked against its release's `SHA256SUMS` (and its Sigstore signature
//!   when `cosign` is on PATH, as the installer does; `FORKBASE_VERIFY=1` requires it, `0` skips it), unpacked, run
//!   with `--version`, and left beside the installed one as `.<name>.new`. Nothing installed has changed yet.
//! - **Swap**: the installed binary is kept as `.<name>.prev` and the new one renamed over it (one atomic rename
//!   each). The engine goes first; a failure puts back what was swapped. Only the engine beside `forkbase` is
//!   upgraded; one found elsewhere is left alone.
//! - **The guard**: `<data>/upgrade-pending.json` says an upgrade is waiting for its first start. That start counts
//!   itself in the file and clears it once it serves. A start that fails, or a later start that finds the count
//!   already up (the first one crashed), puts the `.prev` binaries back and runs them instead.
//! - **The outcome** of the last upgrade is `<data>/upgrade-last.json`; the last check is `<data>/upgrade-check.json`,
//!   which `forkbase status` reads without asking the network.
//!
//! A server restarts into the new binary by running it in its own place (`exec`, the same process id), so a pid
//! file, `start --background` and systemd all keep tracking it.

use crate::App;
use fb_core::UpgradesConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const PENDING: &str = "upgrade-pending.json";
pub const LAST: &str = "upgrade-last.json";
pub const CHECKED: &str = "upgrade-check.json";
const LOCK: &str = ".forkbase-upgrade.lock";
/// The identity that signs the release builds (the installer's `SIGNER_ACCOUNT`).
const SIGNER: &str = "chronos-release@project-7a947b34-cb98-4716-8f2.iam.gserviceaccount.com";
const ISSUER: &str = "https://accounts.google.com";
/// The largest tarball accepted.
const MAX_DOWNLOAD: usize = 512 * 1024 * 1024;

fn now_ms() -> i64 {
    crate::oauth::now_ms()
}

// ---- the program this process runs, and restarting into the one on disk ----------------------------------------

static EXE: OnceLock<PathBuf> = OnceLock::new();
static RESTART: tokio::sync::Notify = tokio::sync::Notify::const_new();
static RESTARTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called by `forkbase start` first thing: the program's path, before an upgrade can rename another file over it,
/// and that this process restarts itself when asked.
pub fn serve_restarts() {
    if let Ok(p) = std::env::current_exe() {
        let _ = EXE.set(std::fs::canonicalize(&p).unwrap_or(p));
    }
    RESTARTS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// The installed `forkbase` this process was started from.
pub fn exe() -> Result<PathBuf, String> {
    if let Some(p) = EXE.get() {
        return Ok(p.clone());
    }
    let p = std::env::current_exe().map_err(|e| format!("this program's path: {e}"))?;
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    // Linux names a replaced program "<path> (deleted)"
    let s = p.to_string_lossy();
    Ok(s.strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or(p))
}

/// The folder `forkbase` (and the engine beside it) is installed in.
pub fn install_dir() -> Result<PathBuf, String> {
    exe()?.parent().map(Path::to_path_buf).ok_or_else(|| "this program has no folder".into())
}

/// Asks `forkbase start` to stop and run the program on disk in its place.
pub fn request_restart() {
    RESTART.notify_one();
}

/// Resolves when a restart is asked for.
pub async fn restart_requested() {
    RESTART.notified().await;
}

/// Whether this process restarts itself when asked (it is `forkbase start`).
pub fn restarts() -> bool {
    RESTARTS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Runs `exe` in this process's place with this process's arguments; returns only when that fails.
#[cfg(unix)]
pub fn exec(exe: &Path) -> String {
    use std::os::unix::process::CommandExt;
    let e = std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec();
    format!("running {}: {e}", exe.display())
}
#[cfg(not(unix))]
pub fn exec(exe: &Path) -> String {
    format!("restarting into {} is for Linux and macOS", exe.display())
}

// ---- versions ------------------------------------------------------------------------------------------------------

/// A release's `major.minor.patch` (a pre-release, `1.2.0-rc.1`, is none).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let mut it = s.split('.').map(|p| if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None });
        let v = Version(it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(v)
    }

    pub fn current() -> Version {
        Version::parse(fb_core::VERSION).unwrap_or(Version(0, 0, 0))
    }

    /// How big a step `to` is from `self`: major, minor, patch, or none (not newer).
    pub fn step(self, to: Version) -> &'static str {
        if to <= self {
            "none"
        } else if to.0 != self.0 {
            "major"
        } else if to.1 != self.1 {
            "minor"
        } else {
            "patch"
        }
    }

    /// Whether `upgrades.auto = <auto>` takes the step to `to` by itself.
    pub fn auto_allows(self, auto: &str, to: Version) -> bool {
        match (auto, self.step(to)) {
            (_, "none") => false,
            ("major", _) => true,
            ("minor", s) => s != "major",
            ("patch", s) => s == "patch",
            _ => false,
        }
    }

    pub fn tag(self) -> String {
        format!("v{self}")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

// ---- releases --------------------------------------------------------------------------------------------------

/// A Forkbase release and the engine it was tested with, as its installer names them.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    /// `v1.2.0`
    pub tag: String,
    /// The engine's tag, `v0.9.3`.
    pub engine_tag: String,
    /// The installer's bytes, checked against `SHA256SUMS` when staging.
    pub installer: Vec<u8>,
}

impl Release {
    pub fn engine(&self) -> Option<Version> {
        Version::parse(&self.engine_tag)
    }

    pub fn notes(&self, cfg: &UpgradesConfig) -> String {
        format!("{}/tag/{}", cfg.releases_url, self.tag)
    }

    pub fn json(&self, cfg: &UpgradesConfig) -> Value {
        json!({ "version": self.version.to_string(), "tag": self.tag, "engine": self.engine().map(|v| v.to_string()), "notes": self.notes(cfg) })
    }
}

/// The Forkbase and engine tags in a release's `install.sh`: `VERSION="${FORKBASE_VERSION:-v1.2.0}"` and
/// `ENGINE_VERSION="v0.9.3"`. A copy from the repository (`__VERSION__`) is no release's.
pub fn parse_installer(text: &str) -> Result<(String, String), String> {
    let (mut tag, mut engine) = (None, None);
    for line in text.lines().map(str::trim_start) {
        if let Some(rest) = line.strip_prefix("VERSION=\"${FORKBASE_VERSION:-") {
            tag = rest.split('}').next().map(str::to_string);
        } else if let Some(rest) = line.strip_prefix("ENGINE_VERSION=\"") {
            engine = rest.split('"').next().map(str::to_string);
        }
    }
    let tag = tag.filter(|t| Version::parse(t).is_some()).ok_or("the release's install.sh names no release version")?;
    let engine = engine.filter(|t| Version::parse(t).is_some()).ok_or("the release's install.sh names no engine version")?;
    Ok((tag, engine))
}

/// This machine's build: the release files' `<target>` (`forkbase-<target>.tar.gz`).
pub fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        _ => None,
    }
}

/// Where releases are read from.
#[derive(Clone)]
pub struct Source {
    http: reqwest::Client,
    pub cfg: UpgradesConfig,
    /// `FORKBASE_VERIFY`: `1` requires the signature check, `0` skips it; unset, it is done when cosign is on PATH.
    pub verify: Option<String>,
}

impl Source {
    pub fn new(cfg: &UpgradesConfig) -> Source {
        let http = reqwest::Client::builder()
            .user_agent(format!("forkbase/{}", fb_core::VERSION))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .build()
            .unwrap_or_default();
        Source { http, cfg: cfg.clone(), verify: std::env::var("FORKBASE_VERIFY").ok() }
    }

    /// The bytes at `url`, at most `limit` of them.
    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, String> {
        let mut res = self.http.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("{url}: {}", res.status()));
        }
        if res.content_length().is_some_and(|n| n as usize > limit) {
            return Err(format!("{url}: larger than {limit} bytes"));
        }
        let mut out = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|e| format!("{url}: {e}"))? {
            out.extend_from_slice(&chunk);
            if out.len() > limit {
                return Err(format!("{url}: larger than {limit} bytes"));
            }
        }
        Ok(out)
    }

    async fn release_at(&self, url: &str) -> Result<Release, String> {
        let installer = self.get(url, 1024 * 1024).await?;
        let (tag, engine_tag) = parse_installer(&String::from_utf8_lossy(&installer)).map_err(|e| format!("{url}: {e}"))?;
        let version = Version::parse(&tag).ok_or_else(|| format!("{url}: {tag:?} is not a release version"))?;
        Ok(Release { version, tag, engine_tag, installer })
    }

    /// The newest release.
    pub async fn latest(&self) -> Result<Release, String> {
        self.release_at(&format!("{}/latest/download/install.sh", self.cfg.releases_url)).await
    }

    /// One release, `1.2.0` or `v1.2.0`.
    pub async fn release(&self, version: &str) -> Result<Release, String> {
        let v = Version::parse(version).ok_or_else(|| format!("{version:?}: a release version, like 1.2.0"))?;
        let rel = self.release_at(&format!("{}/download/{}/install.sh", self.cfg.releases_url, v.tag())).await?;
        if rel.version != v {
            return Err(format!("the release {} says it is {}", v.tag(), rel.tag));
        }
        Ok(rel)
    }
}

// ---- staging, swapping, rolling back -------------------------------------------------------------------------------

/// The version a binary says it is (`<name> 1.2.0` from `--version`).
pub async fn installed_version(bin: &Path) -> Option<String> {
    let out = tokio::time::timeout(Duration::from_secs(20), tokio::process::Command::new(bin).arg("--version").kill_on_drop(true).output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).split_whitespace().nth(1).map(str::to_string)
}

/// One binary ready to go in: `.<name>.new` beside the installed one.
#[derive(Debug, Clone)]
pub struct Staged {
    pub name: &'static str,
    /// The version installed now.
    pub from: Option<String>,
    pub to: String,
    pub new: PathBuf,
}

/// The binaries of an upgrade to `rel`, staged in `dir`.
#[derive(Debug, Clone)]
pub struct Plan {
    pub dir: PathBuf,
    pub items: Vec<Staged>,
    /// Said along the way (the engine left alone, a signature not checked).
    pub notes: Vec<String>,
}

impl Plan {
    /// Deletes the staged files (an upgrade that stops before the swap).
    pub fn discard(&self) {
        for s in &self.items {
            let _ = std::fs::remove_file(&s.new);
        }
    }
}

fn sum_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (sum, name) = (it.next()?, it.next()?);
        (name.trim_start_matches('*') == file).then(|| sum.to_ascii_lowercase())
    })
}

fn sha256_hex(b: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(b))
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// The binary `name` from a release tarball's bytes.
fn unpack(tgz: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(tgz));
    for e in ar.entries().map_err(|e| format!("the tarball: {e}"))? {
        let mut e = e.map_err(|e| format!("the tarball: {e}"))?;
        let path = e.path().map_err(|e| format!("the tarball: {e}"))?.to_path_buf();
        if e.header().entry_type().is_file() && path.file_name().is_some_and(|n| n == name) {
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut e, &mut out).map_err(|e| format!("the tarball: {e}"))?;
            return Ok(out);
        }
    }
    Err(format!("the tarball has no {name} in it"))
}

/// Downloads, checks and stages `name` `tag` from `base` (a release's download folder) into `dir`.
async fn stage_one(
    src: &Source,
    base: &str,
    name: &'static str,
    tag: &str,
    dir: &Path,
    installer: Option<&[u8]>,
    say: &(dyn Fn(String) + Send + Sync),
    notes: &mut Vec<String>,
) -> Result<Staged, String> {
    let target = target().ok_or_else(|| format!("no release build for {} {}", std::env::consts::OS, std::env::consts::ARCH))?;
    let file = format!("{name}-{target}.tar.gz");
    let want = tag.trim_start_matches('v').to_string();
    say(format!("downloading {name} {want} ({target})"));
    let tgz = src.get(&format!("{base}/{file}"), MAX_DOWNLOAD).await?;
    let sums = String::from_utf8_lossy(&src.get(&format!("{base}/SHA256SUMS"), 1024 * 1024).await?).to_string();
    let expected = sum_for(&sums, &file).ok_or_else(|| format!("{base}/SHA256SUMS has no entry for {file}"))?;
    let got = sha256_hex(&tgz);
    if got != expected {
        return Err(format!("{file}: checksum mismatch (expected {expected}, got {got}): the download is not the release's"));
    }
    if let (Some(bytes), Some(listed)) = (installer, sum_for(&sums, "install.sh")) {
        if sha256_hex(bytes) != listed {
            return Err(format!("{base}/install.sh doesn't match its release's SHA256SUMS"));
        }
    }
    say(format!("checksum of {file} matches the release"));
    match src.verify.as_deref() {
        Some("0") => notes.push(format!("{file}: signature not checked (FORKBASE_VERIFY=0); the checksum was")),
        verify => match on_path("cosign") {
            None if verify == Some("1") => return Err("FORKBASE_VERIFY=1 needs cosign on PATH: https://docs.sigstore.dev/cosign/system_config/installation/".into()),
            None => notes.push(format!("{file}: signature not checked (install cosign to check it too); the checksum was")),
            Some(cosign) => {
                let bundle = src.get(&format!("{base}/{file}.sigstore.json"), 1024 * 1024).await?;
                let tmp = dir.join(format!(".{name}.verify.{}", std::process::id()));
                std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
                let (blob, sig) = (tmp.join(&file), tmp.join(format!("{file}.sigstore.json")));
                let written = std::fs::write(&blob, &tgz).and_then(|_| std::fs::write(&sig, &bundle));
                let ok = match written {
                    Ok(()) => tokio::process::Command::new(cosign)
                        .args(["verify-blob", "--bundle"])
                        .arg(&sig)
                        .args(["--certificate-identity", SIGNER, "--certificate-oidc-issuer", ISSUER])
                        .arg(&blob)
                        .output()
                        .await
                        .map(|o| o.status.success())
                        .unwrap_or(false),
                    Err(_) => false,
                };
                let _ = std::fs::remove_dir_all(&tmp);
                if !ok {
                    return Err(format!("{file} has no valid signature from 2090 Labs' release builds"));
                }
                say(format!("signature of {file} checked (Sigstore)"));
            }
        },
    }
    let bin = tokio::task::spawn_blocking({
        let name = name.to_string();
        move || unpack(&tgz, &name)
    })
    .await
    .map_err(|e| e.to_string())??;
    let new = dir.join(format!(".{name}.new"));
    let _ = std::fs::remove_file(&new);
    std::fs::write(&new, &bin).map_err(|e| format!("{}: {e}", new.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", new.display()))?;
    }
    // it runs here, and is the release asked for, before anything is put in place
    match installed_version(&new).await {
        Some(v) if v == want => {}
        other => {
            let _ = std::fs::remove_file(&new);
            return Err(match other {
                Some(v) => format!("asked for {name} {want} but the build says {v}"),
                None => format!("the {target} build of {name} doesn't run on this machine"),
            });
        }
    }
    let from = installed_version(&dir.join(name)).await;
    Ok(Staged { name, from, to: want, new })
}

/// Stages `rel` in `dir`: `forkbase`, and the engine when one is installed beside it at another version.
pub async fn stage(src: &Source, rel: &Release, dir: &Path, say: &(dyn Fn(String) + Send + Sync)) -> Result<Plan, String> {
    let mut plan = Plan { dir: dir.to_path_buf(), items: vec![], notes: vec![] };
    let result = async {
        let engine = dir.join("chronos");
        let want_engine = rel.engine().map(|v| v.to_string());
        if engine.is_file() {
            let have = installed_version(&engine).await;
            if have != want_engine {
                let base = format!("{}/download/{}", src.cfg.engine_releases_url, rel.engine_tag);
                let s = stage_one(src, &base, "chronos", &rel.engine_tag, dir, None, say, &mut plan.notes).await?;
                plan.items.push(s);
            }
        } else if let Ok(other) = fb_engine::find_bin(None) {
            let have = installed_version(&other).await;
            if have != want_engine {
                plan.notes.push(format!(
                    "the engine at {} is {} and this release was tested with {}: it isn't beside forkbase, so update it yourself",
                    other.display(),
                    have.unwrap_or_else(|| "?".into()),
                    rel.engine_tag
                ));
            }
        }
        let base = format!("{}/download/{}", src.cfg.releases_url, rel.tag);
        let s = stage_one(src, &base, "forkbase", &rel.tag, dir, Some(&rel.installer), say, &mut plan.notes).await?;
        plan.items.push(s);
        Ok::<_, String>(())
    }
    .await;
    match result {
        Ok(()) => Ok(plan),
        Err(e) => {
            plan.discard();
            Err(e)
        }
    }
}

fn prev_of(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(".{name}.prev"))
}

/// Puts the staged binaries in place, the engine first, each installed one kept as `.<name>.prev`. A failure puts
/// back what was swapped.
pub fn swap(plan: &Plan) -> Result<(), String> {
    let mut done: Vec<&str> = vec![];
    let mut order: Vec<&Staged> = plan.items.iter().collect();
    order.sort_by_key(|s| s.name != "chronos");
    for s in order {
        let (installed, prev) = (plan.dir.join(s.name), prev_of(&plan.dir, s.name));
        let r = (|| {
            if installed.exists() {
                let _ = std::fs::remove_file(&prev);
                if std::fs::hard_link(&installed, &prev).is_err() {
                    std::fs::copy(&installed, &prev).map_err(|e| format!("keeping {}: {e}", installed.display()))?;
                }
            }
            std::fs::rename(&s.new, &installed).map_err(|e| format!("putting {} in place: {e}", installed.display()))
        })();
        if let Err(e) = r {
            for name in done {
                let _ = std::fs::rename(prev_of(&plan.dir, name), plan.dir.join(name));
            }
            plan.discard();
            return Err(e);
        }
        done.push(s.name);
    }
    Ok(())
}

/// Puts back the binaries the last swap in `dir` replaced; the names put back.
pub fn roll_back(dir: &Path) -> Result<Vec<&'static str>, String> {
    let mut back = vec![];
    for name in ["chronos", "forkbase"] {
        let prev = prev_of(dir, name);
        if prev.is_file() {
            std::fs::rename(&prev, dir.join(name)).map_err(|e| format!("putting back {}: {e}", dir.join(name).display()))?;
            back.push(name);
        }
    }
    if back.is_empty() {
        return Err(format!("{} has nothing to go back to (no .forkbase.prev): reinstall the version you want with the installer's --version", dir.display()));
    }
    Ok(back)
}

/// One upgrade of an install folder at a time, across processes: `<dir>/.forkbase-upgrade.lock`, removed on drop. One
/// older than 30 minutes is taken as left over. Taking it also shows the folder can be written.
#[derive(Debug)]
pub struct Lock(PathBuf);

impl Lock {
    pub fn take(dir: &Path) -> Result<Lock, String> {
        let p = dir.join(LOCK);
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(mut f) => {
                    let _ = std::io::Write::write_all(&mut f, std::process::id().to_string().as_bytes());
                    return Ok(Lock(p));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let old = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                    if old.is_some_and(|a| a > Duration::from_secs(1800)) {
                        let _ = std::fs::remove_file(&p);
                        continue;
                    }
                    return Err(format!("another upgrade of {} is running (remove {} if none is)", dir.display(), p.display()));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(format!(
                        "can't write {}: run the upgrade as the user who owns it (sudo forkbase upgrade), or install Forkbase in a folder this user owns",
                        dir.display()
                    ));
                }
                Err(e) => return Err(format!("{}: {e}", p.display())),
            }
        }
        Err(format!("{}: can't take it", p.display()))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Why this install can't upgrade itself in place, if it can't: a container (its image is the unit to replace), or
/// a system this doesn't build for.
pub fn not_here() -> Option<String> {
    if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
        return Some("Forkbase runs in a container: upgrade by changing the image's tag and recreating it (docker compose pull && docker compose up -d)".into());
    }
    if target().is_none() {
        return Some(format!("no release build for {} {}", std::env::consts::OS, std::env::consts::ARCH));
    }
    None
}

/// Whether this user may write `dir`.
pub fn can_write(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
        // SAFETY: a NUL-terminated path; access only reads it
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

// ---- the guard: the first start of a new version ----------------------------------------------------------------

/// An upgrade waiting for its first start (`<data>/upgrade-pending.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub from: String,
    pub to: String,
    /// The install folder whose `.prev` binaries go back on a failure.
    pub dir: PathBuf,
    /// The backup made before it, by name.
    pub backup: Option<String>,
    /// `cli`, `dashboard` or `auto`.
    pub by: String,
    pub at: i64,
    /// Starts of the new version so far.
    pub attempts: u32,
}

pub fn read_pending(data: &Path) -> Option<Pending> {
    serde_json::from_slice(&std::fs::read(data.join(PENDING)).ok()?).ok()
}

/// A file `sudo forkbase upgrade` writes in a data folder belongs to the folder's owner, the user the server runs as,
/// so the server can read and remove it.
fn hand_over(path: &Path, data: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions
        if unsafe { libc::geteuid() } == 0
            && let Ok(m) = std::fs::metadata(data)
        {
            let _ = std::os::unix::fs::chown(path, Some(m.uid()), Some(m.gid()));
        }
    }
}

pub fn write_pending(data: &Path, p: &Pending) -> Result<(), String> {
    let path = data.join(PENDING);
    fb_core::write_private(&path, &serde_json::to_vec_pretty(p).unwrap_or_default()).map_err(|e| format!("{}: {e}", path.display()))?;
    hand_over(&path, data);
    Ok(())
}

pub fn clear_pending(data: &Path) {
    let _ = std::fs::remove_file(data.join(PENDING));
}

pub fn read_last(data: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(data.join(LAST)).ok()?).ok()
}

pub fn write_last(data: &Path, v: &Value) {
    let path = data.join(LAST);
    match fb_core::write_private(&path, &serde_json::to_vec_pretty(v).unwrap_or_default()) {
        Ok(()) => hand_over(&path, data),
        Err(e) => tracing::warn!("{}: {e}", path.display()),
    }
}

/// What `forkbase start` does about a waiting upgrade, before it starts.
#[derive(Debug, PartialEq)]
pub enum AtStart {
    /// None waits.
    Nothing,
    /// This is the new version's first start: `started` or `failed` after it.
    Trying(Pending),
    /// The new version's last start never finished: go back.
    RollBack(Pending, String),
}

pub fn at_start(data: &Path) -> AtStart {
    let Some(mut p) = read_pending(data) else { return AtStart::Nothing };
    if p.to != fb_core::VERSION {
        // another version than the one it went to: it was put back, or replaced by hand
        tracing::warn!(from = %p.from, to = %p.to, running = fb_core::VERSION, "an upgrade to {} was waiting, but this is {}: forgetting it", p.to, fb_core::VERSION);
        write_last(data, &json!({ "ok": false, "from": p.from, "to": p.to, "by": p.by, "backup": p.backup, "at": now_ms(),
            "error": format!("{} started instead of {}", fb_core::VERSION, p.to) }));
        clear_pending(data);
        return AtStart::Nothing;
    }
    if p.attempts >= 1 {
        return AtStart::RollBack(p, format!("Forkbase {} stopped during its first start", fb_core::VERSION));
    }
    p.attempts += 1;
    if let Err(e) = write_pending(data, &p) {
        tracing::warn!("{e}");
    }
    AtStart::Trying(p)
}

/// The new version serves: the upgrade is done.
pub fn started(data: &Path, p: &Pending) {
    tracing::info!(from = %p.from, to = %p.to, "upgraded Forkbase from {} to {}", p.from, p.to);
    write_last(data, &json!({ "ok": true, "from": p.from, "to": p.to, "by": p.by, "backup": p.backup, "at": now_ms(), "started_at": p.at }));
    clear_pending(data);
}

/// The new version didn't come up: puts the old binaries back and says which `forkbase` to run now.
pub fn give_up(data: &Path, p: &Pending, why: &str) -> Result<PathBuf, String> {
    let back = roll_back(&p.dir);
    let restore = p.backup.as_ref().map(|b| format!("; if {} doesn't start on the database either, restore the backup {b}", p.from)).unwrap_or_default();
    let outcome = match &back {
        Ok(_) => format!("the upgrade to {} failed ({why}); went back to {}{restore}", p.to, p.from),
        Err(e) => format!("the upgrade to {} failed ({why}), and going back failed too: {e}{restore}", p.to),
    };
    tracing::error!("{outcome}");
    write_last(data, &json!({ "ok": false, "from": p.from, "to": p.to, "by": p.by, "backup": p.backup, "at": now_ms(),
        "error": why, "rolled_back": back.is_ok(), "message": outcome }));
    clear_pending(data);
    back.map(|_| p.dir.join("forkbase")).map_err(|_| outcome)
}

// ---- the server's side: checks, the automatic upgrade, the dashboard ---------------------------------------------

/// The upgrades of a running server: its last check, and the upgrade it is doing.
pub struct Upgrades {
    pub cfg: UpgradesConfig,
    data: PathBuf,
    state: Mutex<State>,
    busy: tokio::sync::Mutex<()>,
}

#[derive(Default, Clone)]
struct State {
    /// The newest release at the last check.
    latest: Option<Value>,
    checked_at: Option<i64>,
    check_error: Option<String>,
    /// What an upgrade under way is doing.
    phase: Option<String>,
    error: Option<String>,
}

impl Upgrades {
    pub fn new(cfg: UpgradesConfig, data: PathBuf) -> Upgrades {
        let mut state = State::default();
        if let Some(v) = std::fs::read(data.join(CHECKED)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            state.latest = v.get("latest").filter(|l| !l.is_null()).cloned();
            state.checked_at = v["checked_at"].as_i64();
        }
        Upgrades { cfg, data, state: Mutex::new(state), busy: tokio::sync::Mutex::new(()) }
    }

    fn phase(&self, p: Option<&str>) {
        self.state.lock().unwrap().phase = p.map(str::to_string);
    }

    /// The newest release's version, as last seen.
    fn latest_version(&self) -> Option<Version> {
        self.state.lock().unwrap().latest.as_ref().and_then(|l| l["version"].as_str()).and_then(Version::parse)
    }

    /// Asks for the newest release now, and keeps what it says (`<data>/upgrade-check.json`).
    pub async fn check(&self) -> Result<Release, String> {
        let r = Source::new(&self.cfg).latest().await;
        let mut s = self.state.lock().unwrap();
        s.checked_at = Some(now_ms());
        match &r {
            Ok(rel) => {
                s.latest = Some(rel.json(&self.cfg));
                s.check_error = None;
                let file = json!({ "checked_at": s.checked_at, "current": fb_core::VERSION, "latest": s.latest });
                let path = self.data.join(CHECKED);
                if let Err(e) = fb_core::write_private(&path, &serde_json::to_vec_pretty(&file).unwrap_or_default()) {
                    tracing::debug!("{}: {e}", path.display());
                }
                if rel.version > Version::current() {
                    tracing::warn!(latest = %rel.version, running = fb_core::VERSION, "Forkbase {} is out (this server runs {}): run `forkbase upgrade`, or see {}",
                        rel.version, fb_core::VERSION, rel.notes(&self.cfg));
                }
            }
            Err(e) => s.check_error = Some(e.clone()),
        }
        r
    }

    /// Where things stand, for `GET /platform/v1/upgrade`.
    pub async fn status(&self) -> Value {
        let dir = install_dir().ok();
        let installed = match &dir {
            Some(d) => installed_version(&d.join("forkbase")).await,
            None => None,
        };
        let engine = match &dir {
            Some(d) if d.join("chronos").is_file() => installed_version(&d.join("chronos")).await,
            _ => None,
        };
        let why_not = not_here().or_else(|| match &dir {
            Some(d) if !can_write(d) => Some(format!("this server's user can't write {}: upgrade with `sudo forkbase upgrade` on the machine", d.display())),
            None => Some("this program's folder is unknown".into()),
            _ => None,
        });
        let s = self.state.lock().unwrap().clone();
        let current = Version::current();
        let latest = s.latest.as_ref().and_then(|l| l["version"].as_str()).and_then(Version::parse);
        let step = latest.map(|l| current.step(l)).unwrap_or("none");
        json!({
            "version": fb_core::VERSION,
            "installed": installed,
            "engine": engine,
            "latest": s.latest,
            "available": step != "none",
            "step": step,
            "auto_would": latest.is_some_and(|l| current.auto_allows(&self.cfg.auto, l)),
            "checked_at": s.checked_at,
            "check_error": s.check_error,
            "settings": { "check": self.cfg.check, "auto": self.cfg.auto, "window": self.cfg.window, "backup": self.cfg.backup },
            "install_dir": dir,
            "can_upgrade": why_not.is_none(),
            "why_not": why_not,
            "restarts": restarts(),
            "phase": s.phase,
            "error": s.error,
            "pending": read_pending(&self.data),
            "last": read_last(&self.data),
        })
    }

    /// Upgrades this install to `version` (default: the newest) and restarts this server on it: stage, back up,
    /// swap, leave the guard, restart. A failure before the swap changes nothing (and is kept as the last outcome).
    pub async fn run(&self, app: &App, version: Option<&str>, backup: bool, by: &str) -> Result<Value, String> {
        let Ok(_one) = self.busy.try_lock() else { return Err("an upgrade is running already".into()) };
        let r = self.run_inner(app, version, backup, by).await;
        let mut s = self.state.lock().unwrap();
        s.phase = None;
        s.error = r.as_ref().err().cloned();
        if let Err(e) = &r {
            write_last(&self.data, &json!({ "ok": false, "from": fb_core::VERSION, "to": version, "by": by, "at": now_ms(), "error": e }));
        }
        r
    }

    async fn run_inner(&self, app: &App, version: Option<&str>, backup: bool, by: &str) -> Result<Value, String> {
        if let Some(why) = not_here() {
            return Err(why);
        }
        let dir = install_dir()?;
        self.phase(Some("checking"));
        let src = Source::new(&self.cfg);
        let rel = match version {
            Some(v) => src.release(v).await?,
            None => self.check().await?,
        };
        let current = Version::current();
        if rel.version <= current {
            return Err(format!("this server runs {current}; {} isn't newer", rel.version));
        }
        let _lock = Lock::take(&dir)?;
        // another server of this install (or the installer) may have put it in place already
        let on_disk = installed_version(&dir.join("forkbase")).await;
        let plan = if on_disk.as_deref() == Some(rel.version.to_string().as_str()) {
            None
        } else {
            self.phase(Some("downloading"));
            Some(stage(&src, &rel, &dir, &|m| tracing::info!("upgrade: {m}")).await?)
        };
        let mut backup_name = None;
        if backup {
            self.phase(Some("backing up"));
            let made = {
                let _one = app.backups.busy.lock().await;
                app.backups.make(app, "pre-upgrade").await
            };
            match made {
                Ok(b) => backup_name = Some(b.name),
                Err(e) => {
                    if let Some(p) = &plan {
                        p.discard();
                    }
                    return Err(format!("the backup before upgrading failed, so nothing changed: {} (upgrades.backup = false skips it)", e.message));
                }
            }
        }
        self.phase(Some("installing"));
        if let Some(p) = &plan {
            swap(p)?;
            for n in &p.notes {
                tracing::warn!("upgrade: {n}");
            }
        }
        let pending = Pending { from: current.to_string(), to: rel.version.to_string(), dir: dir.clone(), backup: backup_name.clone(), by: by.into(), at: now_ms(), attempts: 0 };
        write_pending(&app.data, &pending)?;
        let restarting = restarts();
        if restarting {
            self.phase(Some("restarting"));
            tracing::info!(from = %current, to = %rel.version, "upgrade: restarting into Forkbase {}", rel.version);
            request_restart();
        }
        Ok(json!({
            "from": current.to_string(),
            "to": rel.version.to_string(),
            "backup": backup_name,
            "notes": plan.map(|p| p.notes).unwrap_or_default(),
            "restarting": restarting,
        }))
    }

    /// The hourly round: a check once a day (`upgrades.check`), and the automatic upgrade (`upgrades.auto`) inside
    /// its window. Off in a project's own server.
    pub fn start(app: &App) -> Option<tokio::task::JoinHandle<()>> {
        let u = &app.upgrades;
        if !u.cfg.check {
            return None;
        }
        if let Some(l) = u.latest_version().filter(|l| *l > Version::current()) {
            tracing::warn!(latest = %l, running = fb_core::VERSION, "Forkbase {l} is out (this server runs {}): run `forkbase upgrade`", fb_core::VERSION);
        }
        let app = app.clone();
        Some(tokio::spawn(async move {
            // not at once: a start is busy, and a server started for a moment asks nothing
            tokio::time::sleep(Duration::from_secs(300)).await;
            loop {
                let u = &app.upgrades;
                let due = u.state.lock().unwrap().checked_at.is_none_or(|t| now_ms() - t > 23 * 3_600_000);
                if due && let Err(e) = u.check().await {
                    tracing::debug!("looking for a newer Forkbase: {e}");
                }
                if let Some(to) = u.auto_due(now_ms()) {
                    match u.run(&app, Some(&to.to_string()), u.cfg.backup, "auto").await {
                        Ok(_) => return,
                        Err(e) => tracing::error!("the automatic upgrade to {to} failed: {e}"),
                    }
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        }))
    }

    /// The version the automatic upgrade should go to now, if any: allowed by `upgrades.auto`, inside the window,
    /// and not the version whose upgrade failed last.
    fn auto_due(&self, now: i64) -> Option<Version> {
        let to = self.latest_version()?;
        if !Version::current().auto_allows(&self.cfg.auto, to) || !in_window(&self.cfg, now) || not_here().is_some() {
            return None;
        }
        let last = read_last(&self.data);
        let failed = last.as_ref().is_some_and(|l| l["ok"] == false && l["to"].as_str() == Some(to.to_string().as_str()));
        (!failed).then_some(to)
    }
}

/// Whether `now` (Unix ms) is inside `upgrades.window` (UTC).
pub fn in_window(cfg: &UpgradesConfig, now: i64) -> bool {
    let Some((a, b)) = cfg.window_minutes() else { return false };
    let m = (now.div_euclid(60_000).rem_euclid(24 * 60)) as u32;
    if a < b { (a..b).contains(&m) } else { m >= a || m < b }
}

/// `forkbase status`'s note, from the last check this project's server kept: a newer release, or a newer one
/// installed than the server runs.
pub fn status_note(data: &Path, running: Option<&str>) -> Vec<String> {
    let mut out = vec![];
    let running_v = running.and_then(Version::parse);
    if let (Some(r), Some(i)) = (running_v, Version::parse(fb_core::VERSION))
        && i > r
    {
        out.push(format!("Forkbase {i} is installed but this server runs {r}: `forkbase upgrade` restarts it on {i}"));
    }
    let checked: Option<Value> = std::fs::read(data.join(CHECKED)).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(l) = checked.as_ref().and_then(|c| c["latest"]["version"].as_str()).and_then(Version::parse) {
        let have = running_v.unwrap_or(Version::current()).max(Version::current());
        if l > have {
            out.push(format!("Forkbase {l} is out ({} step): `forkbase upgrade` (notes: {})", have.step(l), checked.as_ref().map(|c| c["latest"]["notes"].as_str().unwrap_or("")).unwrap_or("")));
        }
    }
    if let Some(l) = read_last(data).filter(|l| l["ok"] == false) {
        out.push(format!("the last upgrade (to {}) failed: {}", l["to"].as_str().unwrap_or("?"), l["message"].as_str().or(l["error"].as_str()).unwrap_or("?")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(Version::parse("v1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("0.11.0"), Some(Version(0, 11, 0)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("1.2.3-rc.1"), None);
        assert_eq!(Version::parse("1.x.3"), None);
        let v = Version(1, 2, 3);
        assert_eq!(v.step(Version(1, 2, 4)), "patch");
        assert_eq!(v.step(Version(1, 3, 0)), "minor");
        assert_eq!(v.step(Version(2, 0, 0)), "major");
        assert_eq!(v.step(Version(1, 2, 3)), "none");
        assert_eq!(v.step(Version(1, 1, 9)), "none");
        assert!(v.auto_allows("patch", Version(1, 2, 9)));
        assert!(!v.auto_allows("patch", Version(1, 3, 0)));
        assert!(v.auto_allows("minor", Version(1, 3, 0)));
        assert!(!v.auto_allows("minor", Version(2, 0, 0)));
        assert!(v.auto_allows("major", Version(2, 0, 0)));
        assert!(!v.auto_allows("off", Version(1, 2, 4)));
        assert!(!v.auto_allows("major", Version(1, 2, 3)));
    }

    #[test]
    fn installers() {
        let text = "#!/bin/sh\nmain() {\nREPO=\"x\"\nENGINE_VERSION=\"v0.9.3\" # tested\nVERSION=\"${FORKBASE_VERSION:-v1.0.1}\" # filled in\n}\n";
        assert_eq!(parse_installer(text), Ok(("v1.0.1".into(), "v0.9.3".into())));
        // the repository's copy names no release
        assert!(parse_installer(&text.replace("v1.0.1", "__VERSION__")).is_err());
        assert!(parse_installer("VERSION=\"${FORKBASE_VERSION:-v1.0.1}\"\n").is_err());
        // the installer in this repository still reads this way once a release fills it in
        let ours = include_str!("../../../deploy/install.sh").replace("__VERSION__", "v9.8.7");
        let (tag, engine) = parse_installer(&ours).unwrap();
        assert_eq!(tag, "v9.8.7");
        assert!(Version::parse(&engine).is_some());
    }

    #[test]
    fn sums() {
        let s = "aa11  forkbase-x86_64-unknown-linux-musl.tar.gz\nBB22 *install.sh\n";
        assert_eq!(sum_for(s, "forkbase-x86_64-unknown-linux-musl.tar.gz").as_deref(), Some("aa11"));
        assert_eq!(sum_for(s, "install.sh").as_deref(), Some("bb22"));
        assert_eq!(sum_for(s, "forkbase-aarch64-apple-darwin.tar.gz"), None);
    }

    #[test]
    fn windows() {
        let mut c = UpgradesConfig::default();
        let at = |h: i64, m: i64| (19_000 * 86_400 + h * 3600 + m * 60) * 1000;
        assert!(in_window(&c, at(3, 0)));
        assert!(in_window(&c, at(4, 59)));
        assert!(!in_window(&c, at(5, 0)));
        assert!(!in_window(&c, at(2, 59)));
        c.window = "23:00-01:00".into();
        assert!(in_window(&c, at(23, 30)));
        assert!(in_window(&c, at(0, 30)));
        assert!(!in_window(&c, at(1, 0)));
        assert!(!in_window(&c, at(12, 0)));
    }

    fn tgz(name: &str, body: &[u8]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, name, body).unwrap();
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn tarballs() {
        assert_eq!(unpack(&tgz("forkbase", b"bin"), "forkbase").unwrap(), b"bin");
        assert_eq!(unpack(&tgz("dist/forkbase", b"bin"), "forkbase").unwrap(), b"bin");
        assert!(unpack(&tgz("chronos", b"bin"), "forkbase").is_err());
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(fb_core::id(&format!("fb-upgrade-{tag}-")));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn swaps_and_goes_back() {
        let dir = temp("swap");
        std::fs::write(dir.join("forkbase"), "old fb").unwrap();
        std::fs::write(dir.join("chronos"), "old ch").unwrap();
        std::fs::write(dir.join(".forkbase.new"), "new fb").unwrap();
        std::fs::write(dir.join(".chronos.new"), "new ch").unwrap();
        let plan = Plan {
            dir: dir.clone(),
            items: vec![
                Staged { name: "forkbase", from: None, to: "2.0.0".into(), new: dir.join(".forkbase.new") },
                Staged { name: "chronos", from: None, to: "1.0.0".into(), new: dir.join(".chronos.new") },
            ],
            notes: vec![],
        };
        swap(&plan).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("forkbase")).unwrap(), "new fb");
        assert_eq!(std::fs::read_to_string(dir.join("chronos")).unwrap(), "new ch");
        assert_eq!(std::fs::read_to_string(dir.join(".forkbase.prev")).unwrap(), "old fb");
        assert!(!dir.join(".forkbase.new").exists());
        assert_eq!(roll_back(&dir).unwrap(), vec!["chronos", "forkbase"]);
        assert_eq!(std::fs::read_to_string(dir.join("forkbase")).unwrap(), "old fb");
        assert_eq!(std::fs::read_to_string(dir.join("chronos")).unwrap(), "old ch");
        // one step back only
        assert!(roll_back(&dir).is_err());
        // a swap that fails half way puts back the half it did
        std::fs::write(dir.join(".chronos.new"), "new ch").unwrap();
        let broken = Plan { items: vec![plan.items[1].clone(), Staged { new: dir.join(".missing.new"), ..plan.items[0].clone() }], ..plan };
        assert!(swap(&broken).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("chronos")).unwrap(), "old ch");
        assert_eq!(std::fs::read_to_string(dir.join("forkbase")).unwrap(), "old fb");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locks() {
        let dir = temp("lock");
        let l = Lock::take(&dir).unwrap();
        assert!(Lock::take(&dir).unwrap_err().contains("another upgrade"));
        drop(l);
        assert!(Lock::take(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_guard() {
        let data = temp("guard");
        let bins = temp("guard-bin");
        assert_eq!(at_start(&data), AtStart::Nothing);
        let p = Pending { from: "0.0.1".into(), to: fb_core::VERSION.into(), dir: bins.clone(), backup: Some("b1".into()), by: "cli".into(), at: 1, attempts: 0 };
        write_pending(&data, &p).unwrap();
        // the first start tries, and says so in the file
        let AtStart::Trying(tried) = at_start(&data) else { panic!("not trying") };
        assert_eq!(tried.attempts, 1);
        assert_eq!(read_pending(&data).unwrap().attempts, 1);
        // a start that finds it still there: the first never finished
        assert!(matches!(at_start(&data), AtStart::RollBack(_, _)));
        // going back with nothing to go back to: said, and the guard is gone
        std::fs::write(bins.join("forkbase"), "new").unwrap();
        assert!(give_up(&data, &tried, "boom").is_err());
        assert!(read_pending(&data).is_none());
        assert_eq!(read_last(&data).unwrap()["ok"], false);
        // with the old one kept, it goes back
        std::fs::write(bins.join(".forkbase.prev"), "old").unwrap();
        assert_eq!(give_up(&data, &tried, "boom").unwrap(), bins.join("forkbase"));
        assert_eq!(std::fs::read_to_string(bins.join("forkbase")).unwrap(), "old");
        assert_eq!(read_last(&data).unwrap()["rolled_back"], true);
        // a start that clears it
        write_pending(&data, &p).unwrap();
        let AtStart::Trying(t) = at_start(&data) else { panic!("not trying") };
        started(&data, &t);
        assert!(read_pending(&data).is_none());
        assert_eq!(read_last(&data).unwrap()["ok"], true);
        // a guard for another version than this one is forgotten
        write_pending(&data, &Pending { to: "0.0.2".into(), ..p }).unwrap();
        assert_eq!(at_start(&data), AtStart::Nothing);
        assert!(read_pending(&data).is_none());
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&bins);
    }

    #[test]
    fn notes_for_status() {
        let data = temp("note");
        assert!(status_note(&data, Some(fb_core::VERSION)).is_empty());
        std::fs::write(data.join(CHECKED), json!({ "latest": { "version": "999.0.0", "notes": "n" } }).to_string()).unwrap();
        let n = status_note(&data, Some(fb_core::VERSION));
        assert!(n[0].contains("999.0.0 is out (major step)"), "{n:?}");
        assert!(status_note(&data, Some("0.0.1")).iter().any(|l| l.contains("is installed but this server runs 0.0.1")));
        let _ = std::fs::remove_dir_all(&data);
    }
}
