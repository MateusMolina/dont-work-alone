//! SQLite implementation of [`dwa_core::store::Store`]: the schema, its migrations, and the
//! rows. What they mean is decided in `dwa_core::service`.

use dwa_core::model::*;
use dwa_core::store::Store;
use dwa_core::time::Ts;
use dwa_core::{Error, Result};
use rusqlite::types::Value;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use std::path::{Path, PathBuf};

/// The current schema, for a new file.
const SCHEMA: &str = r#"
CREATE TABLE session (
    id          INTEGER PRIMARY KEY,
    domain      TEXT,
    project     TEXT,
    task        TEXT,
    folder      TEXT,
    branch      TEXT,
    agent_session TEXT,
    goal        TEXT,
    result      TEXT,
    result_at   INTEGER,
    cancelled   INTEGER NOT NULL DEFAULT 0,
    goal_told   INTEGER NOT NULL DEFAULT 0,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
CREATE INDEX session_started ON session(started_at);
CREATE TABLE focus (
    id          INTEGER PRIMARY KEY,
    session     INTEGER NOT NULL,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    day_done    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX focus_started ON focus(started_at);
CREATE TABLE unit (
    id          INTEGER PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    extension   INTEGER NOT NULL DEFAULT 0,
    break_extension INTEGER NOT NULL DEFAULT 0,
    alerted     INTEGER NOT NULL DEFAULT 0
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
    machine     TEXT,
    prompted_at INTEGER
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
    day         TEXT PRIMARY KEY,
    target      INTEGER NOT NULL
);
CREATE TABLE day_told (
    day         TEXT PRIMARY KEY
);
CREATE TABLE setting (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
CREATE TABLE run (
    id          TEXT PRIMARY KEY,
    at          INTEGER NOT NULL,
    session     INTEGER,
    kind        TEXT NOT NULL,
    answer      TEXT NOT NULL,
    tier        TEXT NOT NULL,
    model       TEXT,
    runner      TEXT NOT NULL,
    pool        TEXT,
    tokens      INTEGER,
    outcome     TEXT,
    asked       INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE run_agent (
    id          TEXT PRIMARY KEY,
    run         TEXT NOT NULL,
    start       TEXT NOT NULL,
    agent       TEXT,
    model       TEXT,
    tokens      INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    continued   INTEGER NOT NULL DEFAULT 0
);
"#;

/// `PRAGMA application_id` of a dwa database ("dwa1"); older databases have none and are wiped.
const APP_ID: i64 = 0x6477_6131;
/// `PRAGMA user_version` of the current schema.
pub const VERSION: i64 = 8;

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

/// Version 6 to 7: an agent session records the machine it runs on (@workspace/agent-open);
/// those recorded before have none, and count as this machine's.
const MIGRATE_V6: &str = "ALTER TABLE agent_session ADD COLUMN machine TEXT;";

/// Version 7 to 8: a session is one kind of thing, and the focus is a role it has for a span
/// of time (@session/focus). A focus session had it from its start to its end; its span takes
/// its id, so that two machines that migrate the same state each make the same spans. The
/// target is one for the day: the targets of domains are dropped (@domain/target).
const MIGRATE_V7: &str = r#"
CREATE TABLE focus (
    id          INTEGER PRIMARY KEY,
    session     INTEGER NOT NULL,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    day_done    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO focus (id, session, started_at, ended_at) SELECT id, id, started_at, ended_at FROM session WHERE kind = 'focus';
CREATE INDEX focus_started ON focus(started_at);
CREATE TABLE session_v8 (
    id          INTEGER PRIMARY KEY,
    domain      TEXT,
    project     TEXT,
    task        TEXT,
    folder      TEXT,
    branch      TEXT,
    agent_session TEXT,
    goal        TEXT,
    result      TEXT,
    result_at   INTEGER,
    cancelled   INTEGER NOT NULL DEFAULT 0,
    goal_told   INTEGER NOT NULL DEFAULT 0,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);
INSERT INTO session_v8 (id, domain, project, task, folder, branch, agent_session, goal, result, result_at, cancelled, started_at, ended_at)
SELECT id, domain, project, task, folder, branch, agent_session, goal, result, result_at, cancelled, started_at, ended_at FROM session;
DROP TABLE session;
ALTER TABLE session_v8 RENAME TO session;
CREATE INDEX session_started ON session(started_at);
ALTER TABLE unit DROP COLUMN extended;
ALTER TABLE agent_session ADD COLUMN prompted_at INTEGER;
DROP TABLE target;
DROP TABLE day_target;
CREATE TABLE day_target (
    day         TEXT PRIMARY KEY,
    target      INTEGER NOT NULL
);
CREATE TABLE day_told (
    day         TEXT PRIMARY KEY
);
CREATE TABLE run (
    id          TEXT PRIMARY KEY,
    at          INTEGER NOT NULL,
    session     INTEGER,
    kind        TEXT NOT NULL,
    answer      TEXT NOT NULL,
    tier        TEXT NOT NULL,
    model       TEXT,
    runner      TEXT NOT NULL,
    pool        TEXT,
    tokens      INTEGER,
    outcome     TEXT,
    asked       INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE run_agent (
    id          TEXT PRIMARY KEY,
    run         TEXT NOT NULL,
    start       TEXT NOT NULL,
    agent       TEXT,
    model       TEXT,
    tokens      INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    continued   INTEGER NOT NULL DEFAULT 0
);
"#;

/// The columns that hold a session id, so that a sync giving a session another id
/// (@sync/merge-ids-move) moves what refers to it: (table, column).
pub const SESSION_ID_REFS: &[(&str, &str)] = &[("focus", "session"), ("run", "session")];

/// This machine's record of its latest revertible action, in the attached `local` database,
/// which sync never carries (@session/revert). The table versions before 8 kept is dropped.
/// The programs of agents are this machine's too (@agent/agy-closed).
const LOCAL_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS local.action (id INTEGER PRIMARY KEY CHECK (id = 1), record TEXT NOT NULL); \
    CREATE TABLE IF NOT EXISTS local.program (agent TEXT PRIMARY KEY, pid INTEGER NOT NULL, started INTEGER NOT NULL, \
    prompt TEXT NOT NULL, seen_at INTEGER NOT NULL, in_pane INTEGER NOT NULL); \
    DROP TABLE IF EXISTS local.revert;";

/// The state as the fingerprint reads it: all but whether the person was alerted of a unit,
/// which is no part of it (@dwa/state), and the runs, which no revertible action changes, so
/// that what changes them leaves the latest one revertible (@session/revert-fail).
const FINGERPRINTED: &[&str] = &[
    "SELECT * FROM main.session ORDER BY id",
    "SELECT * FROM main.focus ORDER BY id",
    "SELECT id, started_at, ended_at, extension, break_extension FROM main.unit ORDER BY id",
    "SELECT * FROM main.pause ORDER BY id",
    "SELECT * FROM main.agent_session ORDER BY id",
    "SELECT * FROM main.project ORDER BY name",
    "SELECT * FROM main.strategy ORDER BY domain",
    "SELECT * FROM main.day_target ORDER BY day",
    "SELECT * FROM main.day_told ORDER BY day",
    "SELECT * FROM main.setting ORDER BY key",
];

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
    "id, domain, project, task, folder, branch, agent_session, goal, result, result_at, cancelled, goal_told, started_at, ended_at";
const SPAN_COLS: &str = "id, session, started_at, ended_at, day_done";
const UNIT_COLS: &str = "id, started_at, ended_at, extension, break_extension, alerted";
const PAUSE_COLS: &str = "id, started_at, ended_at";
const AGENT_COLS: &str = "id, kind, folder, state, since, machine, prompted_at";
const PROGRAM_COLS: &str = "agent, pid, started, prompt, seen_at, in_pane";
const RUN_COLS: &str = "id, at, session, kind, answer, tier, model, runner, pool, tokens, outcome, asked";
const RUN_AGENT_COLS: &str = "id, run, start, agent, model, tokens, started_at, ended_at, continued";

/// Rows that started before `?2` and had not ended before `?1`, in the order they started.
const BETWEEN: &str = "WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at >= ?1) ORDER BY started_at, id";
const AWAITING: &str = "WHERE ended_at IS NOT NULL AND goal IS NOT NULL AND result IS NULL AND NOT cancelled ORDER BY ended_at DESC, id DESC";

fn session_row(r: &Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        domain: r.get(1)?,
        project: r.get(2)?,
        task: r.get(3)?,
        folder: r.get(4)?,
        branch: r.get(5)?,
        agent_session: r.get(6)?,
        goal: r.get(7)?,
        result: r.get(8)?,
        result_at: r.get(9)?,
        cancelled: r.get(10)?,
        goal_told: r.get(11)?,
        started_at: r.get(12)?,
        ended_at: r.get(13)?,
    })
}

fn span_row(r: &Row) -> rusqlite::Result<Span> {
    Ok(Span { id: r.get(0)?, session: r.get(1)?, started_at: r.get(2)?, ended_at: r.get(3)?, day_done: r.get(4)? })
}

fn unit_row(r: &Row) -> rusqlite::Result<Unit> {
    Ok(Unit {
        id: r.get(0)?,
        started_at: r.get(1)?,
        ended_at: r.get(2)?,
        extension: r.get(3)?,
        break_extension: r.get(4)?,
        alerted: r.get(5)?,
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
        prompted_at: r.get(6)?,
    })
}

fn program_row(r: &Row) -> rusqlite::Result<Program> {
    Ok(Program { agent: r.get(0)?, pid: r.get(1)?, started: r.get(2)?, prompt: r.get(3)?, seen_at: r.get(4)?, in_pane: r.get(5)? })
}

fn run_row(r: &Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        at: r.get(1)?,
        session: r.get(2)?,
        kind: r.get(3)?,
        answer: r.get(4)?,
        tier: r.get(5)?,
        model: r.get(6)?,
        runner: r.get(7)?,
        pool: r.get(8)?,
        tokens: r.get(9)?,
        outcome: r.get(10)?,
        asked: r.get(11)?,
    })
}

fn run_agent_row(r: &Row) -> rusqlite::Result<RunAgent> {
    Ok(RunAgent {
        id: r.get(0)?,
        run: r.get(1)?,
        start: r.get(2)?,
        agent: r.get(3)?,
        model: r.get(4)?,
        tokens: r.get(5)?,
        started_at: r.get(6)?,
        ended_at: r.get(7)?,
        continued: r.get(8)?,
    })
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| Error::Storage(format!("can't create {}: {e}", dir.display())))?;
        }
        Self::init(Connection::open(path).q()?, |_| Ok(()))
    }

    /// `open`, which first makes a complete copy of a state whose format it changes, at the
    /// path `copy` gives for the version of that format (@setup/state-backup); the copy it made.
    pub fn open_keeping(path: &Path, copy: &dyn Fn(i64) -> PathBuf) -> Result<(Self, Option<PathBuf>)> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| Error::Storage(format!("can't create {}: {e}", dir.display())))?;
        }
        let mut kept = None;
        // By a connection of its own, while the one that changes the format keeps others from
        // writing.
        let store = Self::init(Connection::open(path).q()?, |version| {
            let to = copy(version);
            let from = Connection::open(path).q()?;
            from.busy_timeout(std::time::Duration::from_secs(5)).q()?;
            from.execute("VACUUM INTO ?1", [to.to_string_lossy()])
                .map_err(|e| Error::Storage(format!("can't copy the state to {} before changing its format: {e}", to.display())))?;
            kept = Some(to);
            Ok(())
        })?;
        Ok((store, kept))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().q()?, |_| Ok(()))
    }

    /// `keep` is called with the version of a state whose format is about to change, once no
    /// other process can write to it any more.
    fn init(conn: Connection, keep: impl FnOnce(i64) -> Result<()>) -> Result<Self> {
        let mut keep = Some(keep);
        conn.busy_timeout(std::time::Duration::from_secs(5)).q()?;
        // WAL lets `dwa status` and every other command read while one writes.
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
            let tx = rusqlite::Transaction::new_unchecked(&conn, TransactionBehavior::Immediate).q()?;
            if let Some(keep) = keep.take_if(|_| !tables.is_empty()) {
                keep(0)?;
            }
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
            if let Some(keep) = keep.take_if(|_| version < VERSION) {
                keep(version)?;
            }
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
            if version < 8 {
                tx.execute_batch(MIGRATE_V7).q()?;
            }
            tx.pragma_update(None, "user_version", VERSION).q()?;
            tx.commit().q()?;
            conn.execute_batch("PRAGMA foreign_keys = ON;").q()?;
        }
        // Until `with_local` names this machine's file, the revert record lives in memory.
        conn.execute_batch("ATTACH DATABASE ':memory:' AS local;").q()?;
        conn.execute_batch(LOCAL_SCHEMA).q()?;
        Ok(SqliteStore { conn })
    }

    /// Keeps this machine's own records, such as the action `dwa revert` reverts, in the file
    /// at `path`, beside the state but never synced (@session/revert).
    pub fn with_local(self, path: &Path) -> Result<Self> {
        self.conn.execute_batch("DETACH DATABASE local;").q()?;
        self.conn.execute("ATTACH DATABASE ?1 AS local", [path.to_string_lossy()]).q()?;
        self.conn.execute_batch(LOCAL_SCHEMA).q()?;
        Ok(self)
    }

    /// The connection, for a sync that merges into it within a transaction of this store.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    fn rows<T>(&self, cols: &str, table: &str, filter: &str, p: impl rusqlite::Params, row: fn(&Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
        let mut st = self.conn.prepare_cached(&format!("SELECT {cols} FROM {table} {filter}")).q()?;
        let rows = st.query_map(p, row).q()?;
        rows.collect::<rusqlite::Result<_>>().q()
    }

    fn sessions_where(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Session>> {
        self.rows(SESSION_COLS, "session", filter, p, session_row)
    }

    fn spans(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Span>> {
        self.rows(SPAN_COLS, "focus", filter, p, span_row)
    }

    fn units(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Unit>> {
        self.rows(UNIT_COLS, "unit", filter, p, unit_row)
    }

    fn pauses(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Pause>> {
        self.rows(PAUSE_COLS, "pause", filter, p, pause_row)
    }

    fn run(&self, sql: &str, p: impl rusqlite::Params) -> Result<()> {
        self.conn.prepare_cached(sql).q()?.execute(p).q()?;
        Ok(())
    }

    /// Writes a row of `table` over the one with its key, or adds it.
    fn put(&self, table: &str, cols: &str, p: impl rusqlite::Params) -> Result<()> {
        let marks = vec!["?"; cols.split(',').count()].join(", ");
        self.run(&format!("INSERT OR REPLACE INTO {table} ({cols}) VALUES ({marks})"), p)
    }

    /// `put`, for a table named by its `id` whose rows keep the order they were added in.
    fn put_in_place(&self, table: &str, cols: &str, p: impl rusqlite::Params) -> Result<()> {
        let marks = vec!["?"; cols.split(',').count()].join(", ");
        let sets: Vec<String> = cols.split(", ").skip(1).map(|c| format!("{c} = excluded.{c}")).collect();
        self.run(&format!("INSERT INTO {table} ({cols}) VALUES ({marks}) ON CONFLICT (id) DO UPDATE SET {}", sets.join(", ")), p)
    }
}

impl Store for SqliteStore {
    fn begin(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE").q()?;
        // A newer dwa may have changed the format since this one opened it
        // (@setup/update-old-running).
        let version: i64 = self.conn.query_row("PRAGMA main.user_version", [], |r| r.get(0)).q()?;
        if version != VERSION {
            self.rollback()?;
            return Err(Error::Storage(format!(
                "a newer dwa has changed the format of the state (to {version}, this one knows {VERSION}): start dwa again"
            )));
        }
        Ok(())
    }

    fn commit(&self) -> Result<()> {
        self.conn.execute_batch("COMMIT").q()
    }

    fn rollback(&self) -> Result<()> {
        if self.conn.is_autocommit() {
            return Ok(());
        }
        self.conn.execute_batch("ROLLBACK").q()
    }

    fn sessions(&self) -> Result<Vec<Session>> {
        self.sessions_where("ORDER BY started_at, id", [])
    }

    fn session(&self, id: Id) -> Result<Option<Session>> {
        Ok(self.sessions_where("WHERE id = ?1", [id])?.pop())
    }

    fn active_sessions(&self) -> Result<Vec<Session>> {
        self.sessions_where("WHERE ended_at IS NULL ORDER BY started_at, id", [])
    }

    fn sessions_of(&self, agent: &str) -> Result<Vec<Session>> {
        self.sessions_where("WHERE agent_session = ?1 ORDER BY started_at, id", [agent])
    }

    fn sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>> {
        self.sessions_where(BETWEEN, [from, to])
    }

    fn results_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>> {
        self.sessions_where("WHERE ended_at IS NOT NULL AND result IS NOT NULL AND result_at >= ?1 AND result_at < ?2 ORDER BY result_at, id", [from, to])
    }

    fn awaiting_results(&self) -> Result<Vec<Session>> {
        self.sessions_where(AWAITING, [])
    }

    fn add_session(&self, s: &NewSession, at: Ts) -> Result<Session> {
        let id: Id = self.conn.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM session", [], |r| r.get(0)).q()?;
        let domain = s.project.as_deref().map(|p| self.project_domain(p)).transpose()?.flatten();
        let s = s.clone();
        let s = Session {
            id,
            domain,
            project: s.project,
            task: s.task,
            folder: s.folder,
            branch: s.branch,
            agent_session: s.agent_session,
            goal: s.goal,
            result: None,
            cancelled: false,
            result_at: None,
            goal_told: false,
            started_at: at,
            ended_at: None,
        };
        self.put_session(&s)?;
        Ok(s)
    }

    fn put_session(&self, s: &Session) -> Result<()> {
        self.put(
            "session",
            SESSION_COLS,
            params![
                s.id,
                s.domain,
                s.project,
                s.task,
                s.folder,
                s.branch,
                s.agent_session,
                s.goal,
                s.result,
                s.result_at,
                s.cancelled,
                s.goal_told,
                s.started_at,
                s.ended_at
            ],
        )
    }

    fn remove_session(&self, s: &Session) -> Result<()> {
        self.run("DELETE FROM session WHERE id = ?1", [s.id])?;
        self.run("DELETE FROM focus WHERE session = ?1", [s.id])?;
        self.run("UPDATE run SET session = NULL WHERE session = ?1", [s.id])?;
        if let Some(a) = &s.agent_session {
            self.run("DELETE FROM agent_session WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM session WHERE agent_session = ?1)", [a])?;
        }
        Ok(())
    }

    fn focus(&self) -> Result<Option<Span>> {
        Ok(self.spans("WHERE ended_at IS NULL ORDER BY started_at, id", [])?.pop())
    }

    fn spans_of(&self, session: Id) -> Result<Vec<Span>> {
        self.spans("WHERE session = ?1 ORDER BY started_at, id", [session])
    }

    fn spans_between(&self, from: Ts, to: Ts) -> Result<Vec<Span>> {
        self.spans(BETWEEN, [from, to])
    }

    fn add_span(&self, session: Id, at: Ts, day_done: bool) -> Result<Span> {
        self.run("INSERT INTO focus (session, started_at, day_done) VALUES (?1, ?2, ?3)", params![session, at, day_done])?;
        Ok(Span { id: self.conn.last_insert_rowid(), session, started_at: at, ended_at: None, day_done })
    }

    fn put_span(&self, s: &Span) -> Result<()> {
        self.put("focus", SPAN_COLS, params![s.id, s.session, s.started_at, s.ended_at, s.day_done])
    }

    fn remove_span(&self, id: Id) -> Result<()> {
        self.run("DELETE FROM focus WHERE id = ?1", [id])
    }

    fn running_unit(&self) -> Result<Option<Unit>> {
        Ok(self.units("WHERE ended_at IS NULL ORDER BY started_at, id", [])?.pop())
    }

    fn last_ended_unit(&self) -> Result<Option<Unit>> {
        Ok(self.units("WHERE ended_at IS NOT NULL ORDER BY ended_at DESC, id DESC LIMIT 1", [])?.pop())
    }

    fn units_between(&self, from: Ts, to: Ts) -> Result<Vec<Unit>> {
        self.units(BETWEEN, [from, to])
    }

    fn add_unit(&self, at: Ts) -> Result<Unit> {
        self.run("INSERT INTO unit (started_at) VALUES (?1)", [at])?;
        Ok(Unit { id: self.conn.last_insert_rowid(), started_at: at, ..Default::default() })
    }

    fn put_unit(&self, u: &Unit) -> Result<()> {
        self.put("unit", UNIT_COLS, params![u.id, u.started_at, u.ended_at, u.extension, u.break_extension, u.alerted])
    }

    fn remove_unit(&self, id: Id) -> Result<()> {
        self.run("DELETE FROM unit WHERE id = ?1", [id])
    }

    fn lasting_pause(&self) -> Result<Option<Pause>> {
        Ok(self.pauses("WHERE ended_at IS NULL ORDER BY started_at, id", [])?.pop())
    }

    fn pauses_between(&self, from: Ts, to: Ts) -> Result<Vec<Pause>> {
        self.pauses(BETWEEN, [from, to])
    }

    fn add_pause(&self, at: Ts) -> Result<Pause> {
        self.run("INSERT INTO pause (started_at) VALUES (?1)", [at])?;
        Ok(Pause { id: self.conn.last_insert_rowid(), started_at: at, ended_at: None })
    }

    fn put_pause(&self, p: &Pause) -> Result<()> {
        self.put("pause", PAUSE_COLS, params![p.id, p.started_at, p.ended_at])
    }

    fn remove_pause(&self, id: Id) -> Result<()> {
        self.run("DELETE FROM pause WHERE id = ?1", [id])
    }

    fn agents(&self) -> Result<Vec<AgentSession>> {
        self.rows(AGENT_COLS, "agent_session", "ORDER BY id", [], agent_row)
    }

    fn agent(&self, id: &str) -> Result<Option<AgentSession>> {
        Ok(self.rows(AGENT_COLS, "agent_session", "WHERE id = ?1", [id], agent_row)?.pop())
    }

    fn put_agent(&self, a: &AgentSession) -> Result<()> {
        self.put("agent_session", AGENT_COLS, params![a.id, a.kind, a.folder, a.state.name(), a.since, a.machine, a.prompted_at])
    }

    fn rename_agent(&self, session: Id, old: &str, new: &str) -> Result<()> {
        self.run("UPDATE session SET agent_session = ?1 WHERE id = ?2", params![new, session])?;
        if let Some(a) = self.agent(old)? {
            self.put_agent(&AgentSession { id: new.to_string(), ..a })?;
        }
        self.run("DELETE FROM agent_session WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM session WHERE agent_session = ?1)", [old])
    }

    fn set_project_domain(&self, project: &str, domain: Option<&str>) -> Result<()> {
        match domain {
            Some(d) => self.put("project", "name, domain", params![project, d])?,
            None => self.run("DELETE FROM project WHERE name = ?1", [project])?,
        }
        // @domain/session-domain-switch: the active sessions move; ended ones stay.
        self.run("UPDATE session SET domain = ?1 WHERE ended_at IS NULL AND project = ?2", params![domain, project])
    }

    fn project_domain(&self, project: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT domain FROM project WHERE name = ?1", [project], |r| r.get(0)).optional().q()
    }

    fn projects(&self) -> Result<Vec<(String, Option<String>)>> {
        self.rows(
            "n.name, p.domain",
            "(SELECT project AS name FROM session WHERE project IS NOT NULL UNION SELECT name FROM project) n",
            "LEFT JOIN project p ON p.name = n.name ORDER BY n.name",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    fn set_strategy(&self, domain: &str, strategy: Strategy) -> Result<()> {
        self.put("strategy", "domain, strategy", params![domain, strategy.name()])
    }

    fn strategies(&self) -> Result<Vec<(String, Strategy)>> {
        self.rows("domain, strategy", "strategy", "ORDER BY domain", [], |r| {
            let s: String = r.get(1)?;
            Ok((r.get(0)?, Strategy::parse(&s).unwrap_or_default()))
        })
    }

    fn day_target(&self, day: &str) -> Result<Option<u32>> {
        self.conn.query_row("SELECT target FROM day_target WHERE day = ?1", [day], |r| r.get(0)).optional().q()
    }

    fn set_day_target(&self, day: &str, target: u32) -> Result<()> {
        self.put("day_target", "day, target", params![day, target])
    }

    fn day_told(&self, day: &str) -> Result<bool> {
        self.conn.query_row("SELECT EXISTS(SELECT 1 FROM day_told WHERE day = ?1)", [day], |r| r.get(0)).q()
    }

    fn set_day_told(&self, day: &str) -> Result<()> {
        self.put("day_told", "day", [day])
    }

    fn runs(&self) -> Result<Vec<Run>> {
        self.rows(RUN_COLS, "run", "ORDER BY at, rowid", [], run_row)
    }

    fn put_run(&self, r: &Run) -> Result<()> {
        self.put_in_place(
            "run",
            RUN_COLS,
            params![r.id, r.at, r.session, r.kind, r.answer, r.tier, r.model, r.runner, r.pool, r.tokens, r.outcome, r.asked],
        )
    }

    fn run_agents(&self) -> Result<Vec<RunAgent>> {
        self.rows(RUN_AGENT_COLS, "run_agent", "ORDER BY started_at, rowid", [], run_agent_row)
    }

    fn put_run_agent(&self, a: &RunAgent) -> Result<()> {
        self.put_in_place(
            "run_agent",
            RUN_AGENT_COLS,
            params![a.id, a.run, a.start, a.agent, a.model, a.tokens, a.started_at, a.ended_at, a.continued],
        )
    }

    fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0)).optional().q()
    }

    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.put("setting", "key, value", params![key, v]),
            None => self.run("DELETE FROM setting WHERE key = ?1", [key]),
        }
    }

    /// FNV-1a over the state: stable across builds.
    fn programs(&self) -> Result<Vec<Program>> {
        self.rows(PROGRAM_COLS, "local.program", "ORDER BY seen_at, agent", [], program_row)
    }

    fn put_program(&self, p: &Program) -> Result<()> {
        self.put("local.program", PROGRAM_COLS, params![p.agent, p.pid, p.started, p.prompt, p.seen_at, p.in_pane])
    }

    fn remove_program(&self, agent: &str) -> Result<()> {
        self.run("DELETE FROM local.program WHERE agent = ?1", [agent])
    }

    fn fingerprint(&self) -> Result<i64> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |b: &[u8]| {
            for x in b {
                h ^= u64::from(*x);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for sql in FINGERPRINTED {
            eat(sql.as_bytes());
            let mut st = self.conn.prepare_cached(sql).q()?;
            let n = st.column_count();
            let mut rows = st.query([]).q()?;
            while let Some(r) = rows.next().q()? {
                eat(b"r");
                for i in 0..n {
                    // Each value with its type, and a text with its length, so none runs into the next.
                    match r.get::<_, Value>(i).q()? {
                        Value::Null => eat(b"0"),
                        Value::Integer(v) => {
                            eat(b"i");
                            eat(&v.to_le_bytes());
                        }
                        Value::Real(v) => {
                            eat(b"f");
                            eat(&v.to_bits().to_le_bytes());
                        }
                        Value::Text(t) => {
                            eat(b"x");
                            eat(&(t.len() as u64).to_le_bytes());
                            eat(t.as_bytes());
                        }
                        Value::Blob(b) => {
                            eat(b"b");
                            eat(&(b.len() as u64).to_le_bytes());
                            eat(&b);
                        }
                    }
                }
            }
        }
        Ok(h as i64)
    }

    fn action(&self) -> Result<Option<String>> {
        self.conn.query_row("SELECT record FROM local.action WHERE id = 1", [], |r| r.get(0)).optional().q()
    }

    fn set_action(&self, record: Option<&str>) -> Result<()> {
        match record {
            Some(text) => self.run("INSERT OR REPLACE INTO local.action (id, record) VALUES (1, ?1)", [text]),
            None => self.run("DELETE FROM local.action", []),
        }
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

    /// The schema of version 7: two kinds of session, a target for each domain.
    const SCHEMA_V7: &str = r#"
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
            svc.stop_unit(false).unwrap();
        }
        // The state that sync copies holds no record of it.
        let main = Connection::open(&path).unwrap();
        let n: i64 = main.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'action'", [], |r| r.get(0)).unwrap();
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
        assert!(s.focus().unwrap().is_none());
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
        let goals: Vec<(Id, &str, Option<&str>)> = all.iter().map(|x| (x.id, x.title(), x.result.as_deref())).collect();
        assert_eq!(
            goals,
            vec![(1, "Earlier (expected: E1)", Some("R")), (2, "Later (expected: E2)", None), (3, "Now (expected: E3)", None)]
        );
        assert!(all.iter().all(|x| x.folder.is_none()));
        assert_eq!((all[0].task.as_deref(), all[0].result_at), (Some("t"), Some(50)));
        assert_eq!(all[1].domain.as_deref(), Some("work"));
        assert_eq!(s.focus().unwrap().map(|x| x.session), Some(3));
        let units = s.units_between(0, 1000).unwrap();
        assert_eq!(units.len(), 3);
        assert_eq!((units[0].started_at, units[0].ended_at, units[0].extension), (10, Some(40), 5));
        assert!(units[2].is_running());
        // The next session is the fourth.
        assert_eq!(s.add_session(&NewSession::default(), 400).unwrap().id, 4);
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
        let u = s.running_unit().unwrap().unwrap();
        assert_eq!((u.extension, u.break_extension), (0, 0));
        assert_eq!(s.session(1).unwrap().unwrap().title(), "g (expected: e)");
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
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_version_6_database_records_no_machine_for_its_agent_sessions() {
        let path = scratch("v6");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(&SCHEMA_V7.replace(",\n    machine     TEXT\n", "\n")).unwrap();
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
    fn a_version_7_database_keeps_all_but_the_targets_of_domains() {
        let path = scratch("v7");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V7).unwrap();
            c.pragma_update(None, "application_id", APP_ID).unwrap();
            c.pragma_update(None, "user_version", 7).unwrap();
            // Focus on 1, moved on to 3, which is active; 2 in the background, with its result.
            c.execute_batch(
                "INSERT INTO session (id, kind, parent, domain, project, goal, result, result_at, cancelled, started_at, ended_at) VALUES
                   (1, 'focus', NULL, 'work', 'p', 'a', NULL, NULL, 1, 0, 1800), (2, 'background', 1, NULL, 'q', 'b', 'R', 900, 0, 600, 900),
                   (3, 'focus', 1, 'work', 'p', 'c', NULL, NULL, 0, 1800, NULL);
                 INSERT INTO unit (id, started_at, ended_at, extension, break_extension, extended, alerted) VALUES (4, 0, 2700, 5, 3, 2, 1), (6, 3600, NULL, 0, 0, 0, 0);
                 INSERT INTO pause (id, started_at, ended_at) VALUES (1, 60, 120);
                 INSERT INTO agent_session (id, kind, state, since, machine) VALUES ('x', 'claude', 'waiting', 5, 'laptop');
                 INSERT INTO target VALUES ('work', 4); INSERT INTO day_target VALUES ('work', '1970-01-01', 2);
                 INSERT INTO project VALUES ('p', 'work'); INSERT INTO strategy VALUES ('music', 'free'); INSERT INTO setting VALUES ('due-length', '50');",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&path).unwrap();
        let spans: Vec<_> = s.spans_between(0, Ts::MAX).unwrap().iter().map(|f| (f.id, f.session, f.started_at, f.ended_at)).collect();
        assert_eq!(spans, [(1, 1, 0, Some(1800)), (3, 3, 1800, None)]);
        let all = s.sessions().unwrap();
        assert_eq!(all.iter().map(|x| (x.id, x.title(), x.cancelled)).collect::<Vec<_>>(), [(1, "a", true), (2, "b", false), (3, "c", false)]);
        assert_eq!((all[1].result.as_deref(), all[1].result_at, all[1].ended_at), (Some("R"), Some(900), Some(900)));
        let u = s.units_between(0, Ts::MAX).unwrap();
        assert_eq!(u[0], Unit { id: 4, started_at: 0, ended_at: Some(2700), extension: 5, break_extension: 3, alerted: true });
        assert!(u[1].is_running());
        assert_eq!(s.pauses_between(0, Ts::MAX).unwrap().len(), 1);
        assert_eq!(s.agent("x").unwrap().unwrap().machine.as_deref(), Some("laptop"));
        assert_eq!((s.day_target("1970-01-01").unwrap(), s.setting("due-length").unwrap().as_deref()), (None, Some("50")));
        assert_eq!(s.strategies().unwrap(), [("music".to_string(), Strategy::Free)]);
        drop(s);
        let _ = std::fs::remove_file(&path);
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
            let v4 = SCHEMA_V7.replace("break_extension", "pause_extension").replace(PAUSE_TABLE, "").replace("    cancelled   INTEGER NOT NULL DEFAULT 0,\n", "").replace(",\n    machine     TEXT\n", "\n");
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
        assert_eq!((u.extension, u.break_extension), (3, 5));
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
        assert!(!svc.pause().unwrap(), "a pause of the break");
        drop(svc);
        let _ = std::fs::remove_file(&path);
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
    fn processes_that_start_at_once_share_one_focus() {
        let path = scratch("race");
        drop(SqliteStore::open(&path).unwrap());
        let started = |i: usize| {
            let path = path.clone();
            std::thread::spawn(move || {
                let svc = Service::new(SqliteStore::open(&path).unwrap(), Box::new(FixedClock::new(1000)));
                svc.start(start(&format!("g{i}"))).unwrap().id
            })
        };
        let mut ids: Vec<Id> = (0..4).map(started).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        assert_eq!(ids, [1, 2, 3, 4]);
        let s = SqliteStore::open(&path).unwrap();
        assert_eq!(s.spans_between(0, Ts::MAX).unwrap().iter().filter(|f| f.ended_at.is_none()).count(), 1);
        assert_eq!(s.units_between(0, Ts::MAX).unwrap().len(), 1, "the first starts it, the others take it over");
        drop(s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn looking_at_the_state_writes_nothing() {
        let clock = Arc::new(FixedClock::new(12 * 3600));
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
        svc.start(start("g")).unwrap();
        // The next day finds no focus (@session/focus-day), but only a command writes that.
        clock.advance(24 * 3600);
        svc.look().unwrap();
        assert!(svc.focus().unwrap().is_none());
        svc.look_away();
        assert!(svc.store().running_unit().unwrap().is_some());
        svc.set_quiet(None).unwrap();
        assert!(svc.store().running_unit().unwrap().is_none());
    }

    #[test]
    fn one_frontend_alerts_once_and_not_while_quiet() {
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

    /// @setup/update-old-running
    #[test]
    fn nothing_is_written_once_a_newer_dwa_changed_the_format() {
        let db = std::env::temp_dir().join(format!("dwa-store-newer-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let old = SqliteStore::open(&db).unwrap();
        let newer = Connection::open(&db).unwrap();
        old.begin().unwrap();
        old.commit().unwrap();
        newer.pragma_update(None, "user_version", VERSION + 1).unwrap();
        assert!(old.begin().unwrap_err().to_string().contains("newer dwa"));
        assert!(old.connection().is_autocommit(), "no transaction stays open");
        newer.pragma_update(None, "user_version", VERSION).unwrap();
        old.begin().unwrap();
        old.rollback().unwrap();
        for f in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{f}", db.display()));
        }
    }
}
