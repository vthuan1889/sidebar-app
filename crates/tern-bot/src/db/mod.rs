pub mod automations;
pub mod bots;
pub mod connectors;
pub mod groups;
pub mod items;
pub mod mail;
pub mod migrations;
pub mod orch;
pub mod settings;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create db parent failed: {e}"))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("open sqlite db failed: {e}"))?;
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(|e| format!("set busy_timeout failed: {e}"))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(|e| format!("configure sqlite pragmas failed: {e}"))?;
        migrations::apply_all(&conn).map_err(|e| format!("apply migrations failed: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn =
            Connection::open_in_memory().map_err(|e| format!("open memory db failed: {e}"))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|e| format!("configure memory db pragmas failed: {e}"))?;
        migrations::apply_all(&conn).map_err(|e| format!("apply migrations failed: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().expect("db mutex poisoned")
    }
}
