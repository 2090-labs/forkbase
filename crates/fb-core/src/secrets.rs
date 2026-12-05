//! The instance's secrets, made on first start and kept in `<data>/secrets.json` (mode 600): the key project JWTs
//! are signed with, and the bundled engine's tokens. A secret is never logged and never sent to the engine's process
//! but for the tokens that engine itself needs.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Secrets {
    /// Signs and checks the JWTs Forkbase issues (anon/service keys, sessions).
    pub jwt_secret: String,
    /// The bundled engine's admin token: the database's own user.
    pub engine_admin_token: String,
    /// The bundled engine's server token (`--token`): any other login proves it, or an agent's token.
    pub engine_token: String,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets { .. }")
    }
}

impl Secrets {
    pub fn path(data: &Path) -> PathBuf {
        data.join("secrets.json")
    }

    fn fresh() -> Secrets {
        Secrets {
            jwt_secret: crate::token(""),
            engine_admin_token: crate::token("fbe_"),
            engine_token: crate::token("fbs_"),
        }
    }

    /// The secrets kept in `data`, made and kept now if there are none. A file that is there but can't be read is an
    /// error, never replaced: replacing it would sign out everyone and lock the engine's data away.
    pub fn load_or_create(data: &Path) -> Result<Secrets, String> {
        let path = Secrets::path(data);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::metadata(&path).map_err(|e| e.to_string())?.permissions().mode() & 0o777;
                    if mode & 0o077 != 0 {
                        return Err(format!(
                            "{} is readable by others (mode {mode:o}): run `chmod 600 {}`",
                            path.display(),
                            path.display()
                        ));
                    }
                }
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = Secrets::fresh();
                let text = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
                match create_private(&path, &text) {
                    Ok(()) => Ok(s),
                    // another first start made it meanwhile: theirs is the one, as theirs may already be in use
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Secrets::load_or_create(data),
                    Err(e) => Err(format!("{}: {e}", path.display())),
                }
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// Writes `bytes` to a new file at `path` (mode 600 on Unix), failing with `AlreadyExists` if one is there: written
/// whole in a temporary file first, then linked in place (a link never replaces), so a reader never sees half of it.
fn create_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), crate::id("tmp")));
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
        std::fs::hard_link(&tmp, path)
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_once_then_kept() {
        let dir = std::env::temp_dir().join(crate::id("fb-secrets-"));
        let a = Secrets::load_or_create(&dir).unwrap();
        let b = Secrets::load_or_create(&dir).unwrap();
        assert_eq!(a, b);
        assert!(a.engine_admin_token.len() >= 24, "the engine refuses tokens shorter than 24 characters");
        assert_eq!(format!("{a:?}"), "Secrets { .. }", "never printed");
        std::fs::write(Secrets::path(&dir), "not json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(Secrets::path(&dir), std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(Secrets::load_or_create(&dir).is_err(), "a damaged file is an error, not replaced");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_starts_at_once_agree() {
        // many first starts on one empty folder at once: one writes, the rest read what it wrote
        for _ in 0..20 {
            let dir = std::env::temp_dir().join(crate::id("fb-secrets-"));
            let start = std::sync::Arc::new(std::sync::Barrier::new(8));
            let all: Vec<_> = (0..8)
                .map(|_| {
                    let (dir, start) = (dir.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        Secrets::load_or_create(&dir).unwrap()
                    })
                })
                .collect();
            let all: Vec<Secrets> = all.into_iter().map(|h| h.join().unwrap()).collect();
            assert!(all.windows(2).all(|w| w[0] == w[1]), "every start has the same secrets");
            assert_eq!(Secrets::load_or_create(&dir).unwrap(), all[0], "the ones kept");
            let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
            assert_eq!(names, [std::ffi::OsString::from("secrets.json")], "no temporary file left");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_secrets_file_there_is_never_replaced() {
        let dir = std::env::temp_dir().join(crate::id("fb-secrets-"));
        std::fs::create_dir_all(&dir).unwrap();
        create_private(&Secrets::path(&dir), b"first").unwrap();
        let e = create_private(&Secrets::path(&dir), b"second").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(Secrets::path(&dir)).unwrap(), b"first");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(crate::id("fb-secrets-"));
        Secrets::load_or_create(&dir).unwrap();
        std::fs::set_permissions(Secrets::path(&dir), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Secrets::load_or_create(&dir).unwrap_err().contains("chmod 600"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
