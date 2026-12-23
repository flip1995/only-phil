//! The local database: a SQLite file in the data folder.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::{DbError, Row, Stmt};

#[cfg(feature = "sqlite")]
pub struct Local {
    conn: Arc<Mutex<rusqlite::Connection>>,
}

#[cfg(feature = "sqlite")]
impl Local {
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = rusqlite::Connection::open(&path)
            .map_err(|e| anyhow::anyhow!("couldn't open {}: {e}", path.display()))?;
        // WAL: a crash never leaves a half-written database; other processes
        // may wait a moment for the lock instead of failing.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        Self {
            conn: Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        }
    }

    pub async fn batch(&self, stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || run(&mut conn.lock().unwrap(), &stmts))
            .await
            .map_err(|e| DbError::Sql(e.to_string()))?
    }

    /// Writes right away (from code that can't wait).
    pub fn batch_now(&self, stmts: &[Stmt]) -> Result<Vec<Vec<Row>>, DbError> {
        run(&mut self.conn.lock().unwrap(), stmts)
    }
}

/// Runs the statements in one transaction, like a D1 batch.
#[cfg(feature = "sqlite")]
pub fn run(conn: &mut rusqlite::Connection, stmts: &[Stmt]) -> Result<Vec<Vec<Row>>, DbError> {
    let sql_err = |e: rusqlite::Error| DbError::Sql(e.to_string());
    let tx = conn.transaction().map_err(sql_err)?;
    let mut results = Vec::with_capacity(stmts.len());
    for stmt in stmts {
        let mut prepared = tx.prepare_cached(&stmt.sql).map_err(sql_err)?;
        let params = rusqlite::params_from_iter(stmt.params.iter());
        let names: Vec<String> = prepared.column_names().map(str::to_owned).collect();
        let mut rows = prepared.query(params).map_err(sql_err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sql_err)? {
            let mut map = Row::new();
            for (i, name) in names.iter().enumerate() {
                let value = match row.get_ref(i).map_err(sql_err)? {
                    rusqlite::types::ValueRef::Null => serde_json::Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => n.into(),
                    rusqlite::types::ValueRef::Real(f) => f.into(),
                    rusqlite::types::ValueRef::Text(t) => {
                        String::from_utf8_lossy(t).into_owned().into()
                    }
                    rusqlite::types::ValueRef::Blob(b) => {
                        String::from_utf8_lossy(b).into_owned().into()
                    }
                };
                map.insert(name.clone(), value);
            }
            out.push(map);
        }
        results.push(out);
    }
    tx.commit().map_err(sql_err)?;
    Ok(results)
}

/// Without the `sqlite` feature (only the Windows cross-check builds that):
/// a stand-in that type-checks but can't store anything.
#[cfg(not(feature = "sqlite"))]
pub struct Local {
    _conn: Arc<Mutex<()>>,
}

#[cfg(not(feature = "sqlite"))]
impl Local {
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        anyhow::bail!(
            "this build has no SQLite (feature `sqlite`), so it can't open {}",
            path.display()
        )
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        unimplemented!("tests need the `sqlite` feature")
    }

    pub async fn batch(&self, _stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        Err(DbError::Sql("no SQLite in this build".into()))
    }

    pub fn batch_now(&self, _stmts: &[Stmt]) -> Result<Vec<Vec<Row>>, DbError> {
        Err(DbError::Sql("no SQLite in this build".into()))
    }
}
