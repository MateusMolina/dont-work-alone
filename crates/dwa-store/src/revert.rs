//! Reverting the latest revertible action (@session/revertible-action, @session/revert,
//! @session/revert-fail).
//!
//! A revertible action records, in the same transaction, the rows it changed as they were
//! before (only those: its before-images), and a fingerprint of the state as it left it. A
//! revert puts those rows back, but only while the state still has that fingerprint: anything
//! else that changed it since, here, from another frontend or by a merge from another machine,
//! makes the revert fail. The record lives in the `local` database, attached beside the state:
//! it is this machine's, and sync, which reads only the main database, never carries it.

use dwa_core::model::{Id, Reverted};
use dwa_core::time::Ts;
use dwa_core::{Error, Result};
use rusqlite::types::Value;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;

/// The table that holds the one revert record, in the attached `local` database.
pub const LOCAL_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS local.revert (\
    id INTEGER PRIMARY KEY CHECK (id = 1), action TEXT NOT NULL, at INTEGER NOT NULL, \
    fingerprint INTEGER NOT NULL, rows TEXT NOT NULL)";

/// How long after it an action can be reverted, in seconds.
pub const WINDOW: Ts = 10 * 60;

/// The tables a revertible action changes, each with its key column.
const TRACKED: &[(&str, &str)] = &[("session", "id"), ("unit", "id"), ("pause", "id"), ("agent_session", "id")];

/// What the fingerprint reads: the whole state, but what `dwa agent` changes (an agent
/// session's state and since when, @workspace/agent-state-set) and whether a unit was alerted,
/// which is no part of the state (@dwa/state).
const FINGERPRINTED: &[&str] = &[
    "SELECT * FROM main.session ORDER BY id",
    "SELECT id, started_at, ended_at, extension, break_extension, extended FROM main.unit ORDER BY id",
    "SELECT * FROM main.pause ORDER BY id",
    "SELECT id, kind, folder, machine FROM main.agent_session ORDER BY id",
    "SELECT * FROM main.project ORDER BY name",
    "SELECT * FROM main.strategy ORDER BY domain",
    "SELECT * FROM main.target ORDER BY domain",
    "SELECT * FROM main.day_target ORDER BY domain, day",
    "SELECT * FROM main.setting ORDER BY key",
];

trait Q<T> {
    fn q(self) -> Result<T>;
}
impl<T> Q<T> for rusqlite::Result<T> {
    fn q(self) -> Result<T> {
        self.map_err(|e| Error::Storage(e.to_string()))
    }
}

/// The rows of a tracked table: its columns, and each row by its key.
pub struct Table {
    cols: Vec<String>,
    rows: BTreeMap<String, Vec<Value>>,
}

/// The tracked tables as they are now.
pub type Snapshot = Vec<Table>;

fn key_of(v: &Value) -> String {
    match v {
        Value::Integer(i) => format!("i{i}"),
        Value::Text(t) => format!("t{t}"),
        other => format!("{other:?}"),
    }
}

pub fn snapshot(c: &Connection) -> Result<Snapshot> {
    let mut out = Vec::new();
    for (table, key) in TRACKED {
        let mut st = c.prepare(&format!("SELECT * FROM main.{table}")).q()?;
        let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let k = cols.iter().position(|c| c == key).expect("every tracked table has its key column");
        let n = cols.len();
        let mut rows = BTreeMap::new();
        let mut q = st.query([]).q()?;
        while let Some(r) = q.next().q()? {
            let vals: Vec<Value> = (0..n).map(|i| r.get::<_, Value>(i)).collect::<rusqlite::Result<_>>().q()?;
            rows.insert(key_of(&vals[k]), vals);
        }
        out.push(Table { cols, rows });
    }
    Ok(out)
}

fn to_json(v: &Value) -> Json {
    match v {
        Value::Null => Json::Null,
        Value::Integer(i) => json!(i),
        Value::Real(f) => json!(f),
        Value::Text(t) => json!(t),
        Value::Blob(b) => json!(b),
    }
}

fn from_json(v: &Json) -> Value {
    match v {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Integer(*b as i64),
        Json::Number(n) => n.as_i64().map(Value::Integer).unwrap_or_else(|| Value::Real(n.as_f64().unwrap_or(0.0))),
        Json::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// The rows that differ between `before` and `after`: each with its table, its key and its
/// before-image (`null` for a row the action added). Also the ids of the sessions it started,
/// ended, changed or removed.
fn diff(before: &Snapshot, after: &Snapshot) -> (Vec<Json>, Vec<Id>) {
    let mut out = Vec::new();
    let mut sessions = Vec::new();
    for (i, (table, key)) in TRACKED.iter().enumerate() {
        let (b, a) = (&before[i], &after[i]);
        let k = b.cols.iter().position(|c| c == key).expect("key column");
        for (id, row) in &b.rows {
            if a.rows.get(id) != Some(row) {
                out.push(json!({"table": table, "key": to_json(&row[k]), "cols": b.cols, "before": row.iter().map(to_json).collect::<Vec<_>>()}));
                if *table == "session" {
                    if let Value::Integer(n) = row[k] {
                        sessions.push(n);
                    }
                }
            }
        }
        for (id, row) in &a.rows {
            if !b.rows.contains_key(id) {
                out.push(json!({"table": table, "key": to_json(&row[k]), "cols": a.cols, "before": null}));
                if *table == "session" {
                    if let Value::Integer(n) = row[k] {
                        sessions.push(n);
                    }
                }
            }
        }
    }
    (out, sessions)
}

/// FNV-1a over the state as `FINGERPRINTED` reads it: stable across builds.
pub fn fingerprint(c: &Connection) -> Result<i64> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= *x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for sql in FINGERPRINTED {
        eat(sql.as_bytes());
        let mut st = c.prepare(sql).q()?;
        let n = st.column_count();
        let mut rows = st.query([]).q()?;
        while let Some(r) = rows.next().q()? {
            eat(b"r");
            for i in 0..n {
                let field = match r.get::<_, Value>(i).q()? {
                    Value::Null => vec![b'0'],
                    Value::Integer(v) => [&[b'i'][..], &v.to_le_bytes()].concat(),
                    Value::Real(v) => [&[b'f'][..], &v.to_bits().to_le_bytes()].concat(),
                    Value::Text(t) => [&[b'x'][..], &(t.len() as u64).to_le_bytes(), t.as_bytes()].concat(),
                    Value::Blob(b) => [&[b'b'][..], &(b.len() as u64).to_le_bytes(), &b].concat(),
                };
                eat(&field);
            }
        }
    }
    Ok(h as i64)
}

/// Records `action`, made at `at`, as the one to revert, when it changed anything since `before`.
pub fn record(c: &Connection, action: &str, at: Ts, before: &Snapshot) -> Result<()> {
    let after = snapshot(c)?;
    let (rows, sessions) = diff(before, &after);
    if rows.is_empty() {
        return Ok(());
    }
    let rec = json!({"rows": rows, "sessions": sessions});
    c.execute(
        "INSERT OR REPLACE INTO local.revert (id, action, at, fingerprint, rows) VALUES (1, ?1, ?2, ?3, ?4)",
        params![action, at, fingerprint(c)?, rec.to_string()],
    )
    .q()?;
    Ok(())
}

/// Puts back what the recorded action changed, if it is still the latest change and at most
/// `WINDOW` seconds old at `now`, and forgets it.
pub fn revert(c: &Connection, now: Ts) -> Result<Reverted> {
    let rec: Option<(String, Ts, i64, String)> = c
        .query_row("SELECT action, at, fingerprint, rows FROM local.revert WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .q()?;
    let Some((action, at, fp, rows)) = rec else {
        return Err(Error::invalid("nothing to revert: no action that can be reverted was made on this machine since the last revert"));
    };
    let reverted = |sessions: &[Id]| Reverted { action: action.clone(), sessions: sessions.to_vec() };
    if now - at > WINDOW {
        return Err(Error::invalid(format!(
            "`dwa {action}` was more than {} minutes ago: change the session with `dwa edit` instead",
            WINDOW / 60
        )));
    }
    if fingerprint(c)? != fp {
        return Err(Error::invalid(format!(
            "the state has changed since `dwa {action}`: reverting it would undo that too (change the session with `dwa edit` instead)"
        )));
    }
    let rec: Json = serde_json::from_str(&rows).map_err(|e| Error::Storage(format!("the revert record: {e}")))?;
    for row in rec["rows"].as_array().into_iter().flatten() {
        let table = row["table"].as_str().unwrap_or_default();
        let Some((_, key)) = TRACKED.iter().find(|(t, _)| *t == table) else { continue };
        let k = from_json(&row["key"]);
        match row["before"].as_array() {
            None => {
                c.execute(&format!("DELETE FROM main.{table} WHERE {key} = ?1"), [k]).q()?;
            }
            Some(vals) => {
                let cols: Vec<&str> = row["cols"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
                let vals: Vec<Value> = vals.iter().map(from_json).collect();
                c.execute(
                    &format!("INSERT OR REPLACE INTO main.{table} ({}) VALUES ({})", cols.join(", "), marks.join(", ")),
                    rusqlite::params_from_iter(vals),
                )
                .q()?;
            }
        }
    }
    let sessions: Vec<Id> = rec["sessions"].as_array().into_iter().flatten().filter_map(Json::as_i64).collect();
    c.execute("DELETE FROM local.revert", []).q()?;
    Ok(reverted(&sessions))
}
