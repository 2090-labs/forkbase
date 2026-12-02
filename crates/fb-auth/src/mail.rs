//! Sign-in emails: verify an address, a sign-in link with its six-digit code, a password reset, an invitation.
//! Sent by SMTP, written to the log (development), appended to a file (tests), or not at all. Each kind's subject,
//! text and button have defaults the dashboard can replace (`templates.<kind>.<part>`).

use crate::error::{Fail, Res};
use fb_core::config::Email;
use fb_core::MailMode;
use lettre::message::{Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Verify,
    Magic,
    Reset,
    Invite,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Verify, Kind::Magic, Kind::Reset, Kind::Invite];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Verify => "verify",
            Kind::Magic => "magic",
            Kind::Reset => "reset",
            Kind::Invite => "invite",
        }
    }

    /// The default subject, text and button.
    pub fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Kind::Verify => ("Verify your email", "Confirm that this address is yours.", "Verify email"),
            Kind::Magic => ("Your sign-in link", "Use this link to sign in. It works once, for 15 minutes.", "Sign in"),
            Kind::Reset => (
                "Reset your password",
                "Someone asked to reset the password for this address. If it wasn't you, ignore this email.",
                "Choose a new password",
            ),
            Kind::Invite => ("You're invited", "You've been invited to an account. Set a password to begin.", "Accept"),
        }
    }
}

/// Replaced words, by `<kind>.<part>` (`magic.subject`, `invite.button`): the rest keep their defaults.
pub type Templates = HashMap<String, String>;

enum Transport {
    Log,
    Off,
    File(PathBuf, tokio::sync::Mutex<()>),
    Smtp(Box<AsyncSmtpTransport<Tokio1Executor>>, Mailbox),
}

pub struct Mailer {
    t: Transport,
    words: Templates,
}

impl Mailer {
    pub fn new(cfg: &Email) -> Result<Mailer, String> {
        Self::with_templates(cfg, Templates::new())
    }

    pub fn with_templates(cfg: &Email, words: Templates) -> Result<Mailer, String> {
        let t = match cfg.mode {
            MailMode::Log => Transport::Log,
            MailMode::Off => Transport::Off,
            MailMode::File => {
                let path = cfg.file.clone().ok_or("auth.email.mode file needs auth.email.file")?;
                Transport::File(path, tokio::sync::Mutex::new(()))
            }
            MailMode::Smtp if cfg.smtp_host.trim().is_empty() => return Err("email.smtp_host is empty: name the SMTP server".into()),
            MailMode::Smtp => {
                let from: Mailbox = cfg.from.parse().map_err(|e| format!("auth.email.from {:?}: {e}", cfg.from))?;
                let host = cfg.smtp_host.trim();
                let builder = match cfg.smtp_tls.as_str() {
                    "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
                    "none" => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)),
                    _ => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
                }
                .map_err(|e| format!("auth.email.smtp_host {host:?}: {e}"))?;
                let mut builder = builder.port(cfg.smtp_port);
                if !cfg.smtp_user.is_empty() {
                    builder = builder
                        .credentials(Credentials::new(cfg.smtp_user.clone(), cfg.smtp_password.as_str().to_string()));
                }
                Transport::Smtp(Box::new(builder.build()), from)
            }
        };
        Ok(Mailer { t, words })
    }

    /// Whether emails go anywhere.
    pub fn on(&self) -> bool {
        !matches!(self.t, Transport::Off)
    }

    /// A kind's subject, text and button: the dashboard's where it set them, else the defaults.
    pub fn words(&self, kind: Kind) -> (String, String, String) {
        let (s, b, k) = kind.words();
        let pick = |part: &str, d: &str| {
            self.words.get(&format!("{}.{part}", kind.as_str())).filter(|v| !v.trim().is_empty()).cloned().unwrap_or_else(|| d.to_string())
        };
        (pick("subject", s), pick("body", b), pick("button", k))
    }

    pub async fn send(&self, to: &str, kind: Kind, link: &str, code: Option<&str>) -> Res<()> {
        let (subject, body, button) = self.words(kind);
        self.deliver(to, kind.as_str(), &subject, &body, &button, link, code, false).await
    }

    /// Any other notice with one link (an agent's run waiting for approval): `kind` names it in the log and file.
    pub async fn notice(&self, to: &str, kind: &str, subject: &str, body: &str, button: &str, link: &str) -> Res<()> {
        self.deliver(to, kind, subject, body, button, link, None, false).await
    }

    /// A test email from the dashboard: a failure says what the mail server answered.
    pub async fn test(&self, to: &str, link: &str) -> Res<()> {
        let body = "This is a test from your Forkbase server's auth settings. Sign-in emails will look like this.";
        self.deliver(to, "test", "A test email from Forkbase", body, "Open the dashboard", link, None, true).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver(
        &self,
        to: &str,
        kind: &str,
        subject: &str,
        body: &str,
        button: &str,
        link: &str,
        code: Option<&str>,
        say_why: bool,
    ) -> Res<()> {
        let code_line = code.map(|c| format!("\n\nOr enter this code: {c}")).unwrap_or_default();
        let text = format!("{body}\n\n{button}: {link}{code_line}\n");
        match &self.t {
            Transport::Off => Err(Fail::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "email_off",
                "email is not set up on this server",
            )),
            Transport::Log => {
                tracing::info!(%to, kind, %link, code = code.unwrap_or(""), "auth email (mode log)");
                Ok(())
            }
            Transport::File(path, lock) => {
                use tokio::io::AsyncWriteExt;
                let line = json!({"to": to, "kind": kind, "subject": subject, "link": link, "code": code,
                                  "at": crate::keys::now()});
                let _g = lock.lock().await;
                let mut f = tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .await
                    .map_err(|e| Fail::internal(format!("{}: {e}", path.display())))?;
                f.write_all(format!("{line}\n").as_bytes()).await.map_err(Fail::internal)?;
                Ok(())
            }
            Transport::Smtp(t, from) => {
                let to_box: Mailbox = to.parse().map_err(|_| Fail::bad("that is not an email address"))?;
                let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
                let code_html =
                    code.map(|c| format!("<p style='color:#444'>Or enter this code: <b>{}</b></p>", esc(c))).unwrap_or_default();
                let html = format!(
                    "<div style='font:16px/1.5 system-ui,sans-serif;max-width:32rem'><h1 style='font-size:1.4rem'>{}</h1>\
                     <p style='color:#444'>{}</p><p><a href=\"{}\" style='display:inline-block;padding:12px 20px;\
                     background:#111;color:#fff;border-radius:6px;text-decoration:none'>{}</a></p>{code_html}</div>",
                    esc(subject),
                    esc(body),
                    esc(link),
                    esc(button)
                );
                let msg = Message::builder()
                    .from(from.clone())
                    .to(to_box)
                    .subject(subject)
                    .multipart(MultiPart::alternative_plain_html(text, html))
                    .map_err(Fail::internal)?;
                t.send(msg).await.map_err(|e| {
                    tracing::warn!("auth email to {to} not sent: {e}");
                    Fail::new(
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "email_failed",
                        if say_why { format!("the email couldn't be sent: {e}") } else { "the email couldn't be sent: try again later".into() },
                    )
                })?;
                Ok(())
            }
        }
    }
}
