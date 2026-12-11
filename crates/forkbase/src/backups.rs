//! Backups in both modes, made by hand or on a schedule (`[backups]`), kept in the data folder's `backups/` or an S3
//! bucket, with a retention count; listed, downloaded, deleted and (postgres mode) restored from the dashboard and
//! `/platform/v1/backups`.
//!
//! - postgres mode: a backup is `pg_dump --format=custom --no-owner` of the whole database (your tables, and
//!   Forkbase's own), a `<name>.dump` file. A restore first makes a `pre-restore` backup, then runs
//!   `pg_restore --clean --if-exists --single-transaction` into the same database: all of it or nothing. The tools
//!   are found on PATH (or `FORKBASE_PG_DUMP`, `FORKBASE_PG_RESTORE`, or the usual install folders) and must be the
//!   server's major version or newer; without them, the answer says what to install.
//! - chronos mode: a backup is the engine's folder, copied while it serves (the engine's `backup`), a folder in
//!   `backups/`; on S3, and when downloaded, a `<name>.tar.gz` of it. Restoring a folder is done with the server
//!   stopped (see `GET /backups`'s `restore_from_backup`); checkpoints and point-in-time restores are in `ops`.
//!
//! A backup's name is `<UTC time>-<kind>`: `manual`, `scheduled`, `pre-restore` or `pre-upgrade`. Only `scheduled` ones are
//! deleted by retention (the newest `backups.retain` are kept). One backup or restore runs at a time.

use crate::App;
use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use fb_auth::{Fail, Res};
use fb_core::{BackupsConfig, DbMode};
use object_store::ObjectStore;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const KINDS: [&str; 4] = ["manual", "scheduled", "pre-restore", "pre-upgrade"];

/// The backups' settings and what the schedule last did.
pub struct Backups {
    cfg: BackupsConfig,
    mode: DbMode,
    data: PathBuf,
    /// S3, when that is the destination.
    s3: Option<(Arc<dyn ObjectStore>, String)>,
    cron: Option<fb_jobs::Cron>,
    /// One backup or restore at a time.
    pub(crate) busy: tokio::sync::Mutex<()>,
    last: Mutex<Option<Value>>,
    next_at: Mutex<Option<i64>>,
}

/// One backup, wherever it is kept.
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub kind: String,
    pub at: Option<i64>,
    pub bytes: u64,
    pub files: Option<u64>,
    /// `local` or `s3`.
    pub location: &'static str,
}

impl Item {
    pub fn json(&self) -> Value {
        json!({ "name": self.name, "kind": self.kind, "at": self.at, "bytes": self.bytes, "files": self.files, "location": self.location })
    }
}

fn now_ms() -> i64 {
    crate::oauth::now_ms()
}

/// A backup's kind from its name (`20261205-030000-scheduled`); older names, a time alone, were made by hand.
pub fn kind_of(name: &str) -> &'static str {
    KINDS.iter().find(|k| name.ends_with(&format!("-{k}"))).copied().unwrap_or("manual")
}

/// A name a backup can have: one segment, no dots in front, nothing that leaves the folder.
pub fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

impl Backups {
    pub fn new(cfg: BackupsConfig, mode: DbMode, data: PathBuf, storage: &fb_core::StorageConfig) -> Result<Backups, String> {
        let cron = match &cfg.schedule {
            Some(s) => Some(fb_jobs::Cron::parse(s).map_err(|e| format!("backups.schedule {s:?}: {e}"))?),
            None => None,
        };
        let s3 = if cfg.destination == "s3" {
            let bucket = cfg.s3_bucket.clone().unwrap_or_else(|| storage.s3_bucket.clone());
            let store = fb_storage::s3_store(storage, &bucket).map_err(|e| format!("backups on S3: {e}"))?;
            let prefix = cfg.s3_prefix.trim_matches('/').to_string();
            Some((store, prefix))
        } else {
            None
        };
        Ok(Backups { cfg, mode, data, s3, cron, busy: tokio::sync::Mutex::new(()), last: Mutex::new(None), next_at: Mutex::new(None) })
    }

    pub fn folder(&self) -> PathBuf {
        self.data.join("backups")
    }

    fn ext(&self) -> &'static str {
        match self.mode {
            DbMode::Postgres => "dump",
            DbMode::Chronos => "tar.gz",
        }
    }

    fn s3_path(&self, name: &str) -> Option<object_store::path::Path> {
        self.s3.as_ref().map(|(_, p)| {
            let file = format!("{name}.{}", self.ext());
            object_store::path::Path::from(if p.is_empty() { file } else { format!("{p}/{file}") })
        })
    }

    /// The schedule and its last outcome, for `GET /backups`.
    pub fn about(&self) -> Value {
        json!({
            "schedule": self.cfg.schedule,
            "retain": self.cfg.retain,
            "destination": self.cfg.destination,
            "bucket": self.s3.as_ref().map(|_| self.cfg.s3_bucket.clone()),
            "prefix": self.s3.as_ref().map(|(_, p)| p.clone()),
            "next_at": *self.next_at.lock().unwrap(),
            "last_scheduled": self.last.lock().unwrap().clone(),
        })
    }

    /// Every backup: in the data folder, and in the bucket when that is the destination; newest first.
    pub async fn list(&self) -> Result<Vec<Item>, String> {
        let dir = self.folder();
        let mode = self.mode;
        let mut out = tokio::task::spawn_blocking(move || local_list(&dir, mode)).await.map_err(|e| e.to_string())?;
        if let Some((store, prefix)) = &self.s3 {
            let p = if prefix.is_empty() { None } else { Some(object_store::path::Path::from(prefix.as_str())) };
            let listed = store.list_with_delimiter(p.as_ref()).await.map_err(|e| format!("listing the backups bucket: {e}"))?;
            let ext = format!(".{}", self.ext());
            for o in listed.objects {
                let Some(file) = o.location.filename() else { continue };
                let Some(name) = file.strip_suffix(&ext) else { continue };
                if !name_ok(name) {
                    continue;
                }
                out.push(Item { name: name.to_string(), kind: kind_of(name).into(), at: Some(o.last_modified.timestamp_millis()), bytes: o.size, files: None, location: "s3" });
            }
        }
        out.sort_by(|a, b| b.name.cmp(&a.name));
        Ok(out)
    }

    pub async fn find(&self, name: &str) -> Res<Item> {
        if !name_ok(name) {
            return Err(Fail::not_found(format!("there is no backup {name:?}")));
        }
        self.list().await.map_err(Fail::internal)?.into_iter().find(|b| b.name == name).ok_or_else(|| Fail::not_found(format!("there is no backup {name:?}")))
    }

    /// A new name of `kind`, not taken.
    fn fresh_name(&self, kind: &str) -> String {
        let base = format!("{}-{kind}", crate::ops::stamp(now_ms()));
        let dir = self.folder();
        if dir.join(&base).exists() || dir.join(format!("{base}.dump")).exists() {
            format!("{}-{}-{kind}", crate::ops::stamp(now_ms()), &fb_core::id("")[..6])
        } else {
            base
        }
    }

    /// Makes a backup of `kind` now (the caller holds `busy`), to the destination.
    pub async fn make(&self, app: &App, kind: &str) -> Res<Item> {
        let dir = self.folder();
        std::fs::create_dir_all(&dir).map_err(|e| Fail::internal(format!("{}: {e}", dir.display())))?;
        let name = self.fresh_name(kind);
        let local = match self.mode {
            DbMode::Postgres => {
                let file = dir.join(format!("{name}.dump"));
                pg_dump(app, &file).await?;
                file
            }
            DbMode::Chronos => {
                let e = app.engine.as_ref().ok_or_else(|| Fail::internal("chronos mode without its engine"))?;
                let to = std::fs::canonicalize(&dir).map(|d| d.join(&name)).unwrap_or_else(|_| dir.join(&name));
                e.op("backup", json!({ "to": to }), None).await.map_err(|e| Fail::upstream(format!("the engine's backup: {}", e.message)))?;
                to
            }
        };
        if let (Some((store, _)), Some(path)) = (&self.s3, self.s3_path(&name)) {
            let upload = match self.mode {
                DbMode::Postgres => local.clone(),
                DbMode::Chronos => {
                    let tgz = dir.join(format!(".{name}.tar.gz"));
                    let (from, to) = (local.clone(), tgz.clone());
                    tokio::task::spawn_blocking(move || tar_gz(&from, &to)).await.map_err(Fail::internal)?.map_err(Fail::internal)?;
                    tgz
                }
            };
            let sent = upload_file(store.as_ref(), &path, &upload).await;
            // the bucket is where it is kept: the local copy goes either way
            let _ = remove_any(&upload);
            let _ = remove_any(&local);
            sent.map_err(|e| Fail::upstream(format!("uploading the backup to S3: {e}")))?;
        }
        self.find(&name).await
    }

    /// Deletes a backup, wherever it is.
    pub async fn delete(&self, item: &Item) -> Res<()> {
        match item.location {
            "s3" => {
                let (store, _) = self.s3.as_ref().ok_or_else(|| Fail::internal("no bucket"))?;
                let path = self.s3_path(&item.name).ok_or_else(|| Fail::internal("no bucket"))?;
                store.delete(&path).await.map_err(|e| Fail::upstream(format!("deleting from S3: {e}")))
            }
            _ => {
                let dir = self.folder();
                let p = local_path(&dir, &item.name, self.mode);
                tokio::task::spawn_blocking(move || remove_any(&p)).await.map_err(Fail::internal)?.map_err(Fail::internal)
            }
        }
    }

    /// Deletes scheduled backups past `retain`, oldest first.
    pub async fn prune(&self) -> Result<Vec<String>, String> {
        let list = self.list().await?;
        let mut gone = vec![];
        for b in list.iter().filter(|b| b.kind == "scheduled").skip(self.cfg.retain as usize) {
            match self.delete(b).await {
                Ok(()) => gone.push(b.name.clone()),
                Err(e) => tracing::warn!(backup = %b.name, "deleting a backup past backups.retain: {}", e.message),
            }
        }
        Ok(gone)
    }

    /// A backup's bytes, as a download: the dump, or a `.tar.gz` of an engine folder.
    pub async fn download(&self, item: &Item) -> Res<Response> {
        let file_name = format!("forkbase-{}.{}", item.name, self.ext());
        let disposition = format!("attachment; filename=\"{file_name}\"");
        let body = match item.location {
            "s3" => {
                let (store, _) = self.s3.as_ref().ok_or_else(|| Fail::internal("no bucket"))?;
                let path = self.s3_path(&item.name).ok_or_else(|| Fail::internal("no bucket"))?;
                let got = store.get(&path).await.map_err(|e| Fail::upstream(format!("reading from S3: {e}")))?;
                Body::from_stream(got.into_stream())
            }
            _ => {
                let p = local_path(&self.folder(), &item.name, self.mode);
                let file = if self.mode == DbMode::Chronos {
                    let tgz = self.folder().join(format!(".download-{}.tar.gz", fb_core::id("")));
                    let to = tgz.clone();
                    tokio::task::spawn_blocking(move || tar_gz(&p, &to)).await.map_err(Fail::internal)?.map_err(Fail::internal)?;
                    let f = tokio::fs::File::open(&tgz).await.map_err(Fail::internal);
                    // open, so the bytes stay readable once its name is gone
                    let _ = std::fs::remove_file(&tgz);
                    f?
                } else {
                    tokio::fs::File::open(&p).await.map_err(|e| Fail::internal(format!("{}: {e}", p.display())))?
                };
                Body::from_stream(file_stream(file))
            }
        };
        Ok(([(header::CONTENT_TYPE, "application/octet-stream".to_string()), (header::CONTENT_DISPOSITION, disposition)], body).into_response())
    }

    /// postgres mode: puts the database back as `item` holds it, after a `pre-restore` backup (the caller holds
    /// `busy`). Returns that safety backup.
    pub async fn restore(&self, app: &App, item: &Item) -> Res<Item> {
        if self.mode != DbMode::Postgres {
            return Err(Fail::new(
                StatusCode::CONFLICT,
                "mode",
                "chronos mode: a backup folder is restored with the server stopped (see restore_from_backup in GET /platform/v1/backups); to go back in place, restore to a checkpoint or a time",
            ));
        }
        let restore = tool("pg_restore", app.db.version()).await?;
        let safety = self.make(app, "pre-restore").await?;
        // the dump, as a local file
        let (file, temporary) = match item.location {
            "s3" => {
                let (store, _) = self.s3.as_ref().ok_or_else(|| Fail::internal("no bucket"))?;
                let path = self.s3_path(&item.name).ok_or_else(|| Fail::internal("no bucket"))?;
                let tmp = self.folder().join(format!(".restore-{}.dump", fb_core::id("")));
                download_file(store.as_ref(), &path, &tmp).await.map_err(|e| Fail::upstream(format!("reading the backup from S3: {e}")))?;
                (tmp, true)
            }
            _ => (local_path(&self.folder(), &item.name, self.mode), false),
        };
        let url = app.database_url.clone().ok_or_else(|| Fail::internal("postgres mode without database.url"))?;
        let args: Vec<std::ffi::OsString> = ["--clean", "--if-exists", "--no-owner", "--single-transaction", "--exit-on-error"].iter().map(Into::into).collect();
        let ran = run_pg(
            &restore.0,
            &args,
            &url,
            Some(&file),
            Duration::from_secs(6 * 3600),
        )
        .await;
        if temporary {
            let _ = std::fs::remove_file(&file);
        }
        ran.map_err(|e| Fail::upstream(format!("pg_restore: {e} (nothing changed; the safety backup {} is there too)", safety.name)))?;
        // the roles' grants and the schema cache, as after a start
        if let Err(e) = app.rest.prepare().await {
            tracing::warn!("after a restore, preparing the REST API: {e}");
        }
        if let Err(e) = crate::log_drains::load(app).await {
            tracing::warn!("after a restore, reading the log drains: {e}");
        }
        Ok(safety)
    }

    /// The schedule: a backup at each time the cron gives, then retention. Runs until the server stops.
    pub fn start(app: &App) -> Option<tokio::task::JoinHandle<()>> {
        let cron = app.backups.cron.clone()?;
        let app = app.clone();
        Some(tokio::spawn(async move {
            loop {
                let Some(next) = cron.next_after(now_ms()) else {
                    tracing::warn!("backups.schedule gives no next time: scheduled backups stop");
                    return;
                };
                *app.backups.next_at.lock().unwrap() = Some(next);
                tokio::time::sleep(Duration::from_millis((next - now_ms()).max(0) as u64)).await;
                let started = std::time::Instant::now();
                let outcome = {
                    let _one = app.backups.busy.lock().await;
                    app.backups.make(&app, "scheduled").await
                };
                let ms = started.elapsed().as_millis() as u64;
                let last = match &outcome {
                    Ok(b) => {
                        tracing::info!(backup = %b.name, bytes = b.bytes, "scheduled backup made");
                        app.observe.log("database", "info", format!("scheduled backup {} made", b.name), json!({ "backup": b.name, "bytes": b.bytes, "ms": ms }));
                        json!({ "ok": true, "name": b.name, "bytes": b.bytes, "at": now_ms(), "ms": ms })
                    }
                    Err(e) => {
                        tracing::error!("a scheduled backup failed: {}", e.message);
                        app.observe.log("database", "error", format!("a scheduled backup failed: {}", e.message), json!({ "ms": ms }));
                        json!({ "ok": false, "error": e.message, "at": now_ms(), "ms": ms })
                    }
                };
                *app.backups.last.lock().unwrap() = Some(last);
                if outcome.is_ok() {
                    match app.backups.prune().await {
                        Ok(gone) if !gone.is_empty() => tracing::info!(?gone, "backups past backups.retain deleted"),
                        Ok(_) => {}
                        Err(e) => tracing::warn!("backups retention: {e}"),
                    }
                }
                // never twice in one minute
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }))
    }
}

fn local_path(dir: &Path, name: &str, mode: DbMode) -> PathBuf {
    match mode {
        DbMode::Postgres => dir.join(format!("{name}.dump")),
        DbMode::Chronos => dir.join(name),
    }
}

fn remove_any(p: &Path) -> Result<(), String> {
    let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    match r {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// The backups in the data folder: `.dump` files (postgres) or folders (chronos).
fn local_list(dir: &Path, mode: DbMode) -> Vec<Item> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut out = vec![];
    for e in rd.flatten() {
        let file = e.file_name().to_string_lossy().to_string();
        if file.starts_with('.') {
            continue;
        }
        let p = e.path();
        let name = match mode {
            DbMode::Postgres if p.is_file() => match file.strip_suffix(".dump") {
                Some(n) => n.to_string(),
                None => continue,
            },
            DbMode::Chronos if p.is_dir() => file.clone(),
            _ => continue,
        };
        if !name_ok(&name) {
            continue;
        }
        let (files, bytes) = if p.is_dir() { crate::ops::size_of(&p) } else { (1, std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0)) };
        out.push(Item { kind: kind_of(&name).into(), name, at: mtime_ms(&p), bytes, files: Some(files), location: "local" });
    }
    out
}

/// `from` (a folder) as a gzipped tar at `to`.
fn tar_gz(from: &Path, to: &Path) -> Result<(), String> {
    let f = std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
    let mut t = tar::Builder::new(gz);
    t.follow_symlinks(false);
    t.append_dir_all(".", from).map_err(|e| format!("archiving {}: {e}", from.display()))?;
    let gz = t.into_inner().map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// A file's bytes as a stream, 64 KB at a time.
pub(crate) fn file_stream(file: tokio::fs::File) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::unfold(Some(file), |f| async move {
        use tokio::io::AsyncReadExt;
        let mut f = f?;
        let mut buf = vec![0u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), Some(f)))
            }
            Err(e) => Some((Err(e), None)),
        }
    })
}

async fn upload_file(store: &dyn ObjectStore, path: &object_store::path::Path, file: &Path) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let mut f = tokio::fs::File::open(file).await.map_err(|e| format!("{}: {e}", file.display()))?;
    let upload = store.put_multipart(path).await.map_err(|e| e.to_string())?;
    let mut w = object_store::WriteMultipart::new(upload);
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        w.wait_for_capacity(4).await.map_err(|e| e.to_string())?;
        w.write(&buf[..n]);
    }
    w.finish().await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn download_file(store: &dyn ObjectStore, path: &object_store::path::Path, to: &Path) -> Result<(), String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let got = store.get(path).await.map_err(|e| e.to_string())?;
    let mut s = got.into_stream();
    let mut f = tokio::fs::File::create(to).await.map_err(|e| format!("{}: {e}", to.display()))?;
    while let Some(chunk) = s.next().await {
        f.write_all(&chunk.map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())?;
    }
    f.flush().await.map_err(|e| e.to_string())
}

// ---- the Postgres tools ----

/// The major version in a version string: `16.4 (Debian ...)`, `PostgreSQL 16.4`, `pg_dump (PostgreSQL) 17.2`.
pub fn major(v: &str) -> Option<u32> {
    v.split_whitespace().find(|w| w.starts_with(|c: char| c.is_ascii_digit()))?.split(['.', ',']).next()?.parse().ok()
}

/// Where `name` may be: its variable, PATH, and the usual install folders.
fn candidates(name: &str) -> Vec<PathBuf> {
    let var = format!("FORKBASE_{}", name.to_ascii_uppercase());
    if let Ok(p) = std::env::var(&var) {
        return vec![PathBuf::from(p)];
    }
    let mut out: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(name)).collect()).unwrap_or_default();
    for pattern in ["/usr/lib/postgresql", "/opt/homebrew/opt", "/usr/local/opt", "/Applications/Postgres.app/Contents/Versions", "/usr/pgsql"] {
        let Ok(rd) = std::fs::read_dir(pattern) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if pattern.ends_with("/opt") && !n.starts_with("postgresql") && !n.starts_with("libpq") {
                continue;
            }
            out.push(e.path().join("bin").join(name));
        }
    }
    for p in ["/usr/pgsql-16/bin", "/usr/pgsql-17/bin", "/usr/pgsql-18/bin"] {
        out.push(Path::new(p).join(name));
    }
    out.retain(|p| p.is_file());
    out.dedup();
    out
}

async fn version_of(bin: &Path) -> Option<String> {
    let out = tokio::time::timeout(Duration::from_secs(10), tokio::process::Command::new(bin).arg("--version").output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `name` (`pg_dump` or `pg_restore`) at the server's major version or newer, preferring the same major: its path and
/// version. A clear error when there is none.
pub async fn tool(name: &str, server: &str) -> Res<(PathBuf, String)> {
    let want = major(server);
    let mut found: Vec<(PathBuf, String, u32)> = vec![];
    for p in candidates(name) {
        if let Some(v) = version_of(&p).await
            && let Some(m) = major(&v)
        {
            found.push((p, v, m));
        }
    }
    let pick = match want {
        Some(w) => found.iter().filter(|f| f.2 >= w).min_by_key(|f| f.2 - w),
        None => found.iter().max_by_key(|f| f.2),
    };
    match pick {
        Some((p, v, _)) => Ok((p.clone(), v.clone())),
        None if found.is_empty() => Err(Fail::new(
            StatusCode::NOT_IMPLEMENTED,
            "no_pg_tools",
            format!(
                "{name} isn't installed on this server: install the Postgres client tools{} (apt install postgresql-client-{}, brew install postgresql@{}), or set FORKBASE_{} to its path",
                want.map(|w| format!(" for Postgres {w} or newer")).unwrap_or_default(),
                want.unwrap_or(16),
                want.unwrap_or(16),
                name.to_ascii_uppercase()
            ),
        )),
        None => Err(Fail::new(
            StatusCode::NOT_IMPLEMENTED,
            "old_pg_tools",
            format!(
                "the {name} here ({}) is older than the database (Postgres {}): install the client tools for {} or newer, or set FORKBASE_{}",
                found.iter().map(|f| f.1.as_str()).collect::<Vec<_>>().join(", "),
                want.unwrap_or(0),
                want.unwrap_or(0),
                name.to_ascii_uppercase()
            ),
        )),
    }
}

/// Runs a Postgres tool against `url` (its password in `PGPASSWORD`, never on the command line): `args`, then
/// `--dbname`, then `file` when given. The last lines of its errors when it fails.
async fn run_pg(bin: &Path, args: &[std::ffi::OsString], url: &str, file: Option<&Path>, limit: Duration) -> Result<(), String> {
    let mut u = url::Url::parse(url).map_err(|e| format!("database.url: {e}"))?;
    let password = u.password().map(crate::ops::url_decode);
    let _ = u.set_password(None);
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args).arg("--dbname").arg(u.as_str());
    if let Some(f) = file {
        cmd.arg(f);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    if let Some(p) = password {
        cmd.env("PGPASSWORD", p);
    }
    let out = tokio::time::timeout(limit, cmd.output())
        .await
        .map_err(|_| format!("it ran longer than {} s and was stopped", limit.as_secs()))?
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = err.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" / ");
    Err(if tail.is_empty() { format!("it ended with {}", out.status) } else { tail })
}

/// `pg_dump` of the whole database into `file` (custom format, owners left out; grants and policies kept), written
/// to a `.part` file first so a failed dump never looks like a backup.
pub(crate) async fn pg_dump(app: &App, file: &Path) -> Res<()> {
    let url = app.database_url.clone().ok_or_else(|| Fail::internal("postgres mode without database.url"))?;
    pg_dump_url(app.db.version(), &url, file).await
}

/// `pg_dump` of the database at `url` (on a server at `server_version`) into `file`, as `pg_dump` does.
pub(crate) async fn pg_dump_url(server_version: &str, url: &str, file: &Path) -> Res<()> {
    let (bin, _) = tool("pg_dump", server_version).await?;
    let tmp = file.with_extension("dump.part");
    let args: Vec<std::ffi::OsString> = vec!["--format=custom".into(), "--no-owner".into(), "--file".into(), tmp.clone().into_os_string()];
    if let Err(e) = run_pg(&bin, &args, url, None, Duration::from_secs(6 * 3600)).await {
        let _ = std::fs::remove_file(&tmp);
        return Err(Fail::upstream(format!("pg_dump: {e}")));
    }
    std::fs::rename(&tmp, file).map_err(|e| Fail::internal(format!("{}: {e}", file.display())))?;
    Ok(())
}

/// `pg_restore` of a dump into the (empty) database at `url`, in one transaction.
pub(crate) async fn pg_restore_into(app: &App, url: &str, file: &Path) -> Res<()> {
    pg_restore_url(app.db.version(), url, file).await
}

/// `pg_restore_into` with a tool for a server at `server_version`.
pub(crate) async fn pg_restore_url(server_version: &str, url: &str, file: &Path) -> Res<()> {
    let (bin, _) = tool("pg_restore", server_version).await?;
    let args: Vec<std::ffi::OsString> = ["--no-owner", "--single-transaction", "--exit-on-error"].iter().map(Into::into).collect();
    run_pg(&bin, &args, url, Some(file), Duration::from_secs(6 * 3600)).await.map_err(|e| Fail::upstream(format!("pg_restore: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_versions() {
        assert_eq!(kind_of("20261205-030000-scheduled"), "scheduled");
        assert_eq!(kind_of("20261205-030000-pre-restore"), "pre-restore");
        assert_eq!(kind_of("20261205-030000"), "manual");
        assert!(name_ok("20261205-030000-manual") && !name_ok("../x") && !name_ok(".hidden") && !name_ok("a/b"));
        assert_eq!(major("16.4 (Debian 16.4-1)"), Some(16));
        assert_eq!(major("pg_dump (PostgreSQL) 17.2"), Some(17));
        assert_eq!(major("PostgreSQL 16.10 on aarch64"), Some(16));
        assert_eq!(major("nothing"), None);
    }

    #[test]
    fn folders_archive() {
        let dir = std::env::temp_dir().join(fb_core::id("fb-tar-"));
        std::fs::create_dir_all(dir.join("db/sub")).unwrap();
        std::fs::write(dir.join("db/sub/a"), b"hello").unwrap();
        tar_gz(&dir.join("db"), &dir.join("x.tar.gz")).unwrap();
        let f = std::fs::File::open(dir.join("x.tar.gz")).unwrap();
        let mut a = tar::Archive::new(flate2::read::GzDecoder::new(f));
        let names: Vec<String> = a.entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
        assert!(names.iter().any(|n| n.ends_with("sub/a")), "{names:?}");
        let listed = local_list(&dir, DbMode::Chronos);
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].name.as_str(), listed[0].kind.as_str(), listed[0].files), ("db", "manual", Some(1)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
