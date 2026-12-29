//! Sync a SQLite database through a git repository (spec/sync.medl).

pub mod db;
pub mod engine;
pub mod git;
pub mod lock;
pub mod merge;
pub mod seen;

pub use engine::{Commit, Keep, Outcome, Status, Syncer, HELD};
pub use merge::{Newer, Report};

use anyhow::Result;
use std::path::Path;

/// What `dwa-sync` needs to know about the application's SQLite state.
#[derive(Clone, Copy)]
pub struct State {
    /// Current schema version (`PRAGMA user_version`).
    pub version: i64,
    /// Earliest schema version whose data belongs to this format.
    pub first: i64,
    /// Table whose rows stay on their machine (neither sent nor merged), with a `machine` column.
    pub own_table: Option<&'static str>,
    /// `(table, column)` pairs that change too often to trigger a sync on their own.
    pub moments: &'static [(&'static str, &'static str)],
    /// Tables checked by `has_records` to tell whether a database holds anything worth keeping.
    pub record_tables: &'static [&'static str],
    /// Opens or migrates a database at `path` to `version`, creating it if missing.
    pub open: fn(&Path) -> Result<()>,
}
