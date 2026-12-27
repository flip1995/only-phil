//! D1 as the Worker sees it, with the interface of the app's `Db`.

#[allow(dead_code)]
#[path = "../../../src/db/row.rs"]
mod row;

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

pub use row::*;
use wasm_bindgen::JsValue;

use crate::sql;

pub struct Db {
    d1: JsValue,
    /// The app's copy for friends; always empty here.
    calendar: Mutex<Option<(Instant, serde_json::Value)>>,
}

impl Db {
    pub fn new(d1: JsValue) -> Self {
        Self {
            d1,
            calendar: Mutex::default(),
        }
    }

    pub fn is_hosted(&self) -> bool {
        true
    }

    /// Runs the statements as one transaction and returns their rows.
    pub async fn query(&self, stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        let stmts = serde_json::to_string(&stmts).unwrap_or_default();
        let rows = crate::host::batch(&self.d1, &stmts)
            .await
            .map_err(DbError::Sql)?;
        serde_json::from_str(&rows).map_err(|e| DbError::Sql(e.to_string()))
    }

    pub async fn rows(&self, stmt: Stmt) -> Result<Vec<Row>, DbError> {
        Ok(self.query(vec![stmt]).await?.pop().unwrap_or_default())
    }

    pub async fn first(&self, stmt: Stmt) -> Result<Option<Row>, DbError> {
        Ok(self.rows(stmt).await?.into_iter().next())
    }

    /// Runs `stmts` and tells the PC that something changed.
    pub async fn change(&self, mut stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        stmts.extend(self.change_note());
        self.query(stmts).await
    }

    /// The Worker changed something: the PC reads everything again.
    pub fn change_note(&self) -> Option<Stmt> {
        Some(sql!(
            "INSERT INTO site (key, value) VALUES ('worker_changes', '1') \
             ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1"
        ))
    }

    pub fn calendar_copy(&self) -> &Mutex<Option<(Instant, serde_json::Value)>> {
        &self.calendar
    }

    pub async fn site(&self) -> Result<Site, DbError> {
        let rows = self.rows(sql!("SELECT key, value FROM site")).await?;
        Ok(Site(
            rows.iter()
                .map(|r| (text(r, "key"), text(r, "value")))
                .collect(),
        ))
    }
}

/// The settings in `site`.
#[derive(Default)]
pub struct Site(HashMap<String, String>);

impl Site {
    /// "": not set.
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    pub fn is(&self, key: &str) -> bool {
        self.get(key) == "1"
    }

    /// Minutes from UTC where Phil is.
    pub fn minutes_from_utc(&self) -> i64 {
        self.get("tz").parse().unwrap_or(0)
    }
}

/// Before the new only-phil ran once, D1 lacks its tables (or columns of a
/// view).
pub fn tables_missing(error: &str) -> bool {
    error.contains("no such table") || error.contains("no such column")
}

impl DbError {
    pub fn tables_missing(&self) -> bool {
        tables_missing(&self.to_string())
    }
}
