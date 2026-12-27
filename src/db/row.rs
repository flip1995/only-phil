//! Statements and result rows. The Worker is built with this file too.

use serde::{Deserialize, Serialize};

/// One result row: column → value.
pub type Row = serde_json::Map<String, serde_json::Value>;

/// One SQL statement with its parameters (`?1`, `?2`, … as text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stmt {
    pub sql: String,
    #[serde(default)]
    pub params: Vec<String>,
}

/// `sql!("UPDATE … WHERE a = ?1", value)`: a [`Stmt`] with its parameters
/// turned into text.
#[macro_export]
macro_rules! sql {
    ($sql:expr $(, $param:expr)* $(,)?) => {
        $crate::db::Stmt {
            sql: ($sql).to_string(),
            params: vec![$(($param).to_string()),*],
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// Couldn't reach the database (try again later).
    Network(String),
    /// The database refused a statement.
    Sql(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbError::Network(e) => write!(f, "can't reach the database: {e}"),
            DbError::Sql(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

pub fn text(row: &Row, column: &str) -> String {
    match row.get(column) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn int(row: &Row, column: &str) -> i64 {
    match row.get(column) {
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(serde_json::Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

pub fn uint(row: &Row, column: &str) -> u64 {
    int(row, column).max(0) as u64
}

/// Sets a `site` value.
pub fn set_site(key: &str, value: impl ToString) -> Stmt {
    sql!(
        "INSERT INTO site (key, value) VALUES (?1, ?2) \
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        key,
        value.to_string()
    )
}
