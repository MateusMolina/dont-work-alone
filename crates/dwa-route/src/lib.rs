//! How agents give work away (spec/route.medl): routing, runs, models, quotas, and guard.

pub mod guard;
pub mod models;
pub mod quota;
pub mod route;
pub mod shell;

pub use route::{
    answer_and_kind, meanings, pick, tier, Ending, Process, Routed, Router, RunView, Runner, AGENT, AGY, ANSWERS, KINDS, LOST, OUTCOMES, TIERS, UNKNOWN, UNROUTED,
};
use thiserror::Error;

/// Unix timestamp in seconds.
pub type Ts = i64;

#[derive(Debug, Error)]
pub enum Error {
    /// The command can't be done in the current state, or its arguments are wrong.
    #[error("{0}")]
    Invalid(String),
    #[error("storage error: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn invalid(what: impl Into<String>) -> Self {
        Error::Invalid(what.into())
    }
}

/// Time as the router needs it.
pub trait Clock {
    fn now(&self) -> Ts;
    fn rfc3339(&self, ts: Ts) -> String;
}

/// One piece of work given to other agents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// Eight letters and digits, for the agent to name it by.
    pub id: String,
    /// When it was routed.
    pub at: Ts,
    /// The agent that gave the work away.
    pub by: Option<String>,
    /// One of `route::KINDS`.
    pub kind: String,
    /// One of `route::ANSWERS`, or `route::UNROUTED`.
    pub answer: String,
    /// One of `route::TIERS`, or `-`.
    pub tier: String,
    /// The model it was routed to, as the models file names it.
    pub model: Option<String>,
    /// The program that runs it (`route::AGENT`, `route::AGY`).
    pub runner: String,
    /// The quota it draws on.
    pub pool: Option<String>,
    /// As an older dwa was told them; now they are with its subagents.
    pub tokens: Option<i64>,
    /// One of `route::OUTCOMES`, once its agent said.
    pub outcome: Option<String>,
    /// Whether the agent that gave it away was asked for its outcome: it is, once.
    pub asked: bool,
}

/// One subagent started or continued for a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunAgent {
    pub id: String,
    pub run: String,
    /// The start that began it, which is its id but in a run that continues it.
    pub start: String,
    /// Its id or its conversation in its program: that of one that `dwa run` started, once it ended.
    pub agent: Option<String>,
    /// The model it ran on.
    pub model: Option<String>,
    pub tokens: Option<i64>,
    pub started_at: Ts,
    pub ended_at: Option<Ts>,
    /// It does not count unless it ended: one of an earlier run that can go on in this one, or one
    /// that failed.
    pub continued: bool,
}

/// Storage port for runs and their subagents.
pub trait RunStore {
    fn begin(&self) -> Result<()>;
    fn commit(&self) -> Result<()>;
    fn rollback(&self) -> Result<()>;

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

    /// Every run, in the order they were routed.
    fn runs(&self) -> Result<Vec<Run>>;
    fn put_run(&self, r: &Run) -> Result<()>;
    /// Every agent of a run, in the order they started.
    fn run_agents(&self) -> Result<Vec<RunAgent>>;
    /// Those that started after `since` and have not ended.
    fn run_agents_at_work(&self, since: Ts) -> Result<Vec<RunAgent>>;
    fn put_run_agent(&self, a: &RunAgent) -> Result<()>;
}
