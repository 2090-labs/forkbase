//! Upgrades against a release server of the test's own: staging checks what it downloads, the swap keeps the old
//! binaries and goes back to them, a tampered download changes nothing, and a check keeps what it found.

#![cfg(unix)]

use crate::common;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use forkbase::upgrade::{self as up, Version};
use sha2::Digest;
use std::collections::HashMap;
use std::sync::Arc;

type Files = Arc<HashMap<String, Vec<u8>>>;

async fn serve(files: HashMap<String, Vec<u8>>) -> String {
    async fn file(State(f): State<Files>, Path(p): Path<String>) -> Result<Vec<u8>, StatusCode> {
        f.get(&p).cloned().ok_or(StatusCode::NOT_FOUND)
    }
    let app = axum::Router::new().route("/{*path}", axum::routing::get(file)).with_state(Arc::new(files));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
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

/// A stand-in binary: says it is `<name> <version>`.
fn script(name: &str, version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"{name} {version}\"\n").into_bytes()
}

fn install(dir: &std::path::Path, name: &str, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, script(name, version)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sha(b: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(b))
}

/// Forkbase 9.9.9 with engine 8.8.8, as `releases/` and `engine/` would hold them. `tamper`: the tarball isn't the
/// one its SHA256SUMS names.
fn releases(target: &str, tamper: bool) -> HashMap<String, Vec<u8>> {
    let installer = include_str!("../../../deploy/install.sh").replace("__VERSION__", "v9.9.9").replace("ENGINE_VERSION=\"v", "ENGINE_VERSION=\"v8.8.8\" #");
    let fb = tgz("forkbase", &script("forkbase", "9.9.9"));
    let ch = tgz("chronos", &script("chronos", "8.8.8"));
    let fb_file = format!("forkbase-{target}.tar.gz");
    let ch_file = format!("chronos-{target}.tar.gz");
    let fb_sums = format!("{}  {fb_file}\n{}  install.sh\n", if tamper { sha(b"other") } else { sha(&fb) }, sha(installer.as_bytes()));
    let ch_sums = format!("{}  {ch_file}\n", sha(&ch));
    let mut m = HashMap::new();
    for at in ["releases/latest/download", "releases/download/v9.9.9"] {
        m.insert(format!("{at}/install.sh"), installer.clone().into_bytes());
    }
    m.insert(format!("releases/download/v9.9.9/{fb_file}"), fb);
    m.insert("releases/download/v9.9.9/SHA256SUMS".into(), fb_sums.into_bytes());
    m.insert(format!("engine/download/v8.8.8/{ch_file}"), ch);
    m.insert("engine/download/v8.8.8/SHA256SUMS".into(), ch_sums.into_bytes());
    m
}

async fn source(tamper: bool) -> Option<up::Source> {
    let Some(target) = up::target() else {
        eprintln!("SKIPPED: no release build for this machine");
        return None;
    };
    let base = serve(releases(target, tamper)).await;
    let cfg = fb_core::UpgradesConfig { releases_url: format!("{base}/releases"), engine_releases_url: format!("{base}/engine"), ..Default::default() };
    let mut src = up::Source::new(&cfg);
    // the stand-ins have no Sigstore signature; the checksum is checked either way
    src.verify = Some("0".into());
    Some(src)
}

#[tokio::test]
async fn stages_swaps_and_goes_back() {
    let Some(src) = source(false).await else { return };
    let rel = src.latest().await.unwrap();
    assert_eq!(rel.version, Version(9, 9, 9));
    assert_eq!(rel.engine_tag, "v8.8.8");
    assert_eq!(src.release("9.9.9").await.unwrap().version, Version(9, 9, 9));
    assert!(src.release("9.9.8").await.is_err());

    let dir = common::temp_dir("upgrade-bin");
    install(&dir, "forkbase", "1.0.0");
    install(&dir, "chronos", "0.9.0");
    let said = std::sync::Mutex::new(vec![]);
    let plan = up::stage(&src, &rel, &dir, &|m| said.lock().unwrap().push(m)).await.unwrap();
    let names: Vec<_> = plan.items.iter().map(|s| (s.name, s.from.clone(), s.to.clone())).collect();
    assert_eq!(names, vec![("chronos", Some("0.9.0".into()), "8.8.8".into()), ("forkbase", Some("1.0.0".into()), "9.9.9".into())]);
    assert!(said.lock().unwrap().iter().any(|m| m.contains("checksum of forkbase-")));
    // staged beside, nothing installed changed yet
    assert_eq!(up::installed_version(&dir.join("forkbase")).await.as_deref(), Some("1.0.0"));
    assert_eq!(up::installed_version(&dir.join(".forkbase.new")).await.as_deref(), Some("9.9.9"));

    up::swap(&plan).unwrap();
    assert_eq!(up::installed_version(&dir.join("forkbase")).await.as_deref(), Some("9.9.9"));
    assert_eq!(up::installed_version(&dir.join("chronos")).await.as_deref(), Some("8.8.8"));
    assert_eq!(up::installed_version(&dir.join(".forkbase.prev")).await.as_deref(), Some("1.0.0"));

    up::roll_back(&dir).unwrap();
    assert_eq!(up::installed_version(&dir.join("forkbase")).await.as_deref(), Some("1.0.0"));
    assert_eq!(up::installed_version(&dir.join("chronos")).await.as_deref(), Some("0.9.0"));

    // an engine already at the release's version stays as it is
    install(&dir, "chronos", "8.8.8");
    let plan = up::stage(&src, &rel, &dir, &|_| {}).await.unwrap();
    assert_eq!(plan.items.iter().map(|s| s.name).collect::<Vec<_>>(), vec!["forkbase"]);
    plan.discard();
    assert!(!dir.join(".forkbase.new").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_tampered_download_changes_nothing() {
    let Some(src) = source(true).await else { return };
    let rel = src.latest().await.unwrap();
    let dir = common::temp_dir("upgrade-tamper");
    install(&dir, "forkbase", "1.0.0");
    install(&dir, "chronos", "0.9.0");
    let e = up::stage(&src, &rel, &dir, &|_| {}).await.unwrap_err();
    assert!(e.contains("checksum mismatch"), "{e}");
    // the engine staged before the failure is gone again, and nothing installed changed
    assert!(!dir.join(".chronos.new").exists());
    assert!(!dir.join(".forkbase.new").exists());
    assert_eq!(up::installed_version(&dir.join("forkbase")).await.as_deref(), Some("1.0.0"));
    assert_eq!(up::installed_version(&dir.join("chronos")).await.as_deref(), Some("0.9.0"));
    // a signature can be required: without cosign it stops before downloading anything else
    if std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).all(|d| !d.join("cosign").is_file()) {
        let mut strict = source(false).await.unwrap();
        strict.verify = Some("1".into());
        let e = up::stage(&strict, &rel, &dir, &|_| {}).await.unwrap_err();
        assert!(e.contains("needs cosign"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn checks_keep_what_they_found() {
    let Some(src) = source(false).await else { return };
    let data = common::temp_dir("upgrade-data");
    let u = up::Upgrades::new(src.cfg.clone(), data.clone());
    let rel = u.check().await.unwrap();
    assert_eq!(rel.version, Version(9, 9, 9));
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join(up::CHECKED)).unwrap()).unwrap();
    assert_eq!(kept["latest"]["version"], "9.9.9");
    assert_eq!(kept["latest"]["engine"], "8.8.8");
    let s = u.status().await;
    assert_eq!(s["available"], true);
    assert_eq!(s["settings"]["auto"], "off");
    assert_eq!(s["auto_would"], false);
    // `forkbase status` reads it without the network
    let notes = up::status_note(&data, Some(fb_core::VERSION));
    assert!(notes.iter().any(|n| n.contains("9.9.9 is out")), "{notes:?}");
    // a server started later knows it too
    let again = up::Upgrades::new(src.cfg.clone(), data.clone());
    assert_eq!(again.status().await["latest"]["version"], "9.9.9");
    let _ = std::fs::remove_dir_all(&data);
}
