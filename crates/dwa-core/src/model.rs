//! What dwa records (spec/session.medl, Concepts).

use crate::time::Ts;

pub type Id = i64;

/// The domain a work session is in when none is given (@session/start-domain).
pub const DEFAULT_DOMAIN: &str = "work";

/// A work session: one or more work units in one domain, under one goal and expectation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkSession {
    pub id: Id,
    pub domain: String,
    pub project: Option<String>,
    pub task: Option<String>,
    pub goal: String,
    pub expectation: String,
    pub result: Option<String>,
    pub started_at: Ts,
    /// `None` while the session is active.
    pub ended_at: Option<Ts>,
}

impl WorkSession {
    pub fn is_active(&self) -> bool {
        self.ended_at.is_none()
    }
}

/// What starting a work session records, besides the time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSession {
    pub domain: String,
    pub project: Option<String>,
    pub task: Option<String>,
    pub goal: String,
    pub expectation: String,
}

/// A span of focused work in a work session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    pub id: Id,
    pub session_id: Id,
    pub started_at: Ts,
    /// `None` while the unit runs.
    pub ended_at: Option<Ts>,
}

impl Unit {
    pub fn is_running(&self) -> bool {
        self.ended_at.is_none()
    }

    /// Its length in seconds: to its end, or to `now` while it runs.
    pub fn length(&self, now: Ts) -> i64 {
        (self.ended_at.unwrap_or(now) - self.started_at).max(0)
    }
}
