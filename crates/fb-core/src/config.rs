//! The configuration: `forkbase.toml`, then `FORKBASE_*` variables over it (a variable always wins, so a container
//! can be set up with variables alone).
//!
//! ```toml
//! data = ".forkbase"            # the data folder: secrets, the bundled engine's database, logs
//!
//! [server]
//! listen = "127.0.0.1:8000"
//!
//! [database]
//! mode = "postgres"               # or "chronos"
//! url = "postgres://user:pass@127.0.0.1:5432/app"   # postgres mode only
//! pool_size = 16
//!
//! [chronos]
//! bin = "/usr/local/bin/chronos"  # default: $FORKBASE_CHRONOS_BIN, next to forkbase, then PATH
//! pg_listen = "127.0.0.1:54329"   # chronos mode: where apps reach the database over the Postgres protocol
//!
//! [auth]                          # sign-in for the app's people (see `Auth`)
//! external_url = "https://api.example.com"   # where this server is reached; default http://<server.listen>
//! site_url = "http://localhost:3000"          # the app: where emailed links and social sign-ins return
//! ```

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Which database holds the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DbMode {
    /// A Postgres (16 or later) you run: the system of record. Agents get Chronos worlds through the bundled engine.
    #[default]
    Postgres,
    /// The bundled Chronos engine is the database itself: worlds are native.
    Chronos,
}

impl DbMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DbMode::Postgres => "postgres",
            DbMode::Chronos => "chronos",
        }
    }
}

impl std::str::FromStr for DbMode {
    type Err = ConfigError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Ok(DbMode::Postgres),
            "chronos" | "chronosdb" => Ok(DbMode::Chronos),
            other => Err(ConfigError::Invalid(format!("database mode {other:?}: use \"postgres\" or \"chronos\""))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Parse(PathBuf, String),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Server {
    pub listen: String,
}

impl Default for Server {
    fn default() -> Self {
        Server { listen: "127.0.0.1:8000".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Database {
    pub mode: DbMode,
    /// Postgres mode: the database's URL. Never written back by Forkbase; prefer `FORKBASE_DATABASE_URL_FILE`.
    pub url: Option<String>,
    pub pool_size: usize,
}

impl Default for Database {
    fn default() -> Self {
        Database { mode: DbMode::Postgres, url: None, pool_size: 16 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Chronos {
    pub bin: Option<PathBuf>,
    pub pg_listen: String,
}

impl Default for Chronos {
    fn default() -> Self {
        Chronos { bin: None, pg_listen: "127.0.0.1:54329".into() }
    }
}

/// A secret setting (a client secret, a mail password): never printed.
#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "\"\"" } else { "\"..\"" })
    }
}

impl Secret {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

/// How sign-in emails (verify, sign-in link and code, reset, invite) go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MailMode {
    /// Written to the server's log, links included: for development only.
    #[default]
    Log,
    /// Sent through an SMTP server (`[auth.email]` smtp_*).
    Smtp,
    /// Appended, one JSON line each, to `[auth.email] file`: for tests and for piping elsewhere.
    File,
    /// None: anything that needs an email is refused.
    Off,
}

impl std::str::FromStr for MailMode {
    type Err = ConfigError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "log" => Ok(MailMode::Log),
            "smtp" => Ok(MailMode::Smtp),
            "file" => Ok(MailMode::File),
            "off" | "none" => Ok(MailMode::Off),
            o => Err(ConfigError::Invalid(format!("auth.email.mode {o:?}: use log, smtp, file or off"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Email {
    pub mode: MailMode,
    /// The sender, as `Name <address>`.
    pub from: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_user: String,
    pub smtp_password: Secret,
    /// `starttls` (default), `tls` (implicit, port 465) or `none` (a relay on this machine only).
    pub smtp_tls: String,
    /// mode `file`: where.
    pub file: Option<PathBuf>,
}

impl Default for Email {
    fn default() -> Self {
        Email {
            mode: MailMode::Log,
            from: "Forkbase <noreply@localhost>".into(),
            smtp_host: String::new(),
            smtp_port: 587,
            smtp_user: String::new(),
            smtp_password: Secret::default(),
            smtp_tls: "starttls".into(),
            file: None,
        }
    }
}

/// A social sign-in provider's app (Google, GitHub, Apple, Azure, GitLab, ...). On when it has a client id and secret
/// (Apple: or a team id, key id and private key to make the secret from). The endpoints have the provider's defaults;
/// they are settings so a test (or a compatible provider) can stand in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Provider {
    pub client_id: String,
    pub client_secret: Secret,
    pub auth_url: Option<String>,
    pub token_url: Option<String>,
    /// Where the person's profile is read: Google's userinfo endpoint, GitHub's API base (`/user`, `/user/emails`
    /// under it), each other provider's profile endpoint.
    pub api_url: Option<String>,
    /// The provider's own address, for those that have one per customer: Azure (the tenant,
    /// `https://login.microsoftonline.com/<tenant>`), GitLab (self-hosted), Keycloak (the realm,
    /// `https://kc.example.com/realms/<realm>`), WorkOS (`https://api.workos.com`).
    pub url: Option<String>,
    /// Scopes asked for, instead of the provider's defaults (space separated).
    pub scopes: Option<String>,
    /// Apple: the team id, the key id and the private key (the `.p8` file's text) the client secret is made from.
    pub team_id: String,
    pub key_id: String,
    pub private_key: Secret,
    /// Apple: where its public keys are read (tests stand in).
    pub jwks_url: Option<String>,
}

/// The social sign-in providers beside Google and GitHub, as `[auth.<name>]` and `FORKBASE_<NAME>_CLIENT_ID` /
/// `FORKBASE_<NAME>_CLIENT_SECRET` name them.
pub const MORE_PROVIDERS: &[&str] = &[
    "apple", "azure", "gitlab", "bitbucket", "discord", "facebook", "twitter", "slack", "spotify", "twitch", "linkedin",
    "notion", "zoom", "keycloak", "workos", "figma", "kakao",
];

/// Sign-in by phone: six-digit codes by text message (`[auth.phone]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Phone {
    /// Phone sign-in is on: codes by text message, and phone + password.
    pub enabled: bool,
    /// Who sends the texts: `twilio`, `twilio_verify`, `messagebird`, `vonage`, or `log` (written to the server's
    /// log: development only).
    pub provider: String,
    pub twilio_account_sid: String,
    pub twilio_auth_token: Secret,
    /// A Messaging Service SID (`MG...`) or the phone number texts come from.
    pub twilio_message_service_sid: String,
    pub twilio_verify_service_sid: String,
    pub messagebird_access_key: Secret,
    pub messagebird_originator: String,
    pub vonage_api_key: String,
    pub vonage_api_secret: Secret,
    pub vonage_from: String,
    /// The provider's API, instead of its own address (tests stand in).
    pub api_url: Option<String>,
    /// The text sent; `{{ .Code }}` is the code.
    pub template: String,
    /// How long a code works, in seconds.
    pub otp_ttl_s: u64,
    /// Seconds between two texts to one number.
    pub max_frequency_s: u64,
    /// Fixed codes for given numbers, no text sent (`15555550100=123456, ...`): for app review and tests.
    pub test_otp: String,
}

impl Default for Phone {
    fn default() -> Self {
        Phone {
            enabled: false,
            provider: "log".into(),
            twilio_account_sid: String::new(),
            twilio_auth_token: Secret::default(),
            twilio_message_service_sid: String::new(),
            twilio_verify_service_sid: String::new(),
            messagebird_access_key: Secret::default(),
            messagebird_originator: String::new(),
            vonage_api_key: String::new(),
            vonage_api_secret: Secret::default(),
            vonage_from: String::new(),
            api_url: None,
            template: "Your code is {{ .Code }}".into(),
            otp_ttl_s: 300,
            max_frequency_s: 60,
            test_otp: String::new(),
        }
    }
}

pub const SMS_PROVIDERS: &[&str] = &["twilio", "twilio_verify", "messagebird", "vonage", "log"];

impl Provider {
    pub fn on(&self) -> bool {
        !self.client_id.trim().is_empty() && !self.client_secret.is_empty()
    }
}

/// Multi-factor sign-in (`/auth/v1/factors`): authenticator-app codes (TOTP).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Mfa {
    /// People may add an authenticator app and verify its codes.
    pub totp: bool,
    /// The most factors one person may have, verified or not.
    pub max_factors: u64,
}

impl Default for Mfa {
    fn default() -> Self {
        Mfa { totp: true, max_factors: 10 }
    }
}

/// A captcha checked on sign-up, password sign-in, emailed sign-in links and codes, and password recovery: the app
/// sends the widget's token as `gotrue_meta_security.captcha_token`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Captcha {
    /// `hcaptcha`, `turnstile` (Cloudflare), or empty for none.
    pub provider: String,
    /// The provider's secret key.
    pub secret: Secret,
    /// The provider's verify endpoint (its default when unset): a setting so a test or a proxy can stand in.
    pub verify_url: Option<String>,
}

impl Captcha {
    pub fn on(&self) -> bool {
        !self.provider.trim().is_empty()
    }

    /// Where tokens are checked.
    pub fn endpoint(&self) -> String {
        match &self.verify_url {
            Some(u) if !u.trim().is_empty() => u.trim().to_string(),
            _ if self.provider == "turnstile" => "https://challenges.cloudflare.com/turnstile/v0/siteverify".into(),
            _ => "https://api.hcaptcha.com/siteverify".into(),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        match self.provider.trim() {
            "" => Ok(()),
            "hcaptcha" | "turnstile" if self.secret.is_empty() => {
                Err(format!("auth.captcha.provider {} needs auth.captcha.secret", self.provider))
            }
            "hcaptcha" | "turnstile" => match &self.verify_url {
                Some(u) if !u.trim().is_empty() && !(u.starts_with("https://") || u.starts_with("http://")) => {
                    Err(format!("auth.captcha.verify_url {u:?} must start with https:// or http://"))
                }
                _ => Ok(()),
            },
            p => Err(format!("auth.captcha.provider {p:?}: hcaptcha, turnstile, or empty for none")),
        }
    }
}

/// An auth hook: an HTTPS endpoint of yours Forkbase calls, signed the Standard Webhooks way with `secret`
/// (`v1,whsec_<base64>`, as Supabase gives it). On when it has a URL.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Hook {
    pub url: String,
    pub secret: Secret,
    /// How long to wait for the answer, in milliseconds.
    pub timeout_ms: u64,
}

impl Default for Hook {
    fn default() -> Self {
        Hook { url: String::new(), secret: Secret::default(), timeout_ms: 5000 }
    }
}

impl Hook {
    pub fn on(&self) -> bool {
        !self.url.trim().is_empty()
    }

    /// The signing key: the base64 after `v1,whsec_` (or `whsec_`).
    pub fn key(&self) -> Result<Vec<u8>, String> {
        use base64::Engine;
        let s = self.secret.as_str().trim();
        let b = s.strip_prefix("v1,").unwrap_or(s);
        let b = b.strip_prefix("whsec_").unwrap_or(b);
        let key = base64::engine::general_purpose::STANDARD.decode(b).map_err(|_| "is not v1,whsec_<base64>".to_string())?;
        if key.len() < 16 {
            return Err("is too short: at least 16 bytes of base64 after whsec_".into());
        }
        Ok(key)
    }

    fn check(&self, name: &str) -> Result<(), String> {
        if !self.on() {
            return Ok(());
        }
        let u = self.url.trim();
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err(format!("auth.hooks.{name}.url {u:?} must start with https:// or http://"));
        }
        if self.secret.is_empty() {
            return Err(format!("auth.hooks.{name} needs a secret (v1,whsec_<base64>) to sign its calls"));
        }
        self.key().map_err(|e| format!("auth.hooks.{name}.secret {e}"))?;
        if self.timeout_ms < 100 || self.timeout_ms > 30_000 {
            return Err(format!("auth.hooks.{name}.timeout_ms: 100 to 30000"));
        }
        Ok(())
    }
}

/// Auth hooks (Supabase's HTTP hooks).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Hooks {
    /// Called before each access token is signed, with its claims; answers the claims to sign.
    pub custom_access_token: Hook,
    /// Called instead of sending each sign-in email, with the user and the link and code.
    pub send_email: Hook,
    /// Called instead of texting each phone code, with the user and the code (Supabase's send SMS hook).
    pub send_sms: Hook,
    /// Called before a person's account is made; may refuse it.
    pub before_user_created: Hook,
}

impl Hooks {
    pub fn check(&self) -> Result<(), String> {
        self.custom_access_token.check("custom_access_token")?;
        self.send_email.check("send_email")?;
        self.send_sms.check("send_sms")?;
        self.before_user_created.check("before_user_created")
    }
}

/// Sign-in for the app's people (`/auth/v1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Auth {
    /// Where this server is reached from outside (tokens name it as their issuer, emailed links point at it).
    /// Default: `http://<server.listen>`.
    pub external_url: Option<String>,
    /// The app's own address: where people go back to after an emailed link or a social sign-in when the app names
    /// no `redirect_to`. Always an allowed redirect.
    pub site_url: Option<String>,
    /// Other places `redirect_to` may send people: a URL allows itself and the paths under it.
    pub redirect_urls: Vec<String>,
    /// Browser origins that may call `/auth/v1` (CORS). The site URL's origin is always one.
    pub origins: Vec<String>,
    /// New people may sign up (off: only those an admin makes or invites).
    pub signups: bool,
    /// Email and password sign-in.
    pub passwords: bool,
    /// Emailed sign-in links and six-digit codes.
    pub magic_links: bool,
    /// A password sign-in waits until the address is verified.
    pub require_verified: bool,
    /// How long an access token (the JWT) lives, in seconds: Supabase's JWT expiry.
    pub access_ttl_s: u64,
    /// How long a session lasts from its sign-in, in seconds, however often it is refreshed; 0 (or "never"):
    /// sessions don't expire, and the refresh token keeps working until sign-out.
    #[serde(deserialize_with = "ttl_or_never")]
    pub session_ttl_s: u64,
    /// A session not refreshed for this long, in seconds, ends; 0 (or "never"): no inactivity timeout.
    #[serde(deserialize_with = "ttl_or_never")]
    pub inactivity_ttl_s: u64,
    /// Anonymous sign-ins: `POST /signup` with no email makes a user with `is_anonymous`, who can add an email and a
    /// password later and keep the same id.
    pub anonymous_sign_ins: bool,
    pub email: Email,
    pub google: Provider,
    pub github: Provider,
    pub mfa: Mfa,
    pub captcha: Captcha,
    pub hooks: Hooks,
    pub apple: Provider,
    pub azure: Provider,
    pub gitlab: Provider,
    pub bitbucket: Provider,
    pub discord: Provider,
    pub facebook: Provider,
    pub twitter: Provider,
    pub slack: Provider,
    pub spotify: Provider,
    pub twitch: Provider,
    pub linkedin: Provider,
    pub notion: Provider,
    pub zoom: Provider,
    pub keycloak: Provider,
    pub workos: Provider,
    pub figma: Provider,
    pub kakao: Provider,
    pub phone: Phone,
}

impl Auth {
    /// A social sign-in provider's settings, by name.
    pub fn provider(&self, name: &str) -> Option<&Provider> {
        Some(match name {
            "google" => &self.google,
            "github" => &self.github,
            "apple" => &self.apple,
            "azure" => &self.azure,
            "gitlab" => &self.gitlab,
            "bitbucket" => &self.bitbucket,
            "discord" => &self.discord,
            "facebook" => &self.facebook,
            "twitter" => &self.twitter,
            "slack" => &self.slack,
            "spotify" => &self.spotify,
            "twitch" => &self.twitch,
            "linkedin" => &self.linkedin,
            "notion" => &self.notion,
            "zoom" => &self.zoom,
            "keycloak" => &self.keycloak,
            "workos" => &self.workos,
            "figma" => &self.figma,
            "kakao" => &self.kakao,
            _ => return None,
        })
    }

    pub fn provider_mut(&mut self, name: &str) -> Option<&mut Provider> {
        Some(match name {
            "google" => &mut self.google,
            "github" => &mut self.github,
            "apple" => &mut self.apple,
            "azure" => &mut self.azure,
            "gitlab" => &mut self.gitlab,
            "bitbucket" => &mut self.bitbucket,
            "discord" => &mut self.discord,
            "facebook" => &mut self.facebook,
            "twitter" => &mut self.twitter,
            "slack" => &mut self.slack,
            "spotify" => &mut self.spotify,
            "twitch" => &mut self.twitch,
            "linkedin" => &mut self.linkedin,
            "notion" => &mut self.notion,
            "zoom" => &mut self.zoom,
            "keycloak" => &mut self.keycloak,
            "workos" => &mut self.workos,
            "figma" => &mut self.figma,
            "kakao" => &mut self.kakao,
            _ => return None,
        })
    }
}

impl Default for Auth {
    fn default() -> Self {
        Auth {
            external_url: None,
            site_url: None,
            redirect_urls: vec![],
            origins: vec![],
            signups: true,
            passwords: true,
            magic_links: true,
            require_verified: false,
            access_ttl_s: 3600,
            session_ttl_s: 0,
            inactivity_ttl_s: 0,
            anonymous_sign_ins: false,
            email: Email::default(),
            google: Provider::default(),
            github: Provider::default(),
            mfa: Mfa::default(),
            captcha: Captcha::default(),
            hooks: Hooks::default(),
            apple: Provider::default(),
            azure: Provider::default(),
            gitlab: Provider::default(),
            bitbucket: Provider::default(),
            discord: Provider::default(),
            facebook: Provider::default(),
            twitter: Provider::default(),
            slack: Provider::default(),
            spotify: Provider::default(),
            twitch: Provider::default(),
            linkedin: Provider::default(),
            notion: Provider::default(),
            zoom: Provider::default(),
            keycloak: Provider::default(),
            workos: Provider::default(),
            figma: Provider::default(),
            kakao: Provider::default(),
            phone: Phone::default(),
        }
    }
}

/// The REST API over the database's tables (`/rest/v1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Rest {
    /// The schemas whose tables and views the API serves; the first is the default (`Accept-Profile` and
    /// `Content-Profile` pick another).
    pub schemas: Vec<String>,
    /// The most rows one read returns (a larger `limit` is cut to it).
    pub max_rows: u64,
}

impl Default for Rest {
    fn default() -> Self {
        Rest { schemas: vec!["public".into()], max_rows: 1000 }
    }
}

/// Changes pushed to browsers over WebSocket (`/realtime/v1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Realtime {
    /// The tables whose changes are sent (`schema.table`, or `table` in the first REST schema). Tables can also be
    /// added while running, with the service key (`POST /realtime/v1/tables`).
    pub tables: Vec<String>,
    /// Only private channels (`config.private: true`, decided by the policies on `realtime.messages`) may be joined;
    /// public ones are refused. The dashboard can change it while running (its choice wins over this).
    pub private_only: bool,
    /// The most clients tracked in one channel's presence (a client tracks one entry per channel).
    pub presence_limit: usize,
}

impl Default for Realtime {
    fn default() -> Self {
        Realtime { tables: vec![], private_only: false, presence_limit: 1000 }
    }
}

/// Where storage keeps files' bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StorageBackend {
    /// A folder on this machine (`storage.path`).
    #[default]
    Local,
    /// An S3 bucket, or anything that speaks S3 (MinIO, R2, ...): `storage.s3_*`, and the usual `AWS_*` variables.
    S3,
}

impl std::str::FromStr for StorageBackend {
    type Err = ConfigError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" | "file" | "disk" => Ok(StorageBackend::Local),
            "s3" => Ok(StorageBackend::S3),
            other => Err(ConfigError::Invalid(format!("storage.backend {other:?}: use \"local\" or \"s3\""))),
        }
    }
}

/// Files in buckets (`/storage/v1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Storage {
    pub backend: StorageBackend,
    /// Local backend: the folder (relative: inside the data folder). Default `<data>/storage`.
    pub path: Option<PathBuf>,
    /// The largest file, in bytes (a bucket may set a smaller one).
    pub file_size_limit: u64,
    pub s3_bucket: String,
    /// Default: `AWS_REGION`, then us-east-1.
    pub s3_region: Option<String>,
    /// For S3-compatible services: their URL (path-style requests are used then).
    pub s3_endpoint: Option<String>,
    /// Default: `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` (or the machine's role).
    pub s3_access_key_id: Option<String>,
    pub s3_secret_access_key: Option<Secret>,
    /// Image transformations at `/storage/v1/render/image/...` (resized, re-encoded copies of stored images).
    pub image_transformation: bool,
    /// The largest stored image a transformation reads, in bytes.
    pub image_max_input_bytes: u64,
    /// The largest width or height a transformation makes, in pixels.
    pub image_max_dimension: u32,
    /// Resumable (TUS) and S3 multipart uploads not finished within this many seconds are removed.
    pub upload_expiry_s: u64,
    /// The S3-compatible endpoint at `/storage/v1/s3`.
    pub s3_protocol: bool,
}

impl Default for Storage {
    fn default() -> Self {
        Storage {
            backend: StorageBackend::Local,
            path: None,
            file_size_limit: 50 * 1024 * 1024,
            s3_bucket: String::new(),
            s3_region: None,
            s3_endpoint: None,
            s3_access_key_id: None,
            s3_secret_access_key: None,
            image_transformation: true,
            image_max_input_bytes: 25 * 1024 * 1024,
            image_max_dimension: 2500,
            upload_expiry_s: 86_400,
            s3_protocol: true,
        }
    }
}

/// Agents (`/agents/v1`): runs in worlds of their own, merged by policy, approved by people, undone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Agents {
    /// A folder of merge policies, one `<name>.toml` each (relative: beside forkbase.toml). Default `policies`.
    pub policies: PathBuf,
    /// The policy of runs whose agent names none. Made with `max_deletes = 0` if no file defines it.
    pub default_policy: String,
    /// How long a run may work before it is discarded, in seconds.
    pub run_ttl_s: u64,
    /// How long a held run waits for a person before it is discarded, in seconds.
    pub hold_ttl_s: u64,
    /// Postgres mode: how often the engine's copy takes Postgres's rows, in seconds.
    pub refresh_every_s: u64,
    /// Chronos mode: how far back merges can be undone (the engine's `history_retention`).
    pub undo_window: String,
    /// Where held runs are announced: a Slack incoming-webhook URL.
    pub slack_webhook_url: Option<Secret>,
    /// Who is emailed an approval link when a run is held.
    pub approver_emails: Vec<String>,
    /// Keep what each run changed (rows with before and after, queued effects, the policy's verdict) when it is
    /// proposed, so it can be shown after the merge and replayed.
    pub snapshots: bool,
    /// The most changed rows a snapshot keeps (the rest are counted).
    pub snapshot_rows: usize,
    /// Snapshots and trials' results are deleted after this many days (0: kept).
    pub snapshot_days: u64,
    /// Columns a snapshot never keeps the values of, as `table.column` (`public.users.email` or `users.email`).
    pub snapshot_mask: Vec<String>,
}

impl Default for Agents {
    fn default() -> Self {
        Agents {
            policies: PathBuf::from("policies"),
            default_policy: "forkbase_default".into(),
            run_ttl_s: 3600,
            hold_ttl_s: 7 * 86_400,
            refresh_every_s: 60,
            undo_window: "7 days".into(),
            slack_webhook_url: None,
            approver_emails: vec![],
            snapshots: true,
            snapshot_rows: 500,
            snapshot_days: 30,
            snapshot_mask: vec![],
        }
    }
}

/// The gateway (`/gateway/v1`): connections (sealed credentials for Slack, SMTP, HTTP APIs, model providers) and the
/// actions Forkbase performs once a run merges (`slack.post`, `email.send`, `http.request`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Gateway {
    /// Whether Forkbase performs `slack.post`, `email.send` and `http.request` effects itself: `auto` (on, unless a
    /// webhook subscribes to `effect.*` or one of those channels, which would send twice), `on` or `off`.
    pub actions: String,
    /// Let `http` and `mcp` connections reach private, loopback and link-local addresses (a local Ollama, a service
    /// on this network). A connection can also allow it alone (`allow_private` in its meta).
    pub allow_private_urls: bool,
    /// Set only by the tenant launcher. Never read this flag from a project file.
    #[serde(skip)]
    pub managed_tenant: bool,
    /// How long an action that may go through later (a server error, a timeout, a rate limit) waits before each try
    /// again, in seconds; it gets one try more than this list is long. A 429's `Retry-After` is used instead (at most
    /// an hour).
    pub retry_waits_s: Vec<u64>,
    /// The model the dashboard's SQL assistant uses, as `<connection>/<model>` (`anthropic/claude-sonnet-5-5`). Unset:
    /// the only model connection, with Anthropic's default model, or the model each request names.
    pub assistant_model: Option<String>,
    /// How many requests (reads and writes) one person's account at one provider makes in a minute, across all runs;
    /// past it a read is refused (429) and a write waits. 0: no limit.
    pub account_calls_per_minute: u32,
    /// The most of a provider's answer a read with a person's account gives the run, in bytes.
    pub account_max_read_bytes: usize,
}

impl Default for Gateway {
    fn default() -> Self {
        Gateway {
            actions: "auto".into(),
            allow_private_urls: false,
            managed_tenant: false,
            retry_waits_s: vec![60, 300, 1800, 7200, 21600],
            assistant_model: None,
            account_calls_per_minute: 60,
            account_max_read_bytes: 65_536,
        }
    }
}

/// Jobs (`/jobs/v1`): deployed TypeScript, JavaScript and Python functions run as jobs, by API, on a schedule, after a
/// delay or on a trigger, with retries and a step journal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Jobs {
    /// Run jobs on this server. Off: the API still takes functions and jobs, another Forkbase runs them.
    pub enabled: bool,
    /// How many jobs run at once on this server.
    pub workers: usize,
    /// How many trial jobs (dry runs, eval cases, replays) run at once, apart from `workers`: trials never take a
    /// live job's place or a function's concurrency.
    pub trial_workers: usize,
    /// The Node.js that runs `.js`, `.mjs` and `.ts` functions (default: `node` on PATH; `.ts` needs 22.6 or later).
    pub node_bin: Option<PathBuf>,
    /// The Python that runs `.py` functions (default: `python3` on PATH).
    pub python_bin: Option<PathBuf>,
    /// A function's limits when its deploy names none, and the most it may ask for.
    pub timeout_s: u64,
    pub max_timeout_s: u64,
    pub memory_mb: u64,
    pub max_memory_mb: u64,
    pub max_attempts: u32,
    /// How much of a job's output (stdout and stderr) is kept per attempt, in bytes: the end of it.
    pub log_bytes: usize,
    /// Finished jobs are deleted after this many days (0: kept).
    pub keep_days: u64,
}

impl Default for Jobs {
    fn default() -> Self {
        Jobs {
            enabled: true,
            workers: 4,
            trial_workers: 2,
            node_bin: None,
            python_bin: None,
            timeout_s: 300,
            max_timeout_s: 3600,
            memory_mb: 512,
            max_memory_mb: 4096,
            max_attempts: 3,
            log_bytes: 65_536,
            keep_days: 30,
        }
    }
}

/// Observability: the run ledger (`observe.ledger`, every step of every agent run) and OpenTelemetry export.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Observe {
    /// Ledger entries are deleted after this many days (0: kept).
    pub retention_days: u64,
    /// How much of each SQL statement an agent runs is kept in the ledger, in bytes (0: none, only its length).
    pub sql_text_bytes: usize,
    /// Where OpenTelemetry traces and metrics go: an OTLP/HTTP endpoint such as `http://127.0.0.1:4318`
    /// (`/v1/traces` and `/v1/metrics` are added). Unset: nothing is exported. `OTEL_EXPORTER_OTLP_ENDPOINT` sets it too.
    pub otlp_endpoint: Option<String>,
    /// Headers sent with every export, `name=value` each (an API key, say). `OTEL_EXPORTER_OTLP_HEADERS` sets them too.
    pub otlp_headers: Vec<Secret>,
    /// `service.name` on what is exported. `OTEL_SERVICE_NAME` sets it too.
    pub service_name: String,
    /// How often metrics are exported, in seconds.
    pub metrics_every_s: u64,
}

impl Default for Observe {
    fn default() -> Self {
        Observe {
            retention_days: 30,
            sql_text_bytes: 4000,
            otlp_endpoint: None,
            otlp_headers: vec![],
            service_name: "forkbase".into(),
            metrics_every_s: 60,
        }
    }
}

/// Backups made on a schedule, kept in the data folder's `backups/` or an S3 bucket.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Backups {
    /// When to back up, a cron expression in UTC (`0 3 * * *`, `@daily`, `@every 6h`). Unset: only by hand.
    pub schedule: Option<String>,
    /// How many scheduled backups are kept; older ones are deleted (made by hand, or before a restore, are kept).
    pub retain: u32,
    /// `local` (the data folder's `backups/`) or `s3`.
    pub destination: String,
    /// The bucket for `s3` (default: `storage.s3_bucket`); `storage.s3_region`, `s3_endpoint` and its keys are used.
    pub s3_bucket: Option<String>,
    /// Where in the bucket.
    pub s3_prefix: String,
}

impl Default for Backups {
    fn default() -> Self {
        Backups { schedule: None, retain: 7, destination: "local".into(), s3_bucket: None, s3_prefix: "forkbase-backups/".into() }
    }
}

/// Newer releases: looking for them, and installing them without a person (`[upgrades]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Upgrades {
    /// Look for a newer release about once a day: the server logs it, and `forkbase status` and the dashboard say so.
    pub check: bool,
    /// The largest step the server takes by itself: `off` (the default), `patch`, `minor` or `major`.
    pub auto: String,
    /// When an automatic upgrade may start, `HH:MM-HH:MM` in UTC (it may cross midnight).
    pub window: String,
    /// Back up the database before an upgrade (see `[backups]`); an upgrade whose backup fails doesn't happen.
    pub backup: bool,
    /// Where Forkbase's releases are (a mirror of `https://github.com/2090-labs/forkbase/releases`).
    pub releases_url: String,
    /// Where the Chronos engine's releases are.
    pub engine_releases_url: String,
}

impl Default for Upgrades {
    fn default() -> Self {
        Upgrades {
            check: true,
            auto: "off".into(),
            window: "03:00-05:00".into(),
            backup: true,
            releases_url: "https://github.com/2090-labs/forkbase/releases".into(),
            engine_releases_url: "https://github.com/2090-labs/Chronos-DB/releases".into(),
        }
    }
}

impl Upgrades {
    /// The automatic upgrades' largest step, from `auto`.
    pub const AUTO: [&'static str; 4] = ["off", "patch", "minor", "major"];

    /// `window` as minutes after midnight UTC, (from, to).
    pub fn window_minutes(&self) -> Option<(u32, u32)> {
        let hm = |s: &str| {
            let (h, m) = s.trim().split_once(':')?;
            let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60 && s.trim().len() == 5).then_some(h * 60 + m)
        };
        let (a, b) = self.window.split_once('-')?;
        let (a, b) = (hm(a)?, hm(b)?);
        (a != b).then_some((a, b))
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if !Self::AUTO.contains(&self.auto.as_str()) {
            return Err(ConfigError::Invalid(format!("upgrades.auto {:?}: off, patch, minor or major", self.auto)));
        }
        if self.window_minutes().is_none() {
            return Err(ConfigError::Invalid(format!("upgrades.window {:?}: two times, \"03:00-05:00\" (UTC)", self.window)));
        }
        for (k, u) in [("upgrades.releases_url", &self.releases_url), ("upgrades.engine_releases_url", &self.engine_releases_url)] {
            if !(u.starts_with("https://") || u.starts_with("http://")) {
                return Err(ConfigError::Invalid(format!("{k} {u:?} must start with https:// or http://")));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
struct File {
    data: PathBuf,
    server: Server,
    database: Database,
    chronos: Chronos,
    auth: Auth,
    rest: Rest,
    realtime: Realtime,
    storage: Storage,
    agents: Agents,
    jobs: Jobs,
    observe: Observe,
    gateway: Gateway,
    backups: Backups,
    upgrades: Upgrades,
}

impl Default for File {
    fn default() -> Self {
        File {
            data: PathBuf::from(".forkbase"),
            server: Server::default(),
            database: Database::default(),
            chronos: Chronos::default(),
            auth: Auth::default(),
            rest: Rest::default(),
            realtime: Realtime::default(),
            storage: Storage::default(),
            agents: Agents::default(),
            jobs: Jobs::default(),
            observe: Observe::default(),
            gateway: Gateway::default(),
            backups: Backups::default(),
            upgrades: Upgrades::default(),
        }
    }
}

/// The longest session lifetime or inactivity timeout, in seconds (ten years).
pub const MAX_SESSION_TTL_S: u64 = 10 * 365 * 86_400;

/// A session lifetime: a number of seconds, or "never" (0).
pub fn parse_ttl(v: &str) -> Option<u64> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("never") {
        return Some(0);
    }
    v.parse().ok()
}

fn ttl_or_never<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum T {
        N(u64),
        S(String),
    }
    match T::deserialize(d)? {
        T::N(n) => Ok(n),
        T::S(s) => parse_ttl(&s).ok_or_else(|| serde::de::Error::custom(format!("{s:?}: a number of seconds, or \"never\""))),
    }
}

fn flag(k: &str, v: &str) -> Result<bool, ConfigError> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(ConfigError::Invalid(format!("{k} {v:?}: use true or false"))),
    }
}

/// `FORKBASE_<NAME>_CLIENT_ID` / `_CLIENT_SECRET` of a provider in `MORE_PROVIDERS`: its name, and whether it is the
/// secret.
fn provider_var(k: &str) -> Option<(&'static str, bool)> {
    let rest = k.strip_prefix("FORKBASE_")?;
    let (name, secret) = match (rest.strip_suffix("_CLIENT_ID"), rest.strip_suffix("_CLIENT_SECRET")) {
        (Some(n), _) => (n, false),
        (_, Some(n)) => (n, true),
        _ => return None,
    };
    MORE_PROVIDERS.iter().find(|p| p.eq_ignore_ascii_case(name)).map(|p| (*p, secret))
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// The resolved configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The data folder, absolute.
    pub data: PathBuf,
    pub listen: SocketAddr,
    pub mode: DbMode,
    pub database_url: Option<String>,
    pub pool_size: usize,
    pub chronos_bin: Option<PathBuf>,
    pub chronos_pg_listen: SocketAddr,
    /// `[auth]` (`external_url` without a trailing slash; None: the address the server listens on).
    pub auth: Auth,
    pub rest: Rest,
    pub realtime: Realtime,
    /// `[storage]` (`path` absolute, for the local backend).
    pub storage: Storage,
    /// `[agents]` (`policies` absolute).
    pub agents: Agents,
    pub jobs: Jobs,
    pub observe: Observe,
    /// `[gateway]`.
    pub gateway: Gateway,
    /// `[backups]`.
    pub backups: Backups,
    /// `[upgrades]` (the URLs without a trailing slash).
    pub upgrades: Upgrades,
    /// Every setting's effective value and where it came from, for the dashboard (secrets redacted).
    pub settings: Settings,
    /// The dashboard's first sign-in, made at start when no member has that email (`FORKBASE_OWNER_EMAIL` and
    /// `FORKBASE_OWNER_PASSWORD` or `FORKBASE_OWNER_PASSWORD_FILE`). Variables only: a password never sits in the file.
    pub owner: Option<Owner>,
    /// More projects in this install (`FORKBASE_PROJECTS`, default on; off inside a project's own server).
    pub projects: bool,
    /// Allow dev branches independently of hosting nested projects.
    pub branches: bool,
    /// The forkbase program projects run (`FORKBASE_BIN`; default: the one running).
    pub bin: Option<PathBuf>,
}

/// An email and a password for the dashboard's first admin.
#[derive(Debug, Clone, PartialEq)]
pub struct Owner {
    pub email: String,
    pub password: Secret,
}

/// Where a setting's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// `forkbase.toml`.
    File,
    /// A `FORKBASE_*` (or `OTEL_*`) variable, which wins over the file.
    Env,
    /// Neither: Forkbase's default.
    Default,
}

/// One setting as the server runs with it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    /// `server`, `auth.email`, ...; empty for the top-level `data`.
    pub section: String,
    pub key: String,
    /// The value; a secret is `{"secret": true, "set": bool}` instead.
    pub value: serde_json::Value,
    pub source: Source,
    /// The variable that set it (source `env`).
    pub var: Option<String>,
    /// The variables that can set it.
    pub vars: Vec<&'static str>,
}

/// The effective settings and the file they were read from.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Settings {
    /// The configuration file, when there was one.
    pub file: Option<PathBuf>,
    pub items: Vec<Setting>,
}

/// The variables over each setting (`section.key`), as `from_parts` reads them.
const VARS: &[(&str, &[&str])] = &[
    ("data", &["FORKBASE_DATA"]),
    ("server.listen", &["FORKBASE_LISTEN"]),
    ("database.mode", &["FORKBASE_DB", "FORKBASE_DB_MODE"]),
    ("database.url", &["FORKBASE_DATABASE_URL", "FORKBASE_DATABASE_URL_FILE"]),
    ("database.pool_size", &["FORKBASE_POOL_SIZE"]),
    ("chronos.bin", &["FORKBASE_CHRONOS_BIN"]),
    ("chronos.pg_listen", &["FORKBASE_CHRONOS_PG_LISTEN"]),
    ("auth.external_url", &["FORKBASE_EXTERNAL_URL"]),
    ("auth.site_url", &["FORKBASE_SITE_URL"]),
    ("auth.redirect_urls", &["FORKBASE_REDIRECT_URLS"]),
    ("auth.origins", &["FORKBASE_ORIGINS"]),
    ("auth.signups", &["FORKBASE_SIGNUPS"]),
    ("auth.passwords", &["FORKBASE_PASSWORDS"]),
    ("auth.magic_links", &["FORKBASE_MAGIC_LINKS"]),
    ("auth.require_verified", &["FORKBASE_REQUIRE_VERIFIED"]),
    ("auth.access_ttl_s", &["FORKBASE_ACCESS_TTL_S"]),
    ("auth.session_ttl_s", &["FORKBASE_SESSION_TTL_S"]),
    ("auth.inactivity_ttl_s", &["FORKBASE_INACTIVITY_TTL_S"]),
    ("auth.email.mode", &["FORKBASE_MAIL"]),
    ("auth.email.from", &["FORKBASE_MAIL_FROM"]),
    ("auth.email.file", &["FORKBASE_MAIL_FILE"]),
    ("auth.email.smtp_host", &["FORKBASE_SMTP_HOST"]),
    ("auth.email.smtp_port", &["FORKBASE_SMTP_PORT"]),
    ("auth.email.smtp_user", &["FORKBASE_SMTP_USER"]),
    ("auth.email.smtp_password", &["FORKBASE_SMTP_PASSWORD"]),
    ("auth.email.smtp_tls", &["FORKBASE_SMTP_TLS"]),
    ("auth.google.client_id", &["FORKBASE_GOOGLE_CLIENT_ID"]),
    ("auth.google.client_secret", &["FORKBASE_GOOGLE_CLIENT_SECRET"]),
    ("auth.github.client_id", &["FORKBASE_GITHUB_CLIENT_ID"]),
    ("auth.github.client_secret", &["FORKBASE_GITHUB_CLIENT_SECRET"]),
    ("auth.anonymous_sign_ins", &["FORKBASE_ANONYMOUS_SIGN_INS"]),
    ("auth.mfa.totp", &["FORKBASE_MFA_TOTP"]),
    ("auth.captcha.provider", &["FORKBASE_CAPTCHA_PROVIDER"]),
    ("auth.captcha.secret", &["FORKBASE_CAPTCHA_SECRET"]),
    ("auth.hooks.custom_access_token.url", &["FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_URL"]),
    ("auth.hooks.custom_access_token.secret", &["FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_SECRET"]),
    ("auth.hooks.send_email.url", &["FORKBASE_HOOK_SEND_EMAIL_URL"]),
    ("auth.hooks.send_email.secret", &["FORKBASE_HOOK_SEND_EMAIL_SECRET"]),
    ("auth.hooks.send_sms.url", &["FORKBASE_HOOK_SEND_SMS_URL"]),
    ("auth.hooks.send_sms.secret", &["FORKBASE_HOOK_SEND_SMS_SECRET"]),
    ("auth.hooks.before_user_created.url", &["FORKBASE_HOOK_BEFORE_USER_CREATED_URL"]),
    ("auth.hooks.before_user_created.secret", &["FORKBASE_HOOK_BEFORE_USER_CREATED_SECRET"]),
    ("auth.apple.client_id", &["FORKBASE_APPLE_CLIENT_ID"]),
    ("auth.apple.client_secret", &["FORKBASE_APPLE_CLIENT_SECRET"]),
    ("auth.azure.client_id", &["FORKBASE_AZURE_CLIENT_ID"]),
    ("auth.azure.client_secret", &["FORKBASE_AZURE_CLIENT_SECRET"]),
    ("auth.gitlab.client_id", &["FORKBASE_GITLAB_CLIENT_ID"]),
    ("auth.gitlab.client_secret", &["FORKBASE_GITLAB_CLIENT_SECRET"]),
    ("auth.bitbucket.client_id", &["FORKBASE_BITBUCKET_CLIENT_ID"]),
    ("auth.bitbucket.client_secret", &["FORKBASE_BITBUCKET_CLIENT_SECRET"]),
    ("auth.discord.client_id", &["FORKBASE_DISCORD_CLIENT_ID"]),
    ("auth.discord.client_secret", &["FORKBASE_DISCORD_CLIENT_SECRET"]),
    ("auth.facebook.client_id", &["FORKBASE_FACEBOOK_CLIENT_ID"]),
    ("auth.facebook.client_secret", &["FORKBASE_FACEBOOK_CLIENT_SECRET"]),
    ("auth.twitter.client_id", &["FORKBASE_TWITTER_CLIENT_ID"]),
    ("auth.twitter.client_secret", &["FORKBASE_TWITTER_CLIENT_SECRET"]),
    ("auth.slack.client_id", &["FORKBASE_SLACK_CLIENT_ID"]),
    ("auth.slack.client_secret", &["FORKBASE_SLACK_CLIENT_SECRET"]),
    ("auth.spotify.client_id", &["FORKBASE_SPOTIFY_CLIENT_ID"]),
    ("auth.spotify.client_secret", &["FORKBASE_SPOTIFY_CLIENT_SECRET"]),
    ("auth.twitch.client_id", &["FORKBASE_TWITCH_CLIENT_ID"]),
    ("auth.twitch.client_secret", &["FORKBASE_TWITCH_CLIENT_SECRET"]),
    ("auth.linkedin.client_id", &["FORKBASE_LINKEDIN_CLIENT_ID"]),
    ("auth.linkedin.client_secret", &["FORKBASE_LINKEDIN_CLIENT_SECRET"]),
    ("auth.notion.client_id", &["FORKBASE_NOTION_CLIENT_ID"]),
    ("auth.notion.client_secret", &["FORKBASE_NOTION_CLIENT_SECRET"]),
    ("auth.zoom.client_id", &["FORKBASE_ZOOM_CLIENT_ID"]),
    ("auth.zoom.client_secret", &["FORKBASE_ZOOM_CLIENT_SECRET"]),
    ("auth.keycloak.client_id", &["FORKBASE_KEYCLOAK_CLIENT_ID"]),
    ("auth.keycloak.client_secret", &["FORKBASE_KEYCLOAK_CLIENT_SECRET"]),
    ("auth.workos.client_id", &["FORKBASE_WORKOS_CLIENT_ID"]),
    ("auth.workos.client_secret", &["FORKBASE_WORKOS_CLIENT_SECRET"]),
    ("auth.figma.client_id", &["FORKBASE_FIGMA_CLIENT_ID"]),
    ("auth.figma.client_secret", &["FORKBASE_FIGMA_CLIENT_SECRET"]),
    ("auth.kakao.client_id", &["FORKBASE_KAKAO_CLIENT_ID"]),
    ("auth.kakao.client_secret", &["FORKBASE_KAKAO_CLIENT_SECRET"]),
    ("auth.apple.private_key", &["FORKBASE_APPLE_PRIVATE_KEY"]),
    ("auth.phone.enabled", &["FORKBASE_PHONE"]),
    ("auth.phone.provider", &["FORKBASE_SMS_PROVIDER"]),
    ("auth.phone.twilio_account_sid", &["FORKBASE_TWILIO_ACCOUNT_SID"]),
    ("auth.phone.twilio_auth_token", &["FORKBASE_TWILIO_AUTH_TOKEN"]),
    ("auth.phone.twilio_message_service_sid", &["FORKBASE_TWILIO_MESSAGE_SERVICE_SID"]),
    ("auth.phone.twilio_verify_service_sid", &["FORKBASE_TWILIO_VERIFY_SERVICE_SID"]),
    ("auth.phone.messagebird_access_key", &["FORKBASE_MESSAGEBIRD_ACCESS_KEY"]),
    ("auth.phone.messagebird_originator", &["FORKBASE_MESSAGEBIRD_ORIGINATOR"]),
    ("auth.phone.vonage_api_key", &["FORKBASE_VONAGE_API_KEY"]),
    ("auth.phone.vonage_api_secret", &["FORKBASE_VONAGE_API_SECRET"]),
    ("auth.phone.vonage_from", &["FORKBASE_VONAGE_FROM"]),
    ("auth.phone.test_otp", &["FORKBASE_SMS_TEST_OTP"]),
    ("rest.schemas", &["FORKBASE_REST_SCHEMAS"]),
    ("rest.max_rows", &["FORKBASE_MAX_ROWS"]),
    ("realtime.tables", &["FORKBASE_REALTIME_TABLES"]),
    ("realtime.private_only", &["FORKBASE_REALTIME_PRIVATE_ONLY"]),
    ("realtime.presence_limit", &["FORKBASE_REALTIME_PRESENCE_LIMIT"]),
    ("storage.backend", &["FORKBASE_STORAGE_BACKEND"]),
    ("storage.path", &["FORKBASE_STORAGE_PATH"]),
    ("storage.file_size_limit", &["FORKBASE_FILE_SIZE_LIMIT"]),
    ("storage.s3_bucket", &["FORKBASE_S3_BUCKET"]),
    ("storage.s3_region", &["FORKBASE_S3_REGION"]),
    ("storage.s3_endpoint", &["FORKBASE_S3_ENDPOINT"]),
    ("storage.s3_access_key_id", &["FORKBASE_S3_ACCESS_KEY_ID"]),
    ("storage.s3_secret_access_key", &["FORKBASE_S3_SECRET_ACCESS_KEY"]),
    ("storage.image_transformation", &["FORKBASE_IMAGE_TRANSFORMATION"]),
    ("storage.image_max_input_bytes", &["FORKBASE_IMAGE_MAX_INPUT_BYTES"]),
    ("storage.image_max_dimension", &["FORKBASE_IMAGE_MAX_DIMENSION"]),
    ("storage.upload_expiry_s", &["FORKBASE_UPLOAD_EXPIRY_S"]),
    ("storage.s3_protocol", &["FORKBASE_S3_PROTOCOL"]),
    ("agents.policies", &["FORKBASE_POLICIES"]),
    ("agents.default_policy", &["FORKBASE_DEFAULT_POLICY"]),
    ("agents.run_ttl_s", &["FORKBASE_RUN_TTL_S"]),
    ("agents.hold_ttl_s", &["FORKBASE_HOLD_TTL_S"]),
    ("agents.refresh_every_s", &["FORKBASE_REFRESH_EVERY_S"]),
    ("agents.undo_window", &["FORKBASE_UNDO_WINDOW"]),
    ("agents.slack_webhook_url", &["FORKBASE_SLACK_WEBHOOK_URL"]),
    ("agents.approver_emails", &["FORKBASE_APPROVER_EMAILS"]),
    ("agents.snapshot_days", &["FORKBASE_SNAPSHOT_DAYS"]),
    ("jobs.enabled", &["FORKBASE_JOBS"]),
    ("jobs.workers", &["FORKBASE_JOB_WORKERS"]),
    ("jobs.trial_workers", &["FORKBASE_TRIAL_WORKERS"]),
    ("jobs.node_bin", &["FORKBASE_NODE_BIN"]),
    ("jobs.python_bin", &["FORKBASE_PYTHON_BIN"]),
    ("gateway.actions", &["FORKBASE_GATEWAY_ACTIONS"]),
    ("gateway.allow_private_urls", &["FORKBASE_ALLOW_PRIVATE_URLS"]),
    ("gateway.assistant_model", &["FORKBASE_ASSISTANT_MODEL"]),
    ("observe.retention_days", &["FORKBASE_LEDGER_DAYS"]),
    ("observe.otlp_endpoint", &["FORKBASE_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_ENDPOINT"]),
    ("observe.otlp_headers", &["OTEL_EXPORTER_OTLP_HEADERS"]),
    ("observe.service_name", &["OTEL_SERVICE_NAME"]),
    ("backups.schedule", &["FORKBASE_BACKUP_SCHEDULE"]),
    ("backups.retain", &["FORKBASE_BACKUP_RETAIN"]),
    ("backups.destination", &["FORKBASE_BACKUP_DESTINATION"]),
    ("backups.s3_bucket", &["FORKBASE_BACKUP_S3_BUCKET"]),
    ("backups.s3_prefix", &["FORKBASE_BACKUP_S3_PREFIX"]),
    ("upgrades.check", &["FORKBASE_UPGRADES_CHECK"]),
    ("upgrades.auto", &["FORKBASE_UPGRADES_AUTO"]),
    ("upgrades.window", &["FORKBASE_UPGRADES_WINDOW"]),
    ("upgrades.backup", &["FORKBASE_UPGRADES_BACKUP"]),
    ("upgrades.releases_url", &["FORKBASE_RELEASES_URL"]),
    ("upgrades.engine_releases_url", &["FORKBASE_ENGINE_RELEASES_URL"]),
];

/// Settings whose values are never shown: only whether they are set. (`database.url` carries a password.)
const SECRETS: &[&str] = &[
    "database.url",
    "auth.email.smtp_password",
    "auth.google.client_secret",
    "auth.github.client_secret",
    "auth.captcha.secret",
    "auth.hooks.custom_access_token.secret",
    "auth.hooks.send_email.secret",
    "auth.hooks.send_sms.secret",
    "auth.hooks.before_user_created.secret",
    "auth.apple.client_secret",
    "auth.azure.client_secret",
    "auth.gitlab.client_secret",
    "auth.bitbucket.client_secret",
    "auth.discord.client_secret",
    "auth.facebook.client_secret",
    "auth.twitter.client_secret",
    "auth.slack.client_secret",
    "auth.spotify.client_secret",
    "auth.twitch.client_secret",
    "auth.linkedin.client_secret",
    "auth.notion.client_secret",
    "auth.zoom.client_secret",
    "auth.keycloak.client_secret",
    "auth.workos.client_secret",
    "auth.figma.client_secret",
    "auth.kakao.client_secret",
    "auth.apple.private_key",
    "auth.phone.twilio_auth_token",
    "auth.phone.messagebird_access_key",
    "auth.phone.vonage_api_secret",
    "storage.s3_secret_access_key",
    "agents.slack_webhook_url",
    "observe.otlp_headers",
];

/// Each setting of `eff` (the file with the variables over it, serialized), with its source: `seen` are the
/// variables that were set, `raw` the file as written.
fn explain(eff: &serde_json::Value, raw: Option<&toml::Value>, seen: &std::collections::HashSet<String>) -> Vec<Setting> {
    fn walk(
        v: &serde_json::Value,
        path: &str,
        raw: Option<&toml::Value>,
        seen: &std::collections::HashSet<String>,
        out: &mut Vec<Setting>,
    ) {
        let serde_json::Value::Object(m) = v else { return };
        for (k, v) in m {
            let full = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            let in_file = raw.and_then(|r| r.get(k));
            // a nested table (auth.email, auth.google): its own section
            if v.is_object() {
                walk(v, &full, in_file, seen, out);
                continue;
            }
            let vars: Vec<&'static str> = VARS.iter().find(|(p, _)| *p == full).map(|(_, v)| v.to_vec()).unwrap_or_default();
            let var = vars.iter().find(|x| seen.contains(**x)).map(|x| x.to_string());
            let source = if var.is_some() {
                Source::Env
            } else if in_file.is_some() {
                Source::File
            } else {
                Source::Default
            };
            let value = if SECRETS.contains(&full.as_str()) {
                let set = match v {
                    serde_json::Value::String(s) => !s.trim().is_empty(),
                    serde_json::Value::Array(a) => !a.is_empty(),
                    serde_json::Value::Null => false,
                    _ => true,
                };
                serde_json::json!({ "secret": true, "set": set })
            } else {
                v.clone()
            };
            out.push(Setting { section: path.to_string(), key: k.clone(), value, source, var, vars });
        }
    }
    let mut out = Vec::new();
    walk(eff, "", raw, seen, &mut out);
    out
}

impl Config {
    /// Reads `path` (absent: the defaults) and the process's `FORKBASE_*` variables.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(ConfigError::Read(path.to_path_buf(), e)),
        };
        let base = path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf);
        let base = base.unwrap_or_else(|| PathBuf::from("."));
        let base = std::fs::canonicalize(&base).unwrap_or(base);
        Config::from_parts(text.as_deref(), path, std::env::vars(), &base)
    }

    /// The configuration from the file's text (None: no file), the variables `env`, and the folder relative paths in
    /// the file are taken from.
    pub fn from_parts(
        text: Option<&str>,
        path: &Path,
        env: impl IntoIterator<Item = (String, String)>,
        base: &Path,
    ) -> Result<Config, ConfigError> {
        let mut f: File = match text {
            Some(t) => toml::from_str(t).map_err(|e| ConfigError::Parse(path.to_path_buf(), e.to_string()))?,
            None => File::default(),
        };
        let raw: Option<toml::Value> = text.and_then(|t| toml::from_str(t).ok());
        let file = text.map(|_| path.to_path_buf());
        let mut seen = std::collections::HashSet::new();
        let mut url_file = None;
        let (mut owner_email, mut owner_pw, mut owner_pw_file): (Option<String>, Option<String>, Option<PathBuf>) = (None, None, None);
        let mut otlp_endpoint: Option<String> = None;
        let (mut projects, mut branches, mut bin) = (true, None, None);
        for (k, v) in env {
            if k.starts_with("FORKBASE_") || k.starts_with("OTEL_") {
                seen.insert(k.clone());
            }
            match k.as_str() {
                "FORKBASE_DATA" => f.data = PathBuf::from(v),
                "FORKBASE_LISTEN" => f.server.listen = v,
                "FORKBASE_DB" | "FORKBASE_DB_MODE" => f.database.mode = v.parse()?,
                "FORKBASE_DATABASE_URL" => f.database.url = Some(v),
                "FORKBASE_DATABASE_URL_FILE" => url_file = Some(PathBuf::from(v)),
                "FORKBASE_POOL_SIZE" => {
                    f.database.pool_size =
                        v.parse().map_err(|_| ConfigError::Invalid(format!("FORKBASE_POOL_SIZE {v:?}")))?
                }
                "FORKBASE_CHRONOS_BIN" => f.chronos.bin = Some(PathBuf::from(v)),
                "FORKBASE_CHRONOS_PG_LISTEN" => f.chronos.pg_listen = v,
                "FORKBASE_EXTERNAL_URL" => f.auth.external_url = Some(v),
                "FORKBASE_SITE_URL" => f.auth.site_url = Some(v),
                "FORKBASE_REDIRECT_URLS" => f.auth.redirect_urls = list(&v),
                "FORKBASE_ORIGINS" => f.auth.origins = list(&v),
                "FORKBASE_SIGNUPS" => f.auth.signups = flag(&k, &v)?,
                "FORKBASE_PASSWORDS" => f.auth.passwords = flag(&k, &v)?,
                "FORKBASE_MAGIC_LINKS" => f.auth.magic_links = flag(&k, &v)?,
                "FORKBASE_REQUIRE_VERIFIED" => f.auth.require_verified = flag(&k, &v)?,
                "FORKBASE_ACCESS_TTL_S" => {
                    f.auth.access_ttl_s =
                        v.parse().map_err(|_| ConfigError::Invalid(format!("FORKBASE_ACCESS_TTL_S {v:?}")))?
                }
                "FORKBASE_SESSION_TTL_S" => {
                    f.auth.session_ttl_s = parse_ttl(&v)
                        .ok_or_else(|| ConfigError::Invalid(format!("FORKBASE_SESSION_TTL_S {v:?}: seconds, or never")))?
                }
                "FORKBASE_INACTIVITY_TTL_S" => {
                    f.auth.inactivity_ttl_s = parse_ttl(&v)
                        .ok_or_else(|| ConfigError::Invalid(format!("FORKBASE_INACTIVITY_TTL_S {v:?}: seconds, or never")))?
                }
                "FORKBASE_MAIL" => f.auth.email.mode = v.parse()?,
                "FORKBASE_MAIL_FROM" => f.auth.email.from = v,
                "FORKBASE_MAIL_FILE" => f.auth.email.file = Some(PathBuf::from(v)),
                "FORKBASE_SMTP_HOST" => f.auth.email.smtp_host = v,
                "FORKBASE_SMTP_PORT" => {
                    f.auth.email.smtp_port =
                        v.parse().map_err(|_| ConfigError::Invalid(format!("FORKBASE_SMTP_PORT {v:?}")))?
                }
                "FORKBASE_SMTP_USER" => f.auth.email.smtp_user = v,
                "FORKBASE_SMTP_PASSWORD" => f.auth.email.smtp_password = Secret(v),
                "FORKBASE_SMTP_TLS" => f.auth.email.smtp_tls = v,
                "FORKBASE_GOOGLE_CLIENT_ID" => f.auth.google.client_id = v,
                "FORKBASE_GOOGLE_CLIENT_SECRET" => f.auth.google.client_secret = Secret(v),
                "FORKBASE_GITHUB_CLIENT_ID" => f.auth.github.client_id = v,
                "FORKBASE_GITHUB_CLIENT_SECRET" => f.auth.github.client_secret = Secret(v),
                "FORKBASE_ANONYMOUS_SIGN_INS" => f.auth.anonymous_sign_ins = flag(&k, &v)?,
                "FORKBASE_MFA_TOTP" => f.auth.mfa.totp = flag(&k, &v)?,
                "FORKBASE_CAPTCHA_PROVIDER" => f.auth.captcha.provider = v.trim().to_ascii_lowercase(),
                "FORKBASE_CAPTCHA_SECRET" => f.auth.captcha.secret = Secret(v),
                "FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_URL" => f.auth.hooks.custom_access_token.url = v,
                "FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_SECRET" => f.auth.hooks.custom_access_token.secret = Secret(v),
                "FORKBASE_HOOK_SEND_EMAIL_URL" => f.auth.hooks.send_email.url = v,
                "FORKBASE_HOOK_SEND_EMAIL_SECRET" => f.auth.hooks.send_email.secret = Secret(v),
                "FORKBASE_HOOK_SEND_SMS_URL" => f.auth.hooks.send_sms.url = v,
                "FORKBASE_HOOK_SEND_SMS_SECRET" => f.auth.hooks.send_sms.secret = Secret(v),
                "FORKBASE_HOOK_BEFORE_USER_CREATED_URL" => f.auth.hooks.before_user_created.url = v,
                "FORKBASE_HOOK_BEFORE_USER_CREATED_SECRET" => f.auth.hooks.before_user_created.secret = Secret(v),
                "FORKBASE_APPLE_PRIVATE_KEY" => f.auth.apple.private_key = Secret(v),
                "FORKBASE_PHONE" => f.auth.phone.enabled = flag(&k, &v)?,
                "FORKBASE_SMS_PROVIDER" => f.auth.phone.provider = v.trim().to_ascii_lowercase(),
                "FORKBASE_TWILIO_ACCOUNT_SID" => f.auth.phone.twilio_account_sid = v,
                "FORKBASE_TWILIO_AUTH_TOKEN" => f.auth.phone.twilio_auth_token = Secret(v),
                "FORKBASE_TWILIO_MESSAGE_SERVICE_SID" => f.auth.phone.twilio_message_service_sid = v,
                "FORKBASE_TWILIO_VERIFY_SERVICE_SID" => f.auth.phone.twilio_verify_service_sid = v,
                "FORKBASE_MESSAGEBIRD_ACCESS_KEY" => f.auth.phone.messagebird_access_key = Secret(v),
                "FORKBASE_MESSAGEBIRD_ORIGINATOR" => f.auth.phone.messagebird_originator = v,
                "FORKBASE_VONAGE_API_KEY" => f.auth.phone.vonage_api_key = v,
                "FORKBASE_VONAGE_API_SECRET" => f.auth.phone.vonage_api_secret = Secret(v),
                "FORKBASE_VONAGE_FROM" => f.auth.phone.vonage_from = v,
                "FORKBASE_SMS_TEST_OTP" => f.auth.phone.test_otp = v,
                _ if provider_var(&k).is_some() => {
                    if let Some((name, secret)) = provider_var(&k)
                        && let Some(p) = f.auth.provider_mut(name)
                    {
                        if secret {
                            p.client_secret = Secret(v);
                        } else {
                            p.client_id = v;
                        }
                    }
                }
                "FORKBASE_REST_SCHEMAS" => f.rest.schemas = list(&v),
                "FORKBASE_MAX_ROWS" => {
                    f.rest.max_rows =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of rows")))?
                }
                "FORKBASE_REALTIME_TABLES" => f.realtime.tables = list(&v),
                "FORKBASE_REALTIME_PRIVATE_ONLY" => f.realtime.private_only = flag(&k, &v)?,
                "FORKBASE_REALTIME_PRESENCE_LIMIT" => {
                    f.realtime.presence_limit =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of clients")))?
                }
                "FORKBASE_STORAGE_BACKEND" => f.storage.backend = v.parse()?,
                "FORKBASE_STORAGE_PATH" => f.storage.path = Some(PathBuf::from(v)),
                "FORKBASE_FILE_SIZE_LIMIT" => {
                    f.storage.file_size_limit =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of bytes")))?
                }
                "FORKBASE_S3_BUCKET" => f.storage.s3_bucket = v,
                "FORKBASE_S3_REGION" => f.storage.s3_region = Some(v),
                "FORKBASE_S3_ENDPOINT" => f.storage.s3_endpoint = Some(v),
                "FORKBASE_S3_ACCESS_KEY_ID" => f.storage.s3_access_key_id = Some(v),
                "FORKBASE_S3_SECRET_ACCESS_KEY" => f.storage.s3_secret_access_key = Some(Secret(v)),
                "FORKBASE_IMAGE_TRANSFORMATION" => f.storage.image_transformation = flag(&k, &v)?,
                "FORKBASE_S3_PROTOCOL" => f.storage.s3_protocol = flag(&k, &v)?,
                "FORKBASE_IMAGE_MAX_INPUT_BYTES" | "FORKBASE_UPLOAD_EXPIRY_S" => {
                    let n = v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number")))?;
                    if k == "FORKBASE_UPLOAD_EXPIRY_S" {
                        f.storage.upload_expiry_s = n;
                    } else {
                        f.storage.image_max_input_bytes = n;
                    }
                }
                "FORKBASE_IMAGE_MAX_DIMENSION" => {
                    f.storage.image_max_dimension =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of pixels")))?
                }
                "FORKBASE_POLICIES" => f.agents.policies = PathBuf::from(v),
                "FORKBASE_DEFAULT_POLICY" => f.agents.default_policy = v,
                "FORKBASE_RUN_TTL_S" | "FORKBASE_HOLD_TTL_S" | "FORKBASE_REFRESH_EVERY_S" => {
                    let n = v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of seconds")))?;
                    match k.as_str() {
                        "FORKBASE_RUN_TTL_S" => f.agents.run_ttl_s = n,
                        "FORKBASE_HOLD_TTL_S" => f.agents.hold_ttl_s = n,
                        _ => f.agents.refresh_every_s = n,
                    }
                }
                "FORKBASE_UNDO_WINDOW" => f.agents.undo_window = v,
                "FORKBASE_SLACK_WEBHOOK_URL" => f.agents.slack_webhook_url = Some(Secret(v)),
                "FORKBASE_APPROVER_EMAILS" => f.agents.approver_emails = list(&v),
                "FORKBASE_JOBS" => f.jobs.enabled = flag(&k, &v)?,
                "FORKBASE_JOB_WORKERS" => {
                    f.jobs.workers = v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number")))?
                }
                "FORKBASE_SAAS_TENANT" => f.gateway.managed_tenant = flag(&k, &v)?,
                "FORKBASE_GATEWAY_ACTIONS" => f.gateway.actions = v.trim().to_string(),
                "FORKBASE_ALLOW_PRIVATE_URLS" => f.gateway.allow_private_urls = flag(&k, &v)?,
                "FORKBASE_ASSISTANT_MODEL" => {
                    f.gateway.assistant_model = Some(v.trim().to_string()).filter(|m| !m.is_empty())
                }
                "FORKBASE_TRIAL_WORKERS" => {
                    f.jobs.trial_workers = v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number")))?
                }
                "FORKBASE_SNAPSHOT_DAYS" => {
                    f.agents.snapshot_days =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of days")))?
                }
                "FORKBASE_NODE_BIN" => f.jobs.node_bin = Some(PathBuf::from(v)),
                "FORKBASE_PYTHON_BIN" => f.jobs.python_bin = Some(PathBuf::from(v)),
                "FORKBASE_LEDGER_DAYS" => {
                    f.observe.retention_days =
                        v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number of days")))?
                }
                "FORKBASE_OTLP_ENDPOINT" | "OTEL_EXPORTER_OTLP_ENDPOINT" => {
                    // FORKBASE_OTLP_ENDPOINT wins over the standard variable when both are set
                    if k == "FORKBASE_OTLP_ENDPOINT" || otlp_endpoint.is_none() {
                        otlp_endpoint = Some(v);
                    }
                }
                "OTEL_EXPORTER_OTLP_HEADERS" => {
                    f.observe.otlp_headers = list(&v).into_iter().map(Secret).collect();
                }
                "OTEL_SERVICE_NAME" => f.observe.service_name = v,
                "FORKBASE_BACKUP_SCHEDULE" => f.backups.schedule = Some(v.trim().to_string()).filter(|s| !s.is_empty()),
                "FORKBASE_BACKUP_RETAIN" => {
                    f.backups.retain = v.trim().parse().map_err(|_| ConfigError::Invalid(format!("{k} {v:?}: a number")))?
                }
                "FORKBASE_BACKUP_DESTINATION" => f.backups.destination = v.trim().to_string(),
                "FORKBASE_BACKUP_S3_BUCKET" => f.backups.s3_bucket = Some(v.trim().to_string()).filter(|s| !s.is_empty()),
                "FORKBASE_BACKUP_S3_PREFIX" => f.backups.s3_prefix = v.trim().to_string(),
                "FORKBASE_UPGRADES_CHECK" => f.upgrades.check = flag(&k, &v)?,
                "FORKBASE_UPGRADES_AUTO" => f.upgrades.auto = v.trim().to_ascii_lowercase(),
                "FORKBASE_UPGRADES_WINDOW" => f.upgrades.window = v.trim().to_string(),
                "FORKBASE_UPGRADES_BACKUP" => f.upgrades.backup = flag(&k, &v)?,
                "FORKBASE_RELEASES_URL" => f.upgrades.releases_url = v.trim().to_string(),
                "FORKBASE_ENGINE_RELEASES_URL" => f.upgrades.engine_releases_url = v.trim().to_string(),
                "FORKBASE_OWNER_EMAIL" => owner_email = Some(v.trim().to_lowercase()).filter(|e| !e.is_empty()),
                "FORKBASE_OWNER_PASSWORD" => owner_pw = Some(v).filter(|p| !p.is_empty()),
                "FORKBASE_OWNER_PASSWORD_FILE" => owner_pw_file = Some(PathBuf::from(v)),
                "FORKBASE_PROJECTS" => projects = flag(&k, &v)?,
                "FORKBASE_BRANCHES" => branches = Some(flag(&k, &v)?),
                "FORKBASE_BIN" => bin = Some(PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty()),
                _ => {}
            }
        }
        if let Some(e) = otlp_endpoint {
            f.observe.otlp_endpoint = Some(e);
        }
        if let Some(file) = owner_pw_file {
            let p = std::fs::read_to_string(&file).map_err(|e| ConfigError::Read(file.clone(), e))?;
            owner_pw = Some(p.trim_end_matches(['\n', '\r']).to_string()).filter(|p| !p.is_empty());
        }
        let owner = match (owner_email, owner_pw) {
            (None, None) => None,
            (Some(email), Some(p)) => {
                let plain = email.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.'));
                if !plain || email.contains(char::is_whitespace) {
                    return Err(ConfigError::Invalid(format!("FORKBASE_OWNER_EMAIL {email:?}: an email address")));
                }
                if p.chars().count() < 8 {
                    return Err(ConfigError::Invalid("FORKBASE_OWNER_PASSWORD: at least 8 characters".into()));
                }
                Some(Owner { email, password: Secret(p) })
            }
            (Some(_), None) => return Err(ConfigError::Invalid("FORKBASE_OWNER_EMAIL needs FORKBASE_OWNER_PASSWORD (or FORKBASE_OWNER_PASSWORD_FILE)".into())),
            (None, Some(_)) => return Err(ConfigError::Invalid("FORKBASE_OWNER_PASSWORD needs FORKBASE_OWNER_EMAIL".into())),
        };
        if let Some(file) = url_file {
            let url = std::fs::read_to_string(&file).map_err(|e| ConfigError::Read(file.clone(), e))?;
            f.database.url = Some(url.trim().to_string());
        }
        let eff = serde_json::to_value(&f).unwrap_or_default();
        let mut items = explain(&eff, raw.as_ref(), &seen);
        let mut observe = f.observe;
        observe.otlp_endpoint =
            observe.otlp_endpoint.take().map(|u| u.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty());
        let data = if f.data.is_absolute() { f.data } else { base.join(f.data) };
        let addr = |what: &str, s: &str| -> Result<SocketAddr, ConfigError> {
            s.parse().map_err(|_| ConfigError::Invalid(format!("{what} {s:?}: give an address and port, as 127.0.0.1:8000")))
        };
        let listen = addr("server.listen", &f.server.listen)?;
        let mut auth = f.auth;
        // unset: filled in by the server once it is listening (the port may be chosen then)
        auth.external_url =
            auth.external_url.take().map(|u| u.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty());
        if let Some(file) = &auth.email.file
            && file.is_relative()
        {
            auth.email.file = Some(data.join(file));
        }
        let mut storage = f.storage;
        let path = storage.path.take().unwrap_or_else(|| PathBuf::from("storage"));
        storage.path = Some(if path.is_absolute() { path } else { data.join(path) });
        let mut agents = f.agents;
        if agents.policies.is_relative() {
            agents.policies = base.join(&agents.policies);
        }
        if f.gateway.retry_waits_s.len() > 20 || f.gateway.retry_waits_s.iter().any(|w| *w == 0 || *w > 86_400) {
            return Err(ConfigError::Invalid("gateway.retry_waits_s: at most 20 waits, each 1 to 86400 seconds".into()));
        }
        if !(1024..=4 * 1024 * 1024).contains(&f.gateway.account_max_read_bytes) {
            return Err(ConfigError::Invalid("gateway.account_max_read_bytes: from 1024 to 4194304".into()));
        }
        if !matches!(f.backups.destination.as_str(), "local" | "s3") {
            return Err(ConfigError::Invalid(format!("backups.destination {:?}: local or s3", f.backups.destination)));
        }
        if f.backups.destination == "s3" && f.backups.s3_bucket.as_deref().unwrap_or(&storage.s3_bucket).is_empty() {
            return Err(ConfigError::Invalid("backups.destination = \"s3\" needs backups.s3_bucket (or storage.s3_bucket)".into()));
        }
        if f.backups.retain == 0 {
            return Err(ConfigError::Invalid("backups.retain: at least 1".into()));
        }
        f.upgrades.validate()?;
        let mut upgrades = f.upgrades;
        for u in [&mut upgrades.releases_url, &mut upgrades.engine_releases_url] {
            *u = u.trim().trim_end_matches('/').to_string();
        }
        if !matches!(f.gateway.actions.as_str(), "auto" | "on" | "off") {
            return Err(ConfigError::Invalid(format!("gateway.actions {:?}: auto, on or off", f.gateway.actions)));
        }
        // the folders as the server uses them (absolute)
        for it in items.iter_mut() {
            let resolved = match (it.section.as_str(), it.key.as_str()) {
                ("", "data") => Some(&data),
                ("storage", "path") => storage.path.as_ref(),
                ("agents", "policies") => Some(&agents.policies),
                _ => None,
            };
            if let Some(p) = resolved {
                it.value = serde_json::Value::String(p.display().to_string());
            }
        }
        let settings = Settings { file, items };
        let cfg = Config {
            owner,
            projects,
            branches: branches.unwrap_or(projects),
            bin,
            settings,
            agents,
            gateway: f.gateway,
            backups: f.backups,
            upgrades,
            jobs: f.jobs,
            observe,
            listen,
            mode: f.database.mode,
            database_url: f.database.url.filter(|u| !u.trim().is_empty()),
            pool_size: f.database.pool_size.max(1),
            chronos_bin: f.chronos.bin,
            chronos_pg_listen: addr("chronos.pg_listen", &f.chronos.pg_listen)?,
            auth,
            rest: f.rest,
            realtime: f.realtime,
            storage,
            data,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        match (self.mode, &self.database_url) {
            (DbMode::Postgres, None) => Err(ConfigError::Invalid(
                "postgres mode needs the database's URL: database.url in forkbase.toml, or FORKBASE_DATABASE_URL \
                 (or FORKBASE_DATABASE_URL_FILE)"
                    .into(),
            )),
            (DbMode::Postgres, Some(u)) if !(u.starts_with("postgres://") || u.starts_with("postgresql://")) => {
                Err(ConfigError::Invalid("database.url must start with postgres:// or postgresql://".into()))
            }
            (DbMode::Chronos, Some(_)) => Err(ConfigError::Invalid(
                "chronos mode runs its own database: remove database.url (or FORKBASE_DATABASE_URL)".into(),
            )),
            _ => Ok(()),
        }?;
        let ident = |x: &str| !x.is_empty() && x.len() <= 63 && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if self.rest.schemas.is_empty() || !self.rest.schemas.iter().all(|x| ident(x)) {
            return Err(ConfigError::Invalid("rest.schemas: one or more schema names (letters, digits, _)".into()));
        }
        if self.rest.schemas.iter().any(|x| matches!(x.as_str(), "auth" | "storage" | "forkbase" | "agents" | "jobs" | "mcp" | "observe" | "realtime" | "pg_catalog" | "information_schema")) {
            return Err(ConfigError::Invalid("rest.schemas: Forkbase's own and the system's schemas are not served".into()));
        }
        if self.rest.max_rows == 0 {
            return Err(ConfigError::Invalid("rest.max_rows: at least 1".into()));
        }
        for t in &self.realtime.tables {
            if !t.split('.').all(ident) || t.split('.').count() > 2 {
                return Err(ConfigError::Invalid(format!("realtime.tables {t:?}: schema.table or table")));
            }
        }
        if self.realtime.presence_limit == 0 || self.realtime.presence_limit > 100_000 {
            return Err(ConfigError::Invalid("realtime.presence_limit: between 1 and 100000 clients".into()));
        }
        let st = &self.storage;
        if st.file_size_limit == 0 {
            return Err(ConfigError::Invalid("storage.file_size_limit: at least 1 byte".into()));
        }
        if st.backend == StorageBackend::S3 && st.s3_bucket.trim().is_empty() {
            return Err(ConfigError::Invalid("storage.backend s3 needs storage.s3_bucket (or FORKBASE_S3_BUCKET)".into()));
        }
        if st.image_max_input_bytes == 0 || !(16..=16_384).contains(&st.image_max_dimension) {
            return Err(ConfigError::Invalid(
                "storage: image_max_input_bytes at least 1, image_max_dimension 16 to 16384".into(),
            ));
        }
        if st.upload_expiry_s < 60 {
            return Err(ConfigError::Invalid("storage.upload_expiry_s: at least 60 seconds".into()));
        }
        let ag = &self.agents;
        if !ident(&ag.default_policy) {
            return Err(ConfigError::Invalid("agents.default_policy: a policy name (letters, digits, _)".into()));
        }
        if ag.run_ttl_s < 10 || ag.hold_ttl_s < 60 || ag.refresh_every_s == 0 {
            return Err(ConfigError::Invalid(
                "agents: run_ttl_s at least 10, hold_ttl_s at least 60, refresh_every_s at least 1".into(),
            ));
        }
        if ag.slack_webhook_url.as_ref().is_some_and(|u| !u.as_str().starts_with("https://")) {
            return Err(ConfigError::Invalid("agents.slack_webhook_url must start with https://".into()));
        }
        let j = &self.jobs;
        if j.workers == 0 || j.workers > 256 {
            return Err(ConfigError::Invalid("jobs.workers: 1 to 256".into()));
        }
        if j.timeout_s == 0 || j.timeout_s > j.max_timeout_s || j.memory_mb < 64 || j.memory_mb > j.max_memory_mb {
            return Err(ConfigError::Invalid(
                "jobs: timeout_s from 1 to max_timeout_s, memory_mb from 64 to max_memory_mb".into(),
            ));
        }
        if j.max_attempts == 0 || j.max_attempts > 100 || j.log_bytes < 1024 {
            return Err(ConfigError::Invalid("jobs: max_attempts 1 to 100, log_bytes at least 1024".into()));
        }
        let a = &self.auth;
        let web = |what: &str, u: &str| -> Result<(), ConfigError> {
            if u.starts_with("https://") || u.starts_with("http://") {
                Ok(())
            } else {
                Err(ConfigError::Invalid(format!("{what} {u:?} must start with https:// or http://")))
            }
        };
        if let Some(u) = &a.external_url {
            web("auth.external_url", u)?;
        }
        let o = &self.observe;
        if let Some(u) = &o.otlp_endpoint {
            web("observe.otlp_endpoint", u)?;
        }
        if o.otlp_headers.iter().any(|h| !h.as_str().split_once('=').is_some_and(|(k, _)| !k.trim().is_empty())) {
            return Err(ConfigError::Invalid("observe.otlp_headers: name=value each".into()));
        }
        if o.service_name.trim().is_empty() || o.metrics_every_s == 0 {
            return Err(ConfigError::Invalid("observe: service_name not empty, metrics_every_s at least 1".into()));
        }
        if let Some(s) = &a.site_url {
            web("auth.site_url", s)?;
        }
        for u in &a.redirect_urls {
            web("auth.redirect_urls", u)?;
        }
        if a.access_ttl_s < 60 || a.access_ttl_s > 7 * 86_400 {
            return Err(ConfigError::Invalid("auth.access_ttl_s must be between 60 and 604800 seconds".into()));
        }
        for (name, v) in [("auth.session_ttl_s", a.session_ttl_s), ("auth.inactivity_ttl_s", a.inactivity_ttl_s)] {
            if v > MAX_SESSION_TTL_S {
                return Err(ConfigError::Invalid(format!("{name} must be at most {MAX_SESSION_TTL_S} seconds (0: never)")));
            }
        }
        if a.mfa.max_factors == 0 || a.mfa.max_factors > 50 {
            return Err(ConfigError::Invalid("auth.mfa.max_factors: 1 to 50".into()));
        }
        a.captcha.check().map_err(ConfigError::Invalid)?;
        a.hooks.check().map_err(ConfigError::Invalid)?;
        if !SMS_PROVIDERS.contains(&a.phone.provider.as_str()) {
            return Err(ConfigError::Invalid(format!("auth.phone.provider {:?}: use {}", a.phone.provider, SMS_PROVIDERS.join(", "))));
        }
        if a.phone.otp_ttl_s < 30 || a.phone.otp_ttl_s > 86_400 {
            return Err(ConfigError::Invalid("auth.phone.otp_ttl_s must be between 30 and 86400 seconds".into()));
        }
        if a.phone.max_frequency_s > 3600 {
            return Err(ConfigError::Invalid("auth.phone.max_frequency_s must be at most 3600 seconds".into()));
        }
        if let Some(u) = &a.phone.api_url {
            web("auth.phone.api_url", u)?;
        }
        for name in ["google", "github"].iter().chain(MORE_PROVIDERS) {
            let p = a.provider(name).expect("a provider");
            for (k, u) in [("auth_url", &p.auth_url), ("token_url", &p.token_url), ("api_url", &p.api_url), ("url", &p.url), ("jwks_url", &p.jwks_url)] {
                if let Some(u) = u {
                    web(&format!("auth.{name}.{k}"), u)?;
                }
            }
        }
        match a.email.mode {
            MailMode::Smtp if a.email.smtp_host.trim().is_empty() => {
                return Err(ConfigError::Invalid("auth.email.mode smtp needs auth.email.smtp_host".into()));
            }
            MailMode::Smtp if !["starttls", "tls", "none"].contains(&a.email.smtp_tls.as_str()) => {
                return Err(ConfigError::Invalid("auth.email.smtp_tls is starttls, tls or none".into()));
            }
            MailMode::File if a.email.file.is_none() => {
                return Err(ConfigError::Invalid("auth.email.mode file needs auth.email.file".into()));
            }
            _ => {}
        }
        Ok(())
    }

    /// The text of a new `forkbase.toml` for `mode` (and, in postgres mode, `url`).
    pub fn template(mode: DbMode, url: Option<&str>) -> String {
        let db = match (mode, url) {
            (DbMode::Postgres, Some(u)) => format!("mode = \"postgres\"\nurl = {}\n", toml_str(u)),
            (DbMode::Postgres, None) => {
                "mode = \"postgres\"\n# url = \"postgres://user:password@127.0.0.1:5432/app\"   # or FORKBASE_DATABASE_URL\n"
                    .to_string()
            }
            (DbMode::Chronos, _) => "mode = \"chronos\"\n".to_string(),
        };
        format!(
            "# Forkbase configuration. Any setting can be overridden by a FORKBASE_* variable.\n\
             data = \".forkbase\"\n\n[server]\nlisten = \"127.0.0.1:8000\"\n\n[database]\n{db}pool_size = 16\n\n\
             [chronos]\n# bin = \"/usr/local/bin/chronos\"\npg_listen = \"127.0.0.1:54329\"\n\n\
             [auth]\n# external_url = \"https://api.example.com\"\n# site_url = \"http://localhost:3000\"\n\
             redirect_urls = []\norigins = []\nsignups = true\npasswords = true\nmagic_links = true\n\
             require_verified = false\naccess_ttl_s = 3600\n\
             session_ttl_s = 0      # 0: sessions never expire; the refresh token works until sign-out\n\
             inactivity_ttl_s = 0   # 0: no inactivity timeout\n\n[auth.email]\nmode = \"log\"   # smtp, file or off\n\
             # from = \"My App <noreply@example.com>\"\n# smtp_host = \"smtp.example.com\"\n# smtp_port = 587\n\
             # smtp_user = \"apikey\"\n# smtp_password: set FORKBASE_SMTP_PASSWORD\n\n\
             # [auth.google]\n# client_id = \"...\"   # client_secret: FORKBASE_GOOGLE_CLIENT_SECRET\n\
             # [auth.github]\n# client_id = \"...\"   # client_secret: FORKBASE_GITHUB_CLIENT_SECRET\n\n\
             [rest]\nschemas = [\"public\"]\nmax_rows = 1000\n\n\
             [realtime]\ntables = []   # e.g. [\"public.messages\"]\n\
             private_only = false   # true: only private channels, decided by policies on realtime.messages\n\
             presence_limit = 1000   # clients tracked in one channel's presence\n\n\
             [storage]\nbackend = \"local\"   # or \"s3\" (s3_bucket, s3_region, s3_endpoint; AWS_* credentials)\n\
             # path = \"storage\"   # local backend: inside the data folder\n\
             file_size_limit = 52428800   # bytes\n\
             image_transformation = true   # /storage/v1/render/image\nimage_max_input_bytes = 26214400\nimage_max_dimension = 2500\n\
             upload_expiry_s = 86400   # unfinished resumable and S3 multipart uploads\ns3_protocol = true   # /storage/v1/s3\n\n\
             [agents]\npolicies = \"policies\"   # merge policies, one <name>.toml each\n\
             default_policy = \"forkbase_default\"   # max_deletes = 0 unless policies/ defines it\n\
             run_ttl_s = 3600\nhold_ttl_s = 604800\nrefresh_every_s = 60   # postgres mode\n\
             undo_window = \"7 days\"   # chronos mode\napprover_emails = []\n\
             snapshots = true   # what each run changed, kept for showing and replay\nsnapshot_rows = 500\n\
             snapshot_days = 30\nsnapshot_mask = []   # e.g. [\"users.email\"]\n\
             # slack_webhook_url: set FORKBASE_SLACK_WEBHOOK_URL\n\n\
             [jobs]\nenabled = true\nworkers = 4\ntrial_workers = 2   # dry runs, eval cases and replays\n# node_bin = \"/usr/local/bin/node\"   # default: node on PATH\n\
             # python_bin = \"/usr/bin/python3\"   # default: python3 on PATH\n\
             timeout_s = 300\nmemory_mb = 512\nmax_attempts = 3\nkeep_days = 30\n\n\
             [gateway]\nactions = \"auto\"   # Forkbase sends slack.post, email.send and http.request effects after a merge\n\
             allow_private_urls = false\n\
             # assistant_model = \"anthropic/claude-sonnet-5-5\"   # the SQL editor's assistant; default: the only model connection\n\n\
             [observe]\nretention_days = 30   # the run ledger\nsql_text_bytes = 4000\n\
             # otlp_endpoint = \"http://127.0.0.1:4318\"   # or OTEL_EXPORTER_OTLP_ENDPOINT; headers: OTEL_EXPORTER_OTLP_HEADERS\n\
             service_name = \"forkbase\"\nmetrics_every_s = 60\n\n\
             [backups]\n# schedule = \"0 3 * * *\"   # cron, UTC; unset: backups only by hand\nretain = 7\n\
             destination = \"local\"   # or \"s3\" (storage.s3_* credentials)\n# s3_bucket = \"my-backups\"   # default: storage.s3_bucket\n\
             s3_prefix = \"forkbase-backups/\"\n\n\
             [upgrades]\ncheck = true   # look for a newer release once a day; nothing is installed unless auto says so\n\
             auto = \"off\"   # or \"patch\", \"minor\", \"major\": the largest step the server takes by itself\n\
             window = \"03:00-05:00\"   # UTC: when an automatic upgrade may start\n\
             backup = true   # back up the database before an upgrade\n"
        )
    }
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn parse(text: Option<&str>, e: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::from_parts(text, Path::new("forkbase.toml"), env(e), Path::new("/srv/app"))
    }

    #[test]
    fn branches_do_not_enable_nested_projects() {
        let mut e = vec![("FORKBASE_DB", "chronos"), ("FORKBASE_PROJECTS", "off")];
        assert!(!parse(None, &e).unwrap().branches);
        e.push(("FORKBASE_BRANCHES", "on"));
        let cfg = parse(None, &e).unwrap();
        assert!(cfg.branches && !cfg.projects);
    }

    #[test]
    fn defaults_need_a_postgres_url() {
        let e = parse(None, &[]).unwrap_err().to_string();
        assert!(e.contains("FORKBASE_DATABASE_URL"), "{e}");
        let c = parse(None, &[("FORKBASE_DATABASE_URL", "postgres://u@h/db")]).unwrap();
        assert_eq!(c.mode, DbMode::Postgres);
        assert_eq!(c.data, PathBuf::from("/srv/app/.forkbase"), "relative to the file's folder");
        assert_eq!(c.listen.to_string(), "127.0.0.1:8000");
    }

    #[test]
    fn variables_win_over_the_file() {
        let text = "data = \"/var/cb\"\n[server]\nlisten = \"0.0.0.0:9000\"\n[database]\nmode = \"postgres\"\nurl = \"postgres://a@b/c\"\n";
        let c = parse(Some(text), &[]).unwrap();
        assert_eq!((c.data.as_path(), c.listen.port()), (Path::new("/var/cb"), 9000));
        let c = parse(Some(text), &[("FORKBASE_LISTEN", "127.0.0.1:7000"), ("FORKBASE_DATABASE_URL", "postgres://x@y/z")])
            .unwrap();
        assert_eq!(c.listen.port(), 7000);
        assert_eq!(c.database_url.as_deref(), Some("postgres://x@y/z"));
    }

    #[test]
    fn settings_name_their_source_and_hide_secrets() {
        let text = "[server]\nlisten = \"0.0.0.0:9000\"\n[database]\nmode = \"postgres\"\nurl = \"postgres://a:pw@b/c\"\n\
                    [auth.email]\nsmtp_password = \"hunter2\"\n";
        let c = parse(Some(text), &[("FORKBASE_MAX_ROWS", "50"), ("FORKBASE_GOOGLE_CLIENT_SECRET", "s3cret")]).unwrap();
        let get = |sec: &str, key: &str| c.settings.items.iter().find(|i| i.section == sec && i.key == key).unwrap().clone();
        let listen = get("server", "listen");
        assert_eq!((listen.source, listen.value.as_str()), (Source::File, Some("0.0.0.0:9000")));
        let rows = get("rest", "max_rows");
        assert_eq!((rows.source, rows.var.as_deref(), rows.value.as_u64()), (Source::Env, Some("FORKBASE_MAX_ROWS"), Some(50)));
        let pool = get("database", "pool_size");
        assert_eq!((pool.source, pool.vars.clone()), (Source::Default, vec!["FORKBASE_POOL_SIZE"]));
        for (sec, key, src) in [
            ("database", "url", Source::File),
            ("auth.email", "smtp_password", Source::File),
            ("auth.google", "client_secret", Source::Env),
        ] {
            let s = get(sec, key);
            assert_eq!((s.source, s.value.clone()), (src, serde_json::json!({ "secret": true, "set": true })), "{sec}.{key}");
        }
        assert_eq!(get("auth.github", "client_secret").value, serde_json::json!({ "secret": true, "set": false }));
        let all = serde_json::to_string(&c.settings).unwrap();
        assert!(!all.contains("hunter2") && !all.contains("s3cret") && !all.contains(":pw@"));
        // folders are shown as the server uses them
        assert!(Path::new(get("", "data").value.as_str().unwrap()).is_absolute());
        assert_eq!(c.settings.file.as_deref(), Some(Path::new("forkbase.toml")));
    }

    #[test]
    fn the_owner_comes_from_variables_only() {
        let c = parse(Some("[database]\nmode = \"chronos\"\n"), &[]).unwrap();
        assert_eq!(c.owner, None);
        let c = parse(Some("[database]\nmode = \"chronos\"\n"), &[("FORKBASE_OWNER_EMAIL", " Ada@Example.test "), ("FORKBASE_OWNER_PASSWORD", "correct horse")]).unwrap();
        assert_eq!(c.owner.as_ref().map(|o| (o.email.as_str(), o.password.as_str())), Some(("ada@example.test", "correct horse")));
        assert!(!format!("{c:?}").contains("correct horse"), "the password is never printed");
        for e in [
            vec![("FORKBASE_OWNER_EMAIL", "ada@example.test")],
            vec![("FORKBASE_OWNER_PASSWORD", "correct horse")],
            vec![("FORKBASE_OWNER_EMAIL", "ada@example.test"), ("FORKBASE_OWNER_PASSWORD", "short")],
            vec![("FORKBASE_OWNER_EMAIL", "nope"), ("FORKBASE_OWNER_PASSWORD", "correct horse")],
            vec![("FORKBASE_OWNER_EMAIL", "ada@localhost"), ("FORKBASE_OWNER_PASSWORD", "correct horse")],
        ] {
            assert!(parse(Some("[database]\nmode = \"chronos\"\n"), &e).is_err(), "{e:?}");
        }
    }

    #[test]
    fn chronos_mode_has_no_url() {
        let c = parse(Some("[database]\nmode = \"chronos\"\n"), &[]).unwrap();
        assert_eq!(c.mode, DbMode::Chronos);
        assert_eq!(c.chronos_pg_listen.port(), 54329);
        let e = parse(Some("[database]\nmode = \"chronos\"\nurl = \"postgres://a@b/c\"\n"), &[]).unwrap_err();
        assert!(e.to_string().contains("remove database.url"));
        assert_eq!(parse(None, &[("FORKBASE_DB", "Chronos")]).unwrap().mode, DbMode::Chronos);
    }

    #[test]
    fn mistakes_are_named() {
        assert!(parse(Some("[database]\nmod = \"x\"\n"), &[]).unwrap_err().to_string().contains("forkbase.toml"));
        assert!(parse(None, &[("FORKBASE_DB", "mysql")]).unwrap_err().to_string().contains("\"chronos\""));
        let e = parse(None, &[("FORKBASE_DATABASE_URL", "mysql://a")]).unwrap_err();
        assert!(e.to_string().contains("postgres://"));
        let e = parse(None, &[("FORKBASE_DATABASE_URL", "postgres://a@b/c"), ("FORKBASE_LISTEN", "8000")]).unwrap_err();
        assert!(e.to_string().contains("server.listen"));
    }

    #[test]
    fn auth_settings() {
        let pg = ("FORKBASE_DATABASE_URL", "postgres://u@h/db");
        let c = parse(None, &[pg]).unwrap();
        assert_eq!(c.auth.external_url, None, "the server fills it in from where it listens");
        assert!(c.auth.signups && c.auth.passwords && !c.auth.require_verified);
        let c = parse(
            None,
            &[
                pg,
                ("FORKBASE_EXTERNAL_URL", "https://api.example.com/"),
                ("FORKBASE_SIGNUPS", "false"),
                ("FORKBASE_ORIGINS", "http://a.test, http://b.test"),
                ("FORKBASE_GOOGLE_CLIENT_SECRET", "shh"),
                ("FORKBASE_MAIL", "file"),
                ("FORKBASE_MAIL_FILE", "mail.jsonl"),
            ],
        )
        .unwrap();
        assert_eq!(c.auth.external_url.as_deref(), Some("https://api.example.com"));
        assert!(!c.auth.signups);
        assert_eq!(c.auth.origins, vec!["http://a.test", "http://b.test"]);
        assert_eq!(c.auth.email.file, Some(PathBuf::from("/srv/app/.forkbase/mail.jsonl")), "under the data folder");
        assert!(!format!("{c:?}").contains("shh"), "secrets are never printed");
        assert!(!c.auth.google.on(), "no client id");
        let e = parse(None, &[pg, ("FORKBASE_MAIL", "smtp")]).unwrap_err();
        assert!(e.to_string().contains("smtp_host"));
        let e = parse(None, &[pg, ("FORKBASE_SITE_URL", "localhost:3000")]).unwrap_err();
        assert!(e.to_string().contains("auth.site_url"));
    }

    #[test]
    fn auth_mfa_captcha_hooks() {
        let pg = ("FORKBASE_DATABASE_URL", "postgres://u@h/db");
        let c = parse(None, &[pg]).unwrap();
        assert!(!c.auth.anonymous_sign_ins, "anonymous sign-ins are off by default");
        assert!(c.auth.mfa.totp && c.auth.mfa.max_factors == 10);
        assert!(!c.auth.captcha.on() && !c.auth.hooks.send_email.on());
        let key = "v1,whsec_c2VjcmV0LXNpZ25pbmcta2V5LTEyMzQ1Ng==";
        let c = parse(
            Some("[auth.captcha]\nprovider = \"turnstile\"\n[auth.hooks.send_email]\nurl = \"https://hooks.test/email\"\n"),
            &[pg, ("FORKBASE_ANONYMOUS_SIGN_INS", "true"), ("FORKBASE_CAPTCHA_SECRET", "cs"), ("FORKBASE_HOOK_SEND_EMAIL_SECRET", key)],
        )
        .unwrap();
        assert!(c.auth.anonymous_sign_ins && c.auth.captcha.on() && c.auth.hooks.send_email.on());
        assert_eq!(c.auth.captcha.endpoint(), "https://challenges.cloudflare.com/turnstile/v0/siteverify");
        assert_eq!(c.auth.hooks.send_email.key().unwrap(), b"secret-signing-key-123456");
        assert!(!format!("{c:?}").contains("whsec"), "hook secrets are never printed");
        let hidden = c.settings.items.iter().find(|i| i.section == "auth.hooks.send_email" && i.key == "secret").unwrap();
        assert_eq!(hidden.value, serde_json::json!({"secret": true, "set": true}));
        let e = parse(Some("[auth.captcha]\nprovider = \"recaptcha\"\n"), &[pg]).unwrap_err();
        assert!(e.to_string().contains("hcaptcha, turnstile"));
        let e = parse(Some("[auth.captcha]\nprovider = \"hcaptcha\"\n"), &[pg]).unwrap_err();
        assert!(e.to_string().contains("auth.captcha.secret"));
        let e = parse(Some("[auth.hooks.custom_access_token]\nurl = \"https://h.test\"\n"), &[pg]).unwrap_err();
        assert!(e.to_string().contains("needs a secret"));
        let e = parse(Some("[auth.hooks.before_user_created]\nurl = \"https://h.test\"\nsecret = \"v1,whsec_!!\"\n"), &[pg]).unwrap_err();
        assert!(e.to_string().contains("v1,whsec_"));
    }

    #[test]
    fn session_lifetimes() {
        let pg = ("FORKBASE_DATABASE_URL", "postgres://u@h/db");
        let c = parse(None, &[pg]).unwrap();
        assert_eq!((c.auth.session_ttl_s, c.auth.inactivity_ttl_s), (0, 0), "sessions never expire by default");
        let c = parse(Some("[auth]\nsession_ttl_s = \"never\"\ninactivity_ttl_s = 604800\n"), &[pg]).unwrap();
        assert_eq!((c.auth.session_ttl_s, c.auth.inactivity_ttl_s), (0, 604_800));
        let c = parse(None, &[pg, ("FORKBASE_SESSION_TTL_S", "86400"), ("FORKBASE_INACTIVITY_TTL_S", "Never")]).unwrap();
        assert_eq!((c.auth.session_ttl_s, c.auth.inactivity_ttl_s), (86_400, 0));
        assert!(parse(Some("[auth]\nsession_ttl_s = \"soon\"\n"), &[pg]).is_err());
        assert!(parse(None, &[pg, ("FORKBASE_SESSION_TTL_S", "-1")]).is_err());
        let e = parse(None, &[pg, ("FORKBASE_INACTIVITY_TTL_S", "999999999999")]).unwrap_err();
        assert!(e.to_string().contains("auth.inactivity_ttl_s"), "{e}");
    }

    #[test]
    fn upgrades_settings() {
        let chronos = [("FORKBASE_DB", "chronos")];
        let c = parse(None, &chronos).unwrap();
        assert!(c.upgrades.check);
        assert_eq!(c.upgrades.auto, "off");
        assert_eq!(c.upgrades.window_minutes(), Some((180, 300)));
        let c = parse(
            Some("[database]\nmode = \"chronos\"\n[upgrades]\nauto = \"minor\"\nwindow = \"23:30-01:00\"\nreleases_url = \"https://mirror.example/fb/\"\n"),
            &[("FORKBASE_UPGRADES_CHECK", "off"), ("FORKBASE_UPGRADES_BACKUP", "false")],
        )
        .unwrap();
        assert!(!c.upgrades.check && !c.upgrades.backup);
        assert_eq!(c.upgrades.auto, "minor");
        assert_eq!(c.upgrades.window_minutes(), Some((1410, 60)));
        assert_eq!(c.upgrades.releases_url, "https://mirror.example/fb");
        let s = c.settings.items.iter().find(|s| s.section == "upgrades" && s.key == "check").unwrap();
        assert_eq!((s.source, s.var.as_deref()), (Source::Env, Some("FORKBASE_UPGRADES_CHECK")));
        for (k, v, says) in [
            ("FORKBASE_UPGRADES_AUTO", "weekly", "upgrades.auto"),
            ("FORKBASE_UPGRADES_WINDOW", "3-5", "upgrades.window"),
            ("FORKBASE_UPGRADES_WINDOW", "03:00-03:00", "upgrades.window"),
            ("FORKBASE_UPGRADES_WINDOW", "25:00-03:00", "upgrades.window"),
            ("FORKBASE_RELEASES_URL", "ftp://x", "upgrades.releases_url"),
        ] {
            let e = parse(None, &[chronos[0], (k, v)]).unwrap_err().to_string();
            assert!(e.contains(says), "{k}={v}: {e}");
        }
    }

    #[test]
    fn the_templates_parse() {
        for (mode, url) in [(DbMode::Postgres, Some("postgres://u:p@h:5432/d")), (DbMode::Chronos, None)] {
            let t = Config::template(mode, url);
            let c = parse(Some(&t), &[]).unwrap();
            assert_eq!(c.mode, mode, "{t}");
            assert_eq!(c.upgrades, Upgrades::default(), "the template's [upgrades] are the defaults");
        }
        // without a URL the template is still valid TOML, and asks for one
        let t = Config::template(DbMode::Postgres, None);
        assert!(parse(Some(&t), &[]).unwrap_err().to_string().contains("needs the database's URL"));
    }
}
