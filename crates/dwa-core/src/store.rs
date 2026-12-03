//! Storage port. `dwa-store` implements it with SQLite.
//!
//! Several processes (the TUI, the command line, agents in other repositories) write the
//! same store, so every operation that checks before it writes does both atomically.

use crate::model::*;
use crate::time::Ts;
use crate::Result;

/// The outcome of an operation that needs a free slot (no active session, no running unit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim<T> {
    Done(T),
    /// The slot is taken: the active session (or the session of the running unit).
    Busy(WorkSession),
    /// Nothing to act on: no active session.
    Idle,
}

pub trait Store {
    /// Starts a work session and its first unit at `at`, unless a session is active.
    fn start_session(&self, s: &NewSession, at: Ts) -> Result<Claim<WorkSession>>;
    fn active_session(&self) -> Result<Option<WorkSession>>;
    fn units(&self, session_id: Id) -> Result<Vec<Unit>>;
    /// Starts a unit in the active session, unless one is running.
    fn start_unit(&self, at: Ts) -> Result<Claim<Unit>>;
    /// Ends the running unit; `Ok(None)` when none runs.
    fn end_unit(&self, at: Ts) -> Result<Option<Unit>>;
    /// Ends the active session and its running unit, recording `result`; `Ok(None)` when none is active.
    fn end_session(&self, at: Ts, result: Option<&str>) -> Result<Option<WorkSession>>;
    /// The session that ended most recently without a result.
    fn awaiting_result(&self) -> Result<Option<WorkSession>>;
    /// Records `result` for the session that ended most recently without one; `Ok(None)` when there is none.
    fn add_result(&self, result: &str) -> Result<Option<WorkSession>>;
    /// Sessions started in `[from, to)`, oldest first.
    fn sessions_started(&self, from: Ts, to: Ts) -> Result<Vec<WorkSession>>;
    /// Units started in `[from, to)` with their sessions, oldest first.
    fn units_started(&self, from: Ts, to: Ts) -> Result<Vec<(Unit, WorkSession)>>;
    /// Marks the unit as alerted; `false` when it already was (another pane alerted).
    fn mark_alerted(&self, unit_id: Id) -> Result<bool>;

    fn set_target(&self, domain: &str, target: u32) -> Result<()>;
    /// Every domain's target, by domain name.
    fn targets(&self) -> Result<Vec<(String, u32)>>;

    fn setting(&self, key: &str) -> Result<Option<String>>;
    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()>;
}
