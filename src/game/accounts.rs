//! Friend accounts: names and the stored form. Passwords are only kept as
//! PBKDF2 hashes ([`crate::auth::hash_password`]).

use serde::{Deserialize, Serialize};

use crate::db::Stmt;
use crate::sql;

pub const MIN_NAME: usize = 2;
pub const MAX_NAME: usize = 24;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub username: String,
    /// PBKDF2 hash of the password; empty: none, so logging in fails until a
    /// password link sets one.
    pub hash: String,
    #[serde(default)]
    pub points: u64,
    /// Phil took away buying predictions.
    #[serde(default)]
    pub blocked_from_creating: bool,
    /// Hides predictions on the viewer page (points still count).
    #[serde(default)]
    pub opted_out: bool,
    /// Unix seconds.
    #[serde(default)]
    pub created: u64,
}

/// A login on some device. Only the SHA-256 of the cookie's token is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Login {
    /// SHA-256 (hex) of the cookie token.
    pub token: String,
    pub username: String,
    /// Unix seconds; logins unused for 400 days expire.
    pub last_used: u64,
}

/// The accounts and their logins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Accounts {
    pub accounts: Vec<Account>,
    pub logins: Vec<Login>,
}

impl Accounts {
    pub fn find(&self, username: &str) -> Option<&Account> {
        let key = fold(username);
        self.accounts.iter().find(|a| fold(&a.username) == key)
    }

    pub fn find_mut(&mut self, username: &str) -> Option<&mut Account> {
        let key = fold(username);
        self.accounts.iter_mut().find(|a| fold(&a.username) == key)
    }
}

/// Names compare without case.
pub fn fold(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A username as typed: trimmed, 2–24 letters, digits, spaces, `-` or `_`,
/// single spaces.
pub fn clean_username(raw: &str) -> Result<String, String> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = name.chars().count();
    if !(MIN_NAME..=MAX_NAME).contains(&count) {
        return Err(format!("Names have {MIN_NAME} to {MAX_NAME} characters."));
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || c == ' ' || c == '-' || c == '_')
    {
        return Err("Use letters, digits, spaces, - or _ only.".into());
    }
    Ok(name)
}

/// Deletes what belongs to a deleted account: a new one with the same name
/// must not inherit it.
pub fn forget(name_key: &str) -> Vec<Stmt> {
    vec![
        sql!("DELETE FROM logins WHERE name_key = ?1", name_key),
        sql!("DELETE FROM password_links WHERE name_key = ?1", name_key),
        sql!("DELETE FROM notices WHERE name_key = ?1", name_key),
        sql!("DELETE FROM push_choices WHERE name_key = ?1", name_key),
        sql!("DELETE FROM calendar_choices WHERE name_key = ?1", name_key),
        sql!("DELETE FROM calendar_links WHERE name_key = ?1", name_key),
        sql!("DELETE FROM monthly_points WHERE name_key = ?1", name_key),
        sql!("DELETE FROM ranking_hidden WHERE name_key = ?1", name_key),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_checked() {
        assert_eq!(clean_username("  Max  ").unwrap(), "Max");
        assert_eq!(clean_username("Anna   Lena").unwrap(), "Anna Lena");
        assert_eq!(clean_username("Jürgen_1-a").unwrap(), "Jürgen_1-a");
        assert!(clean_username("M").is_err());
        assert!(clean_username(&"x".repeat(25)).is_err());
        assert!(clean_username("Max!").is_err());
        assert!(clean_username("<b>").is_err());
        assert!(clean_username("   ").is_err());
    }

    #[test]
    fn names_compare_without_case() {
        let file = Accounts {
            accounts: vec![Account {
                username: "Max".into(),
                hash: String::new(),
                points: 0,
                blocked_from_creating: false,
                opted_out: false,
                created: 0,
            }],
            logins: Vec::new(),
        };
        assert!(file.find("max").is_some());
        assert!(file.find(" MAX ").is_some());
        assert!(file.find("Anna").is_none());
    }
}
