//! Storage: one SQLite database in the data folder. A dedicated thread owns the connection and
//! writes what it is sent, so the network never waits for the disk; reads at start-up go
//! through the same thread.

use std::path::Path;
use std::sync::mpsc;
use std::thread;

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::oneshot;
use tracing::{error, warn};

/// Writes waiting for the thread at most; a full queue drops the oldest kind of work it can
/// (node caches are coalesced per node and written again later).
pub const QUEUE: usize = 1024;
const SCHEMA_VERSION: i64 = 1;

enum Op {
    PutNode {
        home_id: u32,
        node: u16,
        json: String,
    },
    DeleteNode {
        home_id: u32,
        node: u16,
    },
    LoadNodes {
        home_id: u32,
        reply: oneshot::Sender<Vec<String>>,
    },
    DeleteHome {
        home_id: u32,
    },
    PutSetting {
        key: String,
        value: String,
    },
    /// The same, answered once it is on the disk.
    PutSettingSynced {
        key: String,
        value: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    DeleteSetting {
        key: String,
    },
    GetSetting {
        key: String,
        reply: oneshot::Sender<Result<Option<String>, String>>,
    },
    Backup {
        path: std::path::PathBuf,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Ends the thread; answered when the database is closed.
    Close {
        reply: oneshot::Sender<()>,
    },
}

#[derive(Clone)]
pub struct Store {
    tx: mpsc::SyncSender<Op>,
}

#[derive(Debug)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError(e.to_string())
    }
}

fn migrate(c: &Connection) -> Result<(), StoreError> {
    c.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -512;
         PRAGMA temp_store = MEMORY;
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS nodes (
             home_id INTEGER NOT NULL,
             node INTEGER NOT NULL,
             cache TEXT NOT NULL,
             PRIMARY KEY (home_id, node)
         );
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    let v: Option<i64> = c
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|s| s.parse().ok());
    match v {
        None => {
            c.execute(
                "INSERT INTO meta (key, value) VALUES ('schema', ?1)",
                params![SCHEMA_VERSION.to_string()],
            )?;
        }
        Some(v) if v > SCHEMA_VERSION => {
            return Err(StoreError(format!(
                "the database is from a newer zwsm (schema {v}); refusing to change it"
            )));
        }
        Some(_) => {}
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        // Only its owner may read the database: it holds the networks' keys. SQLite gives its
        // side files the same rights.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(path)
                .and_then(|f| f.set_permissions(std::fs::Permissions::from_mode(0o600)))
                .map_err(|e| StoreError(format!("{}: {e}", path.display())))?;
        }
        let c = Connection::open(path)?;
        migrate(&c)?;
        let (tx, rx) = mpsc::sync_channel::<Op>(QUEUE);
        thread::Builder::new()
            .name("zwsm-store".into())
            .stack_size(256 * 1024)
            .spawn(move || run(c, rx))
            .map_err(|e| StoreError(e.to_string()))?;
        Ok(Store { tx })
    }

    fn send(&self, op: Op) {
        match self.tx.try_send(op) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                warn!("the storage queue is full; a write was dropped (it is repeated later)")
            }
            Err(mpsc::TrySendError::Disconnected(_)) => error!("the storage thread stopped"),
        }
    }

    pub fn put_node(&self, home_id: u32, node: u16, json: String) {
        self.send(Op::PutNode { home_id, node, json });
    }

    pub fn delete_node(&self, home_id: u32, node: u16) {
        self.send(Op::DeleteNode { home_id, node });
    }

    /// Forgets every node stored for a network.
    pub fn delete_home(&self, home_id: u32) {
        self.send(Op::DeleteHome { home_id });
    }

    pub async fn load_nodes(&self, home_id: u32) -> Vec<String> {
        let (reply, rx) = oneshot::channel();
        self.send(Op::LoadNodes { home_id, reply });
        rx.await.unwrap_or_default()
    }

    pub fn put_setting(&self, key: &str, value: String) {
        self.send(Op::PutSetting {
            key: key.to_string(),
            value,
        });
    }

    pub fn delete_setting(&self, key: &str) {
        self.send(Op::DeleteSetting { key: key.to_string() });
    }

    /// Stores a setting and waits until it is on the disk: for what cannot be learned again.
    pub async fn put_setting_synced(&self, key: &str, value: String) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.send(Op::PutSettingSynced {
            key: key.to_string(),
            value,
            reply,
        });
        rx.await
            .map_err(|_| StoreError("the storage did not take it".into()))?
            .map_err(StoreError)
    }

    /// A setting, `None` when it is not there. Not being able to read it is another answer: who
    /// takes it for "not there" writes over what may still be recovered.
    pub async fn read_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let (reply, rx) = oneshot::channel();
        self.send(Op::GetSetting {
            key: key.to_string(),
            reply,
        });
        rx.await
            .map_err(|_| StoreError("the storage did not answer".into()))?
            .map_err(StoreError)
    }

    /// A setting that zwsm can do without or learn again; a failure to read it is logged.
    pub async fn setting(&self, key: &str) -> Option<String> {
        self.read_setting(key).await.unwrap_or_else(|e| {
            warn!(key, error = %e, "a stored setting could not be read");
            None
        })
    }

    /// Waits until everything given to the store so far is written, however long the disk
    /// takes, and closes the database. Nothing is stored after it.
    pub async fn close(&self) {
        let (reply, rx) = oneshot::channel();
        let tx = self.tx.clone();
        // A full queue is waited for, not skipped as for a write that is repeated.
        let sent = tokio::task::spawn_blocking(move || tx.send(Op::Close { reply })).await;
        if matches!(sent, Ok(Ok(()))) {
            let _ = rx.await;
        }
    }

    /// A consistent copy of the database (VACUUM INTO) while it is in use.
    pub async fn backup(&self, path: std::path::PathBuf) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.send(Op::Backup { path, reply });
        rx.await
            .map_err(|_| StoreError("the storage thread stopped".into()))?
            .map_err(StoreError)
    }
}

const PUT_SETTING: &str = "INSERT INTO settings (key, value) VALUES (?1, ?2)
     ON CONFLICT (key) DO UPDATE SET value = excluded.value";

fn run(c: Connection, rx: mpsc::Receiver<Op>) {
    while let Ok(op) = rx.recv() {
        let r: Result<(), rusqlite::Error> = match op {
            Op::PutNode { home_id, node, json } => c
                .execute(
                    "INSERT INTO nodes (home_id, node, cache) VALUES (?1, ?2, ?3)
                     ON CONFLICT (home_id, node) DO UPDATE SET cache = excluded.cache",
                    params![i64::from(home_id), i64::from(node), json],
                )
                .map(|_| ()),
            Op::DeleteNode { home_id, node } => c
                .execute(
                    "DELETE FROM nodes WHERE home_id = ?1 AND node = ?2",
                    params![i64::from(home_id), i64::from(node)],
                )
                .map(|_| ()),
            Op::DeleteHome { home_id } => c
                .execute(
                    "DELETE FROM nodes WHERE home_id = ?1",
                    params![i64::from(home_id)],
                )
                .map(|_| ()),
            Op::DeleteSetting { key } => c
                .execute("DELETE FROM settings WHERE key = ?1", params![key])
                .map(|_| ()),
            Op::LoadNodes { home_id, reply } => {
                let rows = (|| -> Result<Vec<String>, rusqlite::Error> {
                    let mut st = c.prepare("SELECT cache FROM nodes WHERE home_id = ?1 ORDER BY node")?;
                    let rows = st.query_map(params![i64::from(home_id)], |r| r.get::<_, String>(0))?;
                    rows.collect()
                })();
                match rows {
                    Ok(v) => {
                        let _ = reply.send(v);
                        Ok(())
                    }
                    Err(e) => {
                        let _ = reply.send(Vec::new());
                        Err(e)
                    }
                }
            }
            Op::PutSetting { key, value } => c.execute(PUT_SETTING, params![key, value]).map(|_| ()),
            Op::GetSetting { key, reply } => {
                let v = c
                    .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional();
                match v {
                    Ok(v) => {
                        let _ = reply.send(Ok(v));
                        Ok(())
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e.to_string()));
                        Err(e)
                    }
                }
            }
            Op::PutSettingSynced { key, value, reply } => {
                // FULL syncs the write-ahead log at the commit; NORMAL leaves that for later.
                let r = c
                    .execute_batch("PRAGMA synchronous = FULL")
                    .and_then(|()| c.execute(PUT_SETTING, params![key, value]))
                    .and_then(|_| c.execute_batch("PRAGMA synchronous = NORMAL"));
                let _ = reply.send(r.as_ref().map(|_| ()).map_err(|e| e.to_string()));
                r
            }
            Op::Close { reply } => {
                if let Err((_, e)) = c.close() {
                    error!(error = %e, "the database did not close cleanly");
                }
                let _ = reply.send(());
                return;
            }
            Op::Backup { path, reply } => {
                let _ = std::fs::remove_file(&path);
                let r = c
                    .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
                    .map(|_| ());
                let _ = reply.send(r.as_ref().map(|_| ()).map_err(|e| e.to_string()));
                r
            }
        };
        if let Err(e) = r {
            error!(error = %e, "storage failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_waits_for_every_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zwsm.sqlite");
        let s = Store::open(&path).unwrap();
        // Another program holds the database for longer than any fixed pause.
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        for n in 0..QUEUE as u16 {
            s.put_node(1, n, "{}".into());
        }
        let release = std::thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(1200));
            other.execute_batch("COMMIT").unwrap();
        });
        s.close().await;
        release.join().unwrap();
        let c = Connection::open(&path).unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM nodes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, QUEUE as i64);
    }

    #[tokio::test]
    async fn nodes_and_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("zwsm.sqlite")).unwrap();
        s.put_node(1, 2, "{\"id\":2}".into());
        s.put_node(1, 3, "{\"id\":3}".into());
        s.put_node(9, 2, "{\"id\":2,\"other\":true}".into());
        s.delete_node(1, 3);
        assert_eq!(s.load_nodes(1).await, vec!["{\"id\":2}".to_string()]);
        s.put_setting("keys", "abc".into());
        assert_eq!(s.setting("keys").await.as_deref(), Some("abc"));
        assert_eq!(s.setting("none").await, None);
        s.delete_setting("keys");
        assert_eq!(s.setting("keys").await, None);
        s.delete_home(9);
        assert!(s.load_nodes(9).await.is_empty());
        let copy = dir.path().join("copy.sqlite");
        s.backup(copy.clone()).await.unwrap();
        assert!(copy.exists());
    }
}
