//! Durable local state: swaps, listings, history, processed-message ids.
//!
//! One SQLite file in WAL mode with `synchronous=FULL`, so a state transition
//! that returned `Ok` survives a crash or power loss. Records are stored as
//! JSON documents with a few indexed columns. No secret key material is ever
//! written here (see `keys.rs`); the file is still private, since it reveals
//! what was bought and sold.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::{Error, Result};

/// A JSON document kept in the store.
pub trait Record: Serialize + DeserializeOwned {
    const COLLECTION: &'static str;
    fn id(&self) -> &str;
    /// Secondary lookup key (the payment hash for swaps).
    fn index_key(&self) -> Option<String> {
        None
    }
    /// Whether the engine still has work to do on this record.
    fn is_active(&self) -> bool;
    fn created_at(&self) -> u64;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    pub at: u64,
    pub message: String,
}

pub struct Store {
    conn: Mutex<Connection>,
}

const SCHEMA_VERSION: i64 = 1;

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS docs (
                 collection TEXT NOT NULL,
                 id TEXT NOT NULL,
                 idx TEXT,
                 active INTEGER NOT NULL,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 data TEXT NOT NULL,
                 PRIMARY KEY (collection, id)
             );
             CREATE INDEX IF NOT EXISTS docs_idx ON docs (collection, idx);
             CREATE TABLE IF NOT EXISTS history (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 ref_id TEXT NOT NULL,
                 at INTEGER NOT NULL,
                 message TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS history_ref ON history (ref_id, seq);
             CREATE TABLE IF NOT EXISTS seen_events (event_id TEXT PRIMARY KEY, at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let version: Option<String> =
            conn.query_row("SELECT value FROM meta WHERE key = ?1", params!["schema"], |r| r.get(0)).optional()?;
        match version.as_deref().map(str::parse::<i64>) {
            None => {
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                    params!["schema", SCHEMA_VERSION.to_string()],
                )?;
            }
            Some(Ok(v)) if v == SCHEMA_VERSION => {}
            Some(_) => {
                return Err(Error::Storage(
                    "the database was written by a different version of this application".into(),
                ))
            }
        }
        Ok(Store { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Insert or replace a record. `now` becomes its update time.
    pub fn save<T: Record>(&self, record: &T, now: u64) -> Result<()> {
        let data = serde_json::to_string(record)?;
        self.conn().execute(
            "INSERT INTO docs (collection, id, idx, active, created_at, updated_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (collection, id) DO UPDATE SET
                 idx = excluded.idx, active = excluded.active, updated_at = excluded.updated_at, data = excluded.data",
            params![
                T::COLLECTION,
                record.id(),
                record.index_key(),
                record.is_active() as i64,
                record.created_at() as i64,
                now as i64,
                data
            ],
        )?;
        Ok(())
    }

    pub fn load<T: Record>(&self, id: &str) -> Result<Option<T>> {
        let data: Option<String> = self
            .conn()
            .query_row("SELECT data FROM docs WHERE collection = ?1 AND id = ?2", params![T::COLLECTION, id], |r| r.get(0))
            .optional()?;
        data.map(|d| serde_json::from_str(&d).map_err(Error::from)).transpose()
    }

    pub fn require<T: Record>(&self, id: &str) -> Result<T> {
        self.load(id)?.ok_or_else(|| Error::NotFound(format!("{} {id}", T::COLLECTION)))
    }

    fn query_docs<T: Record>(&self, clause: &str, arg: Option<&str>) -> Result<Vec<T>> {
        let conn = self.conn();
        let sql = format!("SELECT data FROM docs WHERE collection = ?1 {clause} ORDER BY created_at DESC, id");
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<String> = match arg {
            Some(a) => stmt.query_map(params![T::COLLECTION, a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?,
            None => stmt.query_map(params![T::COLLECTION], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?,
        };
        rows.iter().map(|d| serde_json::from_str(d).map_err(Error::from)).collect()
    }

    /// All records of a type, newest first.
    pub fn list<T: Record>(&self) -> Result<Vec<T>> {
        self.query_docs("", None)
    }

    /// Records the engine still needs to drive.
    pub fn list_active<T: Record>(&self) -> Result<Vec<T>> {
        self.query_docs("AND active = 1", None)
    }

    pub fn find_by_index<T: Record>(&self, key: &str) -> Result<Vec<T>> {
        self.query_docs("AND idx = ?2", Some(key))
    }

    pub fn append_history(&self, ref_id: &str, at: u64, message: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO history (ref_id, at, message) VALUES (?1, ?2, ?3)",
            params![ref_id, at as i64, message],
        )?;
        Ok(())
    }

    pub fn history(&self, ref_id: &str) -> Result<Vec<HistoryEntry>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT at, message FROM history WHERE ref_id = ?1 ORDER BY seq")?;
        let rows = stmt
            .query_map(params![ref_id], |r| Ok(HistoryEntry { at: r.get::<_, i64>(0)? as u64, message: r.get(1)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Record that a message id has been processed. Returns `false` if it was
    /// already recorded, which is how replays and relay duplicates are dropped
    /// across restarts.
    pub fn mark_seen(&self, event_id: &str, at: u64) -> Result<bool> {
        let changed = self
            .conn()
            .execute("INSERT OR IGNORE INTO seen_events (event_id, at) VALUES (?1, ?2)", params![event_id, at as i64])?;
        Ok(changed == 1)
    }

    pub fn prune_seen(&self, older_than: u64) -> Result<usize> {
        Ok(self.conn().execute("DELETE FROM seen_events WHERE at < ?1", params![older_than as i64])?)
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Copy the database to `dest` using SQLite's online backup.
    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        let conn = self.conn();
        let mut target = Connection::open(dest)?;
        let backup = rusqlite::backup::Backup::new(&conn, &mut target)?;
        backup.run_to_completion(64, std::time::Duration::from_millis(5), None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Doc {
        id: String,
        hash: String,
        done: bool,
        created: u64,
        note: String,
    }

    impl Record for Doc {
        const COLLECTION: &'static str = "doc";
        fn id(&self) -> &str {
            &self.id
        }
        fn index_key(&self) -> Option<String> {
            Some(self.hash.clone())
        }
        fn is_active(&self) -> bool {
            !self.done
        }
        fn created_at(&self) -> u64 {
            self.created
        }
    }

    fn doc(id: &str, created: u64) -> Doc {
        Doc { id: id.into(), hash: format!("h-{id}"), done: false, created, note: String::new() }
    }

    #[test]
    fn save_load_update_list() {
        let s = Store::open_in_memory().unwrap();
        s.save(&doc("a", 10), 10).unwrap();
        s.save(&doc("b", 20), 20).unwrap();
        assert_eq!(s.load::<Doc>("a").unwrap().unwrap(), doc("a", 10));
        assert!(s.load::<Doc>("zzz").unwrap().is_none());
        assert!(matches!(s.require::<Doc>("zzz"), Err(Error::NotFound(_))));

        let mut a = doc("a", 10);
        a.done = true;
        a.note = "finished".into();
        s.save(&a, 30).unwrap();
        assert_eq!(s.load::<Doc>("a").unwrap().unwrap().note, "finished");

        let all: Vec<Doc> = s.list().unwrap();
        assert_eq!(all.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        let active: Vec<Doc> = s.list_active().unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "b");
        assert_eq!(s.find_by_index::<Doc>("h-b").unwrap().len(), 1);
        assert!(s.find_by_index::<Doc>("nope").unwrap().is_empty());
    }

    #[test]
    fn history_and_seen_events() {
        let s = Store::open_in_memory().unwrap();
        s.append_history("swap1", 1, "first").unwrap();
        s.append_history("swap1", 2, "second").unwrap();
        s.append_history("swap2", 3, "other").unwrap();
        let h = s.history("swap1").unwrap();
        assert_eq!(h.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(), ["first", "second"]);

        assert!(s.mark_seen("ev1", 100).unwrap());
        assert!(!s.mark_seen("ev1", 200).unwrap());
        assert!(s.mark_seen("ev2", 300).unwrap());
        assert_eq!(s.prune_seen(250).unwrap(), 1);
        assert!(s.mark_seen("ev1", 400).unwrap());
    }

    #[test]
    fn survives_reopen_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        {
            let s = Store::open(&path).unwrap();
            s.save(&doc("a", 1), 1).unwrap();
            s.kv_set("k", "v1").unwrap();
            s.kv_set("k", "v2").unwrap();
            s.mark_seen("ev", 1).unwrap();
            let backup = dir.path().join("backup.db");
            s.backup_to(&backup).unwrap();
            let b = Store::open(&backup).unwrap();
            assert!(b.load::<Doc>("a").unwrap().is_some());
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.load::<Doc>("a").unwrap().unwrap(), doc("a", 1));
        assert_eq!(s.kv_get("k").unwrap().as_deref(), Some("v2"));
        assert_eq!(s.kv_get("missing").unwrap(), None);
        assert!(!s.mark_seen("ev", 2).unwrap());
    }
}
