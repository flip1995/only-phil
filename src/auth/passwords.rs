//! How passwords are stored; the hashing itself is in [`crate::auth`]. The
//! Worker is built with this file too.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;

/// PBKDF2 rounds for new hashes (Cloudflare Workers allow at most 100 000).
pub const PBKDF2_ROUNDS: u32 = 100_000;
const PREFIX: &str = "$pbkdf2-sha256$";

/// The form a hash is stored in.
pub fn stored(salt: &[u8], rounds: u32, hash: &[u8]) -> String {
    format!(
        "{PREFIX}i={rounds}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(hash)
    )
}

/// Whether `hash` is a password hash this version can check.
pub fn is_password_hash(hash: &str) -> bool {
    parse(hash).is_some()
}

/// Rounds, salt and hash.
pub fn parse(hash: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let rest = hash.strip_prefix(PREFIX)?;
    let mut parts = rest.split('$');
    let rounds: u32 = parts.next()?.strip_prefix("i=")?.parse().ok()?;
    let decode = |s: &str| STANDARD_NO_PAD.decode(s.trim_end_matches('=')).ok();
    let salt = decode(parts.next()?)?;
    let expected = decode(parts.next()?)?;
    (parts.next().is_none() && (1..=10_000_000).contains(&rounds) && expected.len() == 32)
        .then_some((rounds, salt, expected))
}

/// Constant time: every byte is compared.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// The shortest password the pages accept for new passwords.
pub const MIN_PASSWORD_CHARS: usize = 4;

/// Refusing a new viewer password (the Worker's admin page says the same).
pub fn short_viewer_password() -> String {
    format!("The password needs at least {MIN_PASSWORD_CHARS} characters.")
}
