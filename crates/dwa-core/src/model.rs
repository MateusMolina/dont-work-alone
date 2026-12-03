//! What dwa records (spec/session.medl, spec/project.medl, spec/domain.medl: Concepts).

use crate::time::Ts;

pub type Id = i64;

/// A work session: one or more work units under one goal and expectation, in the domain of
/// its project when it started (@domain/session-domain), or in none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkSession {
    pub id: Id,
    pub domain: Option<String>,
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

/// What starting a work session records, besides the time; its domain is its project's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSession {
    pub project: Option<String>,
    pub task: Option<String>,
    pub goal: String,
    pub expectation: String,
}

/// A span of focused work in a work session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub id: Id,
    pub session_id: Id,
    pub started_at: Ts,
    /// `None` while the unit runs.
    pub ended_at: Option<Ts>,
    /// Minutes added to the time it is meant to last (@session/extension).
    pub extension: i64,
    /// Minutes added to the time the pause after it is meant to last.
    pub pause_extension: i64,
    /// How many times `dwa extend` changed either extension: a pane shows a splash it closed
    /// again once this moves (@tui/splash-hold).
    pub extended: i64,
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

/// How a domain counts its work units on a day (@domain/strategy).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    /// Against a target (@domain/target-day).
    #[default]
    Daily,
    /// With no target (@domain/target-free).
    Free,
}

impl Strategy {
    pub fn name(self) -> &'static str {
        match self {
            Strategy::Daily => "daily",
            Strategy::Free => "free",
        }
    }

    pub fn parse(s: &str) -> Option<Strategy> {
        match s.trim() {
            "daily" => Some(Strategy::Daily),
            "free" => Some(Strategy::Free),
            _ => None,
        }
    }
}
