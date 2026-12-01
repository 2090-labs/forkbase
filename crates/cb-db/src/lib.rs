//! The database Chronobase serves: a Postgres you run, or the bundled Chronos engine. Both speak the Postgres
//! protocol, so one pool (tokio-postgres under deadpool) serves either; what differs is told by `Kind` and checked
//! by the tests on both.

pub mod migrate;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use std::str::FromStr;
use std::time::Duration;

pub use deadpool_postgres::Object as Conn;
pub use tokio_postgres;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("the database URL: {0}")]
    Url(String),
    #[error("connecting to the database: {0}")]
    Connect(String),
    #[error("{}", sql_words(.0))]
    Sql(#[from] tokio_postgres::Error),
    #[error("the database pool: {0}")]
    Pool(String),
    #[error("migration {0}: {1}")]
    Migration(String, String),
}

/// A statement's error in the server's own words (tokio-postgres says only "db error").
pub fn sql_words(e: &tokio_postgres::Error) -> String {
    match e.as_db_error() {
        Some(d) => format!("{} ({})", d.message(), d.code().code()),
        None => e.to_string(),
    }
}

impl From<deadpool_postgres::PoolError> for DbError {
    fn from(e: deadpool_postgres::PoolError) -> Self {
        DbError::Pool(e.to_string())
    }
}

/// What the server on the other end is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Postgres,
    Chronos,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Postgres => "postgres",
            Kind::Chronos => "chronos",
        }
    }

    /// Whether `version()`'s text is the Chronos engine's.
    pub fn of_version(v: &str) -> Kind {
        if v.to_ascii_lowercase().contains("chronos") { Kind::Chronos } else { Kind::Postgres }
    }
}

/// The pool, and what is known of the server.
#[derive(Clone)]
pub struct Db {
    pool: Pool,
    kind: Kind,
    version: String,
    /// How the pool connects, kept for connections of their own (`listen`).
    cfg: tokio_postgres::Config,
    tls: tokio_postgres_rustls::MakeRustlsConnect,
}

/// A notification from `LISTEN`.
#[derive(Debug, Clone)]
pub struct Notification {
    pub channel: String,
    pub payload: String,
}

/// A connection of its own that listens on one channel. `next` gives its notifications in order and None once the
/// connection is gone (the caller connects again: what was sent meanwhile is lost).
pub struct Listening {
    rx: tokio::sync::mpsc::UnboundedReceiver<Notification>,
    _client: tokio_postgres::Client,
    task: tokio::task::JoinHandle<()>,
}

impl Listening {
    pub async fn next(&mut self) -> Option<Notification> {
        self.rx.recv().await
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// TLS for a Postgres reached over the network, against the public roots (Supabase, Neon, RDS...): used when the
/// URL's `sslmode` asks for it (`prefer`, the default, falls back to plain only when the server offers no TLS).
fn tls() -> tokio_postgres_rustls::MakeRustlsConnect {
    tls_with(rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() })
}

/// TLS trusting `ca_pem` alone (the bundled engine's own authority).
fn tls_pinned(ca_pem: &str) -> Result<tokio_postgres_rustls::MakeRustlsConnect, DbError> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        let cert = cert.map_err(|e| DbError::Url(format!("the engine's authority: {e}")))?;
        roots.add(cert).map_err(|e| DbError::Url(format!("the engine's authority: {e}")))?;
    }
    Ok(tls_with(roots))
}

fn tls_with(roots: rustls::RootCertStore) -> tokio_postgres_rustls::MakeRustlsConnect {
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_postgres_rustls::MakeRustlsConnect::new(cfg)
}

impl Db {
    /// Connects to `url` with a pool of at most `size` connections, and asks the server what it is.
    pub async fn connect(url: &str, size: usize) -> Result<Db, DbError> {
        Db::connect_with(url, size, tls()).await
    }

    /// `connect`, trusting only the authority `ca_pem` for TLS (the bundled engine, reached over loopback).
    pub async fn connect_pinned(url: &str, size: usize, ca_pem: &str) -> Result<Db, DbError> {
        Db::connect_with(url, size, tls_pinned(ca_pem)?).await
    }

    async fn connect_with(url: &str, size: usize, tls: tokio_postgres_rustls::MakeRustlsConnect) -> Result<Db, DbError> {
        let mut cfg = tokio_postgres::Config::from_str(url).map_err(|e| DbError::Url(e.to_string()))?;
        if cfg.get_application_name().is_none() {
            cfg.application_name("chronobase");
        }
        cfg.connect_timeout(Duration::from_secs(10));
        let mgr = Manager::from_config(cfg.clone(), tls.clone(), ManagerConfig { recycling_method: RecyclingMethod::Fast });
        let pool = Pool::builder(mgr)
            .max_size(size)
            .wait_timeout(Some(Duration::from_secs(30)))
            .create_timeout(Some(Duration::from_secs(15)))
            .runtime(deadpool_postgres::Runtime::Tokio1)
            .build()
            .map_err(|e| DbError::Pool(e.to_string()))?;
        let conn = pool.get().await.map_err(|e| DbError::Connect(pool_error(&e)))?;
        let version: String = conn.query_one("select version()", &[]).await?.get(0);
        drop(conn);
        Ok(Db { kind: Kind::of_version(&version), version, pool, cfg, tls })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The server's `version()`.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub async fn conn(&self) -> Result<Conn, DbError> {
        Ok(self.pool.get().await?)
    }

    /// Whether the database answers a query now.
    pub async fn ping(&self) -> Result<(), DbError> {
        let c = self.conn().await?;
        c.query_one("select 1", &[]).await?;
        Ok(())
    }

    /// Listens on `channel` (letters, digits and _) on a connection of its own, outside the pool.
    pub async fn listen(&self, channel: &str) -> Result<Listening, DbError> {
        use futures_util::StreamExt;
        if channel.is_empty() || !channel.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(DbError::Url(format!("channel {channel:?}: letters, digits and _ only")));
        }
        let (client, mut conn) =
            self.cfg.connect(self.tls.clone()).await.map_err(|e| DbError::Connect(sql_words(&e)))?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut messages = futures_util::stream::poll_fn(move |cx| conn.poll_message(cx));
            while let Some(m) = messages.next().await {
                match m {
                    Ok(tokio_postgres::AsyncMessage::Notification(n)) => {
                        let n = Notification { channel: n.channel().to_string(), payload: n.payload().to_string() };
                        if tx.send(n).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("listening connection: {}", sql_words(&e));
                        break;
                    }
                }
            }
        });
        client.batch_execute(&format!("listen {channel}")).await?;
        Ok(Listening { rx, _client: client, task })
    }

    /// A connection of its own, outside the pool, closed when dropped: for SQL whose session state (`begin`,
    /// `set role`, `set search_path`) must never reach a pooled connection, such as the dashboard's SQL editor.
    pub async fn own(&self) -> Result<tokio_postgres::Client, DbError> {
        let (client, conn) =
            self.cfg.connect(self.tls.clone()).await.map_err(|e| DbError::Connect(sql_words(&e)))?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("own connection: {}", sql_words(&e));
            }
        });
        Ok(client)
    }

    /// Cancels what a connection is running now (the server stops the statement and rolls it back).
    pub async fn cancel(&self, token: &tokio_postgres::CancelToken) -> Result<(), DbError> {
        token.cancel_query(self.tls.clone()).await.map_err(|e| DbError::Connect(sql_words(&e)))
    }

    /// The pool's size now and how many connections are free.
    pub fn pool_status(&self) -> (usize, usize) {
        let s = self.pool.status();
        (s.size, s.available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_is_told_from_postgres() {
        assert_eq!(Kind::of_version("PostgreSQL 16.14 (Homebrew) on aarch64-apple-darwin"), Kind::Postgres);
        assert_eq!(Kind::of_version("PostgreSQL 16.0 (Chronos 0.9.1)"), Kind::Chronos);
    }

    #[tokio::test]
    async fn a_bad_url_is_named() {
        let e = Db::connect("postgres://a@b:notaport/c", 1).await.err().unwrap();
        assert!(matches!(e, DbError::Url(_)), "{e}");
    }
}

/// A pool error with the server's own words, when it said any (deadpool's text alone is "db error").
fn pool_error(e: &deadpool_postgres::PoolError) -> String {
    if let deadpool_postgres::PoolError::Backend(pg) = e {
        if let Some(d) = pg.as_db_error() {
            return format!("{} ({})", d.message(), d.code().code());
        }
        if let Some(src) = std::error::Error::source(pg) {
            return format!("{pg}: {src}");
        }
    }
    e.to_string()
}
