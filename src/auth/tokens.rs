//! Login tokens. The Worker is built with this file too.

use std::time::Duration;

use sha2::{Digest as _, Sha256};

/// How long a login stays valid without being used: 400 days, the longest a
/// browser keeps a cookie. Every visit renews it.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// What is stored for a cookie token: its SHA-256, in hex.
pub fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
