//! SQLite implementation of [`dwa_core::store::Store`].

use dwa_core::model::*;
use dwa_core::store::{DomainUsage, Recency, Store};
use dwa_core::strategy::StrategyKind;
use dwa_core::time::Ts;
use dwa_core::timer::{Event, EventKind};
use dwa_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::Path;

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE domain (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    strategy    TEXT NOT NULL,
    notify      TEXT NOT NULL DEFAULT 'visual',
    fu_secs     INTEGER NOT NULL,
    sb_secs     INTEGER NOT NULL,
    lb_secs     INTEGER NOT NULL,
    archived    INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE project (
    id          INTEGER PRIMARY KEY,
    domain_id   INTEGER NOT NULL REFERENCES domain(id),
    slug        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name        TEXT NOT NULL,
    end_date    TEXT,
    strategy    TEXT,
    archived    INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE task (
    id          INTEGER PRIMARY KEY,
    project_id  INTEGER NOT NULL REFERENCES project(id),
    parent_id   INTEGER REFERENCES task(id),
    slug        TEXT NOT NULL COLLATE NOCASE,
    title       TEXT NOT NULL,
    status      TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    UNIQUE (project_id, slug)
);
CREATE TABLE focus_session (
    id          INTEGER PRIMARY KEY,
    domain_id   INTEGER NOT NULL REFERENCES domain(id),
    project_id  INTEGER REFERENCES project(id),
    task_id     INTEGER REFERENCES task(id),
    goal        TEXT NOT NULL,
    plan        TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX focus_session_created ON focus_session(created_at);
CREATE TABLE session_event (
    id          INTEGER PRIMARY KEY,
    session_id  INTEGER NOT NULL REFERENCES focus_session(id),
    at          INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    data        TEXT NOT NULL
);
CREATE INDEX session_event_session ON session_event(session_id, id);
CREATE TABLE daily_target (
    domain_id   INTEGER NOT NULL REFERENCES domain(id),
    day         TEXT NOT NULL,
    target_fu   INTEGER NOT NULL,
    PRIMARY KEY (domain_id, day)
);
CREATE TABLE log_entry (
    id          INTEGER PRIMARY KEY,
    session_id  INTEGER NOT NULL REFERENCES focus_session(id),
    at          INTEGER NOT NULL,
    body        TEXT NOT NULL
);
CREATE TABLE report (
    id            INTEGER PRIMARY KEY,
    session_id    INTEGER NOT NULL UNIQUE REFERENCES focus_session(id),
    at            INTEGER NOT NULL,
    body          TEXT NOT NULL,
    agent_session TEXT
);
CREATE TABLE agent_turn (
    id          INTEGER PRIMARY KEY,
    report_id   INTEGER NOT NULL REFERENCES report(id),
    at          INTEGER NOT NULL,
    role        TEXT NOT NULL,
    body        TEXT NOT NULL
);
CREATE TABLE mention (
    src_type    TEXT NOT NULL,
    src_id      INTEGER NOT NULL,
    ord         INTEGER NOT NULL,
    project_id  INTEGER REFERENCES project(id),
    task_id     INTEGER REFERENCES task(id),
    PRIMARY KEY (src_type, src_id, ord)
);
CREATE TABLE tag (
    src_type    TEXT NOT NULL,
    src_id      INTEGER NOT NULL,
    name        TEXT NOT NULL,
    source      TEXT NOT NULL,
    at          INTEGER NOT NULL,
    PRIMARY KEY (src_type, src_id, name)
);
CREATE INDEX tag_at ON tag(at);
CREATE TABLE setting (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
"#, r#"
CREATE TABLE trend (
    id          INTEGER PRIMARY KEY,
    at          INTEGER NOT NULL,
    domain_id   INTEGER REFERENCES domain(id),
    project_id  INTEGER REFERENCES project(id),
    report_id   INTEGER REFERENCES report(id),
    source      TEXT NOT NULL,
    body        TEXT NOT NULL
);
CREATE INDEX trend_domain ON trend(domain_id, at);
CREATE INDEX report_at ON report(at);
"#];

pub struct SqliteStore {
    conn: Connection,
}

fn db_err(e: rusqlite::Error) -> Error {
    Error::Storage(e.to_string())
}

fn json_err(e: serde_json::Error) -> Error {
    Error::Storage(format!("bad stored json: {e}"))
}

trait Q<T> {
    fn q(self) -> Result<T>;
}
impl<T> Q<T> for rusqlite::Result<T> {
    fn q(self) -> Result<T> {
        self.map_err(db_err)
    }
}

/// Converts JSON stored in a column inside a row-mapping closure.
fn from_json<T: serde::de::DeserializeOwned>(s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
}

fn parse_col<T: std::str::FromStr>(s: &str) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    s.parse::<T>().map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(json_err)
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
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
        let version: usize = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).q()?;
        for (i, m) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.unchecked_transaction().q()?;
            tx.execute_batch(m).q()?;
            tx.pragma_update(None, "user_version", i + 1).q()?;
            tx.commit().q()?;
        }
        Ok(SqliteStore { conn })
    }

    fn domain_row(r: &Row) -> rusqlite::Result<Domain> {
        Ok(Domain {
            id: r.get(0)?,
            name: r.get(1)?,
            strategy: from_json(&r.get::<_, String>(2)?)?,
            notify: parse_col(&r.get::<_, String>(3)?)?,
            durations: Durations { fu_secs: r.get(4)?, sb_secs: r.get(5)?, lb_secs: r.get(6)? },
            archived: r.get(7)?,
        })
    }

    fn project_row(r: &Row) -> rusqlite::Result<Project> {
        let strategy: Option<String> = r.get(5)?;
        Ok(Project {
            id: r.get(0)?,
            domain_id: r.get(1)?,
            slug: r.get(2)?,
            name: r.get(3)?,
            end_date: r.get(4)?,
            strategy: strategy.map(|s| from_json::<StrategyKind>(&s)).transpose()?,
            archived: r.get(6)?,
        })
    }

    fn task_row(r: &Row) -> rusqlite::Result<Task> {
        Ok(Task {
            id: r.get(0)?,
            project_id: r.get(1)?,
            parent_id: r.get(2)?,
            slug: r.get(3)?,
            title: r.get(4)?,
            status: parse_col(&r.get::<_, String>(5)?)?,
            created_at: r.get(6)?,
        })
    }

    fn session_row(r: &Row) -> rusqlite::Result<Session> {
        Ok(Session {
            id: r.get(0)?,
            domain_id: r.get(1)?,
            project_id: r.get(2)?,
            task_id: r.get(3)?,
            goal: r.get(4)?,
            plan: from_json(&r.get::<_, String>(5)?)?,
            created_at: r.get(6)?,
        })
    }

    fn event_row(r: &Row, offset: usize) -> rusqlite::Result<Event> {
        Ok(Event { at: r.get(offset)?, kind: from_json::<EventKind>(&r.get::<_, String>(offset + 1)?)? })
    }

    fn report_row(r: &Row) -> rusqlite::Result<Report> {
        Ok(Report { id: r.get(0)?, session_id: r.get(1)?, at: r.get(2)?, body: r.get(3)?, agent_session: r.get(4)? })
    }

    fn collect<T>(&self, sql: &str, p: impl rusqlite::Params, f: impl FnMut(&Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
        let mut stmt = self.conn.prepare_cached(sql).q()?;
        let rows = stmt.query_map(p, f).q()?;
        rows.collect::<rusqlite::Result<Vec<T>>>().q()
    }

    fn one<T>(&self, sql: &str, p: impl rusqlite::Params, f: impl FnOnce(&Row) -> rusqlite::Result<T>) -> Result<Option<T>> {
        self.conn.query_row(sql, p, f).optional().q()
    }
}

const DOMAIN_COLS: &str = "id, name, strategy, notify, fu_secs, sb_secs, lb_secs, archived";
const PROJECT_COLS: &str = "id, domain_id, slug, name, end_date, strategy, archived";
const TASK_COLS: &str = "id, project_id, parent_id, slug, title, status, created_at";
const SESSION_COLS: &str = "id, domain_id, project_id, task_id, goal, plan, created_at";
const REPORT_COLS: &str = "id, session_id, at, body, agent_session";

impl Store for SqliteStore {
    fn insert_domain(&self, d: &Domain) -> Result<Id> {
        self.conn
            .execute(
                "INSERT INTO domain (name, strategy, notify, fu_secs, sb_secs, lb_secs, archived) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![d.name, to_json(&d.strategy)?, d.notify.as_str(), d.durations.fu_secs, d.durations.sb_secs, d.durations.lb_secs, d.archived],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn update_domain(&self, d: &Domain) -> Result<()> {
        self.conn
            .execute(
                "UPDATE domain SET name = ?2, strategy = ?3, notify = ?4, fu_secs = ?5, sb_secs = ?6, lb_secs = ?7, archived = ?8 WHERE id = ?1",
                params![d.id, d.name, to_json(&d.strategy)?, d.notify.as_str(), d.durations.fu_secs, d.durations.sb_secs, d.durations.lb_secs, d.archived],
            )
            .q()?;
        Ok(())
    }

    fn domains(&self) -> Result<Vec<Domain>> {
        self.collect(&format!("SELECT {DOMAIN_COLS} FROM domain ORDER BY id"), [], Self::domain_row)
    }

    fn domain_usage(&self, id: Id) -> Result<DomainUsage> {
        let n = |sql: &str| -> Result<u32> { self.conn.query_row(sql, [id], |r| r.get(0)).q() };
        Ok(DomainUsage {
            sessions: n("SELECT COUNT(*) FROM focus_session WHERE domain_id = ?1")?,
            projects: n("SELECT COUNT(*) FROM project WHERE domain_id = ?1")?,
            tasks: n("SELECT COUNT(*) FROM task WHERE project_id IN (SELECT id FROM project WHERE domain_id = ?1)")?,
            reports: n("SELECT COUNT(*) FROM report WHERE session_id IN (SELECT id FROM focus_session WHERE domain_id = ?1)")?,
        })
    }

    fn delete_domain(&self, id: Id) -> Result<()> {
        const SESSIONS: &str = "(SELECT id FROM focus_session WHERE domain_id = ?1)";
        const PROJECTS: &str = "(SELECT id FROM project WHERE domain_id = ?1)";
        let logs = format!("(SELECT id FROM log_entry WHERE session_id IN {SESSIONS})");
        let reports = format!("(SELECT id FROM report WHERE session_id IN {SESSIONS})");
        let statements = [
            format!("DELETE FROM tag WHERE src_type = 'session' AND src_id IN {SESSIONS}"),
            format!("DELETE FROM mention WHERE src_type = 'session' AND src_id IN {SESSIONS}"),
            format!("DELETE FROM tag WHERE src_type = 'log' AND src_id IN {logs}"),
            format!("DELETE FROM mention WHERE src_type = 'log' AND src_id IN {logs}"),
            format!("DELETE FROM tag WHERE src_type = 'report' AND src_id IN {reports}"),
            format!("DELETE FROM mention WHERE src_type = 'report' AND src_id IN {reports}"),
            format!("DELETE FROM mention WHERE project_id IN {PROJECTS}"),
            format!("DELETE FROM agent_turn WHERE report_id IN {reports}"),
            format!("DELETE FROM trend WHERE domain_id = ?1 OR report_id IN {reports} OR project_id IN {PROJECTS}"),
            format!("DELETE FROM report WHERE session_id IN {SESSIONS}"),
            format!("DELETE FROM log_entry WHERE session_id IN {SESSIONS}"),
            format!("DELETE FROM session_event WHERE session_id IN {SESSIONS}"),
            "DELETE FROM focus_session WHERE domain_id = ?1".to_string(),
            format!("UPDATE task SET parent_id = NULL WHERE project_id IN {PROJECTS}"),
            format!("DELETE FROM task WHERE project_id IN {PROJECTS}"),
            "DELETE FROM project WHERE domain_id = ?1".to_string(),
            "DELETE FROM daily_target WHERE domain_id = ?1".to_string(),
            "DELETE FROM domain WHERE id = ?1".to_string(),
        ];
        let tx = self.conn.unchecked_transaction().q()?;
        for sql in &statements {
            tx.execute(sql, [id]).q()?;
        }
        tx.commit().q()
    }

    fn insert_project(&self, p: &Project) -> Result<Id> {
        let strategy = p.strategy.as_ref().map(to_json).transpose()?;
        self.conn
            .execute(
                "INSERT INTO project (domain_id, slug, name, end_date, strategy, archived) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![p.domain_id, p.slug, p.name, p.end_date, strategy, p.archived],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn update_project(&self, p: &Project) -> Result<()> {
        let strategy = p.strategy.as_ref().map(to_json).transpose()?;
        self.conn
            .execute(
                "UPDATE project SET domain_id = ?2, slug = ?3, name = ?4, end_date = ?5, strategy = ?6, archived = ?7 WHERE id = ?1",
                params![p.id, p.domain_id, p.slug, p.name, p.end_date, strategy, p.archived],
            )
            .q()?;
        Ok(())
    }

    fn projects(&self) -> Result<Vec<Project>> {
        self.collect(&format!("SELECT {PROJECT_COLS} FROM project ORDER BY slug"), [], Self::project_row)
    }

    fn insert_task(&self, t: &Task) -> Result<Id> {
        self.conn
            .execute(
                "INSERT INTO task (project_id, parent_id, slug, title, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![t.project_id, t.parent_id, t.slug, t.title, t.status.as_str(), t.created_at],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn update_task(&self, t: &Task) -> Result<()> {
        self.conn
            .execute(
                "UPDATE task SET project_id = ?2, parent_id = ?3, slug = ?4, title = ?5, status = ?6 WHERE id = ?1",
                params![t.id, t.project_id, t.parent_id, t.slug, t.title, t.status.as_str()],
            )
            .q()?;
        Ok(())
    }

    fn task(&self, id: Id) -> Result<Option<Task>> {
        self.one(&format!("SELECT {TASK_COLS} FROM task WHERE id = ?1"), [id], Self::task_row)
    }

    fn tasks(&self, project_id: Option<Id>) -> Result<Vec<Task>> {
        match project_id {
            Some(p) => self.collect(&format!("SELECT {TASK_COLS} FROM task WHERE project_id = ?1 ORDER BY id"), [p], Self::task_row),
            None => self.collect(&format!("SELECT {TASK_COLS} FROM task ORDER BY id"), [], Self::task_row),
        }
    }

    fn insert_session(&self, s: &Session) -> Result<Id> {
        self.conn
            .execute(
                "INSERT INTO focus_session (domain_id, project_id, task_id, goal, plan, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![s.domain_id, s.project_id, s.task_id, s.goal, to_json(&s.plan)?, s.created_at],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn session(&self, id: Id) -> Result<Option<Session>> {
        self.one(&format!("SELECT {SESSION_COLS} FROM focus_session WHERE id = ?1"), [id], Self::session_row)
    }

    fn latest_session(&self) -> Result<Option<Session>> {
        self.one(&format!("SELECT {SESSION_COLS} FROM focus_session ORDER BY id DESC LIMIT 1"), [], Self::session_row)
    }

    fn sessions_since(&self, since: Ts) -> Result<Vec<Session>> {
        self.collect(
            &format!("SELECT {SESSION_COLS} FROM focus_session WHERE created_at >= ?1 ORDER BY id"),
            [since],
            Self::session_row,
        )
    }

    fn append_event(&self, session_id: Id, ev: &Event) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO session_event (session_id, at, kind, data) VALUES (?1, ?2, ?3, ?4)",
                params![session_id, ev.at, ev.kind.name(), to_json(&ev.kind)?],
            )
            .q()?;
        Ok(())
    }

    fn events(&self, session_id: Id) -> Result<Vec<Event>> {
        self.collect("SELECT at, data FROM session_event WHERE session_id = ?1 ORDER BY id", [session_id], |r| {
            Self::event_row(r, 0)
        })
    }

    fn events_since(&self, since: Ts) -> Result<Vec<(Id, Event)>> {
        self.collect(
            "SELECT e.session_id, e.at, e.data FROM session_event e JOIN focus_session s ON s.id = e.session_id
             WHERE s.created_at >= ?1 ORDER BY e.session_id, e.id",
            [since],
            |r| Ok((r.get(0)?, Self::event_row(r, 1)?)),
        )
    }

    fn last_activity(&self, domain_id: Id) -> Result<Option<Ts>> {
        Ok(self
            .one(
                "SELECT MAX(e.at) FROM session_event e JOIN focus_session s ON s.id = e.session_id WHERE s.domain_id = ?1",
                [domain_id],
                |r| r.get::<_, Option<Ts>>(0),
            )?
            .flatten())
    }

    fn set_daily_target(&self, domain_id: Id, day: &str, target_fu: Option<u32>) -> Result<()> {
        match target_fu {
            Some(t) => self
                .conn
                .execute(
                    "INSERT INTO daily_target (domain_id, day, target_fu) VALUES (?1, ?2, ?3)
                     ON CONFLICT (domain_id, day) DO UPDATE SET target_fu = excluded.target_fu",
                    params![domain_id, day, t],
                )
                .q()?,
            None => self.conn.execute("DELETE FROM daily_target WHERE domain_id = ?1 AND day = ?2", params![domain_id, day]).q()?,
        };
        Ok(())
    }

    fn daily_target(&self, domain_id: Id, day: &str) -> Result<Option<u32>> {
        self.one("SELECT target_fu FROM daily_target WHERE domain_id = ?1 AND day = ?2", params![domain_id, day], |r| r.get(0))
    }

    fn insert_log(&self, l: &LogEntry) -> Result<Id> {
        self.conn
            .execute("INSERT INTO log_entry (session_id, at, body) VALUES (?1, ?2, ?3)", params![l.session_id, l.at, l.body])
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn logs(&self, session_id: Id) -> Result<Vec<LogEntry>> {
        self.collect("SELECT id, session_id, at, body FROM log_entry WHERE session_id = ?1 ORDER BY id", [session_id], |r| {
            Ok(LogEntry { id: r.get(0)?, session_id: r.get(1)?, at: r.get(2)?, body: r.get(3)? })
        })
    }

    fn insert_report(&self, r: &Report) -> Result<Id> {
        self.conn
            .execute(
                "INSERT INTO report (session_id, at, body, agent_session) VALUES (?1, ?2, ?3, ?4)",
                params![r.session_id, r.at, r.body, r.agent_session],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn update_report(&self, r: &Report) -> Result<()> {
        self.conn
            .execute("UPDATE report SET body = ?2, agent_session = ?3 WHERE id = ?1", params![r.id, r.body, r.agent_session])
            .q()?;
        Ok(())
    }

    fn report(&self, id: Id) -> Result<Option<Report>> {
        self.one(&format!("SELECT {REPORT_COLS} FROM report WHERE id = ?1"), [id], Self::report_row)
    }

    fn report_for_session(&self, session_id: Id) -> Result<Option<Report>> {
        self.one(&format!("SELECT {REPORT_COLS} FROM report WHERE session_id = ?1"), [session_id], Self::report_row)
    }

    fn append_agent_turn(&self, report_id: Id, t: &AgentTurn) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO agent_turn (report_id, at, role, body) VALUES (?1, ?2, ?3, ?4)",
                params![report_id, t.at, t.role, t.body],
            )
            .q()?;
        Ok(())
    }

    fn agent_turns(&self, report_id: Id) -> Result<Vec<AgentTurn>> {
        self.collect("SELECT at, role, body FROM agent_turn WHERE report_id = ?1 ORDER BY id", [report_id], |r| {
            Ok(AgentTurn { at: r.get(0)?, role: r.get(1)?, body: r.get(2)? })
        })
    }

    fn recent_reports(&self, domain_id: Id, before: Ts, limit: usize) -> Result<Vec<Report>> {
        self.collect(
            "SELECT r.id, r.session_id, r.at, r.body, r.agent_session FROM report r
             JOIN focus_session s ON s.id = r.session_id
             WHERE s.domain_id = ?1 AND r.at < ?2 ORDER BY r.at DESC, r.id DESC LIMIT ?3",
            params![domain_id, before, limit as i64],
            Self::report_row,
        )
    }

    fn insert_trend(&self, t: &Trend) -> Result<Id> {
        self.conn
            .execute(
                "INSERT INTO trend (at, domain_id, project_id, report_id, source, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![t.at, t.domain_id, t.project_id, t.report_id, t.source.as_str(), t.body],
            )
            .q()?;
        Ok(self.conn.last_insert_rowid())
    }

    fn trends(&self, domain_id: Option<Id>, limit: usize) -> Result<Vec<Trend>> {
        let row = |r: &Row| {
            Ok(Trend {
                id: r.get(0)?,
                at: r.get(1)?,
                domain_id: r.get(2)?,
                project_id: r.get(3)?,
                report_id: r.get(4)?,
                source: parse_col(&r.get::<_, String>(5)?)?,
                body: r.get(6)?,
            })
        };
        const COLS: &str = "id, at, domain_id, project_id, report_id, source, body";
        match domain_id {
            Some(d) => self.collect(
                &format!("SELECT {COLS} FROM trend WHERE domain_id = ?1 OR domain_id IS NULL ORDER BY at DESC, id DESC LIMIT ?2"),
                params![d, limit as i64],
                row,
            ),
            None => self.collect(&format!("SELECT {COLS} FROM trend ORDER BY at DESC, id DESC LIMIT ?1"), [limit as i64], row),
        }
    }

    fn set_mentions(&self, src: SrcType, src_id: Id, mentions: &[Mention]) -> Result<()> {
        let tx = self.conn.unchecked_transaction().q()?;
        tx.execute("DELETE FROM mention WHERE src_type = ?1 AND src_id = ?2", params![src.as_str(), src_id]).q()?;
        for m in mentions {
            tx.execute(
                "INSERT INTO mention (src_type, src_id, ord, project_id, task_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![src.as_str(), src_id, m.ord, m.project_id, m.task_id],
            )
            .q()?;
        }
        tx.commit().q()
    }

    fn add_tags(&self, src: SrcType, src_id: Id, tags: &[String], source: TagSource, at: Ts) -> Result<()> {
        for t in tags {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO tag (src_type, src_id, name, source, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![src.as_str(), src_id, t, source.as_str(), at],
                )
                .q()?;
        }
        Ok(())
    }

    fn tags_of(&self, src: SrcType, src_id: Id) -> Result<Vec<(String, TagSource)>> {
        self.collect(
            "SELECT name, source FROM tag WHERE src_type = ?1 AND src_id = ?2 ORDER BY rowid",
            params![src.as_str(), src_id],
            |r| Ok((r.get(0)?, parse_col(&r.get::<_, String>(1)?)?)),
        )
    }

    fn tag_counts(&self, since: Ts) -> Result<Vec<(String, TagSource, u32)>> {
        self.collect(
            "SELECT name, source, COUNT(*) AS n FROM tag WHERE at >= ?1 GROUP BY name, source ORDER BY n DESC, name",
            [since],
            |r| Ok((r.get(0)?, parse_col(&r.get::<_, String>(1)?)?, r.get(2)?)),
        )
    }

    fn recency(&self) -> Result<Vec<Recency>> {
        self.collect(
            "SELECT project_id, task_id, MAX(at) AS at FROM (
                 SELECT project_id, task_id, created_at AS at FROM focus_session WHERE project_id IS NOT NULL
                 UNION ALL
                 SELECT m.project_id, m.task_id, s.created_at FROM mention m JOIN focus_session s
                     ON m.src_type = 'session' AND s.id = m.src_id
                 UNION ALL
                 SELECT m.project_id, m.task_id, l.at FROM mention m JOIN log_entry l
                     ON m.src_type = 'log' AND l.id = m.src_id
             ) GROUP BY project_id, task_id ORDER BY at DESC",
            [],
            |r| Ok(Recency { project_id: r.get(0)?, task_id: r.get(1)?, at: r.get(2)? }),
        )
    }

    fn setting(&self, key: &str) -> Result<Option<String>> {
        self.one("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0))
    }

    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self
                .conn
                .execute(
                    "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                    params![key, v],
                )
                .q()?,
            None => self.conn.execute("DELETE FROM setting WHERE key = ?1", [key]).q()?,
        };
        Ok(())
    }
}
