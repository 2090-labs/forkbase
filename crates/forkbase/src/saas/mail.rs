//! Telling owners: before a pause, on it, and before a deletion.

use crate::saas::config::MailConfig;
use crate::saas::runtime::BoxFut;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub trait Mailer: Send + Sync {
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, body: &'a str) -> BoxFut<'a, Result<()>>;
}

pub fn from_config(c: &MailConfig) -> Box<dyn Mailer> {
    match c {
        MailConfig::Log => Box::new(Log),
        MailConfig::Smtp {
            url,
            user,
            password_file,
            from,
        } => Box::new(Smtp {
            url: url.clone(),
            user: user.clone(),
            password_file: password_file.clone(),
            from: from.clone(),
        }),
    }
}

/// Into the log only.
pub struct Log;

impl Mailer for Log {
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, body: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            // (whole, links and all: on one machine the log is how they're read)
            tracing::info!(%to, %subject, %body, "mail (not sent: mail.kind is log)");
            Ok(())
        })
    }
}

/// Through an SMTP server (SES) with curl, which speaks SMTP with STARTTLS.
pub struct Smtp {
    url: String,
    user: String,
    password_file: PathBuf,
    from: String,
}

/// The address in `Name <a@b>`, or the whole of it.
fn address(s: &str) -> &str {
    match (s.find('<'), s.rfind('>')) {
        (Some(a), Some(b)) if a < b => &s[a + 1..b],
        _ => s.trim(),
    }
}

impl Mailer for Smtp {
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, body: &'a str) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            if to.contains(['\r', '\n']) || subject.contains(['\r', '\n']) {
                bail!("a header can't hold a line break");
            }
            let password = tokio::fs::read_to_string(&self.password_file)
                .await
                .with_context(|| format!("reading {}", self.password_file.display()))?;
            let message = format!(
                "From: {}\r\nTo: {to}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
                self.from,
                body.replace('\n', "\r\n")
            );
            // (the credentials go to curl in a config file only this user can read, never on a command line)
            let config = std::env::temp_dir().join(format!("fbcloud-curl-{}-{}", std::process::id(), unique()));
            {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&config)?;
                writeln!(f, "user = \"{}:{}\"", self.user, password.trim())?;
            }
            let sent = async {
                let mut child = Command::new("curl")
                    .args(["--silent", "--show-error", "--ssl-reqd", "--url", &self.url])
                    .args([
                        "--mail-from",
                        address(&self.from),
                        "--mail-rcpt",
                        address(to),
                        "--upload-file",
                        "-",
                    ])
                    .arg("--config")
                    .arg(&config)
                    .stdin(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .context("running curl")?;
                child
                    .stdin
                    .take()
                    .context("curl's input")?
                    .write_all(message.as_bytes())
                    .await?;
                let out = child.wait_with_output().await?;
                if !out.status.success() {
                    bail!("sending to {to}: {}", String::from_utf8_lossy(&out.stderr).trim());
                }
                Ok(())
            }
            .await;
            let _ = std::fs::remove_file(&config);
            sent
        })
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn address_of_a_named_sender() {
        assert_eq!(super::address("Forkbase <noreply@forkbase.tech>"), "noreply@forkbase.tech");
        assert_eq!(super::address("a@b.c"), "a@b.c");
    }
}
