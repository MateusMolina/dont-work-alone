//! What dwa records (spec/session.medl, spec/project.medl, spec/domain.medl,
//! spec/workspace.medl: Concepts).

use crate::time::Ts;
use serde::{Deserialize, Serialize};

pub type Id = i64;

/// A session: a piece of work one orchestrator carries, in the domain of its project when it
/// started (@domain/session-domain), or in none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Its session id (@session/session-id-next).
    pub id: Id,
    pub domain: Option<String>,
    pub project: Option<String>,
    pub task: Option<String>,
    /// The absolute path it works in (@project/folder); none for sessions from before folders.
    pub folder: Option<String>,
    pub branch: Option<String>,
    /// The id of the agent session it refers to (@workspace/agent-open).
    pub agent_session: Option<String>,
    pub goal: Option<String>,
    pub result: Option<String>,
    /// Ended without a result that none is wanted of (@session/cancelled-session).
    pub cancelled: bool,
    /// When its result was recorded (@domain/bu-count).
    pub result_at: Option<Ts>,
    /// Whether its agent was told to ask for its goal (@agent/agent-ask-goal).
    pub goal_told: bool,
    pub started_at: Ts,
    /// `None` while the session is active.
    pub ended_at: Option<Ts>,
}

impl Session {
    pub fn is_active(&self) -> bool {
        self.ended_at.is_none()
    }

    /// How dwa names it to people: its goal, else its project, else that it has none.
    pub fn title(&self) -> &str {
        self.goal.as_deref().or(self.project.as_deref()).unwrap_or("no goal")
    }
}

/// What starting a session records, besides its id and the time; its domain is its project's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSession {
    pub project: Option<String>,
    pub task: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub goal: Option<String>,
    pub agent_session: Option<String>,
}

/// A span of moments at which a session has the focus (@session/focus): two never overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub id: Id,
    pub session: Id,
    pub started_at: Ts,
    /// `None` while the session has the focus.
    pub ended_at: Option<Ts>,
    /// Whether the day was done when the session got it (@agent/agent-next-unit).
    pub day_done: bool,
}

/// A span of the person's focused work. Each of its moments belongs to the session that has
/// the focus at that moment (@session/focus-unit), so it records no session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub id: Id,
    pub started_at: Ts,
    /// `None` while the unit runs.
    pub ended_at: Option<Ts>,
    /// Minutes added to the time it is meant to last (@session/extension).
    pub extension: i64,
    /// Minutes added to the time the break after it is meant to last.
    pub break_extension: i64,
    /// Whether the person was alerted that it is due, since its extension last changed.
    pub alerted: bool,
}

impl Unit {
    pub fn is_running(&self) -> bool {
        self.ended_at.is_none()
    }

    /// Its length in seconds: from its start to its end, or to `now` while it runs, less the
    /// moments of `pauses` (@session/focus-unit).
    pub fn length(&self, pauses: &[Pause], now: Ts) -> i64 {
        let end = self.ended_at.unwrap_or(now);
        ((end - self.started_at) - paused_within(pauses, self.started_at, end, now)).max(0)
    }

    /// The seconds of it, ended at `now` while it runs, that fall in `s`: its moments, so none
    /// of `pauses`, at which that session has the focus.
    pub fn within(&self, s: &Span, pauses: &[Pause], now: Ts) -> i64 {
        let end = self.ended_at.unwrap_or(now);
        let (from, to) = (self.started_at.max(s.started_at), end.min(s.ended_at.unwrap_or(Ts::MAX)));
        ((to - from) - paused_within(pauses, from, to, now)).max(0)
    }
}

/// A span within a focus unit or a break that its length leaves out (@session/pause). It ends
/// when they end (@session/pause-end), and a unit and a break never overlap, so it records
/// neither: whatever it falls in is what it pauses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub id: Id,
    pub started_at: Ts,
    /// `None` while it lasts.
    pub ended_at: Option<Ts>,
}

impl Pause {
    /// Its length in seconds: to its end, or to `now` while it lasts.
    pub fn length(&self, now: Ts) -> i64 {
        (self.ended_at.unwrap_or(now) - self.started_at).max(0)
    }
}

/// The seconds of `pauses`, a lasting one up to `now`, that fall within `[from, to)`.
pub fn paused_within(pauses: &[Pause], from: Ts, to: Ts, now: Ts) -> i64 {
    pauses.iter().map(|p| (p.ended_at.unwrap_or(now).min(to) - p.started_at.max(from)).max(0)).sum()
}

/// What an agent session is doing (@workspace/agent-state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentState {
    Working,
    Waiting,
    Done,
    Closed,
}

impl AgentState {
    pub fn name(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Waiting => "waiting",
            AgentState::Done => "done",
            AgentState::Closed => "closed",
        }
    }

    pub fn parse(s: &str) -> Option<AgentState> {
        match s {
            "working" => Some(AgentState::Working),
            "waiting" => Some(AgentState::Waiting),
            "done" => Some(AgentState::Done),
            "closed" => Some(AgentState::Closed),
            _ => None,
        }
    }
}

/// An agent session dwa records (@workspace/agent-session).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSession {
    pub id: String,
    pub kind: String,
    pub folder: Option<String>,
    pub state: AgentState,
    /// When it came into its state.
    pub since: Ts,
    /// The machine it was recorded on; none for one recorded before dwa knew machines.
    pub machine: Option<String>,
    /// The person's latest prompt in it (@session/focus-day).
    pub prompted_at: Option<Ts>,
}

/// The process that runs an agent which does not say when it ends (@agent/agy-closed): a
/// record of this machine, and no part of the state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    /// Its agent session.
    pub agent: String,
    pub pid: i64,
    pub started: i64,
    /// A digest of the person's latest prompt (@agent/agy-prompt).
    pub prompt: String,
    /// When it last ran a hook.
    pub seen_at: Ts,
    /// Whether it runs in a pane of the multiplexer.
    pub in_pane: bool,
}

/// Whether the focus units of a domain count towards the target (@domain/strategy).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    #[default]
    Daily,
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

/// What `dwa revert` put back (@session/revert): the command whose change it reverted, such as
/// `end` or `stop`, and the sessions that change ended, changed or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reverted {
    pub action: String,
    pub sessions: Vec<Id>,
}

/// One task given to other agents (@route/run).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// @route/run-id
    pub id: String,
    /// When it was routed.
    pub at: Ts,
    /// The session whose orchestrator routed it.
    pub session: Option<Id>,
    /// @route/kind-of-task
    pub kind: String,
    /// @route/route-answer
    pub answer: String,
    pub tier: String,
    /// The model it was routed to, as the models file names it; none for an imported one.
    pub model: Option<String>,
    /// The program that runs it (`route::AGENT`, `route::AGY`).
    pub runner: String,
    pub pool: Option<String>,
    /// Those given with its outcome; those of the Agent tool are with its agents.
    pub tokens: Option<i64>,
    pub outcome: Option<String>,
    /// Whether the orchestrator was asked for its outcome (@route/outcome-asked).
    pub asked: bool,
}

/// One agent started or continued for a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunAgent {
    pub id: String,
    pub run: String,
    /// The start that began it, which is its id but in a run that continues it.
    pub start: String,
    /// Its id in Claude Code, known once it has finished.
    pub agent: Option<String>,
    /// The model it ran on.
    pub model: Option<String>,
    /// @route/run-measure
    pub tokens: Option<i64>,
    pub started_at: Ts,
    pub ended_at: Option<Ts>,
    /// An agent of an earlier run, which goes on in this one if the orchestrator has it do so.
    pub continued: bool,
}
