//! SQLite implementation of [`dwa_core::store::Store`].
//!
//! Every operation that checks before it writes runs in one `IMMEDIATE` transaction, so two
//! processes (the TUI and an agent's command, say) can't both start a focus session.

use dwa_core::model::*;
use dwa_core::store::{Claim, Extended, Pausing, Store};
use dwa_core::time::Ts;
use dwa_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use std::path::Path;

mod revert;

/// The current schema, for a new file.
const SCHEMA: &str = r#"
CREATE TABLE session (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL,
    parent      INTEGER,
    domain      TEXT,
    project     TEXT,
    task        TEXT,
    folder      TEXT,
    branch      TEXT,
    agent_session TEXT,
    goal        TEXT NOT NULL,
    result      TEXT,
    result_at   INTEGER,
    cancelled   INTEGER NOT NULL DEFAULT 0,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX session_started ON session(started_at);
CREATE TABLE unit (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    alerted     INTEGER NOT NULL DEFAULT 0,
    extension   INTEGER NOT NULL DEFAULT 0,
    break_extension INTEGER NOT NULL DEFAULT 0,
    extended    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX unit_started ON unit(started_at);
CREATE TABLE pause (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX pause_started ON pause(started_at);
CREATE TABLE agent_session (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    folder      TEXT,
    state       TEXT NOT NULL,
    since       INTEGER NOT NULL,
    machine     TEXT
);
CREATE TABLE target (
    domain      TEXT PRIMARY KEY,
    target      INTEGER NOT NULL
);
CREATE TABLE setting (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
CREATE TABLE project (
    name        TEXT PRIMARY KEY,
    domain      TEXT NOT NULL
);
CREATE TABLE strategy (
    domain      TEXT PRIMARY KEY,
    strategy    TEXT NOT NULL
);
CREATE TABLE day_target (
    domain      TEXT NOT NULL,
    day         TEXT NOT NULL,
    target      INTEGER NOT NULL,
    PRIMARY KEY (domain, day)
);
"#;

/// `PRAGMA application_id` of a dwa database ("dwa1"); older databases have none and are wiped.
const APP_ID: i64 = 0x6477_6131;
/// `PRAGMA user_version` of the current schema.
pub const VERSION: i64 = 7;

/// The tables version 2 added: projects in domains, strategies, a day's own target.
const ADDED_V2: &str = r#"
CREATE TABLE project (
    name        TEXT PRIMARY KEY,
    domain      TEXT NOT NULL
);
CREATE TABLE strategy (
    domain      TEXT PRIMARY KEY,
    strategy    TEXT NOT NULL
);
CREATE TABLE day_target (
    domain      TEXT NOT NULL,
    day         TEXT NOT NULL,
    target      INTEGER NOT NULL,
    PRIMARY KEY (domain, day)
);
"#;

/// Version 1 to 2: a work session's domain may be none, so the column loses NOT NULL
/// (SQLite rebuilds the table for that), and the version 2 tables.
const MIGRATE_V1: &str = r#"
CREATE TABLE work_session_v2 (
    id          INTEGER PRIMARY KEY,
    domain      TEXT,
    project     TEXT,
    task        TEXT,
    goal        TEXT NOT NULL,
    expectation TEXT NOT NULL,
    result      TEXT,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
INSERT INTO work_session_v2 SELECT id, domain, project, task, goal, expectation, result, started_at, ended_at FROM work_session;
DROP TABLE work_session;
ALTER TABLE work_session_v2 RENAME TO work_session;
CREATE INDEX work_session_started ON work_session(started_at);
"#;

/// Version 2 to 3: the extension of each unit and of the pause after it (a break since version 5).
const MIGRATE_V2: &str = r#"
ALTER TABLE work_unit ADD COLUMN extension INTEGER NOT NULL DEFAULT 0;
ALTER TABLE work_unit ADD COLUMN pause_extension INTEGER NOT NULL DEFAULT 0;
ALTER TABLE work_unit ADD COLUMN extended INTEGER NOT NULL DEFAULT 0;
"#;

/// Version 3 to 4: work sessions become focus sessions, numbered in the order they started
/// (@session/session-id-next); goal and expectation become one goal, `<goal> (expected:
/// <expectation>)`, so no expectation is lost; a result recorded before counts from the
/// session's end. Units no longer name a session: each moment belongs to the focus session
/// active then, which for every unit so far is the session it was recorded in.
const MIGRATE_V3: &str = r#"
CREATE TABLE session (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL,
    parent      INTEGER,
    domain      TEXT,
    project     TEXT,
    task        TEXT,
    folder      TEXT,
    branch      TEXT,
    agent_session TEXT,
    goal        TEXT NOT NULL,
    result      TEXT,
    result_at   INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
INSERT INTO session (id, kind, domain, project, task, goal, result, result_at, started_at, ended_at)
SELECT ROW_NUMBER() OVER (ORDER BY started_at, id), 'focus', domain, project, task,
       CASE WHEN trim(expectation) = '' THEN goal ELSE goal || ' (expected: ' || expectation || ')' END,
       result, CASE WHEN result IS NULL THEN NULL ELSE ended_at END, started_at, ended_at
FROM work_session;
CREATE INDEX session_started ON session(started_at);
CREATE TABLE unit (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    alerted     INTEGER NOT NULL DEFAULT 0,
    extension   INTEGER NOT NULL DEFAULT 0,
    pause_extension INTEGER NOT NULL DEFAULT 0,
    extended    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO unit (id, started_at, ended_at, alerted, extension, pause_extension, extended)
SELECT id, started_at, ended_at, alerted, extension, pause_extension, extended FROM work_unit;
CREATE INDEX unit_started ON unit(started_at);
DROP TABLE work_unit;
DROP TABLE work_session;
CREATE TABLE agent_session (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    folder      TEXT,
    state       TEXT NOT NULL,
    since       INTEGER NOT NULL
);
"#;

/// Version 4 to 5: the rest between units, a pause until now, is a break, and a pause stops the
/// clock of a unit or a break (@session/pause). The extensions recorded for pauses become those
/// of breaks, and a `pause-length` set becomes `break-length`, which is then the only setting of it.
const MIGRATE_V4: &str = r#"
ALTER TABLE unit RENAME COLUMN pause_extension TO break_extension;
CREATE TABLE pause (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX pause_started ON pause(started_at);
UPDATE OR IGNORE setting SET key = 'break-length' WHERE key = 'pause-length';
DELETE FROM setting WHERE key = 'pause-length';
"#;

/// Version 5 to 6: a session may be cancelled (@session/cancelled-session).
const MIGRATE_V5: &str = "ALTER TABLE session ADD COLUMN cancelled INTEGER NOT NULL DEFAULT 0;";

/// Version 6 to 7: an agent session records the machine it runs on (@workspace/agent-record-kind);
/// those recorded before have none, and count as this machine's.
const MIGRATE_V6: &str = "ALTER TABLE agent_session ADD COLUMN machine TEXT;";

/// The columns that hold a session id, so that a sync giving a session another id
/// (@sync/merge-ids) moves what refers to it: (table, column).
pub const SESSION_ID_REFS: &[(&str, &str)] = &[("session", "parent")];

/// For a merge of two machines' states (@sync/merge-one): at most one focus session active, one
/// unit running and one pause lasting; of several, each but the one that started last ends when
/// the next of them started. Returns how many it ended.
pub fn one_at_a_time(c: &Connection) -> rusqlite::Result<usize> {
    let mut ended = 0;
    for (table, open) in [("session", "kind = 'focus' AND ended_at IS NULL"), ("unit", "ended_at IS NULL"), ("pause", "ended_at IS NULL")] {
        let open: Vec<(i64, i64)> = {
            let mut st = c.prepare(&format!("SELECT id, started_at FROM {table} WHERE {open} ORDER BY started_at, id"))?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for w in open.windows(2) {
            c.execute(&format!("UPDATE {table} SET ended_at = ?1 WHERE id = ?2"), params![w[1].1, w[0].0])?;
            ended += 1;
        }
    }
    Ok(ended)
}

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

const SESSION_COLS: &str =
    "id, kind, parent, domain, project, task, folder, branch, agent_session, goal, result, result_at, started_at, ended_at, cancelled";
const UNIT_COLS: &str = "id, started_at, ended_at, extension, break_extension, extended";
const PAUSE_COLS: &str = "id, started_at, ended_at";

fn session_row(r: &Row) -> rusqlite::Result<Session> {
    let kind: String = r.get(1)?;
    Ok(Session {
        id: r.get(0)?,
        kind: Kind::parse(&kind).unwrap_or(Kind::Focus),
        parent: r.get(2)?,
        domain: r.get(3)?,
        project: r.get(4)?,
        task: r.get(5)?,
        folder: r.get(6)?,
        branch: r.get(7)?,
        agent_session: r.get(8)?,
        goal: r.get(9)?,
        result: r.get(10)?,
        result_at: r.get(11)?,
        started_at: r.get(12)?,
        ended_at: r.get(13)?,
        cancelled: r.get(14)?,
    })
}

fn unit_row(r: &Row) -> rusqlite::Result<Unit> {
    Ok(Unit {
        id: r.get(0)?,
        started_at: r.get(1)?,
        ended_at: r.get(2)?,
        extension: r.get(3)?,
        break_extension: r.get(4)?,
        extended: r.get(5)?,
    })
}

fn pause_row(r: &Row) -> rusqlite::Result<Pause> {
    Ok(Pause { id: r.get(0)?, started_at: r.get(1)?, ended_at: r.get(2)? })
}

fn agent_row(r: &Row) -> rusqlite::Result<AgentSession> {
    let state: String = r.get(3)?;
    Ok(AgentSession {
        id: r.get(0)?,
        kind: r.get(1)?,
        folder: r.get(2)?,
        state: AgentState::parse(&state).unwrap_or(AgentState::Closed),
        since: r.get(4)?,
        machine: r.get(5)?,
    })
}

fn sessions(conn: &Connection, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Session>> {
    let mut st = conn.prepare(&format!("SELECT {SESSION_COLS} FROM session {filter}")).q()?;
    let rows = st.query_map(p, session_row).q()?;
    rows.collect::<rusqlite::Result<_>>().q()
}

fn units(conn: &Connection, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Unit>> {
    let mut st = conn.prepare(&format!("SELECT {UNIT_COLS} FROM unit {filter}")).q()?;
    let rows = st.query_map(p, unit_row).q()?;
    rows.collect::<rusqlite::Result<_>>().q()
}

fn pauses(conn: &Connection, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Pause>> {
    let mut st = conn.prepare(&format!("SELECT {PAUSE_COLS} FROM pause {filter}")).q()?;
    let rows = st.query_map(p, pause_row).q()?;
    rows.collect::<rusqlite::Result<_>>().q()
}

fn lasting(conn: &Connection) -> Result<Option<Pause>> {
    Ok(pauses(conn, "WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1", [])?.pop())
}

/// Ends the pause that lasts, when one does: the unit or the break it pauses ends
/// (@session/pause-end), or the person resumes (@session/pause-resume).
fn end_pause(conn: &Connection, at: Ts) -> Result<Option<Pause>> {
    let Some(mut p) = lasting(conn)? else { return Ok(None) };
    conn.execute("UPDATE pause SET ended_at = ?1 WHERE ended_at IS NULL", [at]).q()?;
    p.ended_at = Some(at);
    Ok(Some(p))
}

fn active_focus(conn: &Connection) -> Result<Option<Session>> {
    Ok(sessions(conn, "WHERE kind = 'focus' AND ended_at IS NULL ORDER BY id DESC LIMIT 1", [])?.pop())
}

fn running(conn: &Connection) -> Result<Option<Unit>> {
    Ok(units(conn, "WHERE ended_at IS NULL ORDER BY id DESC LIMIT 1", [])?.pop())
}

fn last_ended(conn: &Connection) -> Result<Option<Unit>> {
    Ok(units(conn, "WHERE ended_at IS NOT NULL ORDER BY ended_at DESC, id DESC LIMIT 1", [])?.pop())
}

fn session_by_id(conn: &Connection, id: Id) -> Result<Option<Session>> {
    Ok(sessions(conn, "WHERE id = ?1", [id])?.pop())
}

/// Ends session `id` at `at` with `result` (keeping one it has), when it is active, as a
/// cancelled session when `cancelled`.
fn end(conn: &Connection, id: Id, at: Ts, result: Option<&str>, cancelled: bool) -> Result<bool> {
    let n = conn
        .execute(
            "UPDATE session SET ended_at = ?1, result = COALESCE(?2, result), cancelled = ?4, \
             result_at = CASE WHEN ?2 IS NULL THEN result_at ELSE ?1 END WHERE id = ?3 AND ended_at IS NULL",
            params![at, result, id, cancelled],
        )
        .q()?;
    Ok(n == 1)
}

/// `dwa edit <id> --reopen` (@session/reopen, @session/reopen-fail): `s` active again, without
/// its end, its result and its being cancelled.
fn reopen(c: &Connection, s: &Session) -> Result<()> {
    let Some(ended) = s.ended_at else { return Err(Error::invalid(format!("session {} is active", s.id))) };
    if s.kind == Kind::Focus {
        if let Some(f) = active_focus(c)? {
            return Err(Error::invalid(format!("a focus session is active: {} (session {})", f.goal, f.id)));
        }
        if let Some(later) = sessions(c, "WHERE kind = 'focus' AND id <> ?1 AND started_at >= ?2 ORDER BY started_at LIMIT 1", params![s.id, ended])?.pop() {
            return Err(Error::invalid(format!(
                "session {} started after session {} ended: take it up with `dwa start --parent {}`",
                later.id, s.id, s.id
            )));
        }
    }
    c.execute("UPDATE session SET ended_at = NULL, result = NULL, result_at = NULL, cancelled = 0 WHERE id = ?1", [s.id]).q()?;
    Ok(())
}

/// `dwa edit <id>` with fields to change (@session/edit, @session/edit-result): what only the
/// stored sessions can fail (@session/edit-fail) fails here.
fn change(c: &Connection, s: &Session, e: &SessionEdit, at: Ts) -> Result<()> {
    if s.is_active() && e.result.is_some() {
        return Err(Error::invalid(format!("session {} is active: `dwa end --session {} --result ...` ends it with one", s.id, s.id)));
    }
    if s.is_active() && e.end.is_some() {
        return Err(Error::invalid(format!("session {} is active: it has no end to change", s.id)));
    }
    let start = e.start.unwrap_or(s.started_at);
    let end = e.end.or(s.ended_at);
    if start > at || end.is_some_and(|x| x > at) {
        return Err(Error::invalid("a session can't start or end after the present"));
    }
    if end.is_some_and(|x| start >= x) {
        return Err(Error::invalid("a session must start before it ends"));
    }
    if s.kind == Kind::Focus {
        // Half-open spans: one may end at the moment the next starts (@session/move).
        let other = sessions(
            c,
            "WHERE kind = 'focus' AND id <> ?1 AND (?3 IS NULL OR started_at < ?3) AND (ended_at IS NULL OR ended_at > ?2) ORDER BY started_at LIMIT 1",
            params![s.id, start, end],
        )?
        .pop();
        if let Some(o) = other {
            return Err(Error::invalid(format!("session {} would be active at the same time as focus session {} ({})", s.id, o.id, o.goal)));
        }
    }
    let (result, result_at, cancelled) = match &e.result {
        // A result it had keeps the moment it was recorded (@domain/bu-count).
        Some(r) => (Some(r.clone()), Some(s.result_at.filter(|_| s.result.is_some()).unwrap_or(at)), false),
        None => (s.result.clone(), s.result_at, s.cancelled),
    };
    c.execute(
        "UPDATE session SET goal = ?1, task = ?2, result = ?3, result_at = ?4, cancelled = ?5, started_at = ?6, ended_at = ?7 WHERE id = ?8",
        params![
            e.goal.as_deref().unwrap_or(&s.goal),
            e.task.clone().unwrap_or_else(|| s.task.clone()),
            result,
            result_at,
            cancelled,
            start,
            end,
            s.id
        ],
    )
    .q()?;
    Ok(())
}

/// @session/trim: each unit and pause from the first to the last of its moments at which a
/// focus session is active, or removed when it has none; @session/trim-gap: fails when one would
/// keep a moment at which none is between two at which one is. Only the units and pauses that
/// share a moment with `[lo, hi)`, the spans a focus session had and has, can change.
fn trim(c: &Connection, lo: Ts, hi: Ts) -> Result<()> {
    const OPEN: Ts = Ts::MAX;
    let mut spans: Vec<(Ts, Ts)> = sessions(c, "WHERE kind = 'focus' ORDER BY started_at", [])?
        .iter()
        .map(|s| (s.started_at, s.ended_at.unwrap_or(OPEN)))
        .filter(|(a, b)| a < b)
        .collect();
    spans.sort();
    // The spans in which some focus session is active, merged where they touch.
    let mut merged: Vec<(Ts, Ts)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let spans = merged;
    for table in ["unit", "pause"] {
        let rows: Vec<(Id, Ts, Option<Ts>)> = {
            let mut st = c
                .prepare(&format!("SELECT id, started_at, ended_at FROM {table} WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at > ?1)"))
                .q()?;
            let rows = st.query_map([lo, hi], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).q()?;
            rows.collect::<rusqlite::Result<_>>().q()?
        };
        for (id, from, to) in rows {
            let to_or_open = to.unwrap_or(OPEN);
            let within = spans.iter().filter(|(a, b)| *a < to_or_open && from < *b).map(|(a, b)| (from.max(*a), to_or_open.min(*b)));
            let (first, last) = within.fold((None, None), |(f, l): (Option<Ts>, Option<Ts>), (a, b)| {
                (Some(f.map_or(a, |f| f.min(a))), Some(l.map_or(b, |l| l.max(b))))
            });
            match (first, last) {
                (Some(f), Some(l)) if f < l => {
                    if spans.iter().filter(|(a, b)| *a < l && f < *b).count() > 1 {
                        let what = if table == "unit" { "a focus unit" } else { "a pause" };
                        return Err(Error::invalid(format!(
                            "that would leave {what} with time in no focus session between its start and its end"
                        )));
                    }
                    let end = (l != OPEN).then_some(l);
                    if f != from || end != to {
                        c.execute(&format!("UPDATE {table} SET started_at = ?1, ended_at = ?2 WHERE id = ?3"), params![f, end, id]).q()?;
                    }
                }
                _ => {
                    c.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id]).q()?;
                }
            }
        }
    }
    Ok(())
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
            tx.pragma_update(None, "user_version", VERSION).q()?;
            tx.commit().q()?;
            conn.execute_batch("PRAGMA foreign_keys = ON;").q()?;
        }
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).q()?;
        if version > VERSION {
            return Err(Error::Storage(format!(
                "the state is from a newer dwa (schema {version}, this one knows {VERSION}): update dwa"
            )));
        }
        if version < VERSION {
            conn.execute_batch("PRAGMA foreign_keys = OFF;").q()?;
            let tx = rusqlite::Transaction::new_unchecked(&conn, TransactionBehavior::Immediate).q()?;
            // Another process may have migrated meanwhile.
            let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0)).q()?;
            if version < 2 {
                // MIGRATE_V1 rebuilds work_session only; work_unit keeps its version 1 columns.
                tx.execute_batch(MIGRATE_V1).q()?;
                tx.execute_batch(ADDED_V2).q()?;
            }
            if version < 3 {
                tx.execute_batch(MIGRATE_V2).q()?;
            }
            if version < 4 {
                tx.execute_batch(MIGRATE_V3).q()?;
            }
            if version < 5 {
                tx.execute_batch(MIGRATE_V4).q()?;
            }
            if version < 6 {
                tx.execute_batch(MIGRATE_V5).q()?;
            }
            if version < 7 {
                tx.execute_batch(MIGRATE_V6).q()?;
            }
            tx.pragma_update(None, "user_version", VERSION).q()?;
            tx.commit().q()?;
            conn.execute_batch("PRAGMA foreign_keys = ON;").q()?;
        }
        // Until `with_local` names this machine's file, the revert record lives in memory.
        conn.execute_batch("ATTACH DATABASE ':memory:' AS local;").q()?;
        conn.execute_batch(revert::LOCAL_SCHEMA).q()?;
        Ok(SqliteStore { conn })
    }

    /// Keeps this machine's own records, such as the action `dwa revert` reverts, in the file
    /// at `path`, beside the state but never synced (@session/revert).
    pub fn with_local(self, path: &Path) -> Result<Self> {
        self.conn.execute_batch("DETACH DATABASE local;").q()?;
        self.conn.execute("ATTACH DATABASE ?1 AS local", [path.to_string_lossy()]).q()?;
        self.conn.execute_batch(revert::LOCAL_SCHEMA).q()?;
        Ok(self)
    }

    /// Runs `f` in an `IMMEDIATE` transaction: it holds the write lock from the start, so
    /// what `f` reads is still true when it writes.
    fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate).q()?;
        let out = f(&tx)?;
        tx.commit().q()?;
        Ok(out)
    }

    /// `write`, for a command that may make a revertible action (@session/revertible-action):
    /// when `f` names the command, what it changed is recorded, in the same transaction, as the
    /// action `dwa revert` reverts.
    fn write_revertible<T>(&self, at: Ts, f: impl FnOnce(&Connection) -> Result<(T, Option<String>)>) -> Result<T> {
        self.write(|c| {
            let before = revert::snapshot(c)?;
            let (out, action) = f(c)?;
            if let Some(action) = action {
                revert::record(c, &action, at, &before)?;
            }
            Ok(out)
        })
    }
}

impl Store for SqliteStore {
    fn start_session(&self, s: &NewSession, ending: &Ending, at: Ts) -> Result<Claim<Session>> {
        // It ends a session, and so is revertible, when it moves on or takes one up.
        let action = match (&ending.focus, &ending.background, s.kind) {
            (Some(_), _, _) => Some("move"),
            (None, Some(_), Kind::Focus) => Some("start --parent"),
            (None, Some(_), Kind::Background) => Some("delegate"),
            (None, None, _) => None,
        };
        let action = action.map(|a| if ending.cancel { format!("{a} --cancel") } else { a.to_string() });
        self.write_revertible(at, |c| {
            let focus = active_focus(c)?;
            if s.kind == Kind::Focus {
                match (&focus, &ending.focus) {
                    (Some(f), None) => return Ok((Claim::Busy(f.clone()), None)),
                    (None, Some(_)) => return Ok((Claim::Idle, None)),
                    _ => {}
                }
            }
            if let Some((id, result)) = &ending.background {
                let n = c
                    .execute(
                        "UPDATE session SET ended_at = ?1, result = COALESCE(?2, result), cancelled = ?4, \
                         result_at = CASE WHEN ?2 IS NULL THEN result_at ELSE ?1 END \
                         WHERE id = ?3 AND kind = 'background' AND ended_at IS NULL",
                        params![at, result, id, ending.cancel],
                    )
                    .q()?;
                if n != 1 {
                    return Err(Error::invalid(format!("session {id} is not an active background session")));
                }
            }
            if let (Some(f), Some(result)) = (&focus, &ending.focus) {
                end(c, f.id, at, result.as_deref(), ending.cancel && ending.background.is_none())?;
            }
            if let Some(a) = &s.agent {
                c.execute(
                    "INSERT OR IGNORE INTO agent_session (id, kind, folder, state, since, machine) VALUES (?1, ?2, ?3, 'working', ?4, ?5)",
                    params![a.session, a.kind, s.folder, at, a.machine],
                )
                .q()?;
            }
            c.execute(
                "INSERT INTO session (id, kind, parent, domain, project, task, folder, branch, agent_session, goal, started_at) \
                 VALUES ((SELECT COALESCE(MAX(id), 0) + 1 FROM session), ?1, ?2, (SELECT domain FROM project WHERE name = ?3), ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    s.kind.name(),
                    s.parent,
                    s.project,
                    s.task,
                    s.folder,
                    s.branch,
                    s.agent.as_ref().map(|a| &a.session),
                    s.goal,
                    at
                ],
            )
            .q()?;
            let id = c.last_insert_rowid();
            if s.kind == Kind::Focus && ending.focus.is_none() {
                // No pause outlives its focus session; none should be lasting here.
                end_pause(c, at)?;
                c.execute("INSERT INTO unit (started_at) VALUES (?1)", [at]).q()?;
            }
            Ok((Claim::Done(session_by_id(c, id)?.expect("the session just inserted")), action))
        })
    }

    fn session(&self, id: Id) -> Result<Option<Session>> {
        session_by_id(&self.conn, id)
    }

    fn active_focus(&self) -> Result<Option<Session>> {
        active_focus(&self.conn)
    }

    fn active_background(&self) -> Result<Vec<Session>> {
        sessions(&self.conn, "WHERE kind = 'background' AND ended_at IS NULL ORDER BY started_at, id", [])
    }

    fn sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>> {
        sessions(&self.conn, "WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at >= ?1) ORDER BY started_at, id", [from, to])
    }

    fn focus_sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>> {
        sessions(
            &self.conn,
            "WHERE kind = 'focus' AND started_at <= ?2 AND (ended_at IS NULL OR ended_at >= ?1) ORDER BY started_at, id",
            [from, to],
        )
    }

    fn running_unit(&self) -> Result<Option<Unit>> {
        running(&self.conn)
    }

    fn last_ended_unit(&self) -> Result<Option<Unit>> {
        last_ended(&self.conn)
    }

    fn units_between(&self, from: Ts, to: Ts) -> Result<Vec<Unit>> {
        units(&self.conn, "WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at >= ?1) ORDER BY started_at, id", [from, to])
    }

    fn start_unit(&self, at: Ts) -> Result<Claim<Unit>> {
        self.write(|c| {
            let Some(s) = active_focus(c)? else { return Ok(Claim::Idle) };
            if running(c)?.is_some() {
                return Ok(Claim::Busy(s));
            }
            end_pause(c, at)?;
            c.execute("INSERT INTO unit (started_at) VALUES (?1)", [at]).q()?;
            Ok(Claim::Done(Unit { id: c.last_insert_rowid(), started_at: at, ..Default::default() }))
        })
    }

    fn end_unit(&self, at: Ts) -> Result<Option<Unit>> {
        self.write_revertible(at, |c| {
            let Some(mut u) = running(c)? else { return Ok((None, None)) };
            end_pause(c, at)?;
            c.execute("UPDATE unit SET ended_at = ?1 WHERE id = ?2", params![at, u.id]).q()?;
            u.ended_at = Some(at);
            Ok((Some(u), Some("stop".into())))
        })
    }

    fn end_session(&self, id: Option<Id>, at: Ts, result: Option<&str>, cancelled: bool) -> Result<Option<Session>> {
        self.write_revertible(at, |c| {
            let s = match id {
                Some(id) => session_by_id(c, id)?.filter(Session::is_active),
                None => active_focus(c)?,
            };
            let Some(s) = s else { return Ok((None, None)) };
            if s.kind == Kind::Focus {
                end_pause(c, at)?;
                c.execute("UPDATE unit SET ended_at = ?1 WHERE ended_at IS NULL", [at]).q()?;
            }
            end(c, s.id, at, result, cancelled)?;
            Ok((session_by_id(c, s.id)?, Some(if cancelled { "end --cancel" } else { "end" }.into())))
        })
    }

    fn awaiting_results(&self) -> Result<Vec<Session>> {
        sessions(&self.conn, "WHERE ended_at IS NOT NULL AND result IS NULL AND NOT cancelled ORDER BY ended_at DESC, id DESC", [])
    }

    fn add_result(&self, id: Option<Id>, result: &str, at: Ts) -> Result<Option<Session>> {
        self.write(|c| {
            let s = match id {
                Some(id) => sessions(c, "WHERE id = ?1 AND ended_at IS NOT NULL AND result IS NULL AND NOT cancelled", [id])?.pop(),
                None => sessions(c, "WHERE ended_at IS NOT NULL AND result IS NULL AND NOT cancelled ORDER BY ended_at DESC, id DESC LIMIT 1", [])?.pop(),
            };
            let Some(s) = s else { return Ok(None) };
            c.execute("UPDATE session SET result = ?1, result_at = ?2 WHERE id = ?3", params![result, at, s.id]).q()?;
            session_by_id(c, s.id)
        })
    }

    fn results_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>> {
        sessions(
            &self.conn,
            "WHERE kind = 'background' AND result_at >= ?1 AND result_at < ?2 ORDER BY result_at, id",
            [from, to],
        )
    }

    fn last_counts(&self, min_len: Ts) -> Result<Vec<(Option<String>, Ts)>> {
        // Each ended unit at least `min_len` long with the focus session it ran longest in, the
        // later one on a tie (@session/unit-session, @session/unit-short), its pauses no moments
        // of it, as dwa_core::service does it.
        let mut st = self
            .conn
            .prepare(
                "WITH b AS ( \
                   SELECT u.id AS uid, u.started_at AS ustart, s.id AS sid, s.started_at AS sstart, s.domain AS domain, \
                          MAX(u.started_at, s.started_at) AS lo, MIN(u.ended_at, COALESCE(s.ended_at, u.ended_at)) AS hi, \
                          u.ended_at - u.started_at - COALESCE(( \
                              SELECT SUM(MAX(0, MIN(COALESCE(p.ended_at, u.ended_at), u.ended_at) - MAX(p.started_at, u.started_at))) \
                              FROM pause p WHERE p.started_at < u.ended_at AND (p.ended_at IS NULL OR p.ended_at > u.started_at)), 0) AS ulen \
                   FROM unit u JOIN session s ON s.kind = 'focus' AND s.started_at <= u.ended_at \
                        AND (s.ended_at IS NULL OR s.ended_at >= u.started_at) \
                   WHERE u.ended_at IS NOT NULL), \
                 o AS ( \
                   SELECT uid, ustart, sid, sstart, domain, ulen, hi - lo - COALESCE(( \
                       SELECT SUM(MAX(0, MIN(COALESCE(p.ended_at, b.hi), b.hi) - MAX(p.started_at, b.lo))) \
                       FROM pause p WHERE p.started_at < b.hi AND (p.ended_at IS NULL OR p.ended_at > b.lo)), 0) AS len \
                   FROM b), \
                 r AS (SELECT domain, ustart, ulen, ROW_NUMBER() OVER (PARTITION BY uid ORDER BY len DESC, sstart DESC, sid DESC) AS rn FROM o) \
                 SELECT domain, MAX(t) FROM ( \
                   SELECT domain, ustart AS t FROM r WHERE rn = 1 AND ulen >= ?1 \
                   UNION ALL \
                   SELECT domain, result_at AS t FROM session WHERE kind = 'background' AND result_at IS NOT NULL) \
                 GROUP BY domain",
            )
            .q()?;
        let rows = st.query_map([min_len], |r| Ok((r.get(0)?, r.get(1)?))).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn mark_alerted(&self, unit_id: Id) -> Result<bool> {
        Ok(self.conn.execute("UPDATE unit SET alerted = 1 WHERE id = ?1 AND alerted = 0", [unit_id]).q()? == 1)
    }

    fn extend(&self, minutes: i64, due: i64, brk: i64) -> Result<Extended> {
        self.write(|c| {
            if active_focus(c)?.is_none() {
                return Ok(Extended::Idle);
            }
            if let Some(u) = running(c)? {
                let ext = u.extension + minutes;
                if due + ext < 1 {
                    return Ok(Extended::TooShort);
                }
                c.execute("UPDATE unit SET extension = ?1, extended = extended + (?3 <> 0), alerted = 0 WHERE id = ?2", params![ext, u.id, minutes]).q()?;
                return Ok(Extended::Unit(ext));
            }
            // The break after the latest ended unit.
            let Some(u) = last_ended(c)? else { return Ok(Extended::Idle) };
            let ext = u.break_extension + minutes;
            if brk + ext < 1 {
                return Ok(Extended::TooShort);
            }
            c.execute("UPDATE unit SET break_extension = ?1, extended = extended + (?3 <> 0) WHERE id = ?2", params![ext, u.id, minutes]).q()?;
            Ok(Extended::Break(ext))
        })
    }

    fn pauses_between(&self, from: Ts, to: Ts) -> Result<Vec<Pause>> {
        pauses(&self.conn, "WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at >= ?1) ORDER BY started_at, id", [from, to])
    }

    fn lasting_pause(&self) -> Result<Option<Pause>> {
        lasting(&self.conn)
    }

    fn start_pause(&self, at: Ts) -> Result<Pausing> {
        self.write(|c| {
            if active_focus(c)?.is_none() {
                return Ok(Pausing::Idle);
            }
            if let Some(p) = lasting(c)? {
                return Ok(Pausing::Lasting(p));
            }
            c.execute("INSERT INTO pause (started_at) VALUES (?1)", [at]).q()?;
            let p = Pause { id: c.last_insert_rowid(), started_at: at, ended_at: None };
            Ok(if running(c)?.is_some() { Pausing::Unit(p) } else { Pausing::Break(p) })
        })
    }

    fn end_pause(&self, at: Ts) -> Result<Option<Pause>> {
        self.write(|c| end_pause(c, at))
    }

    fn edit_session(&self, id: Id, e: &SessionEdit, at: Ts) -> Result<Session> {
        self.write_revertible(at, |c| {
            let s = session_by_id(c, id)?.ok_or_else(|| Error::invalid(format!("no session has the id {id}")))?;
            if e.reopen {
                reopen(c, &s)?;
            } else {
                change(c, &s, e, at)?;
            }
            let new = session_by_id(c, id)?.expect("the session just changed");
            if s.kind == Kind::Focus {
                let lo = s.started_at.min(new.started_at);
                let hi = match (s.ended_at, new.ended_at) {
                    (Some(a), Some(b)) => a.max(b),
                    _ => Ts::MAX,
                };
                trim(c, lo, hi)?;
            }
            let s = new;
            Ok((s, Some("edit".into())))
        })
    }

    fn delete_session(&self, id: Id, at: Ts) -> Result<Session> {
        self.write_revertible(at, |c| {
            let s = session_by_id(c, id)?.ok_or_else(|| Error::invalid(format!("no session has the id {id}")))?;
            if s.is_active() {
                return Err(Error::invalid(format!("session {id} is active: end it, or cancel it (`dwa end --session {id} --cancel`)")));
            }
            c.execute("DELETE FROM session WHERE id = ?1", [id]).q()?;
            c.execute("UPDATE session SET parent = ?1 WHERE parent = ?2", params![s.parent, id]).q()?;
            if let Some(a) = &s.agent_session {
                c.execute("DELETE FROM agent_session WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM session WHERE agent_session = ?1)", [a]).q()?;
            }
            if s.kind == Kind::Focus {
                trim(c, s.started_at, s.ended_at.unwrap_or(Ts::MAX))?;
            }
            Ok((s, Some("delete".into())))
        })
    }

    fn revert(&self, at: Ts) -> Result<Reverted> {
        self.write(|c| revert::revert(c, at))
    }

    fn fingerprint(&self) -> Result<i64> {
        revert::fingerprint(&self.conn)
    }

    fn agent(&self, id: &str) -> Result<Option<AgentSession>> {
        self.conn.query_row("SELECT id, kind, folder, state, since, machine FROM agent_session WHERE id = ?1", [id], agent_row).optional().q()
    }

    fn set_agent_state(&self, id: &str, state: AgentState, at: Ts) -> Result<bool> {
        self.write(|c| {
            let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM agent_session WHERE id = ?1)", [id], |r| r.get(0)).q()?;
            if known {
                c.execute("UPDATE agent_session SET state = ?1, since = ?2 WHERE id = ?3 AND state <> ?1", params![state.name(), at, id]).q()?;
            }
            Ok(known)
        })
    }

    fn set_project_domain(&self, project: &str, domain: Option<&str>) -> Result<()> {
        self.write(|c| {
            match domain {
                Some(d) => c.execute(
                    "INSERT INTO project (name, domain) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET domain = excluded.domain",
                    params![project, d],
                ),
                None => c.execute("DELETE FROM project WHERE name = ?1", [project]),
            }
            .q()?;
            // @domain/session-domain-switch: the active sessions move; ended ones stay.
            c.execute("UPDATE session SET domain = ?1 WHERE ended_at IS NULL AND project = ?2", params![domain, project]).q()?;
            Ok(())
        })
    }

    fn project_domain(&self, project: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT domain FROM project WHERE name = ?1", [project], |r| r.get(0)).optional().q()
    }

    fn projects(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT n.name, p.domain FROM \
                   (SELECT project AS name FROM session WHERE project IS NOT NULL UNION SELECT name FROM project) n \
                 LEFT JOIN project p ON p.name = n.name ORDER BY n.name",
            )
            .q()?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn session_domains(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT DISTINCT domain FROM session WHERE domain IS NOT NULL").q()?;
        let rows = st.query_map([], |r| r.get(0)).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn set_strategy(&self, domain: &str, strategy: Strategy) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO strategy (domain, strategy) VALUES (?1, ?2) ON CONFLICT(domain) DO UPDATE SET strategy = excluded.strategy",
                params![domain, strategy.name()],
            )
            .q()?;
        Ok(())
    }

    fn strategies(&self) -> Result<Vec<(String, Strategy)>> {
        let mut st = self.conn.prepare("SELECT domain, strategy FROM strategy ORDER BY domain").q()?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).q()?;
        let rows: Vec<(String, String)> = rows.collect::<rusqlite::Result<_>>().q()?;
        Ok(rows.into_iter().map(|(d, s)| (d, Strategy::parse(&s).unwrap_or_default())).collect())
    }

    fn set_day_target(&self, domain: &str, day: &str, target: u32) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO day_target (domain, day, target) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(domain, day) DO UPDATE SET target = excluded.target",
                params![domain, day, target],
            )
            .q()?;
        Ok(())
    }

    fn day_targets(&self, day: &str) -> Result<Vec<(String, u32)>> {
        let mut st = self.conn.prepare("SELECT domain, target FROM day_target WHERE day = ?1 ORDER BY domain").q()?;
        let rows = st.query_map([day], |r| Ok((r.get(0)?, r.get(1)?))).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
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
    use dwa_core::service::{Service, Start};
    use dwa_core::time::FixedClock;
    use std::sync::Arc;

    /// The schema of versions 1 to 3: work sessions with an expectation, units in them.
    const SCHEMA_V3: &str = r#"
CREATE TABLE work_session (
    id          INTEGER PRIMARY KEY,
    domain      TEXT,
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
    alerted     INTEGER NOT NULL DEFAULT 0,
    extension   INTEGER NOT NULL DEFAULT 0,
    pause_extension INTEGER NOT NULL DEFAULT 0,
    extended    INTEGER NOT NULL DEFAULT 0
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

    fn start(goal: &str) -> Start {
        Start { goal: Some(goal.into()), ..Default::default() }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("dwa-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn the_revert_record_is_this_machines_and_not_in_the_state() {
        let path = scratch("local");
        let local = path.with_extension("local.db");
        let _ = std::fs::remove_file(&local);
        let clock = Arc::new(FixedClock::new(1000));
        {
            let svc = Service::new(SqliteStore::open(&path).unwrap().with_local(&local).unwrap(), Box::new(clock.clone()));
            svc.start(start("g")).unwrap();
            clock.advance(600);
            svc.stop_unit().unwrap();
        }
        // The state that sync copies holds no record of it.
        let main = Connection::open(&path).unwrap();
        let n: i64 = main.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'revert'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        drop(main);
        // Without this machine's file, nothing to revert; with it, the stop is reverted.
        clock.advance(60);
        let svc = Service::new(SqliteStore::open(&path).unwrap(), Box::new(clock.clone()));
        assert!(svc.revert().is_err());
        let svc = Service::new(SqliteStore::open(&path).unwrap().with_local(&local).unwrap(), Box::new(clock.clone()));
        assert_eq!(svc.revert().unwrap().action, "stop");
        assert!(svc.store().running_unit().unwrap().is_some());
        drop(svc);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&local);
    }

    #[test]
    fn a_legacy_database_is_wiped() {
        let path = scratch("legacy");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE focus_session (id INTEGER PRIMARY KEY); INSERT INTO focus_session VALUES (1); PRAGMA user_version = 2;").unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let n: i64 = s.conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'focus_session'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        assert!(s.active_focus().unwrap().is_none());
        drop(s);
        // Reopening keeps what the current schema holds.
        let s = SqliteStore::open(&path).unwrap();
        s.set_setting("due-length", Some("50")).unwrap();
        drop(s);
        assert_eq!(SqliteStore::open(&path).unwrap().setting("due-length").unwrap().as_deref(), Some("50"));
        let _ = std::fs::remove_file(&path);
    }

    /// The work units of versions 1 and 2, without extensions.
    fn without_extensions(schema: &str) -> String {
        schema.replace(
            ",
    extension   INTEGER NOT NULL DEFAULT 0,
    pause_extension INTEGER NOT NULL DEFAULT 0,
    extended    INTEGER NOT NULL DEFAULT 0",
            "",
        )
    }

    #[test]
    fn a_version_3_database_keeps_its_sessions_and_expectations() {
        let path = scratch("v3");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V3).unwrap();
            c.execute_batch(ADDED_V2).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 3).unwrap();
            // Inserted out of order: ids follow the start once migrated.
            c.execute_batch(
                "INSERT INTO work_session (id, domain, project, goal, expectation, result, started_at, ended_at) VALUES (1, 'work', 'p', 'Later', 'E2', NULL, 100, 200); \
                 INSERT INTO work_session (id, domain, project, task, goal, expectation, result, started_at, ended_at) VALUES (2, NULL, NULL, 't', 'Earlier', 'E1', 'R', 10, 50); \
                 INSERT INTO work_session (id, goal, expectation, started_at) VALUES (3, 'Now', 'E3', 300); \
                 INSERT INTO work_unit (session_id, started_at, ended_at, extension) VALUES (2, 10, 40, 5); \
                 INSERT INTO work_unit (session_id, started_at, ended_at) VALUES (1, 100, 200); \
                 INSERT INTO work_unit (session_id, started_at) VALUES (3, 300); \
                 INSERT INTO project (name, domain) VALUES ('p', 'work');",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let v: i64 = s.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, VERSION);
        let all = s.sessions_between(0, 1000).unwrap();
        let goals: Vec<(Id, &str, Option<&str>)> = all.iter().map(|x| (x.id, x.goal.as_str(), x.result.as_deref())).collect();
        assert_eq!(
            goals,
            vec![(1, "Earlier (expected: E1)", Some("R")), (2, "Later (expected: E2)", None), (3, "Now (expected: E3)", None)]
        );
        assert!(all.iter().all(|x| x.kind == Kind::Focus && x.parent.is_none() && x.folder.is_none()));
        assert_eq!((all[0].task.as_deref(), all[0].result_at), (Some("t"), Some(50)));
        assert_eq!(all[1].domain.as_deref(), Some("work"));
        assert_eq!(s.active_focus().unwrap().map(|x| x.id), Some(3));
        let units = s.units_between(0, 1000).unwrap();
        assert_eq!(units.len(), 3);
        assert_eq!((units[0].started_at, units[0].ended_at, units[0].extension), (10, Some(40), 5));
        assert!(units[2].is_running());
        assert_eq!(s.last_counts(0).unwrap().into_iter().collect::<std::collections::BTreeMap<_, _>>().len(), 2);
        // The next session is the fourth.
        let new = NewSession {
            kind: Kind::Background,
            parent: Some(3),
            project: None,
            task: None,
            folder: None,
            branch: None,
            goal: "g".into(),
            agent: None,
        };
        let Claim::Done(started) = s.start_session(&new, &Ending::default(), 400).unwrap() else { panic!() };
        assert_eq!(started.id, 4);
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_version_2_database_gains_extensions_and_sessions() {
        let path = scratch("v2");
        {
            let c = Connection::open(&path).unwrap();
            let v2 = without_extensions(SCHEMA_V3);
            assert_ne!(v2, SCHEMA_V3);
            c.execute_batch(&v2).unwrap();
            c.execute_batch(ADDED_V2).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 2).unwrap();
            c.execute_batch("INSERT INTO work_session (goal, expectation, started_at) VALUES ('g', 'e', 10); INSERT INTO work_unit (session_id, started_at) VALUES (1, 10);")
                .unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        assert_eq!(s.extend(5, 45, 10).unwrap(), Extended::Unit(5));
        let u = s.running_unit().unwrap().unwrap();
        assert_eq!((u.extension, u.break_extension, u.extended), (5, 0, 1));
        assert_eq!(s.active_focus().unwrap().unwrap().goal, "g (expected: e)");
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_version_1_database_keeps_its_sessions() {
        let path = scratch("v1");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(&without_extensions(&SCHEMA_V3.replace("domain      TEXT,", "domain      TEXT NOT NULL,"))).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute_batch(
                "INSERT INTO work_session (domain, project, goal, expectation, result, started_at, ended_at) VALUES ('work', 'p', 'g', 'e', 'r', 10, 20); \
                 INSERT INTO work_unit (session_id, started_at, ended_at) VALUES (1, 10, 20); \
                 INSERT INTO target (domain, target) VALUES ('work', 4);",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let v: i64 = s.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, VERSION);
        let old = s.sessions_between(0, 100).unwrap();
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].domain.as_deref(), Some("work"));
        assert_eq!(s.units_between(0, 100).unwrap().len(), 1);
        assert_eq!(s.targets().unwrap(), vec![("work".to_string(), 4)]);
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_version_6_database_records_no_machine_for_its_agent_sessions() {
        let path = scratch("v6");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(&SCHEMA.replace(",\n    machine     TEXT\n", "\n")).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 6).unwrap();
            c.execute_batch("INSERT INTO agent_session (id, kind, state, since) VALUES ('a', 'claude', 'waiting', 5);").unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let a = s.agent("a").unwrap().unwrap();
        assert_eq!((a.state, a.machine), (AgentState::Waiting, None));
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn one_of_each_stays_open_the_last_started() {
        let s = SqliteStore::open_in_memory().unwrap();
        s.conn
            .execute_batch(
                "INSERT INTO session (id, kind, goal, started_at) VALUES (1, 'focus', 'a', 300), (2, 'focus', 'b', 100), (3, 'background', 'c', 50), (4, 'focus', 'd', 200);
                 INSERT INTO unit (id, started_at) VALUES (1, 100), (2, 300);",
            )
            .unwrap();
        assert_eq!(one_at_a_time(&s.conn).unwrap(), 3);
        let ends: Vec<(i64, Option<i64>)> = {
            let mut st = s.conn.prepare("SELECT id, ended_at FROM session ORDER BY id").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(ends, [(1, None), (2, Some(200)), (3, None), (4, Some(300))]);
        assert_eq!(s.running_unit().unwrap().map(|u| u.started_at), Some(300));
    }

    /// The pause table version 5 added, as the current schema writes it.
    const PAUSE_TABLE: &str = "CREATE TABLE pause (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX pause_started ON pause(started_at);
";

    #[test]
    fn a_version_4_database_keeps_its_pause_length_and_pause_extensions_as_those_of_breaks() {
        let path = scratch("v4");
        {
            let c = Connection::open(&path).unwrap();
            let v4 = SCHEMA.replace("break_extension", "pause_extension").replace(PAUSE_TABLE, "").replace("    cancelled   INTEGER NOT NULL DEFAULT 0,\n", "").replace(",\n    machine     TEXT\n", "\n");
            assert!(!v4.contains("break") && !v4.contains("TABLE pause"), "{v4}");
            c.execute_batch(&v4).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 4).unwrap();
            // A focus session in the rest after its first unit, which was given 5 minutes more.
            c.execute_batch(
                "INSERT INTO session (id, kind, goal, started_at) VALUES (1, 'focus', 'g', 0);                  INSERT INTO unit (started_at, ended_at, extension, pause_extension, extended) VALUES (0, 2700, 3, 5, 2);                  INSERT INTO setting (key, value) VALUES ('pause-length', '15');                  INSERT INTO setting (key, value) VALUES ('due-length', '50');",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let v: i64 = s.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, VERSION);
        assert_eq!(s.setting("break-length").unwrap().as_deref(), Some("15"));
        assert_eq!(s.setting("pause-length").unwrap(), None);
        assert_eq!(s.setting("due-length").unwrap().as_deref(), Some("50"));
        let u = s.last_ended_unit().unwrap().unwrap();
        assert_eq!((u.extension, u.break_extension, u.extended), (3, 5, 2));
        assert_eq!(s.lasting_pause().unwrap(), None);
        drop(s);
        // As the commands see it: a break of 15 + 5 minutes; `pause-length` is no setting.
        let svc = Service::new(SqliteStore::open(&path).unwrap(), Box::new(FixedClock::new(2700 + 19 * 60)));
        let st = svc.status_json().unwrap();
        assert_eq!(
            st["focus"]["break"],
            serde_json::json!({"minutes": 19, "extension": 5, "over": false, "over_minutes": 0, "paused": false, "paused_minutes": 0})
        );
        assert_eq!(svc.setting("break-length").unwrap(), "15");
        assert!(svc.setting("pause-length").is_err());
        assert!(svc.set_setting("pause-length", Some("5")).is_err());
        assert!(matches!(svc.pause().unwrap(), Pausing::Break(_)));
        drop(svc);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pause_ends_with_its_unit_or_break_and_moves_with_the_session() {
        let clock = Arc::new(FixedClock::new(0));
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
        assert!(svc.pause().is_err(), "no focus session");
        assert!(svc.resume().is_err());
        svc.start(start("A")).unwrap();
        clock.set(20 * 60);
        assert!(matches!(svc.pause().unwrap(), Pausing::Unit(_)));
        assert!(svc.pause().is_err(), "one lasts");
        clock.set(30 * 60);
        svc.move_on(start("B")).unwrap();
        let f = svc.focus().unwrap().unwrap();
        let r = f.running.unwrap();
        assert_eq!((f.session.id, r.length, r.paused.map(|p| p.started_at)), (2, 20 * 60, Some(20 * 60)));
        clock.set(40 * 60);
        let (_, length) = svc.stop_unit().unwrap();
        assert_eq!(length, 20 * 60, "stopped while paused");
        assert_eq!(svc.store().lasting_pause().unwrap(), None);
        assert!(svc.resume().is_err());
        assert!(matches!(svc.pause().unwrap(), Pausing::Break(_)));
        clock.set(45 * 60);
        svc.end(None, None).unwrap();
        assert_eq!(svc.store().lasting_pause().unwrap(), None, "ended with the session");
        // The unit: 20 minutes, none of them in B, which started when it was paused.
        let last: std::collections::BTreeMap<_, _> = svc.store().last_counts(0).unwrap().into_iter().collect();
        assert_eq!(last.get(&None), Some(&0));
    }

    #[test]
    fn last_counts_leave_pauses_out() {
        let clock = Arc::new(FixedClock::new(0));
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
        svc.set_project_domain(Some("a".into()), "x").unwrap();
        svc.set_project_domain(Some("b".into()), "y").unwrap();
        svc.start(Start { project: Some("a".into()), ..start("A") }).unwrap();
        clock.set(5 * 60);
        svc.pause().unwrap();
        clock.set(40 * 60);
        svc.move_on(Start { project: Some("b".into()), ..start("B") }).unwrap();
        svc.resume().unwrap();
        clock.set(50 * 60);
        svc.stop_unit().unwrap();
        // 5 minutes in A, 10 in B, though A was active for 40: B's (@session/unit-session).
        let last: std::collections::BTreeMap<_, _> = svc.store().last_counts(0).unwrap().into_iter().collect();
        assert_eq!(last.get(&Some("y".to_string())), Some(&0));
        assert_eq!(last.get(&Some("x".to_string())), None);
    }

    #[test]
    fn a_newer_database_is_refused() {
        let path = scratch("newer");
        drop(SqliteStore::open(&path).unwrap());
        {
            let c = Connection::open(&path).unwrap();
            c.pragma_update(None, "user_version", VERSION + 1).unwrap();
        }
        assert!(SqliteStore::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn two_processes_cannot_both_start() {
        let path = scratch("race");
        drop(SqliteStore::open(&path).unwrap());
        let started: Vec<bool> = (0..4)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let svc = Service::new(SqliteStore::open(&path).unwrap(), Box::new(FixedClock::new(1000)));
                    svc.start(start(&format!("g{i}"))).is_ok()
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
        svc.start(start("g")).unwrap();
        clock.set(44 * 60);
        assert!(svc.take_due_alert().unwrap().is_none());
        clock.set(46 * 60);
        svc.set_quiet(Some(10)).unwrap();
        assert!(svc.take_due_alert().unwrap().is_none(), "quiet");
        svc.set_quiet(None).unwrap();
        assert!(svc.take_due_alert().unwrap().is_some());
        assert!(svc.take_due_alert().unwrap().is_none(), "already alerted");
    }

    #[test]
    fn a_unit_counts_for_the_session_it_ran_longest_in() {
        let clock = Arc::new(FixedClock::new(0));
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
        svc.set_project_domain(Some("a".into()), "x").unwrap();
        svc.set_project_domain(Some("b".into()), "y").unwrap();
        svc.start(Start { project: Some("a".into()), ..start("A") }).unwrap();
        clock.set(10 * 60);
        svc.move_on(Start { project: Some("b".into()), ..start("B") }).unwrap();
        clock.set(30 * 60);
        svc.stop_unit().unwrap();
        let last: std::collections::BTreeMap<_, _> = svc.store().last_counts(0).unwrap().into_iter().collect();
        assert_eq!(last.get(&Some("y".to_string())), Some(&0), "10 minutes in A, 20 in B: B's");
        assert_eq!(last.get(&Some("x".to_string())), None);
    }
}
