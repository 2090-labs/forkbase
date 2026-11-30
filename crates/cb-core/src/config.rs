//! The configuration: `chronobase.toml`, then `CHRONOBASE_*` variables over it (a variable always wins, so a container
//! can be set up with variables alone).
//!
//! ```toml
//! data = ".chronobase"            # the data folder: secrets, the bundled engine's database, logs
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
//! bin = "/usr/local/bin/chronos"  # default: $CHRONOBASE_CHRONOS_BIN, next to chronobase, then PATH
//! pg_listen = "127.0.0.1:54329"   # chronos mode: where apps reach the database over the Postgres protocol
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
    /// Postgres mode: the database's URL. Never written back by Chronobase; prefer `CHRONOBASE_DATABASE_URL_FILE`.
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
struct File {
    data: PathBuf,
    server: Server,
    database: Database,
    chronos: Chronos,
}

impl Default for File {
    fn default() -> Self {
        File {
            data: PathBuf::from(".chronobase"),
            server: Server::default(),
            database: Database::default(),
            chronos: Chronos::default(),
        }
    }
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
}

impl Config {
    /// Reads `path` (absent: the defaults) and the process's `CHRONOBASE_*` variables.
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
        let mut url_file = None;
        for (k, v) in env {
            match k.as_str() {
                "CHRONOBASE_DATA" => f.data = PathBuf::from(v),
                "CHRONOBASE_LISTEN" => f.server.listen = v,
                "CHRONOBASE_DB" | "CHRONOBASE_DB_MODE" => f.database.mode = v.parse()?,
                "CHRONOBASE_DATABASE_URL" => f.database.url = Some(v),
                "CHRONOBASE_DATABASE_URL_FILE" => url_file = Some(PathBuf::from(v)),
                "CHRONOBASE_POOL_SIZE" => {
                    f.database.pool_size =
                        v.parse().map_err(|_| ConfigError::Invalid(format!("CHRONOBASE_POOL_SIZE {v:?}")))?
                }
                "CHRONOBASE_CHRONOS_BIN" => f.chronos.bin = Some(PathBuf::from(v)),
                "CHRONOBASE_CHRONOS_PG_LISTEN" => f.chronos.pg_listen = v,
                _ => {}
            }
        }
        if let Some(file) = url_file {
            let url = std::fs::read_to_string(&file).map_err(|e| ConfigError::Read(file.clone(), e))?;
            f.database.url = Some(url.trim().to_string());
        }
        let data = if f.data.is_absolute() { f.data } else { base.join(f.data) };
        let addr = |what: &str, s: &str| -> Result<SocketAddr, ConfigError> {
            s.parse().map_err(|_| ConfigError::Invalid(format!("{what} {s:?}: give an address and port, as 127.0.0.1:8000")))
        };
        let cfg = Config {
            data,
            listen: addr("server.listen", &f.server.listen)?,
            mode: f.database.mode,
            database_url: f.database.url.filter(|u| !u.trim().is_empty()),
            pool_size: f.database.pool_size.max(1),
            chronos_bin: f.chronos.bin,
            chronos_pg_listen: addr("chronos.pg_listen", &f.chronos.pg_listen)?,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        match (self.mode, &self.database_url) {
            (DbMode::Postgres, None) => Err(ConfigError::Invalid(
                "postgres mode needs the database's URL: database.url in chronobase.toml, or CHRONOBASE_DATABASE_URL \
                 (or CHRONOBASE_DATABASE_URL_FILE)"
                    .into(),
            )),
            (DbMode::Postgres, Some(u)) if !(u.starts_with("postgres://") || u.starts_with("postgresql://")) => {
                Err(ConfigError::Invalid("database.url must start with postgres:// or postgresql://".into()))
            }
            (DbMode::Chronos, Some(_)) => Err(ConfigError::Invalid(
                "chronos mode runs its own database: remove database.url (or CHRONOBASE_DATABASE_URL)".into(),
            )),
            _ => Ok(()),
        }
    }

    /// The text of a new `chronobase.toml` for `mode` (and, in postgres mode, `url`).
    pub fn template(mode: DbMode, url: Option<&str>) -> String {
        let db = match (mode, url) {
            (DbMode::Postgres, Some(u)) => format!("mode = \"postgres\"\nurl = {}\n", toml_str(u)),
            (DbMode::Postgres, None) => {
                "mode = \"postgres\"\n# url = \"postgres://user:password@127.0.0.1:5432/app\"   # or CHRONOBASE_DATABASE_URL\n"
                    .to_string()
            }
            (DbMode::Chronos, _) => "mode = \"chronos\"\n".to_string(),
        };
        format!(
            "# Chronobase configuration. Any setting can be overridden by a CHRONOBASE_* variable.\n\
             data = \".chronobase\"\n\n[server]\nlisten = \"127.0.0.1:8000\"\n\n[database]\n{db}pool_size = 16\n\n\
             [chronos]\n# bin = \"/usr/local/bin/chronos\"\npg_listen = \"127.0.0.1:54329\"\n"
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
        Config::from_parts(text, Path::new("chronobase.toml"), env(e), Path::new("/srv/app"))
    }

    #[test]
    fn defaults_need_a_postgres_url() {
        let e = parse(None, &[]).unwrap_err().to_string();
        assert!(e.contains("CHRONOBASE_DATABASE_URL"), "{e}");
        let c = parse(None, &[("CHRONOBASE_DATABASE_URL", "postgres://u@h/db")]).unwrap();
        assert_eq!(c.mode, DbMode::Postgres);
        assert_eq!(c.data, PathBuf::from("/srv/app/.chronobase"), "relative to the file's folder");
        assert_eq!(c.listen.to_string(), "127.0.0.1:8000");
    }

    #[test]
    fn variables_win_over_the_file() {
        let text = "data = \"/var/cb\"\n[server]\nlisten = \"0.0.0.0:9000\"\n[database]\nmode = \"postgres\"\nurl = \"postgres://a@b/c\"\n";
        let c = parse(Some(text), &[]).unwrap();
        assert_eq!((c.data.as_path(), c.listen.port()), (Path::new("/var/cb"), 9000));
        let c = parse(Some(text), &[("CHRONOBASE_LISTEN", "127.0.0.1:7000"), ("CHRONOBASE_DATABASE_URL", "postgres://x@y/z")])
            .unwrap();
        assert_eq!(c.listen.port(), 7000);
        assert_eq!(c.database_url.as_deref(), Some("postgres://x@y/z"));
    }

    #[test]
    fn chronos_mode_has_no_url() {
        let c = parse(Some("[database]\nmode = \"chronos\"\n"), &[]).unwrap();
        assert_eq!(c.mode, DbMode::Chronos);
        assert_eq!(c.chronos_pg_listen.port(), 54329);
        let e = parse(Some("[database]\nmode = \"chronos\"\nurl = \"postgres://a@b/c\"\n"), &[]).unwrap_err();
        assert!(e.to_string().contains("remove database.url"));
        assert_eq!(parse(None, &[("CHRONOBASE_DB", "Chronos")]).unwrap().mode, DbMode::Chronos);
    }

    #[test]
    fn mistakes_are_named() {
        assert!(parse(Some("[database]\nmod = \"x\"\n"), &[]).unwrap_err().to_string().contains("chronobase.toml"));
        assert!(parse(None, &[("CHRONOBASE_DB", "mysql")]).unwrap_err().to_string().contains("\"chronos\""));
        let e = parse(None, &[("CHRONOBASE_DATABASE_URL", "mysql://a")]).unwrap_err();
        assert!(e.to_string().contains("postgres://"));
        let e = parse(None, &[("CHRONOBASE_DATABASE_URL", "postgres://a@b/c"), ("CHRONOBASE_LISTEN", "8000")]).unwrap_err();
        assert!(e.to_string().contains("server.listen"));
    }

    #[test]
    fn the_templates_parse() {
        for (mode, url) in [(DbMode::Postgres, Some("postgres://u:p@h:5432/d")), (DbMode::Chronos, None)] {
            let t = Config::template(mode, url);
            assert_eq!(parse(Some(&t), &[]).unwrap().mode, mode, "{t}");
        }
        // without a URL the template is still valid TOML, and asks for one
        let t = Config::template(DbMode::Postgres, None);
        assert!(parse(Some(&t), &[]).unwrap_err().to_string().contains("needs the database's URL"));
    }
}
