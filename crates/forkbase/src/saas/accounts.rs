//! Console accounts' passwords: Argon2id (the argon2 crate's defaults: 19 MiB, 2 passes), on a blocking thread.

use anyhow::Result;
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};

/// The PHC string of `password`, with a fresh salt.
pub async fn hash(password: &str) -> Result<String> {
    let password = password.to_string();
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::encode_b64(&crate::saas::util::random_bytes(16)).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .to_string())
    })
    .await?
}

/// Whether `password` is the one `phc` was made from. With no account (`phc` None), the same work is done against a
/// made-up hash, so how long it takes doesn't say whether an address has an account.
pub async fn verify(password: &str, phc: Option<&str>) -> bool {
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Lb4GA/9fwhTtE9g+3Nqys5i81E6NPIjo+gjpvCJWW2g";
    let (password, phc, real) = (password.to_string(), phc.unwrap_or(DUMMY).to_string(), phc.is_some());
    tokio::task::spawn_blocking(move || {
        let ok = PasswordHash::new(&phc).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok());
        ok && real
    })
    .await
    .unwrap_or(false)
}

/// A password the console accepts: 8 to 200 characters.
pub fn acceptable(password: &str) -> Result<(), &'static str> {
    match password.chars().count() {
        n if n < 8 => Err("A password is 8 characters or more."),
        n if n > 200 => Err("A password is 200 characters or fewer."),
        _ => Ok(()),
    }
}

/// An email address as accounts are kept: trimmed, lowercase. None for something that isn't one.
pub fn email(s: &str) -> Option<String> {
    let e = s.trim().to_ascii_lowercase();
    let (local, domain) = e.split_once('@')?;
    let ok = !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && e.len() <= 254
        && !e.contains(|c: char| c.is_whitespace() || c.is_control() || c == '<' || c == '>' || c == '"');
    ok.then_some(e)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn hashes_verify_and_unknown_accounts_never_do() {
        let h = super::hash("correct horse").await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(super::verify("correct horse", Some(&h)).await);
        assert!(!super::verify("wrong horse", Some(&h)).await);
        assert!(!super::verify("correct horse", None).await);
    }

    #[test]
    fn emails() {
        assert_eq!(super::email(" A@B.co ").as_deref(), Some("a@b.co"));
        for bad in ["", "a", "a@b", "@b.c", "a@.c", "a b@c.d", "a@b.c.", "<a@b.c>"] {
            assert!(super::email(bad).is_none(), "{bad}");
        }
    }
}
