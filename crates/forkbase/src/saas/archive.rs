//! Paused projects: each data folder packed into one `.tar.gz`, kept in S3 (or a folder, for development).

use crate::saas::config::ArchiveConfig;
use crate::saas::runtime::BoxFut;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub trait Archive: Send + Sync {
    fn put<'a>(&'a self, file: &'a Path, key: &'a str) -> BoxFut<'a, Result<()>>;
    fn get<'a>(&'a self, key: &'a str, file: &'a Path) -> BoxFut<'a, Result<()>>;
    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<()>>;
}

pub fn from_config(c: &ArchiveConfig) -> Box<dyn Archive> {
    match c {
        ArchiveConfig::S3 { bucket, prefix } => Box::new(S3 {
            bucket: bucket.clone(),
            prefix: prefix.clone(),
        }),
        ArchiveConfig::Dir { dir } => Box::new(Dir { dir: dir.clone() }),
    }
}

async fn run(cmd: &mut Command, what: &str) -> Result<()> {
    let out = cmd.output().await.with_context(|| format!("running {what}"))?;
    if !out.status.success() {
        bail!("{what}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Packs `<root>/<reference>` into `file`, then reads the archive back through to its end: a pack that can't be read
/// whole never stands in for the data.
pub async fn pack(root: &Path, reference: &str, file: &Path) -> Result<()> {
    run(
        Command::new("tar").arg("-C").arg(root).arg("-czf").arg(file).arg(reference),
        "tar (pack)",
    )
    .await?;
    run(
        Command::new("tar").arg("-tzf").arg(file).stdout(std::process::Stdio::null()),
        "tar (check)",
    )
    .await
}

/// Unpacks `file` into `root` (as `<root>/<reference>`), after checking it reads whole. Run as root, tar keeps each
/// file's owner.
pub async fn unpack(file: &Path, root: &Path) -> Result<()> {
    run(
        Command::new("tar").arg("-tzf").arg(file).stdout(std::process::Stdio::null()),
        "tar (check)",
    )
    .await?;
    run(Command::new("tar").arg("-C").arg(root).arg("-xzf").arg(file), "tar (unpack)").await
}

/// Gives everything under `dir` to `uid` (a restored project's files are its container's user's, whatever the tar
/// that unpacked them kept). Where we may not (not root: development), they stay as they are.
pub fn give(dir: &Path, uid: u32) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(p) = stack.pop() {
        if std::os::unix::fs::lchown(&p, Some(uid), Some(uid)).is_err() {
            return;
        }
        if p.symlink_metadata().is_ok_and(|m| m.is_dir())
            && let Ok(rd) = std::fs::read_dir(&p)
        {
            stack.extend(rd.flatten().map(|e| e.path()));
        }
    }
}

/// `s3://<bucket>/<prefix><key>` through the AWS CLI, with the server's instance role.
pub struct S3 {
    bucket: String,
    prefix: String,
}

impl S3 {
    fn url(&self, key: &str) -> String {
        format!("s3://{}/{}{key}", self.bucket, self.prefix)
    }
}

impl Archive for S3 {
    fn put<'a>(&'a self, file: &'a Path, key: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            run(
                Command::new("aws")
                    .args(["s3", "cp", "--only-show-errors"])
                    .arg(file)
                    .arg(self.url(key)),
                "aws s3 cp",
            )
            .await
        })
    }

    fn get<'a>(&'a self, key: &'a str, file: &'a Path) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            run(
                Command::new("aws")
                    .args(["s3", "cp", "--only-show-errors", &self.url(key)])
                    .arg(file),
                "aws s3 cp",
            )
            .await
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            run(
                Command::new("aws").args(["s3", "rm", "--only-show-errors", &self.url(key)]),
                "aws s3 rm",
            )
            .await
        })
    }
}

/// A folder on this machine.
pub struct Dir {
    pub dir: PathBuf,
}

impl Archive for Dir {
    fn put<'a>(&'a self, file: &'a Path, key: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            tokio::fs::create_dir_all(&self.dir).await?;
            tokio::fs::copy(file, self.dir.join(key))
                .await
                .context("copying into the archive folder")?;
            Ok(())
        })
    }

    fn get<'a>(&'a self, key: &'a str, file: &'a Path) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            tokio::fs::copy(self.dir.join(key), file)
                .await
                .context("copying from the archive folder")?;
            Ok(())
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            match tokio::fs::remove_file(self.dir.join(key)).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        })
    }
}
