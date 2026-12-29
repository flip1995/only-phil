//! The tables (the same locally and on D1), with numbered migrations: each
//! runs once, in one batch with the new `schema_version`.

use super::{Db, DbError, Stmt};
use crate::sql;

/// Migration `n` is `MIGRATIONS[n - 1]`.
pub const MIGRATIONS: &[&str] = &[
    include_str!("schema/001_init.sql"),
    include_str!("schema/002_calendar.sql"),
    include_str!("schema/003_push.sql"),
    include_str!("schema/004_my_calendar.sql"),
    include_str!("schema/005_categories_ranking_links.sql"),
];

/// The version the newest migration sets.
pub fn latest() -> u32 {
    MIGRATIONS.len() as u32
}

/// The statements of a migration file (comments removed).
pub fn statements(sql: &str) -> Vec<Stmt> {
    let without_comments: String = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    without_comments
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Stmt {
            sql: s.to_owned(),
            params: Vec::new(),
        })
        .collect()
}

/// Brings the database to the newest schema. Returns the version it had.
pub async fn migrate(db: &Db) -> Result<u32, DbError> {
    let site = "CREATE TABLE IF NOT EXISTS site (key TEXT PRIMARY KEY, value TEXT NOT NULL)";
    let rows = db
        .query(vec![
            sql!(site),
            sql!("SELECT value FROM site WHERE key = 'schema_version'"),
        ])
        .await?;
    let before: u32 = rows
        .get(1)
        .and_then(|r| r.first())
        .map(|r| super::text(r, "value"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if before > latest() {
        return Err(DbError::Sql(format!(
            "the database is from a newer only-phil (schema {before}); update only-phil"
        )));
    }
    for (i, migration) in MIGRATIONS.iter().enumerate().skip(before as usize) {
        let mut stmts = statements(migration);
        stmts.push(sql!(
            "INSERT INTO site (key, value) VALUES ('schema_version', ?1) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            i + 1
        ));
        db.query(stmts).await?;
        tracing::info!(version = i + 1, "database schema updated");
    }
    Ok(before)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;

    #[test]
    fn statements_skip_comments() {
        let stmts =
            statements("-- x;\nCREATE TABLE a (b TEXT); -- c\n\nCREATE INDEX i ON a (b);\n");
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "CREATE TABLE a (b TEXT)");
    }

    #[tokio::test]
    async fn migrations_run_once() {
        let db = Db::memory();
        assert_eq!(migrate(&db).await.unwrap(), 0);
        assert_eq!(migrate(&db).await.unwrap(), latest());
        db.rows(sql!("SELECT * FROM accounts")).await.unwrap();
    }
}
