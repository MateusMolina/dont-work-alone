//! A local ticket board in its own SQLite file, separate from user data.

use crate::*;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::{Path, PathBuf};

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE ticket (
    id          INTEGER PRIMARY KEY,
    created_at  INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    title       TEXT NOT NULL,
    body        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'open',
    source      TEXT NOT NULL,
    app_version TEXT NOT NULL
);
CREATE TABLE vote (
    id          INTEGER PRIMARY KEY,
    ticket_id   INTEGER NOT NULL REFERENCES ticket(id),
    at          INTEGER NOT NULL,
    source      TEXT NOT NULL,
    reason      TEXT NOT NULL,
    voter       TEXT,
    UNIQUE (ticket_id, voter)
);
"#];

const SELECT: &str = "SELECT t.id, t.created_at, t.kind, t.title, t.body, t.status, t.source, t.app_version, COUNT(v.id)
     FROM ticket t LEFT JOIN vote v ON v.ticket_id = t.id";

pub struct SqliteBoard {
    conn: Connection,
    location: String,
}

fn err(e: rusqlite::Error) -> Error {
    Error::Board(e.to_string())
}

fn col<T: FromStr<Err = Error>>(s: String) -> rusqlite::Result<T> {
    s.parse().map_err(|e: Error| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
}

impl SqliteBoard {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::Board(format!("can't create {}: {e}", dir.display())))?;
        }
        Self::init(Connection::open(path).map_err(err)?, path.display().to_string())
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(err)?, ":memory:".into())
    }

    fn init(conn: Connection, location: String) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(err)?;
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).map_err(err)?;
        let version: usize = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(err)?;
        for (i, m) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.unchecked_transaction().map_err(err)?;
            tx.execute_batch(m).map_err(err)?;
            tx.pragma_update(None, "user_version", i + 1).map_err(err)?;
            tx.commit().map_err(err)?;
        }
        Ok(SqliteBoard { conn, location })
    }

    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.location)
    }

    fn row(r: &Row) -> rusqlite::Result<Ticket> {
        Ok(Ticket {
            id: r.get(0)?,
            created_at: r.get(1)?,
            kind: col(r.get(2)?)?,
            title: r.get(3)?,
            body: r.get(4)?,
            status: col(r.get(5)?)?,
            source: col(r.get(6)?)?,
            app_version: r.get(7)?,
            votes: r.get(8)?,
        })
    }
}

impl TicketBoard for SqliteBoard {
    fn raise(&self, t: &NewTicket) -> Result<Ticket> {
        if t.title.trim().is_empty() {
            return Err(Error::Invalid("a ticket needs a title".into()));
        }
        let tx = self.conn.unchecked_transaction().map_err(err)?;
        tx.execute(
            "INSERT INTO ticket (created_at, kind, title, body, status, source, app_version) VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6)",
            params![t.first_vote.at, t.kind.as_str(), t.title.trim(), t.body.trim(), t.source.as_str(), t.app_version],
        )
        .map_err(err)?;
        let id = tx.last_insert_rowid();
        let v = &t.first_vote;
        tx.execute(
            "INSERT INTO vote (ticket_id, at, source, reason, voter) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, v.at, v.source.as_str(), v.reason, v.voter],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        self.get(id)?.ok_or_else(|| Error::Board("ticket vanished".into()))
    }

    fn vote(&self, id: TicketId, v: &Vote) -> Result<bool> {
        let n = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO vote (ticket_id, at, source, reason, voter) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, v.at, v.source.as_str(), v.reason, v.voter],
            )
            .map_err(err)?;
        Ok(n > 0)
    }

    fn set_status(&self, id: TicketId, status: Status) -> Result<()> {
        let n = self.conn.execute("UPDATE ticket SET status = ?2 WHERE id = ?1", params![id, status.as_str()]).map_err(err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("no ticket {id}")));
        }
        Ok(())
    }

    fn list(&self, include_closed: bool) -> Result<Vec<Ticket>> {
        let filter = if include_closed { "" } else { "WHERE t.status = 'open'" };
        let sql = format!("{SELECT} {filter} GROUP BY t.id ORDER BY t.status = 'closed', COUNT(v.id) DESC, t.created_at DESC");
        let mut stmt = self.conn.prepare(&sql).map_err(err)?;
        let rows = stmt.query_map([], Self::row).map_err(err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)
    }

    fn get(&self, id: TicketId) -> Result<Option<Ticket>> {
        self.conn.query_row(&format!("{SELECT} WHERE t.id = ?1 GROUP BY t.id"), [id], Self::row).optional().map_err(err)
    }

    fn votes(&self, id: TicketId) -> Result<Vec<Vote>> {
        let mut stmt =
            self.conn.prepare("SELECT at, source, reason, voter FROM vote WHERE ticket_id = ?1 ORDER BY at, id").map_err(err)?;
        let rows = stmt
            .query_map([id], |r| Ok(Vote { at: r.get(0)?, source: col(r.get(1)?)?, reason: r.get(2)?, voter: r.get(3)? }))
            .map_err(err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)
    }

    fn location(&self) -> String {
        self.location.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(title: &str, voter: Option<&str>) -> NewTicket {
        NewTicket {
            kind: Kind::Feature,
            title: title.into(),
            body: "b".into(),
            source: Source::Agent,
            app_version: "0.1.0".into(),
            first_vote: Vote { at: 10, source: Source::Agent, reason: "raised".into(), voter: voter.map(Into::into) },
        }
    }

    #[test]
    fn raise_vote_list() {
        let b = SqliteBoard::open_in_memory().unwrap();
        let a = b.raise(&new("A", Some("conv-1"))).unwrap();
        let c = b.raise(&new("C", None)).unwrap();
        assert_eq!(a.votes, 1);
        assert!(!b.vote(a.id, &Vote { at: 11, source: Source::Agent, reason: "dup".into(), voter: Some("conv-1".into()) }).unwrap());
        assert!(b.vote(a.id, &Vote { at: 12, source: Source::User, reason: "".into(), voter: None }).unwrap());
        assert!(b.vote(a.id, &Vote { at: 13, source: Source::User, reason: "".into(), voter: None }).unwrap());
        let list = b.list(false).unwrap();
        assert_eq!(list.iter().map(|t| (t.id, t.votes)).collect::<Vec<_>>(), vec![(a.id, 3), (c.id, 1)]);
        b.set_status(a.id, Status::Closed).unwrap();
        assert_eq!(b.list(false).unwrap().len(), 1);
        assert_eq!(b.list(true).unwrap().last().unwrap().id, a.id);
        assert_eq!(b.votes(a.id).unwrap().len(), 3);
        assert!(b.set_status(99, Status::Open).is_err());
        assert!(b.raise(&new(" ", None)).is_err());
    }
}
