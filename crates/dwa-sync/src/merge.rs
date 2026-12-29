//! The merge of a sync (::sync): the remote's edits since the base go into the live database,
//! field by field, in one transaction, with the database open in other processes (the counter, a
//! hook): SQLite's own locking keeps it whole. It never asks the person anything.
//!
//! For each record (a row, by its primary key), with `b`, `l` and `r` its version in the base,
//! here and in the remote:
//!
//! | case                                  | result                                             |
//! |---------------------------------------|----------------------------------------------------|
//! | `l == r`                              | as it is                                           |
//! | `l == b` (only the remote changed it) | `r`: added, changed or removed                     |
//! | `r == b` (only here)                  | as it is                                           |
//! | both changed it, `b` exists           | per field: whichever side changed it, this machine's when both did |
//! | otherwise (added, or removed, on both) | this machine's                                    |
//!
//! What agents do is left out: each machine keeps its own (`State::own_table`).
//!
//! No two machines give two records one id (`dwa_store`), so what either added is kept. Time that
//! both counted at once stays recorded twice; `dwa_core::timeline` gives it to one of them.
//!
//! The base and the remote are snapshot files, brought to this dwa's schema first.

use crate::State;
use anyhow::{bail, Context, Result};
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

/// What a merge did.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// Records the remote's edits added, changed or removed here.
    pub applied: usize,
    /// Fields both sides changed, where this machine's value was kept.
    pub clashes: usize,
}

impl Report {
    pub fn add(&mut self, o: Report) {
        self.applied += o.applied;
        self.clashes += o.clashes;
    }
}

/// The repo holds the state of a newer dwa: retrying won't help.
#[derive(Debug)]
pub struct Newer {
    pub found: i64,
    pub known: i64,
}

impl std::fmt::Display for Newer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the repo holds the state of a newer dwa (schema {}, this one knows {}): update dwa on this machine", self.found, self.known)
    }
}

impl std::error::Error for Newer {}

type Row = Vec<Value>;
type Rows = BTreeMap<String, Row>;

struct Table {
    name: String,
    cols: Vec<String>,
    /// Indexes of the primary key's columns.
    pk: Vec<usize>,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn version(path: &Path) -> Result<i64> {
    let c = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// The schema of a snapshot, which must be none newer than this dwa's.
pub fn known(path: &Path, state: &State) -> Result<i64> {
    let v = version(path)?;
    if v > state.version {
        return Err(Newer { found: v, known: state.version }.into());
    }
    Ok(v)
}

/// Brings a snapshot to this dwa's schema, or fails when it is newer.
fn prepare(path: &Path, state: &State) -> Result<()> {
    let v = known(path, state)?;
    if v < state.version {
        (state.open)(path)?;
    }
    Ok(())
}

/// Merges the remote's edits since `base` (none: no base) into `live`.
pub fn merge(live: &Path, base: Option<&Path>, remote: &Path, state: &State) -> Result<Report> {
    if known(remote, state)? < state.first {
        // Of before this format: there is nothing in it for here.
        return Ok(Report::default());
    }
    for p in base.into_iter().chain([remote]) {
        prepare(p, state)?;
    }
    // The live database at this dwa's schema too (created when it isn't there yet).
    (state.open)(live)?;
    let c = Connection::open(live).with_context(|| format!("opening {}", live.display()))?;
    c.busy_timeout(Duration::from_secs(10))?;
    c.execute("ATTACH DATABASE ?1 AS r", [remote.to_string_lossy()])?;
    if let Some(b) = base {
        c.execute("ATTACH DATABASE ?1 AS b", [b.to_string_lossy()])?;
    }
    c.execute_batch("BEGIN IMMEDIATE")?;
    let done = (|| -> Result<Report> {
        let v: i64 = c.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
        if v != state.version {
            bail!("a newer dwa has changed the format of the state (to {v}, this one knows {}): start dwa again", state.version);
        }
        let mut report = Report::default();
        for t in tables(&c, state.own_table)? {
            merge_table(&c, &t, base.is_some(), &mut report)?;
        }
        Ok(report)
    })();
    match done {
        Ok(report) => {
            c.execute_batch("COMMIT")?;
            Ok(report)
        }
        Err(e) => {
            let _ = c.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn tables(c: &Connection, own: Option<&str>) -> Result<Vec<Table>> {
    let names: Vec<String> = {
        let mut st = c.prepare("SELECT name FROM main.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND (?1 IS NULL OR name <> ?1) ORDER BY name")?;
        let rows = st.query_map([own], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut out = Vec::new();
    for name in names {
        let mut cols = Vec::new();
        let mut pk: Vec<(i64, usize)> = Vec::new();
        let mut st = c.prepare(&format!("PRAGMA main.table_info({})", quote(&name)))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let col: String = r.get(1)?;
            let k: i64 = r.get(5)?;
            if k > 0 {
                pk.push((k, cols.len()));
            }
            cols.push(col);
        }
        if pk.is_empty() {
            continue; // nothing names its records: dwa has no such table
        }
        pk.sort();
        out.push(Table { name, cols, pk: pk.into_iter().map(|p| p.1).collect() });
    }
    Ok(out)
}

fn key(t: &Table, row: &Row) -> String {
    let k: Vec<&Value> = t.pk.iter().map(|i| &row[*i]).collect();
    format!("{k:?}")
}

fn rows(c: &Connection, db: &str, t: &Table) -> Result<Rows> {
    let exists: bool = c.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {db}.sqlite_master WHERE type = 'table' AND name = ?1)"),
        [&t.name],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(Rows::new());
    }
    let cols: Vec<String> = t.cols.iter().map(|c| quote(c)).collect();
    let mut st = c.prepare(&format!("SELECT {} FROM {db}.{}", cols.join(", "), quote(&t.name)))?;
    let mut rows = st.query([])?;
    let mut out = Rows::new();
    while let Some(r) = rows.next()? {
        let row: Row = (0..t.cols.len()).map(|i| r.get::<_, Value>(i)).collect::<rusqlite::Result<_>>()?;
        out.insert(key(t, &row), row);
    }
    Ok(out)
}

fn upsert(c: &Connection, t: &Table, row: &Row) -> Result<()> {
    let cols: Vec<String> = t.cols.iter().map(|c| quote(c)).collect();
    let marks: Vec<String> = (1..=row.len()).map(|i| format!("?{i}")).collect();
    let key: Vec<&str> = t.pk.iter().map(|i| cols[*i].as_str()).collect();
    let sets: Vec<String> = cols.iter().filter(|c| !key.contains(&c.as_str())).map(|c| format!("{c} = excluded.{c}")).collect();
    let does = if sets.is_empty() { "NOTHING".to_string() } else { format!("UPDATE SET {}", sets.join(", ")) };
    c.execute(
        &format!("INSERT INTO main.{} ({}) VALUES ({}) ON CONFLICT ({}) DO {}", quote(&t.name), cols.join(", "), marks.join(", "), key.join(", "), does),
        params_from_iter(row.iter()),
    )?;
    Ok(())
}

fn delete(c: &Connection, t: &Table, row: &Row) -> Result<()> {
    let cond: Vec<String> = t.pk.iter().enumerate().map(|(n, i)| format!("{} = ?{}", quote(&t.cols[*i]), n + 1)).collect();
    c.execute(&format!("DELETE FROM main.{} WHERE {}", quote(&t.name), cond.join(" AND ")), params_from_iter(t.pk.iter().map(|i| &row[*i])))?;
    Ok(())
}

fn merge_table(c: &Connection, t: &Table, has_base: bool, report: &mut Report) -> Result<()> {
    let b = if has_base { rows(c, "b", t)? } else { Rows::new() };
    let r = rows(c, "r", t)?;
    let l = rows(c, "main", t)?;
    let keys: BTreeSet<&String> = l.keys().chain(r.keys()).collect();
    for k in keys {
        let (bv, lv, rv) = (b.get(k), l.get(k), r.get(k));
        if lv == rv || rv == bv {
            continue;
        }
        if lv == bv {
            match rv {
                Some(row) => upsert(c, t, row)?,
                None => delete(c, t, lv.expect("a record here that the remote removed"))?,
            }
            report.applied += 1;
            continue;
        }
        match (bv, lv, rv) {
            (Some(b), Some(l), Some(r)) => {
                let mut merged = l.clone();
                for i in 0..l.len() {
                    if l[i] == b[i] {
                        merged[i] = r[i].clone();
                    } else if r[i] != b[i] && r[i] != l[i] {
                        report.clashes += 1;
                    }
                }
                if &merged != l {
                    upsert(c, t, &merged)?;
                    report.applied += 1;
                }
            }
            // Added on both sides under one name, or removed on one side and changed on the other.
            _ => report.clashes += 1,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dwa-merge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const VERSION: i64 = 9;
    const FIRST: i64 = 9;

    fn test_state() -> State {
        State {
            version: VERSION,
            first: FIRST,
            own_table: Some("agent"),
            moments: &[("stretch", "seen_at")],
            record_tables: &["stretch", "run"],
            open: |p| {
                if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(d)?;
                }
                let c = Connection::open(p)?;
                let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
                let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                if v < FIRST {
                    c.execute_batch(
                        "CREATE TABLE IF NOT EXISTS run (id TEXT PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, answer TEXT NOT NULL, tier TEXT NOT NULL, runner TEXT NOT NULL);
                         CREATE TABLE IF NOT EXISTS setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                         CREATE TABLE IF NOT EXISTS day_target (day TEXT PRIMARY KEY, target INTEGER NOT NULL);
                         PRAGMA user_version = 9;",
                    )?;
                }
                Ok(())
            },
        }
    }

    /// A database at `path` holding what `sql` adds to a fresh one.
    fn state(path: &Path, sql: &str) {
        (test_state().open)(path).unwrap();
        Connection::open(path).unwrap().execute_batch(sql).unwrap();
    }

    fn copy(from: &Path, to: &Path) {
        let c = Connection::open(from).unwrap();
        let _ = std::fs::remove_file(to);
        c.execute("VACUUM INTO ?1", [to.to_string_lossy()]).unwrap();
    }

    fn query(path: &Path, sql: &str) -> Vec<String> {
        let c = Connection::open(path).unwrap();
        let mut st = c.prepare(sql).unwrap();
        let n = st.column_count();
        st.query_map([], |r| {
            Ok((0..n).map(|i| match r.get::<_, Value>(i).unwrap() {
                Value::Null => "-".to_string(),
                Value::Integer(v) => v.to_string(),
                Value::Text(s) => s,
                v => format!("{v:?}"),
            }).collect::<Vec<_>>().join(" "))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }

    /// The base, here, and the remote, each from the base plus its own SQL.
    fn three(name: &str, base: &str, here: &str, there: &str) -> (PathBuf, PathBuf, PathBuf) {
        let d = scratch(name);
        let (b, l, r) = (d.join("base.db"), d.join("live.db"), d.join("remote.db"));
        state(&b, base);
        copy(&b, &l);
        copy(&b, &r);
        Connection::open(&l).unwrap().execute_batch(here).unwrap();
        Connection::open(&r).unwrap().execute_batch(there).unwrap();
        (b, l, r)
    }

    const RUN: &str = "INSERT INTO run (id, at, kind, answer, tier, runner) VALUES";

    #[test]
    fn edits_to_different_fields_are_all_kept_and_a_clash_keeps_this_machines() {
        let (b, l, r) = three(
            "fields",
            &format!("{RUN} ('a', 1, 'fix', 'settled', 'sonnet', 'agent'); INSERT INTO setting VALUES ('circle-length', '45'), ('break-length', '10');"),
            "UPDATE run SET tier = 'opus'; UPDATE setting SET value = '50' WHERE key = 'circle-length';",
            "UPDATE run SET kind = 'build'; UPDATE setting SET value = '40' WHERE key = 'circle-length';
             UPDATE setting SET value = '5' WHERE key = 'break-length'; INSERT INTO day_target VALUES ('2026-12-03', 3);",
        );
        let s = test_state();
        let rep = merge(&l, Some(&b), &r, &s).unwrap();
        assert_eq!(query(&l, "SELECT kind, tier FROM run"), ["build opus"]);
        assert_eq!(query(&l, "SELECT key, value FROM setting ORDER BY key"), ["break-length 5", "circle-length 50"]);
        assert_eq!(query(&l, "SELECT * FROM day_target"), ["2026-12-03 3"]);
        assert_eq!(rep.clashes, 1);
        // Again, with the remote as the base: nothing more to do.
        let again = r.with_file_name("base-again.db");
        copy(&r, &again);
        assert_eq!(merge(&l, Some(&again), &r, &s).unwrap(), Report::default());
    }

    #[test]
    fn what_either_added_is_kept_and_removals_go_through_unless_changed_here() {
        let run = |id: &str| format!("INSERT INTO run (id, at, kind, answer, tier, runner) VALUES ('{id}', 1, 'fix', 'settled', 'sonnet', 'agent');");
        let (b, l, r) = three(
            "added",
            "INSERT INTO setting VALUES ('a', '1'), ('b', '1'), ('c', '1');",
            &format!("UPDATE setting SET value = '2' WHERE key = 'b'; {}", run("here")),
            &format!("DELETE FROM setting WHERE key IN ('a', 'b'); {}", run("there")),
        );
        merge(&l, Some(&b), &r, &test_state()).unwrap();
        assert_eq!(query(&l, "SELECT key, value FROM setting ORDER BY key"), ["b 2", "c 1"]);
        assert_eq!(query(&l, "SELECT id FROM run ORDER BY id"), ["here", "there"]);
    }

    #[test]
    fn a_newer_snapshot_is_refused_and_one_of_before_holds_nothing() {
        let s = test_state();
        let (b, l, r) = three("versions", "INSERT INTO setting VALUES ('a', '1');", "", "UPDATE setting SET value = '2';");
        let set = |v: i64| Connection::open(&r).unwrap().pragma_update(None, "user_version", v).unwrap();
        set(VERSION + 1);
        let e = merge(&l, Some(&b), &r, &s).unwrap_err();
        assert!(e.downcast_ref::<Newer>().is_some(), "{e}");
        assert_eq!(query(&l, "SELECT value FROM setting"), ["1"], "nothing changed");
        // Neither did it remove what is here.
        set(8);
        Connection::open(&b).unwrap().pragma_update(None, "user_version", 8).unwrap();
        assert_eq!(merge(&l, Some(&b), &r, &s).unwrap(), Report::default());
        assert_eq!(query(&l, "SELECT value FROM setting"), ["1"]);
    }
}
