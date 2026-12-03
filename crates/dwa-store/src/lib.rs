//! SQLite implementation of [`dwa_core::store::Store`].
//!
//! Every operation that checks before it writes runs in one `IMMEDIATE` transaction, so two
//! processes (the TUI and an agent's command, say) can't both start a session.

use dwa_core::model::*;
use dwa_core::store::{Claim, Store};
use dwa_core::time::Ts;
use dwa_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use std::path::Path;

const SCHEMA: &str = r#"
CREATE TABLE work_session (
    id          INTEGER PRIMARY KEY,
    domain      TEXT NOT NULL,
    project     TEXT,
    task        TEXT,
    goal        TEXT NOT NULL,
    expectation TEXT NOT NULL,
    result      TEXT,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX work_session_started ON work_session(started_at);
CREATE TABLE work_unit (
    id          INTEGER PRIMARY KEY,
    session_id  INTEGER NOT NULL REFERENCES work_session(id),
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    alerted     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX work_unit_started ON work_unit(started_at);
CREATE TABLE target (
    domain      TEXT PRIMARY KEY,
    target      INTEGER NOT NULL
);
CREATE TABLE setting (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
"#;

/// `PRAGMA application_id` of a dwa database ("dwa1"); older databases have none and are wiped.
const APP_ID: i64 = 0x6477_6131;

pub struct SqliteStore {
    conn: Connection,
}

trait Q<T> {
    fn q(self) -> Result<T>;
}
impl<T> Q<T> for rusqlite::Result<T> {
    fn q(self) -> Result<T> {
        self.map_err(|e| Error::Storage(e.to_string()))
    }
}

const SESSION_COLS: &str = "id, domain, project, task, goal, expectation, result, started_at, ended_at";
const UNIT_COLS: &str = "id, session_id, started_at, ended_at";

fn session_row(r: &Row) -> rusqlite::Result<WorkSession> {
    Ok(WorkSession {
        id: r.get(0)?,
        domain: r.get(1)?,
        project: r.get(2)?,
        task: r.get(3)?,
        goal: r.get(4)?,
        expectation: r.get(5)?,
        result: r.get(6)?,
        started_at: r.get(7)?,
        ended_at: r.get(8)?,
    })
}

fn unit_row(r: &Row) -> rusqlite::Result<Unit> {
    Ok(Unit { id: r.get(0)?, session_id: r.get(1)?, started_at: r.get(2)?, ended_at: r.get(3)? })
}

fn active(conn: &Connection) -> Result<Option<WorkSession>> {
    conn.query_row(&format!("SELECT {SESSION_COLS} FROM work_session WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1"), [], session_row)
        .optional()
        .q()
}

fn running(conn: &Connection) -> Result<Option<Unit>> {
    conn.query_row(&format!("SELECT {UNIT_COLS} FROM work_unit WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1"), [], unit_row).optional().q()
}

fn session_by_id(conn: &Connection, id: Id) -> Result<WorkSession> {
    conn.query_row(&format!("SELECT {SESSION_COLS} FROM work_session WHERE id = ?1"), [id], session_row).q()
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| Error::Storage(format!("can't create {}: {e}", dir.display())))?;
        }
        Self::init(Connection::open(path).q()?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().q()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5)).q()?;
        // WAL lets the TUI, `dwa status` and other panes read while one writes.
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).q()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;").q()?;
        let id: i64 = conn.query_row("PRAGMA application_id", [], |r| r.get(0)).q()?;
        if id != APP_ID {
            // A new file, or one from before work sessions: start from the current schema.
            let tables: Vec<String> = {
                let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").q()?;
                let rows = st.query_map([], |r| r.get(0)).q()?;
                rows.collect::<rusqlite::Result<_>>().q()?
            };
            conn.execute_batch("PRAGMA foreign_keys = OFF;").q()?;
            let tx = conn.unchecked_transaction().q()?;
            for t in tables {
                tx.execute_batch(&format!("DROP TABLE \"{}\";", t.replace('"', "\"\""))).q()?;
            }
            tx.execute_batch(SCHEMA).q()?;
            tx.pragma_update(None, "application_id", APP_ID).q()?;
            tx.pragma_update(None, "user_version", 1).q()?;
            tx.commit().q()?;
            conn.execute_batch("PRAGMA foreign_keys = ON;").q()?;
        }
        Ok(SqliteStore { conn })
    }

    /// Runs `f` in an `IMMEDIATE` transaction: it holds the write lock from the start, so
    /// what `f` reads is still true when it writes.
    fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate).q()?;
        let out = f(&tx)?;
        tx.commit().q()?;
        Ok(out)
    }
}

impl Store for SqliteStore {
    fn start_session(&self, s: &NewSession, at: Ts) -> Result<Claim<WorkSession>> {
        self.write(|c| {
            if let Some(busy) = active(c)? {
                return Ok(Claim::Busy(busy));
            }
            c.execute(
                "INSERT INTO work_session (domain, project, task, goal, expectation, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![s.domain, s.project, s.task, s.goal, s.expectation, at],
            )
            .q()?;
            let id = c.last_insert_rowid();
            c.execute("INSERT INTO work_unit (session_id, started_at) VALUES (?1, ?2)", params![id, at]).q()?;
            Ok(Claim::Done(session_by_id(c, id)?))
        })
    }

    fn active_session(&self) -> Result<Option<WorkSession>> {
        active(&self.conn)
    }

    fn units(&self, session_id: Id) -> Result<Vec<Unit>> {
        let mut st = self.conn.prepare(&format!("SELECT {UNIT_COLS} FROM work_unit WHERE session_id = ?1 ORDER BY started_at, id")).q()?;
        let rows = st.query_map([session_id], unit_row).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn start_unit(&self, at: Ts) -> Result<Claim<Unit>> {
        self.write(|c| {
            let Some(s) = active(c)? else { return Ok(Claim::Idle) };
            if running(c)?.is_some() {
                return Ok(Claim::Busy(s));
            }
            c.execute("INSERT INTO work_unit (session_id, started_at) VALUES (?1, ?2)", params![s.id, at]).q()?;
            Ok(Claim::Done(Unit { id: c.last_insert_rowid(), session_id: s.id, started_at: at, ended_at: None }))
        })
    }

    fn end_unit(&self, at: Ts) -> Result<Option<Unit>> {
        self.write(|c| {
            let Some(mut u) = running(c)? else { return Ok(None) };
            c.execute("UPDATE work_unit SET ended_at = ?1 WHERE id = ?2", params![at, u.id]).q()?;
            u.ended_at = Some(at);
            Ok(Some(u))
        })
    }

    fn end_session(&self, at: Ts, result: Option<&str>) -> Result<Option<WorkSession>> {
        self.write(|c| {
            let Some(s) = active(c)? else { return Ok(None) };
            c.execute("UPDATE work_unit SET ended_at = ?1 WHERE session_id = ?2 AND ended_at IS NULL", params![at, s.id]).q()?;
            c.execute("UPDATE work_session SET ended_at = ?1, result = COALESCE(?2, result) WHERE id = ?3", params![at, result, s.id]).q()?;
            Ok(Some(session_by_id(c, s.id)?))
        })
    }

    fn awaiting_result(&self) -> Result<Option<WorkSession>> {
        self.conn
            .query_row(
                &format!("SELECT {SESSION_COLS} FROM work_session WHERE ended_at IS NOT NULL AND result IS NULL ORDER BY ended_at DESC, id DESC LIMIT 1"),
                [],
                session_row,
            )
            .optional()
            .q()
    }

    fn add_result(&self, result: &str) -> Result<Option<WorkSession>> {
        self.write(|c| {
            let s = c
                .query_row(
                    &format!("SELECT {SESSION_COLS} FROM work_session WHERE ended_at IS NOT NULL AND result IS NULL ORDER BY ended_at DESC, id DESC LIMIT 1"),
                    [],
                    session_row,
                )
                .optional()
                .q()?;
            let Some(s) = s else { return Ok(None) };
            c.execute("UPDATE work_session SET result = ?1 WHERE id = ?2", params![result, s.id]).q()?;
            Ok(Some(session_by_id(c, s.id)?))
        })
    }

    fn sessions_started(&self, from: Ts, to: Ts) -> Result<Vec<WorkSession>> {
        let mut st = self
            .conn
            .prepare(&format!("SELECT {SESSION_COLS} FROM work_session WHERE started_at >= ?1 AND started_at < ?2 ORDER BY started_at, id"))
            .q()?;
        let rows = st.query_map([from, to], session_row).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn units_started(&self, from: Ts, to: Ts) -> Result<Vec<(Unit, WorkSession)>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT u.id, u.session_id, u.started_at, u.ended_at, \
                        s.id, s.domain, s.project, s.task, s.goal, s.expectation, s.result, s.started_at, s.ended_at \
                 FROM work_unit u JOIN work_session s ON s.id = u.session_id \
                 WHERE u.started_at >= ?1 AND u.started_at < ?2 ORDER BY u.started_at, u.id",
            )
            .q()?;
        let rows = st
            .query_map([from, to], |r| {
                let u = unit_row(r)?;
                let s = WorkSession {
                    id: r.get(4)?,
                    domain: r.get(5)?,
                    project: r.get(6)?,
                    task: r.get(7)?,
                    goal: r.get(8)?,
                    expectation: r.get(9)?,
                    result: r.get(10)?,
                    started_at: r.get(11)?,
                    ended_at: r.get(12)?,
                };
                Ok((u, s))
            })
            .q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn mark_alerted(&self, unit_id: Id) -> Result<bool> {
        Ok(self.conn.execute("UPDATE work_unit SET alerted = 1 WHERE id = ?1 AND alerted = 0", [unit_id]).q()? == 1)
    }

    fn set_target(&self, domain: &str, target: u32) -> Result<()> {
        self.conn
            .execute("INSERT INTO target (domain, target) VALUES (?1, ?2) ON CONFLICT(domain) DO UPDATE SET target = excluded.target", params![domain, target])
            .q()?;
        Ok(())
    }

    fn targets(&self) -> Result<Vec<(String, u32)>> {
        let mut st = self.conn.prepare("SELECT domain, target FROM target ORDER BY domain").q()?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0)).optional().q()
    }

    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.conn.execute(
                "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            ),
            None => self.conn.execute("DELETE FROM setting WHERE key = ?1", [key]),
        }
        .q()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::{Service, StartArgs};
    use dwa_core::time::FixedClock;
    use std::sync::Arc;

    fn args(goal: &str) -> StartArgs {
        StartArgs { goal: Some(goal.into()), expectation: Some("e".into()), ..Default::default() }
    }

    #[test]
    fn a_legacy_database_is_wiped() {
        let path = std::env::temp_dir().join(format!("dwa-legacy-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE focus_session (id INTEGER PRIMARY KEY); INSERT INTO focus_session VALUES (1); PRAGMA user_version = 2;").unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let n: i64 = s.conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'focus_session'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        assert!(s.active_session().unwrap().is_none());
        drop(s);
        // Reopening keeps what the current schema holds.
        let s = SqliteStore::open(&path).unwrap();
        s.set_setting("due-length", Some("50")).unwrap();
        drop(s);
        assert_eq!(SqliteStore::open(&path).unwrap().setting("due-length").unwrap().as_deref(), Some("50"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn two_processes_cannot_both_start() {
        let path = std::env::temp_dir().join(format!("dwa-race-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        drop(SqliteStore::open(&path).unwrap());
        let started: Vec<bool> = (0..4)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let svc = Service::new(SqliteStore::open(&path).unwrap(), Box::new(FixedClock::new(1000)));
                    svc.start(args(&format!("g{i}"))).is_ok()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert_eq!(started.iter().filter(|b| **b).count(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn one_pane_alerts_once_and_not_while_quiet() {
        let clock = Arc::new(FixedClock::new(0));
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
        svc.start(args("g")).unwrap();
        clock.set(44 * 60);
        assert!(svc.take_due_alert().unwrap().is_none());
        clock.set(46 * 60);
        svc.set_quiet(Some(10)).unwrap();
        assert!(svc.take_due_alert().unwrap().is_none(), "quiet");
        svc.set_quiet(None).unwrap();
        assert!(svc.take_due_alert().unwrap().is_some());
        assert!(svc.take_due_alert().unwrap().is_none(), "already alerted");
    }
}
