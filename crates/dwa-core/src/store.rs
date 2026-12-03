//! Storage port. `dwa-store` implements it with SQLite.
//!
//! Several processes (the TUI, the command line, agents in other repositories) write the
//! same store, so every operation that checks before it writes does both atomically.

use crate::model::*;
use crate::time::Ts;
use crate::Result;

/// What `dwa extend` changed (@session/extend).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extended {
    /// The running unit's extension, now.
    Unit(i64),
    /// The extension of the active session's pause, now.
    Pause(i64),
    /// The time it is meant to last would be under a minute (@session/extend-fail).
    TooShort,
    /// No session is active.
    Idle,
}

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
    /// Starts a work session and its first unit at `at`, unless a session is active, in the
    /// domain its project is in at that moment.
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
    /// Adds `minutes` to the extension of the running unit, or while none runs to that of the
    /// active session's pause, unless its length in minutes (`due` for a unit, `pause` for a
    /// pause) plus the new extension would be under one minute. A unit extended can alert again.
    fn extend(&self, minutes: i64, due: i64, pause: i64) -> Result<Extended>;

    /// Puts `project` in `domain`, or in none, and the project's active session with it.
    fn set_project_domain(&self, project: &str, domain: Option<&str>) -> Result<()>;
    fn project_domain(&self, project: &str) -> Result<Option<String>>;
    /// Every project a session records or a domain holds, by name, with its domain.
    fn projects(&self) -> Result<Vec<(String, Option<String>)>>;
    /// The domains of all sessions, each once.
    fn session_domains(&self) -> Result<Vec<String>>;
    /// The start of the latest ended unit per domain (`None`: sessions in no domain).
    fn last_units(&self) -> Result<Vec<(Option<String>, Ts)>>;

    fn set_strategy(&self, domain: &str, strategy: Strategy) -> Result<()>;
    /// Every strategy a command set, by domain name.
    fn strategies(&self) -> Result<Vec<(String, Strategy)>>;

    /// Sets a domain's default target.
    fn set_target(&self, domain: &str, target: u32) -> Result<()>;
    /// Every domain's default target, by domain name.
    fn targets(&self) -> Result<Vec<(String, u32)>>;
    /// Sets a domain's target on the day `day` (`YYYY-MM-DD`).
    fn set_day_target(&self, domain: &str, day: &str, target: u32) -> Result<()>;
    /// The targets set for the day `day`, by domain name.
    fn day_targets(&self, day: &str) -> Result<Vec<(String, u32)>>;

    fn setting(&self, key: &str) -> Result<Option<String>>;
    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()>;
}
