//! Tenant user passwords: the legacy policy (`tenantPasswordProblem` over
//! `checkPasswordPolicy`) and their storage.
//!
//! The legacy router stores bcrypt hashes; the daemon stores scrypt hashes
//! in the PHC string format (N = 2^15, r = 8, p = 1), so a hash names its own
//! parameters and can be strengthened later without a migration. An imported
//! bcrypt hash still verifies, and the sign-in replaces it with scrypt.

use scrypt::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};

pub(crate) const MIN_TENANT_PASSWORD_LENGTH: usize = 12;
const MAX_PASSWORD_LENGTH: usize = 200;
const COMMON_PASSWORDS: [&str; 12] = [
    "password",
    "password1",
    "12345678",
    "123456789",
    "1234567890",
    "qwertyui",
    "qwertyuiop",
    "iloveyou",
    "admin123",
    "letmein1",
    "welcome1",
    "changeme",
];
/// Legacy `GUESSABLE` (`/i` without `u`: ASCII case folding only).
const GUESSABLE: [&str; 9] = [
    "password", "passw0rd", "qwerty", "letmein", "changeme", "welcome", "admin", "123456", "abcdef",
];
const TOO_COMMON: &str = "That password is too common. Choose a less guessable one.";

/// The reason a tenant password is refused, or `None` (lengths in UTF-16
/// units, as in JavaScript).
pub(crate) fn problem(password: &str) -> Option<&'static str> {
    let length = password.encode_utf16().count();
    if length < MIN_TENANT_PASSWORD_LENGTH {
        return Some("Use at least 12 characters.");
    }
    if length > MAX_PASSWORD_LENGTH {
        return Some("Use at most 200 characters.");
    }
    // `toLowerCase` in the legacy common list; the set holds ASCII only, so
    // an ASCII fold decides membership the same way.
    if password == "CHANGEME" || COMMON_PASSWORDS.contains(&password.to_lowercase().as_str()) {
        return Some(TOO_COMMON);
    }
    let mut characters = password.chars();
    let first = characters.next();
    if characters.all(|character| Some(character) == first) {
        return Some("That password repeats a single character. Choose a less guessable one.");
    }
    let folded = password.to_ascii_lowercase();
    if GUESSABLE.iter().any(|word| folded.contains(word)) {
        return Some(TOO_COMMON);
    }
    None
}

fn params() -> Result<scrypt::Params, &'static str> {
    scrypt::Params::new(15, 8, 1, 32).map_err(|_| "invalid password hash parameters")
}

/// A PHC scrypt hash of the password with a fresh salt. CPU bound: call it
/// from a blocking task.
pub(crate) fn hash(password: &str) -> Result<String, &'static str> {
    let mut salt = [0_u8; 16];
    getrandom::fill(&mut salt).map_err(|_| "cannot generate a password salt")?;
    let salt = SaltString::encode_b64(&salt).map_err(|_| "cannot encode a password salt")?;
    scrypt::Scrypt
        .hash_password_customized(password.as_bytes(), None, None, params()?, &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| "cannot hash the password")
}

/// Legacy `isBcryptHash`: `^\$2[aby]\$\d{2}\$[./A-Za-z0-9]{53}$`.
pub(crate) fn is_legacy(stored: &str) -> bool {
    let bytes = stored.as_bytes();
    bytes.len() == 60
        && bytes.starts_with(b"$2")
        && matches!(bytes[2], b'a' | b'b' | b'y')
        && bytes[3] == b'$'
        && bytes[4].is_ascii_digit()
        && bytes[5].is_ascii_digit()
        && bytes[6] == b'$'
        && bytes[7..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'/'))
}

/// Whether the password matches a stored hash: a PHC scrypt hash, or an
/// imported legacy bcrypt hash (legacy `verifyManagementPassword`, which
/// like bcryptjs reads the first 72 bytes); anything else never matches.
/// CPU bound: call it from a blocking task.
pub(crate) fn verify(password: &str, stored: &str) -> bool {
    if is_legacy(stored) {
        return bcrypt::verify(password, stored).unwrap_or(false);
    }
    PasswordHash::new(stored)
        .ok()
        .filter(|hash| hash.algorithm.as_str() == "scrypt")
        .is_some_and(|hash| {
            scrypt::Scrypt
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_follow_the_legacy_tenant_policy() {
        assert_eq!(problem("short"), Some("Use at least 12 characters."));
        // UTF-16 length: six astral characters are twelve units.
        assert_eq!(
            problem(&"😀".repeat(5)),
            Some("Use at least 12 characters.")
        );
        assert_eq!(
            problem(&"x".repeat(201)),
            Some("Use at most 200 characters.")
        );
        assert_eq!(
            problem("aaaaaaaaaaaaaaaa"),
            Some("That password repeats a single character. Choose a less guessable one.")
        );
        assert_eq!(problem("1234567890"), Some("Use at least 12 characters."));
        assert_eq!(problem("my-PassW0rd-is-long"), Some(TOO_COMMON));
        assert_eq!(problem("Welcome2026!!"), Some(TOO_COMMON));
        assert_eq!(problem("correct horse battery staple"), None);
        assert_eq!(
            problem(&"😀".repeat(6)),
            Some("That password repeats a single character. Choose a less guessable one.")
        );
    }

    #[test]
    fn hashes_verify_only_their_password() {
        let stored = hash("correct horse battery staple").unwrap();
        assert!(stored.starts_with("$scrypt$"), "{stored}");
        assert!(verify("correct horse battery staple", &stored));
        assert!(!verify("correct horse battery stapler", &stored));
        assert!(!verify(
            "anything",
            "$2b$12$abcdefghijklmnopqrstuuabcdefghijklmnopqrstuvwxyz01234"
        ));
        assert!(!verify("anything", ""));
        let legacy = bcrypt::hash("correct horse battery staple", 4).unwrap();
        assert!(is_legacy(&legacy) && !is_legacy(&stored));
        assert!(verify("correct horse battery staple", &legacy));
        assert!(!verify("correct horse battery stapler", &legacy));
        assert!(!is_legacy(
            "$2x$12$abcdefghijklmnopqrstuuabcdefghijklmnopqrstuvwxyz0123"
        ));
    }
}
