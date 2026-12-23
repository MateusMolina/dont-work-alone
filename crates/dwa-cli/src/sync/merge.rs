//! The merge of a sync (spec/sync.medl, @sync/merging): the remote's edits since the base go
//! into the live database, field by field, in one transaction, with the database open in other
//! processes (a command, a hook): SQLite's own locking keeps it whole.
//!
//! For each record (a row, by its primary key), with `b`, `l` and `r` its version in the base,
//! here and in the remote:
//!
//! | case                                  | result                                             |
//! |---------------------------------------|----------------------------------------------------|
//! | `l == r`                              | as it is                                           |
//! | `l == b` (only the remote changed it) | `r`: added, changed or removed (@sync/merge-keep)  |
//! | `r == b` (only here)                  | as it is                                           |
//! | both changed it, `b` exists           | per field: whichever side changed it, this machine's when both did (@sync/merge-clash) |
//! | both added it under one number        | both kept: this machine's moves to the next free one (@sync/merge-added, @sync/merge-ids-move) |
//! | otherwise (added, or removed, on both) | this machine's (@sync/merge-clash)                |
//!
//! The base and the remote are snapshot files, brought to this dwa's schema first.

use anyhow::{anyhow, Context, Result};
use dwa_core::store::Store;
use dwa_core::timeline::one_attention;
use dwa_store::SqliteStore;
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
    /// Fields both sides changed, where this machine's value was kept (@sync/merge-clash).
    pub clashes: usize,
    /// Sessions only this machine had whose id the remote gives another: (old, new) (@sync/merge-ids-move).
    pub moved: Vec<(i64, i64)>,
    /// How often the focus, a unit or a pause was open twice, and the earlier ended (@sync/merge-one).
    pub ended: usize,
}

impl Report {
    pub fn add(&mut self, o: Report) {
        self.applied += o.applied;
        self.clashes += o.clashes;
        self.moved.extend(o.moved);
        self.ended += o.ended;
    }
}

/// The repo holds the state of a newer dwa (@sync/merge-newer): retrying won't help.
#[derive(Debug)]
pub struct Newer(pub i64);

impl std::fmt::Display for Newer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the repo holds the state of a newer dwa (schema {}, this one knows {}): update dwa on this machine", self.0, dwa_store::VERSION)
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
    /// A single INTEGER primary key: a number given in order, so two machines may give the same one.
    numbered: bool,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn version(path: &Path) -> Result<i64> {
    let c = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// The schema of a snapshot, which must be none newer than this dwa's.
pub fn known(path: &Path) -> Result<i64> {
    let v = version(path)?;
    if v > dwa_store::VERSION {
        return Err(Newer(v).into());
    }
    Ok(v)
}

/// Brings a snapshot to this dwa's schema, or fails when it is newer.
fn prepare(path: &Path) -> Result<()> {
    let v = known(path)?;
    if v < dwa_store::VERSION {
        drop(SqliteStore::open(path).map_err(|e| anyhow!("{e}"))?);
    }
    Ok(())
}

/// Merges the remote's edits since `base` (none: no base) into `live` (@sync/merging).
pub fn merge(live: &Path, base: Option<&Path>, remote: &Path) -> Result<Report> {
    for p in base.into_iter().chain([remote]) {
        prepare(p)?;
    }
    // The live database at this dwa's schema too (created when it isn't there yet).
    let store = crate::open_store(live)?;
    let c = store.connection();
    c.busy_timeout(Duration::from_secs(10))?;
    c.execute("ATTACH DATABASE ?1 AS r", [remote.to_string_lossy()])?;
    if let Some(b) = base {
        c.execute("ATTACH DATABASE ?1 AS b", [b.to_string_lossy()])?;
    }
    store.atomically(|| {
        let mut report = Report::default();
        for t in tables(c)? {
            merge_table(c, &t, base.is_some(), &mut report)?;
        }
        if report.applied > 0 || !report.moved.is_empty() {
            report.ended = one_attention(&store)?;
        }
        Ok(report)
    })
}

fn tables(c: &Connection) -> Result<Vec<Table>> {
    let names: Vec<String> = {
        let mut st = c.prepare("SELECT name FROM main.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
        let rows = st.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut out = Vec::new();
    for name in names {
        let mut cols = Vec::new();
        let mut pk: Vec<(i64, usize, String)> = Vec::new();
        let mut st = c.prepare(&format!("PRAGMA main.table_info({})", quote(&name)))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let col: String = r.get(1)?;
            let ty: String = r.get(2)?;
            let k: i64 = r.get(5)?;
            if k > 0 {
                pk.push((k, cols.len(), ty.to_ascii_uppercase()));
            }
            cols.push(col);
        }
        if pk.is_empty() {
            continue; // nothing names its records: dwa has no such table
        }
        pk.sort();
        let numbered = pk.len() == 1 && pk[0].2 == "INTEGER";
        out.push(Table { name, cols, pk: pk.into_iter().map(|p| p.1).collect(), numbered });
    }
    // Sessions first: one that moves takes along what refers to it here, before the remote's
    // records, which refer to the session that keeps the id, come in.
    out.sort_by_key(|t| t.name != "session");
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
    c.execute(
        &format!("INSERT OR REPLACE INTO main.{} ({}) VALUES ({})", quote(&t.name), cols.join(", "), marks.join(", ")),
        params_from_iter(row.iter()),
    )?;
    Ok(())
}

fn delete(c: &Connection, t: &Table, row: &Row) -> Result<()> {
    let cond: Vec<String> = t.pk.iter().enumerate().map(|(n, i)| format!("{} = ?{}", quote(&t.cols[*i]), n + 1)).collect();
    c.execute(&format!("DELETE FROM main.{} WHERE {}", quote(&t.name), cond.join(" AND ")), params_from_iter(t.pk.iter().map(|i| &row[*i])))?;
    Ok(())
}

/// Moves the records of a numbered table that both sides added under one number: this
/// machine's go to the next free numbers, in the order they started (@sync/merge-added,
/// @sync/merge-ids-move). Returns whether any moved.
fn move_added(c: &Connection, t: &Table, b: &Rows, l: &Rows, r: &Rows, report: &mut Report) -> Result<bool> {
    let id = t.pk[0];
    let started = t.cols.iter().position(|c| c == "started_at");
    let mut clash: Vec<&Row> = l.iter().filter(|(k, row)| !b.contains_key(*k) && r.get(*k).is_some_and(|o| o != *row)).map(|(_, row)| row).collect();
    if clash.is_empty() {
        return Ok(false);
    }
    let int = |v: &Value| if let Value::Integer(i) = v { *i } else { 0 };
    clash.sort_by_key(|row| (started.map(|s| int(&row[s])), int(&row[id])));
    let mut next = l.values().chain(r.values()).map(|row| int(&row[id])).max().unwrap_or(0) + 1;
    let col = quote(&t.cols[id]);
    for row in clash {
        let old = int(&row[id]);
        c.execute(&format!("UPDATE main.{} SET {col} = ?1 WHERE {col} = ?2", quote(&t.name)), [next, old])?;
        if t.name == "session" {
            // What refers to `old` here refers to the one that moves (see `tables`).
            for (table, column) in dwa_store::SESSION_ID_REFS {
                c.execute(&format!("UPDATE main.{} SET {} = ?1 WHERE {} = ?2", quote(table), quote(column), quote(column)), [next, old])?;
            }
            report.moved.push((old, next));
        }
        next += 1;
    }
    Ok(true)
}

fn merge_table(c: &Connection, t: &Table, has_base: bool, report: &mut Report) -> Result<()> {
    let b = if has_base { rows(c, "b", t)? } else { Rows::new() };
    let r = rows(c, "r", t)?;
    let mut l = rows(c, "main", t)?;
    if t.numbered && move_added(c, t, &b, &l, &r, report)? {
        l = rows(c, "main", t)?;
    }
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

    /// A dwa database at `path` holding what `sql` adds to a fresh one.
    fn state(path: &Path, sql: &str) {
        drop(SqliteStore::open(path).unwrap());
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

    const S: &str = "INSERT INTO session (id, goal, started_at, ended_at) VALUES";
    const F: &str = "INSERT INTO focus (id, session, started_at, ended_at) VALUES";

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

    #[test]
    fn edits_to_different_fields_are_all_kept_and_a_clash_keeps_this_machines() {
        let (b, l, r) = three(
            "fields",
            &format!("{S} (1, 'g', 100, 200); INSERT INTO setting VALUES ('due-length', '45'), ('break-length', '10');"),
            "UPDATE session SET result = 'mine' WHERE id = 1; UPDATE setting SET value = '50' WHERE key = 'due-length';",
            "UPDATE session SET goal = 'theirs' WHERE id = 1; UPDATE setting SET value = '40' WHERE key = 'due-length';
             UPDATE setting SET value = '5' WHERE key = 'break-length'; INSERT INTO project VALUES ('dwa', 'work');",
        );
        let rep = merge(&l, Some(&b), &r).unwrap();
        assert_eq!(query(&l, "SELECT goal, result FROM session"), ["theirs mine"]);
        assert_eq!(query(&l, "SELECT key, value FROM setting ORDER BY key"), ["break-length 5", "due-length 50"]);
        assert_eq!(query(&l, "SELECT name, domain FROM project"), ["dwa work"]);
        assert_eq!(rep.clashes, 1);
        // Again, with the remote as the base: nothing more to do.
        let again = r.with_file_name("base-again.db");
        copy(&r, &again);
        let rep = merge(&l, Some(&again), &r).unwrap();
        assert_eq!(rep, Report::default());
    }

    #[test]
    fn removals_go_through_unless_this_machine_changed_the_record() {
        let (b, l, r) = three(
            "removed",
            "INSERT INTO project VALUES ('a', 'work'), ('b', 'work'), ('c', 'work');",
            "UPDATE project SET domain = 'music' WHERE name = 'b';",
            "DELETE FROM project WHERE name IN ('a', 'b');",
        );
        merge(&l, Some(&b), &r).unwrap();
        assert_eq!(query(&l, "SELECT name, domain FROM project ORDER BY name"), ["b music", "c work"]);
    }

    #[test]
    fn sessions_added_on_both_sides_are_all_kept_and_only_this_machines_move() {
        let (b, l, r) = three(
            "added",
            &format!("{S} (1, 'old', 100, 200);"),
            // Here: 2, which had the focus, and 3, and a unit; the remote: the same under other times.
            &format!("{S} (2, 'here 2', 300, NULL), (3, 'here 3', 400, NULL); {F} (1, 2, 400, 500);
                      INSERT INTO unit (id, started_at, ended_at) VALUES (1, 400, 500);"),
            &format!("{S} (2, 'there 2', 350, 360); {F} (1, 2, 350, 360); INSERT INTO unit (id, started_at, ended_at) VALUES (1, 350, 360);"),
        );
        let rep = merge(&l, Some(&b), &r).unwrap();
        // Only the session whose id the remote gives another moves; 3 keeps its id.
        assert_eq!(rep.moved, [(2, 4)]);
        assert_eq!(
            query(&l, "SELECT id, goal FROM session ORDER BY id"),
            ["1 old", "2 there 2", "3 here 3", "4 here 2"]
        );
        // What had the focus moves along.
        assert_eq!(query(&l, "SELECT id, session, started_at FROM focus ORDER BY id"), ["1 2 350", "2 4 400"]);
        assert_eq!(query(&l, "SELECT id, started_at FROM unit ORDER BY id"), ["1 350", "2 400"]);
    }

    #[test]
    fn one_session_has_the_focus_and_one_unit_and_pause_stay_open() {
        let open = |goal: &str, at: i64| {
            format!(
                "{S} (1, '{goal}', {at}, NULL); {F} (1, 1, {at}, NULL); INSERT INTO unit (id, started_at) VALUES (1, {at});
                 INSERT INTO pause (id, started_at) VALUES (1, {at} + 50);"
            )
        };
        let (b, l, r) = three("one", "", &open("here", 100), &open("there", 200));
        let rep = merge(&l, Some(&b), &r).unwrap();
        assert_eq!(query(&l, "SELECT goal, started_at, ended_at FROM session ORDER BY id"), ["there 200 -", "here 100 -"], "both go on");
        assert_eq!(query(&l, "SELECT session, started_at, ended_at FROM focus ORDER BY started_at"), ["2 100 200", "1 200 -"]);
        assert_eq!(query(&l, "SELECT started_at, ended_at FROM unit ORDER BY started_at"), ["100 200", "200 -"]);
        assert_eq!(query(&l, "SELECT started_at, ended_at FROM pause ORDER BY started_at"), ["150 250", "250 -"]);
        assert_eq!(rep.ended, 3);
    }

    #[test]
    fn a_session_ended_there_loses_the_focus_and_its_units_here() {
        let (b, l, r) = three(
            "ended",
            &format!("{S} (1, 'a', 100, NULL), (2, 'b', 100, NULL);"),
            &format!("{F} (1, 1, 150, NULL); INSERT INTO unit (id, started_at) VALUES (1, 150);"),
            "UPDATE session SET ended_at = 300 WHERE id = 1; DELETE FROM session WHERE id = 2;",
        );
        Connection::open(&l).unwrap().execute_batch(&format!("{F} (7, 2, 120, 140);")).unwrap();
        merge(&l, Some(&b), &r).unwrap();
        assert_eq!(query(&l, "SELECT id, session, ended_at FROM focus"), ["1 1 300"], "none for the session removed there");
        assert_eq!(query(&l, "SELECT started_at, ended_at FROM unit"), ["150 300"]);
    }

    #[test]
    fn an_older_snapshot_is_brought_up_and_a_newer_one_refused() {
        let (b, l, r) = three("versions", &format!("{S} (1, 'g', 100, 200);"), "", "UPDATE session SET result = 'r';");
        Connection::open(&r).unwrap().pragma_update(None, "user_version", dwa_store::VERSION + 1).unwrap();
        let before = query(&l, "SELECT result FROM session");
        let e = merge(&l, Some(&b), &r).unwrap_err();
        assert!(e.downcast_ref::<Newer>().is_some(), "{e}");
        assert_eq!(query(&l, "SELECT result FROM session"), before, "nothing changed");

        // A remote no newer dwa has touched: migrated, and merged.
        let d = scratch("old");
        let (b, l, r) = (d.join("b.db"), d.join("l.db"), d.join("r.db"));
        for p in [&b, &l, &r] {
            state(p, "INSERT INTO agent_session (id, kind, state, since) VALUES ('a', 'claude', 'working', 1);");
        }
        for p in [&b, &r] {
            let c = Connection::open(p).unwrap();
            c.execute_batch(
                "DROP TABLE run; DROP TABLE run_agent; ALTER TABLE agent_session DROP COLUMN prompted_at; ALTER TABLE unit ADD COLUMN extended INTEGER;
                 ALTER TABLE session ADD COLUMN kind TEXT; DROP TABLE focus; DROP TABLE day_told; CREATE TABLE target (domain TEXT);
                 PRAGMA user_version = 7;",
            )
            .unwrap();
        }
        Connection::open(&r).unwrap().execute_batch("UPDATE agent_session SET state = 'waiting';").unwrap();
        merge(&l, Some(&b), &r).unwrap();
        assert_eq!(query(&l, "SELECT state, machine FROM agent_session"), ["waiting -"]);
    }
}
