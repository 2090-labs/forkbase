//! Forkbase's shared core: the configuration (`forkbase.toml` plus `FORKBASE_*` variables), the data folder,
//! the secrets kept in it, and small helpers (ids, tokens, owner-only files) every other crate uses.

pub mod config;
pub mod fault;
pub mod secrets;

pub use config::{Agents as AgentsConfig, Auth as AuthConfig, Backups as BackupsConfig, Jobs as JobsConfig, Upgrades as UpgradesConfig, Config, ConfigError, DbMode, Gateway as GatewayConfig, MailMode, Observe as ObserveConfig, Owner, Realtime as RealtimeConfig, Rest as RestConfig, Secret, Setting, Settings, Source as SettingSource, Storage as StorageConfig, StorageBackend};
pub use secrets::Secrets;

/// Set by the dashboard's team gate (never by a client: it is removed from every request) on a request a member made:
/// `{"id", "email", "role"}` as JSON. Routes that record who decided something read it.
pub const MEMBER_HEADER: &str = "x-forkbase-member";

/// Forkbase's version, as built.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A random token with `prefix`, 32 bytes of the system's randomness as hex (64 characters after the prefix).
pub fn token(prefix: &str) -> String {
    let mut b = [0u8; 32];
    rand::fill(&mut b);
    format!("{prefix}{}", hex::encode(b))
}

/// A short random id with `prefix`: 12 bytes as hex, for rows and names that must not collide, not for secrets.
pub fn id(prefix: &str) -> String {
    let mut b = [0u8; 12];
    rand::fill(&mut b);
    format!("{prefix}{}", hex::encode(b))
}

/// SHA-256 of `s`, as hex: how tokens are kept (never the token itself).
pub fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

/// Writes `bytes` to `path` readable and writable by its owner only (mode 600 on Unix), atomically: a temporary file
/// in the same folder, then a rename, so a reader never sees half of it and the mode is right from the start.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), id("tmp")));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_ids_are_random_and_shaped() {
        let (a, b) = (token("fbt_"), token("fbt_"));
        assert_ne!(a, b);
        assert!(a.starts_with("fbt_") && a.len() == 4 + 64);
        assert_eq!(id("x").len(), 1 + 24);
        assert_eq!(sha256_hex("abc").len(), 64);
    }

    #[test]
    fn private_files_are_owner_only() {
        let dir = std::env::temp_dir().join(id("fb-core-"));
        let p = dir.join("s.json");
        write_private(&p, b"one").unwrap();
        write_private(&p, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left behind");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
