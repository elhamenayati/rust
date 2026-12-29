//! Keeps to-dos in a SQLite database. Every to-do belongs to an owner, and each
//! method only sees the to-dos of the owner it is given.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension, Result, Row, params};
use serde::Serialize;

/// Bring a database up to date, in order. SQLite's user_version counts how many
/// have run. Only ever add to the end of this list.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE todos (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        owner      TEXT    NOT NULL,
        title      TEXT    NOT NULL,
        completed  INTEGER NOT NULL DEFAULT 0,
        created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    );
    CREATE INDEX todos_by_owner ON todos (owner, id);
"];

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    pub id: i64,
    pub title: String,
    pub completed: bool,
    pub created_at: String,
}

pub struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    /// Opens the database at `path`, creating the file and table if needed.
    pub fn open(path: &Path) -> Result<Self> {
        let mut connection = Connection::open(path)?;
        let done: u32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        for (version, migration) in (1u32..).zip(MIGRATIONS).skip(done as usize) {
            let transaction = connection.transaction()?;
            transaction.execute_batch(migration)?;
            transaction.pragma_update(None, "user_version", version)?;
            transaction.commit()?;
        }
        Ok(Self { connection: Mutex::new(connection) })
    }

    /// Every to-do of `owner`, newest first.
    pub fn list(&self, owner: &str) -> Result<Vec<Todo>> {
        self.with(|db| {
            db.prepare_cached(
                "SELECT id, title, completed, created_at FROM todos WHERE owner = ? ORDER BY id DESC",
            )?
            .query_map([owner], read_todo)?
            .collect()
        })
    }

    pub fn create(&self, owner: &str, title: &str) -> Result<Todo> {
        self.with(|db| {
            db.query_row(
                "INSERT INTO todos (owner, title) VALUES (?, ?)
                 RETURNING id, title, completed, created_at",
                [owner, title],
                read_todo,
            )
        })
    }

    /// Changes what is given and keeps the rest. None if `owner` has no such to-do.
    pub fn update(
        &self,
        owner: &str,
        id: i64,
        title: Option<&str>,
        completed: Option<bool>,
    ) -> Result<Option<Todo>> {
        self.with(|db| {
            db.query_row(
                "UPDATE todos
                 SET title = COALESCE(?, title), completed = COALESCE(?, completed)
                 WHERE id = ? AND owner = ?
                 RETURNING id, title, completed, created_at",
                params![title, completed, id, owner],
                read_todo,
            )
            .optional()
        })
    }

    /// Says whether `owner` had such a to-do.
    pub fn delete(&self, owner: &str, id: i64) -> Result<bool> {
        self.with(|db| {
            let deleted =
                db.execute("DELETE FROM todos WHERE id = ? AND owner = ?", params![id, owner])?;
            Ok(deleted > 0)
        })
    }

    fn with<T>(&self, action: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        // Each action is a single statement, so a panic leaves nothing half done.
        action(&self.connection.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn read_todo(row: &Row) -> Result<Todo> {
    Ok(Todo {
        id: row.get(0)?,
        title: row.get(1)?,
        completed: row.get(2)?,
        created_at: row.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("todos.db");
        let created = Store::open(&path).unwrap().create("42", "Buy milk").unwrap();

        assert_eq!(Store::open(&path).unwrap().list("42").unwrap(), [created]);
    }
}
