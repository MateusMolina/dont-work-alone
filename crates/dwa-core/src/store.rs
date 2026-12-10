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
    /// The extension of the break, now.
    Break(i64),
    /// The time it is meant to last would be under a minute (@session/extend-fail).
    TooShort,
    /// No focus session is active.
    Idle,
}

/// What `dwa pause` did (@session/pause-start, @session/pause-one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pausing {
    /// Started this pause of the running unit.
    Unit(Pause),
    /// Started this pause of the break, while no unit runs.
    Break(Pause),
    /// A pause lasts already.
    Lasting(Pause),
    /// No focus session is active.
    Idle,
}

/// The outcome of an operation that needs the one timer in a given state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim<T> {
    Done(T),
    /// Taken: the active focus session.
    Busy(Session),
    /// Nothing to act on: no focus session is active.
    Idle,
}

pub trait Store {
    /// Starts a session at `at`, in the domain its project is in at that moment, with the id
    /// one more than the number of sessions so far, ending what `ending` says at the same
    /// moment. A focus session started while none is active (`ending.focus` is `None`) gets
    /// its first unit, and is `Busy` while one is; one that ends the active focus session
    /// (`dwa move`) is `Idle` while none is, and takes over the running unit or the break, with
    /// its pauses.
    /// Fails, changing nothing, when `ending.background` names no active background session.
    fn start_session(&self, s: &NewSession, ending: &Ending, at: Ts) -> Result<Claim<Session>>;
    fn session(&self, id: Id) -> Result<Option<Session>>;
    fn active_focus(&self) -> Result<Option<Session>>;
    /// The active background sessions, in the order they started.
    fn active_background(&self) -> Result<Vec<Session>>;
    /// Sessions of either kind that started before `to` and had not ended before `from`,
    /// in the order they started.
    fn sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>>;
    /// Focus sessions that started at or before `to` and had not ended before `from`.
    fn focus_sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>>;

    fn running_unit(&self) -> Result<Option<Unit>>;
    /// The unit that ended last: while a focus session is active and none runs, the break follows it.
    fn last_ended_unit(&self) -> Result<Option<Unit>>;
    /// Units that started before `to` and had not ended before `from`, in the order they started.
    fn units_between(&self, from: Ts, to: Ts) -> Result<Vec<Unit>>;
    /// Starts a unit, unless one runs (`Busy`) or no focus session is active (`Idle`), ending
    /// the break and so a pause of it (@session/pause-end).
    fn start_unit(&self, at: Ts) -> Result<Claim<Unit>>;
    /// Ends the running unit, and a pause of it (@session/pause-end); `Ok(None)` when none runs.
    fn end_unit(&self, at: Ts) -> Result<Option<Unit>>;
    /// Ends the active session `id`, or without one the active focus session, recording
    /// `result`, and the running unit or the break, with a lasting pause, when it is the focus
    /// session; `Ok(None)` when it is not active. It is a cancelled session when `cancelled`.
    /// Like `end_unit` and a `start_session` that ends a session, a revertible action
    /// (@session/revertible-action).
    fn end_session(&self, id: Option<Id>, at: Ts, result: Option<&str>, cancelled: bool) -> Result<Option<Session>>;
    /// The sessions awaiting a result, the most recently ended first (@session/awaiting-result).
    fn awaiting_results(&self) -> Result<Vec<Session>>;
    /// Records `result` at `at` for session `id` when it is awaiting one, or without
    /// `id` for the session awaiting one that ended most recently; `Ok(None)` when it can't.
    fn add_result(&self, id: Option<Id>, result: &str, at: Ts) -> Result<Option<Session>>;
    /// Background sessions whose result was recorded in `[from, to)`.
    fn results_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>>;
    /// Per domain (`None`: none), the latest moment a focus unit that ended started at, in
    /// the domain of the focus session it counts for, or a background session's result was recorded;
    /// a unit shorter than `min_len` seconds counts for none (@session/unit-short).
    fn last_counts(&self, min_len: Ts) -> Result<Vec<(Option<String>, Ts)>>;
    /// Marks the unit as alerted; `false` when it already was (another pane alerted).
    fn mark_alerted(&self, unit_id: Id) -> Result<bool>;
    /// Adds `minutes` to the extension of the running unit, or while none runs to that of the
    /// break, unless its length in minutes (`due` for a unit, `brk` for a break) plus the
    /// new extension would be under one minute. A unit extended can alert again.
    fn extend(&self, minutes: i64, due: i64, brk: i64) -> Result<Extended>;

    /// Pauses that started before `to` and had not ended before `from`, in the order they started.
    fn pauses_between(&self, from: Ts, to: Ts) -> Result<Vec<Pause>>;
    /// The pause that lasts, if any.
    fn lasting_pause(&self) -> Result<Option<Pause>>;
    /// Starts a pause of the running unit, or while none runs of the break, unless one lasts
    /// or no focus session is active.
    fn start_pause(&self, at: Ts) -> Result<Pausing>;
    /// Ends the pause that lasts; `Ok(None)` when none does.
    fn end_pause(&self, at: Ts) -> Result<Option<Pause>>;

    /// Changes session `id` as `edit` says, at `at` (the present), and trims the units and
    /// pauses to the focus sessions (@session/edit, @session/edit-result, @session/reopen,
    /// @session/trim). Fails, changing nothing, as @session/edit-fail and @session/reopen-fail
    /// say for what only the stored sessions can tell: overlapping focus sessions, a reopen.
    fn edit_session(&self, id: Id, edit: &SessionEdit, at: Ts) -> Result<Session>;
    /// Removes session `id` as @session/delete says, and trims the units and pauses
    /// (@session/trim). The session as it was.
    fn delete_session(&self, id: Id, at: Ts) -> Result<Session>;
    /// Puts back what the latest revertible action of this machine changed
    /// (@session/revert), unless @session/revert-fail says it can't be.
    fn revert(&self, at: Ts) -> Result<Reverted>;
    /// A digest of the state, as `revert` compares it: what `dwa agent` changes left out. A pane
    /// reverts only its own action, so only while this is what it left (@tui/pane-revert).
    fn fingerprint(&self) -> Result<i64>;

    fn agent(&self, id: &str) -> Result<Option<AgentSession>>;
    /// Records `state` from `at` for agent session `id`, unless it is in that state already;
    /// `false` when dwa doesn't record it.
    fn set_agent_state(&self, id: &str, state: AgentState, at: Ts) -> Result<bool>;

    /// Puts `project` in `domain`, or in none, and the project's active sessions with it.
    fn set_project_domain(&self, project: &str, domain: Option<&str>) -> Result<()>;
    fn project_domain(&self, project: &str) -> Result<Option<String>>;
    /// Every project a session records or a domain holds, by name, with its domain.
    fn projects(&self) -> Result<Vec<(String, Option<String>)>>;
    /// The domains of all sessions, each once.
    fn session_domains(&self) -> Result<Vec<String>>;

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
