//! The databases as sync sees them: a content hash that ignores the file layout, a consistent
//! snapshot of a live (WAL, open elsewhere) database, and a restore that goes through SQLite.

use crate::State;
use anyhow::{Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, DatabaseName, OpenFlags};
use std::path::Path;
use std::time::Duration;

fn open(path: &Path) -> Result<Connection> {
    // Read-write without create: a WAL database may need its -shm, and nothing here writes.
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .with_context(|| format!("opening {}", path.display()))?;
    c.busy_timeout(Duration::from_secs(5))?;
    Ok(c)
}

/// FNV-1a: stable across builds, which `DefaultHasher` doesn't promise.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= *x as u64;
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
    /// Length first, so ("ab","c") and ("a","bc") differ.
    fn field(&mut self, tag: u8, b: &[u8]) {
        self.bytes(&[tag]);
        self.bytes(&(b.len() as u64).to_le_bytes());
        self.bytes(b);
    }
}

/// What the database holds that sync shares (schema, rows, user_version), not how its pages are laid
/// out: a snapshot, a restored copy and the live file hash the same when they hold the same data.
/// None if the file doesn't exist.
pub fn content_hash(path: &Path, state: &State) -> Result<Option<u64>> {
    hash_but(path, state.own_table, &[])
}

/// The same, for all but that the clock still runs, which changes from one moment to the next.
pub fn hash_but_moments(path: &Path, state: &State) -> Result<Option<u64>> {
    hash_but(path, state.own_table, state.moments)
}

/// All but these columns: (table, column).
fn hash_but(path: &Path, own: Option<&str>, but: &[(&str, &str)]) -> Result<Option<u64>> {
    if !path.exists() {
        return Ok(None);
    }
    let c = open(path)?;
    let mut h = Fnv::new();
    let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    h.field(b'v', &version.to_le_bytes());
    let mut tables = Vec::new();
    {
        let mut st = c.prepare(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        for row in rows {
            let (kind, name, sql) = row?;
            h.field(b's', kind.as_bytes());
            h.field(b'n', name.as_bytes());
            h.field(b'q', sql.as_bytes());
            if kind == "table" && own != Some(name.as_str()) {
                tables.push(name);
            }
        }
    }
    for t in tables {
        let quoted = format!("\"{}\"", t.replace('"', "\"\""));
        // By their keys: machines that hold the same added it in different orders.
        let mut keys: Vec<(i64, String)> = c
            .prepare(&format!("PRAGMA table_info({quoted})"))?
            .query_map([], |r| Ok((r.get(5)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        keys.retain(|k| k.0 > 0);
        keys.sort();
        let by: Vec<String> = keys.iter().map(|k| format!("\"{}\"", k.1.replace('"', "\"\""))).collect();
        let by = if by.is_empty() { "rowid".to_string() } else { by.join(", ") };
        let mut st = c.prepare(&format!("SELECT * FROM {quoted} ORDER BY {by}"))?;
        let columns: Vec<usize> = (0..st.column_count())
            .filter(|i| !st.column_name(*i).is_ok_and(|c| but.contains(&(t.as_str(), c))))
            .collect();
        let mut rows = st.query([])?;
        h.field(b't', t.as_bytes());
        while let Some(r) = rows.next()? {
            h.bytes(b"r");
            for &i in &columns {
                match r.get_ref(i)? {
                    ValueRef::Null => h.field(b'0', &[]),
                    ValueRef::Integer(v) => h.field(b'i', &v.to_le_bytes()),
                    ValueRef::Real(v) => h.field(b'f', &v.to_bits().to_le_bytes()),
                    ValueRef::Text(v) => h.field(b'x', v),
                    ValueRef::Blob(v) => h.field(b'b', v),
                }
            }
        }
    }
    Ok(Some(h.0))
}

fn has_own(c: &Connection, own: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = ?1)", [own], |r| r.get(0))?)
}

/// Removes the own-table rows of other machines, which an older version brought in.
pub fn drop_others(live: &Path, own: Option<&str>, machine: &str) -> Result<()> {
    let Some(own) = own else { return Ok(()) };
    if !live.exists() {
        return Ok(());
    }
    let c = open(live)?;
    if has_own(&c, own)? && c.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {own} WHERE machine <> ?1)"), [machine], |r| r.get(0))? {
        c.execute(&format!("DELETE FROM {own} WHERE machine <> ?1"), [machine])?;
    }
    Ok(())
}

/// `snapshot` without the own table, for the repo.
pub fn snapshot_to_send(live: &Path, out: &Path, own: Option<&str>) -> Result<()> {
    snapshot(live, out)?;
    let Some(own) = own else { return Ok(()) };
    let c = Connection::open(out)?;
    if has_own(&c, own)? {
        // The file is made anew, so that none stays in its free pages.
        c.execute_batch(&format!("DELETE FROM {own}; VACUUM;"))?;
    }
    Ok(())
}

/// A consistent copy of `live` (open in other processes, in WAL mode) as one plain file at `out`.
pub fn snapshot(live: &Path, out: &Path) -> Result<()> {
    let tmp = out.with_extension("db-snapshot");
    let _ = std::fs::remove_file(&tmp);
    let c = open(live)?;
    c.execute("VACUUM INTO ?1", [tmp.to_string_lossy()]).with_context(|| format!("copying {}", live.display()))?;
    drop(c);
    {
        // No -wal next to it in the mirror: a rollback journal is gone when the file is closed.
        let s = Connection::open(&tmp)?;
        let _: String = s.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
    }
    std::fs::rename(&tmp, out).with_context(|| format!("writing {}", out.display()))?;
    Ok(())
}

/// Replaces the data in `live` with `from`'s, through SQLite (its -wal stays coherent), but for the
/// own table, which stays.
/// The caller makes sure nothing else has `live` open.
pub fn restore(live: &Path, from: &Path, own: Option<&str>) -> Result<()> {
    let mut c = Connection::open(live).with_context(|| format!("opening {}", live.display()))?;
    c.busy_timeout(Duration::from_secs(5))?;
    let kept = own.map(|o| has_own(&c, o)).transpose()?.unwrap_or(false);
    if let (Some(o), true) = (own, kept) {
        c.execute_batch(&format!("CREATE TEMP TABLE kept AS SELECT * FROM main.{o}"))?;
    }
    c.restore(DatabaseName::Main, from, None::<fn(rusqlite::backup::Progress)>)
        .with_context(|| format!("replacing {}", live.display()))?;
    if let Some(o) = own {
        if has_own(&c, o)? {
            c.execute_batch(&format!("DELETE FROM main.{o}"))?;
            if kept {
                c.execute_batch(&format!("INSERT INTO main.{o} SELECT * FROM temp.kept"))?;
            }
        }
    }
    let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    Ok(())
}

/// Whether the database at `path` holds any record of this format that sync shares.
pub fn has_records(path: &Path, state: &State) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let c = open(path)?;
    for table in state.record_tables {
        let there = |sql: &str| c.query_row(sql, [], |r| r.get::<_, bool>(0));
        if there(&format!("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '{table}')"))?
            && there(&format!("SELECT EXISTS(SELECT 1 FROM {table})"))?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dwa-syncdb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn same_data_same_hash_whatever_the_layout() {
        let state = State { version: 3, first: 3, own_table: Some("agent"), moments: &[], record_tables: &["run"], open: |_| Ok(()) };
        let d = scratch("hash");
        let live = d.join("live.db");
        let c = Connection::open(&live).unwrap();
        let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).unwrap();
        c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT); PRAGMA user_version = 3;").unwrap();
        for i in 0..200 {
            c.execute("INSERT INTO t (v) VALUES (?1)", [format!("row {i}")]).unwrap();
        }
        c.execute("DELETE FROM t WHERE id % 3 = 0", []).unwrap();
        // Still open, with the changes in the -wal: the snapshot must see them.
        let snap = d.join("snap.db");
        snapshot(&live, &snap).unwrap();
        assert!(!d.join("snap.db-wal").exists());
        let h = content_hash(&live, &state).unwrap().unwrap();
        assert_eq!(content_hash(&snap, &state).unwrap(), Some(h));

        let copy = d.join("copy.db");
        restore(&copy, &snap, state.own_table).unwrap();
        assert_eq!(content_hash(&copy, &state).unwrap(), Some(h));

        c.execute("UPDATE t SET v = 'changed' WHERE id = 1", []).unwrap();
        assert_ne!(content_hash(&live, &state).unwrap(), Some(h));
        assert_eq!(content_hash(&d.join("missing.db"), &state).unwrap(), None);
        assert!(!has_records(&live, &state).unwrap());
        c.execute_batch("CREATE TABLE run (id TEXT); INSERT INTO run VALUES ('a');").unwrap();
        assert!(has_records(&live, &state).unwrap());
        drop(c);
        let _ = std::fs::remove_dir_all(d);
    }
}
