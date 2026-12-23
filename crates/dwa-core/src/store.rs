//! Storage port. `dwa-store` implements it with SQLite.
//!
//! It holds rows and decides nothing: the rules are in [`crate::service`]. Several processes
//! (the command line, agents' hooks) write the same store, so whatever reads before it writes
//! does both within [`Store::atomically`].

use crate::model::*;
use crate::time::Ts;
use crate::{Error, Result};

pub trait Store {
    /// Takes the write lock and starts a transaction: what is read from now on is still true
    /// when it is written.
    fn begin(&self) -> Result<()>;
    fn commit(&self) -> Result<()>;
    fn rollback(&self) -> Result<()>;

    /// Runs `f` in one transaction, which leaves no trace when `f` fails (@dwa/cmd-atomic).
    fn atomically<T, E: From<Error>>(&self, f: impl FnOnce() -> std::result::Result<T, E>) -> std::result::Result<T, E>
    where
        Self: Sized,
    {
        self.begin()?;
        match f() {
            Ok(v) => {
                self.commit()?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.rollback();
                Err(e)
            }
        }
    }

    /// Every session, in the order they started.
    fn sessions(&self) -> Result<Vec<Session>>;
    fn session(&self, id: Id) -> Result<Option<Session>>;
    /// The active sessions, in the order they started.
    fn active_sessions(&self) -> Result<Vec<Session>>;
    /// The sessions that refer to agent session `agent`, in the order they started.
    fn sessions_of(&self, agent: &str) -> Result<Vec<Session>>;
    /// Sessions that started before `to` and had not ended before `from`, in the order they started.
    fn sessions_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>>;
    /// Ended sessions whose result was recorded in `[from, to)`.
    fn results_between(&self, from: Ts, to: Ts) -> Result<Vec<Session>>;
    /// The sessions awaiting a result, the most recently ended first (@session/awaiting-result).
    fn awaiting_results(&self) -> Result<Vec<Session>>;
    /// Adds an active session at `at`, in the domain its project is in at that moment, with
    /// the id one more than the greatest (@session/session-id-next).
    fn add_session(&self, s: &NewSession, at: Ts) -> Result<Session>;
    /// Writes `s` over the session of its id, or adds it.
    fn put_session(&self, s: &Session) -> Result<()>;
    /// Removes a session, with the agent session it refers to when no other refers to it, and
    /// the spans in which it had the focus; its runs are then of no session.
    fn remove_session(&self, s: &Session) -> Result<()>;

    /// The span of the session that has the focus.
    fn focus(&self) -> Result<Option<Span>>;
    fn spans_of(&self, session: Id) -> Result<Vec<Span>>;
    /// Spans, units and pauses that started before `to` and had not ended before `from`, each
    /// in the order they started.
    fn spans_between(&self, from: Ts, to: Ts) -> Result<Vec<Span>>;
    fn add_span(&self, session: Id, at: Ts, day_done: bool) -> Result<Span>;
    fn put_span(&self, s: &Span) -> Result<()>;
    fn remove_span(&self, id: Id) -> Result<()>;

    fn running_unit(&self) -> Result<Option<Unit>>;
    /// The unit that ended last: while a session has the focus and none runs, the break follows it.
    fn last_ended_unit(&self) -> Result<Option<Unit>>;
    fn units_between(&self, from: Ts, to: Ts) -> Result<Vec<Unit>>;
    fn add_unit(&self, at: Ts) -> Result<Unit>;
    fn put_unit(&self, u: &Unit) -> Result<()>;
    fn remove_unit(&self, id: Id) -> Result<()>;

    fn lasting_pause(&self) -> Result<Option<Pause>>;
    fn pauses_between(&self, from: Ts, to: Ts) -> Result<Vec<Pause>>;
    fn add_pause(&self, at: Ts) -> Result<Pause>;
    fn put_pause(&self, p: &Pause) -> Result<()>;
    fn remove_pause(&self, id: Id) -> Result<()>;

    fn agents(&self) -> Result<Vec<AgentSession>>;
    fn agent(&self, id: &str) -> Result<Option<AgentSession>>;
    fn put_agent(&self, a: &AgentSession) -> Result<()>;
    /// Makes active session `session` refer to the agent session `new` instead of `old`, which
    /// goes on under the new id: its record moves, or is copied while another session refers
    /// to it (@agent/agent-clear).
    fn rename_agent(&self, session: Id, old: &str, new: &str) -> Result<()>;

    /// Puts `project` in `domain`, or in none, and the project's active sessions with it.
    fn set_project_domain(&self, project: &str, domain: Option<&str>) -> Result<()>;
    fn project_domain(&self, project: &str) -> Result<Option<String>>;
    /// Every project a session records or a domain holds, by name, with its domain.
    fn projects(&self) -> Result<Vec<(String, Option<String>)>>;

    fn set_strategy(&self, domain: &str, strategy: Strategy) -> Result<()>;
    /// Every strategy a command set, by domain name.
    fn strategies(&self) -> Result<Vec<(String, Strategy)>>;

    /// The target set for the day `day` (`YYYY-MM-DD`) alone.
    fn day_target(&self, day: &str) -> Result<Option<u32>>;
    fn set_day_target(&self, day: &str, target: u32) -> Result<()>;
    /// Whether an agent was told that the day `day` is done (@agent/agent-day-done).
    fn day_told(&self, day: &str) -> Result<bool>;
    fn set_day_told(&self, day: &str) -> Result<()>;

    /// Every run, in the order they were routed.
    fn runs(&self) -> Result<Vec<Run>>;
    fn put_run(&self, r: &Run) -> Result<()>;
    /// Every agent of a run, in the order they started.
    fn run_agents(&self) -> Result<Vec<RunAgent>>;
    fn put_run_agent(&self, a: &RunAgent) -> Result<()>;

    fn setting(&self, key: &str) -> Result<Option<String>>;
    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()>;

    /// The programs of agents that this machine recorded, the one seen last at the end.
    fn programs(&self) -> Result<Vec<Program>>;
    fn put_program(&self, p: &Program) -> Result<()>;
    fn remove_program(&self, agent: &str) -> Result<()>;

    /// A digest of the state but its runs, which no revertible action changes.
    fn fingerprint(&self) -> Result<i64>;
    /// This machine's record of its latest revertible action, kept beside the state and not in
    /// it (@session/revert).
    fn action(&self) -> Result<Option<String>>;
    fn set_action(&self, record: Option<&str>) -> Result<()>;
}
