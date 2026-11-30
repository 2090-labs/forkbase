//! The instance's secrets, made on first start and kept in `<data>/secrets.json` (mode 600): the key project JWTs
//! are signed with, and the bundled engine's tokens. A secret is never logged and never sent to the engine's process
//! but for the tokens that engine itself needs.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Secrets {
    /// Signs and checks the JWTs Chronobase issues (anon/service keys, sessions).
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
            engine_admin_token: crate::token("cbe_"),
            engine_token: crate::token("cbs_"),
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
                crate::write_private(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(s)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_once_then_kept() {
        let dir = std::env::temp_dir().join(crate::id("cb-secrets-"));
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

    #[cfg(unix)]
    #[test]
    fn a_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(crate::id("cb-secrets-"));
        Secrets::load_or_create(&dir).unwrap();
        std::fs::set_permissions(Secrets::path(&dir), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Secrets::load_or_create(&dir).unwrap_err().contains("chmod 600"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
