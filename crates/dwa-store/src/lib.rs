//! SQLite implementation of [`dwa_core::store::Store`]: the schema and the rows. What they mean
//! is decided in `dwa_core::service`.

use dwa_core::model::*;
use dwa_core::store::Store;
use dwa_core::time::Ts;
use dwa_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use std::path::{Path, PathBuf};

/// Every table names its records by a text that no other machine gives to another, for a sync to
/// merge them by.
const SCHEMA: &str = r#"
CREATE TABLE stretch (
    id          TEXT PRIMARY KEY,
    machine     TEXT NOT NULL,
    repository  TEXT,
    folder      TEXT,
    agent       TEXT,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    seen_at     INTEGER NOT NULL
);
CREATE INDEX stretch_started ON stretch(started_at);
CREATE INDEX stretch_ended ON stretch(ended_at);
CREATE TABLE rest (
    id          TEXT PRIMARY KEY,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    extension   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX rest_started ON rest(started_at);
CREATE TABLE agent (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    repository  TEXT,
    folder      TEXT,
    branch      TEXT,
    machine     TEXT NOT NULL,
    state       TEXT NOT NULL,
    since       INTEGER NOT NULL,
    opened_at   INTEGER NOT NULL
);
CREATE TABLE day_target (
    day         TEXT PRIMARY KEY,
    target      INTEGER NOT NULL
);
CREATE TABLE setting (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
CREATE TABLE run (
    id          TEXT PRIMARY KEY,
    at          INTEGER NOT NULL,
    by          TEXT,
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

/// `PRAGMA user_version` of the schema. Those before 9 held sessions, goals and units: such a
/// state is copied beside itself, and a new one begun.
pub const VERSION: i64 = 9;
pub const FIRST: i64 = 9;
/// `PRAGMA application_id` of a dwa database ("dwa1"). A dwa before 9 empties a file without it,
/// where one with it is a newer dwa's, which it refuses.
const APP_ID: i64 = 0x6477_6131;

/// The programs of agents are this machine's alone: in the attached `local` database, which sync
/// never carries.
const LOCAL_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS local.agent_program (agent TEXT PRIMARY KEY, pid INTEGER NOT NULL, \
    started INTEGER NOT NULL, seen_at INTEGER NOT NULL, in_pane INTEGER NOT NULL);";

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

const STRETCH_COLS: &str = "id, machine, repository, folder, agent, started_at, ended_at, seen_at";
const REST_COLS: &str = "id, started_at, ended_at, extension";
const AGENT_COLS: &str = "id, kind, repository, folder, branch, machine, state, since, opened_at";
const PROGRAM_COLS: &str = "agent, pid, started, seen_at, in_pane";
const RUN_COLS: &str = "id, at, by, kind, answer, tier, model, runner, pool, tokens, outcome, asked";
const RUN_AGENT_COLS: &str = "id, run, start, agent, model, tokens, started_at, ended_at, continued";

fn stretch_row(r: &Row) -> rusqlite::Result<Stretch> {
    Ok(Stretch {
        id: r.get(0)?,
        machine: r.get(1)?,
        home: Home::of(r.get(2)?, r.get(3)?),
        agent: r.get(4)?,
        started_at: r.get(5)?,
        ended_at: r.get(6)?,
        seen_at: r.get(7)?,
    })
}

fn rest_row(r: &Row) -> rusqlite::Result<Rest> {
    Ok(Rest { id: r.get(0)?, started_at: r.get(1)?, ended_at: r.get(2)?, extension: r.get(3)? })
}

fn agent_row(r: &Row) -> rusqlite::Result<Agent> {
    let state: String = r.get(6)?;
    Ok(Agent {
        id: r.get(0)?,
        kind: r.get(1)?,
        repository: r.get(2)?,
        folder: r.get(3)?,
        branch: r.get(4)?,
        machine: r.get(5)?,
        state: AgentState::parse(&state).unwrap_or(AgentState::Closed),
        since: r.get(7)?,
        opened_at: r.get(8)?,
    })
}

fn program_row(r: &Row) -> rusqlite::Result<Program> {
    Ok(Program { agent: r.get(0)?, pid: r.get(1)?, started: r.get(2)?, seen_at: r.get(3)?, in_pane: r.get(4)? })
}

fn run_row(r: &Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        at: r.get(1)?,
        by: r.get(2)?,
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

fn version(conn: &Connection) -> Result<i64> {
    conn.query_row("PRAGMA main.user_version", [], |r| r.get(0)).q()
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_keeping(path, None).map(|(s, _)| s)
    }

    /// `open`, which before it begins a state anew makes a complete copy of what was there, at
    /// the path `copy` gives for the version of its format; that path.
    pub fn open_keeping(path: &Path, copy: Option<&dyn Fn(i64) -> PathBuf>) -> Result<(Self, Option<PathBuf>)> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| Error::Storage(format!("can't create {}: {e}", dir.display())))?;
        }
        let mut kept = None;
        // By a connection of its own, while the one that changes the format keeps others from
        // writing.
        let store = Self::init(Connection::open(path).q()?, |version| {
            let Some(copy) = copy else { return Ok(()) };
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

    /// `keep` is called with the version of a state that is about to go, once no other process
    /// can write to it any more.
    fn init(conn: Connection, keep: impl FnOnce(i64) -> Result<()>) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5)).q()?;
        // WAL lets every process read while one writes.
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).q()?;
        if version(&conn)? < FIRST {
            conn.execute_batch("PRAGMA foreign_keys = OFF;").q()?;
            let tx = rusqlite::Transaction::new_unchecked(&conn, TransactionBehavior::Immediate).q()?;
            // Another process may have done it meanwhile.
            let was = version(&tx)?;
            if was < FIRST {
                let tables: Vec<String> = {
                    let mut st = tx.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").q()?;
                    let rows = st.query_map([], |r| r.get(0)).q()?;
                    rows.collect::<rusqlite::Result<_>>().q()?
                };
                if !tables.is_empty() {
                    keep(was)?;
                }
                for t in tables {
                    tx.execute_batch(&format!("DROP TABLE \"{}\";", t.replace('"', "\"\""))).q()?;
                }
                tx.execute_batch(SCHEMA).q()?;
                tx.pragma_update(None, "application_id", APP_ID).q()?;
                tx.pragma_update(None, "user_version", VERSION).q()?;
            }
            tx.commit().q()?;
        }
        let version = version(&conn)?;
        if version > VERSION {
            return Err(Error::Storage(format!("the state is from a newer dwa (schema {version}, this one knows {VERSION}): update dwa")));
        }
        // Until `with_local` names this machine's file, its records live in memory.
        conn.execute_batch("ATTACH DATABASE ':memory:' AS local;").q()?;
        conn.execute_batch(LOCAL_SCHEMA).q()?;
        Ok(SqliteStore { conn })
    }

    /// Keeps this machine's own records in the file at `path`, beside the state but never synced.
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

    fn run(&self, sql: &str, p: impl rusqlite::Params) -> Result<()> {
        self.conn.prepare_cached(sql).q()?.execute(p).q()?;
        Ok(())
    }

    /// Writes a row of `table` over the one with its key, the first of `cols`, or adds it. The
    /// rows keep the order they were added in.
    fn put(&self, table: &str, cols: &str, p: impl rusqlite::Params) -> Result<()> {
        let marks = vec!["?"; cols.split(',').count()].join(", ");
        let mut names = cols.split(", ");
        let key = names.next().unwrap_or_default();
        let sets: Vec<String> = names.map(|c| format!("{c} = excluded.{c}")).collect();
        self.run(&format!("INSERT INTO {table} ({cols}) VALUES ({marks}) ON CONFLICT ({key}) DO UPDATE SET {}", sets.join(", ")), p)
    }
}

impl Store for SqliteStore {
    fn begin(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE").q()?;
        // A newer dwa may have changed the format since this one opened it: it writes nothing.
        let version = version(&self.conn)?;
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

    fn stretches_since(&self, from: Ts) -> Result<Vec<Stretch>> {
        self.rows(STRETCH_COLS, "stretch", "WHERE ended_at IS NULL OR ended_at > ?1 ORDER BY started_at, id", [from], stretch_row)
    }

    fn put_stretch(&self, s: &Stretch) -> Result<()> {
        self.put("stretch", STRETCH_COLS, params![s.id, s.machine, s.home.repository(), s.home.folder(), s.agent, s.started_at, s.ended_at, s.seen_at])
    }

    fn remove_stretch(&self, id: &str) -> Result<()> {
        self.run("DELETE FROM stretch WHERE id = ?1", [id])
    }

    fn last_rest(&self) -> Result<Option<Rest>> {
        Ok(self.rows(REST_COLS, "rest", "ORDER BY started_at DESC, id DESC LIMIT 1", [], rest_row)?.pop())
    }

    fn put_rest(&self, r: &Rest) -> Result<()> {
        self.put("rest", REST_COLS, params![r.id, r.started_at, r.ended_at, r.extension])
    }

    fn agent(&self, id: &str) -> Result<Option<Agent>> {
        Ok(self.rows(AGENT_COLS, "agent", "WHERE id = ?1", [id], agent_row)?.pop())
    }

    fn open_agents(&self) -> Result<Vec<Agent>> {
        self.rows(AGENT_COLS, "agent", "WHERE state <> 'closed' ORDER BY opened_at, id", [], agent_row)
    }

    fn put_agent(&self, a: &Agent) -> Result<()> {
        self.put("agent", AGENT_COLS, params![a.id, a.kind, a.repository, a.folder, a.branch, a.machine, a.state.name(), a.since, a.opened_at])
    }

    fn rename_agent(&self, old: &str, new: &str) -> Result<()> {
        for sql in [
            "UPDATE agent SET id = ?2 WHERE id = ?1",
            "UPDATE stretch SET agent = ?2 WHERE agent = ?1",
            "UPDATE run SET by = ?2 WHERE by = ?1",
        ] {
            self.run(sql, [old, new])?;
        }
        Ok(())
    }

    fn day_target(&self, day: &str) -> Result<Option<u32>> {
        self.conn.query_row("SELECT target FROM day_target WHERE day = ?1", [day], |r| r.get(0)).optional().q()
    }

    fn set_day_target(&self, day: &str, target: u32) -> Result<()> {
        self.put("day_target", "day, target", params![day, target])
    }

    fn runs(&self) -> Result<Vec<Run>> {
        self.rows(RUN_COLS, "run", "ORDER BY at, rowid", [], run_row)
    }

    fn put_run(&self, r: &Run) -> Result<()> {
        self.put("run", RUN_COLS, params![r.id, r.at, r.by, r.kind, r.answer, r.tier, r.model, r.runner, r.pool, r.tokens, r.outcome, r.asked])
    }

    fn run_agents(&self) -> Result<Vec<RunAgent>> {
        self.rows(RUN_AGENT_COLS, "run_agent", "ORDER BY started_at, rowid", [], run_agent_row)
    }

    fn run_agents_at_work(&self, since: Ts) -> Result<Vec<RunAgent>> {
        self.rows(RUN_AGENT_COLS, "run_agent", "WHERE ended_at IS NULL AND started_at > ?1 ORDER BY started_at, rowid", [since], run_agent_row)
    }

    fn put_run_agent(&self, a: &RunAgent) -> Result<()> {
        self.put("run_agent", RUN_AGENT_COLS, params![a.id, a.run, a.start, a.agent, a.model, a.tokens, a.started_at, a.ended_at, a.continued])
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

    fn programs(&self) -> Result<Vec<Program>> {
        self.rows(PROGRAM_COLS, "local.agent_program", "ORDER BY seen_at, agent", [], program_row)
    }

    fn put_program(&self, p: &Program) -> Result<()> {
        self.put("local.agent_program", PROGRAM_COLS, params![p.agent, p.pid, p.started, p.seen_at, p.in_pane])
    }

    fn remove_program(&self, agent: &str) -> Result<()> {
        self.run("DELETE FROM local.agent_program WHERE agent = ?1", [agent])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("dwa-store-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
        fn db(&self) -> PathBuf {
            self.0.join("dwa.db")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn count(path: &Path, sql: &str) -> i64 {
        Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn an_older_state_is_copied_and_a_new_one_begun() {
        let d = Scratch::new("older");
        let c = Connection::open(d.db()).unwrap();
        c.execute_batch("CREATE TABLE session (id INTEGER PRIMARY KEY); INSERT INTO session VALUES (7); PRAGMA user_version = 8;").unwrap();
        drop(c);
        let copy = |v: i64| d.0.join(format!("copy-{v}"));
        let (s, kept) = SqliteStore::open_keeping(&d.db(), Some(&copy)).unwrap();
        assert_eq!(kept, Some(copy(8)));
        assert_eq!(count(&copy(8), "SELECT id FROM session"), 7);
        assert_eq!(count(&d.db(), "PRAGMA application_id"), APP_ID, "or an older dwa empties it");
        assert_eq!(count(&d.db(), "SELECT count(*) FROM sqlite_master WHERE name = 'session'"), 0);
        s.set_setting("day-start", Some("5")).unwrap();
        drop(s);
        // Once only: what the new one holds stays.
        let (s, kept) = SqliteStore::open_keeping(&d.db(), Some(&copy)).unwrap();
        assert_eq!((kept, s.setting("day-start").unwrap().as_deref()), (None, Some("5")));
    }

    #[test]
    fn a_newer_state_is_refused_and_one_that_got_newer_is_not_written() {
        let d = Scratch::new("newer");
        let s = SqliteStore::open(&d.db()).unwrap();
        Connection::open(d.db()).unwrap().pragma_update(None, "user_version", VERSION + 1).unwrap();
        assert!(s.atomically(|| s.set_setting("day-start", Some("5"))).unwrap_err().to_string().contains("start dwa again"));
        assert!(SqliteStore::open(&d.db()).err().unwrap().to_string().contains("update dwa"));
        assert_eq!(count(&d.db(), "SELECT count(*) FROM setting"), 0);
    }

    #[test]
    fn what_is_this_machines_alone_is_not_in_the_state() {
        let d = Scratch::new("local");
        let s = SqliteStore::open(&d.db()).unwrap().with_local(&d.0.join("local.db")).unwrap();
        let p = Program { agent: "a".into(), pid: 1, started: 2, seen_at: 3, in_pane: true };
        s.put_program(&p).unwrap();
        assert_eq!(s.programs().unwrap(), [p]);
        assert_eq!(count(&d.db(), "SELECT count(*) FROM sqlite_master WHERE name = 'agent_program'"), 0);
        s.remove_program("a").unwrap();
        assert!(s.programs().unwrap().is_empty());
    }

    #[test]
    fn a_transaction_that_fails_leaves_no_trace() {
        let s = SqliteStore::open_in_memory().unwrap();
        let r: Result<()> = s.atomically(|| {
            s.set_day_target("2026-12-03", 3)?;
            Err(Error::invalid("no"))
        });
        assert!(r.is_err() && s.day_target("2026-12-03").unwrap().is_none());
    }

    #[test]
    fn rows_come_back_as_they_were_put() {
        let s = SqliteStore::open_in_memory().unwrap();
        let mut one = Stretch { id: "s".into(), machine: "m".into(), home: Home::Folder("/x".into()), agent: Some("a".into()), started_at: 10, ended_at: None, seen_at: 10 };
        s.put_stretch(&one).unwrap();
        one.ended_at = Some(20);
        s.put_stretch(&one).unwrap();
        assert_eq!((s.stretches_since(19).unwrap(), s.stretches_since(20).unwrap()), (vec![one], vec![]));
        let agent = |id: &str, state, opened_at| Agent {
            id: id.into(), kind: "claude".into(), repository: Some("r".into()), folder: Some("/x".into()), branch: None, machine: "m".into(), state, since: 5, opened_at,
        };
        for a in [agent("b", AgentState::Working, 7), agent("a", AgentState::Done, 6), agent("c", AgentState::Closed, 5)] {
            s.put_agent(&a).unwrap();
            assert_eq!(s.agent(&a.id).unwrap(), Some(a));
        }
        s.put_run(&Run { id: "r".into(), by: Some("a".into()), ..Run::default() }).unwrap();
        s.rename_agent("a", "z").unwrap();
        assert_eq!(s.open_agents().unwrap().iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["z", "b"]);
        assert_eq!((s.runs().unwrap()[0].by.as_deref(), s.stretches_since(0).unwrap()[0].agent.as_deref()), (Some("z"), Some("z")));
        for at in [3, 9, 6] {
            s.put_rest(&Rest { id: format!("r{at}"), started_at: at, ended_at: None, extension: 0 }).unwrap();
        }
        assert_eq!(s.last_rest().unwrap().unwrap().started_at, 9);
    }
}
