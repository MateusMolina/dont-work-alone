//! What dwa records (spec/session.medl, spec/project.medl, spec/domain.medl,
//! spec/workspace.medl: Concepts).

use crate::time::Ts;

pub type Id = i64;

/// The two kinds of session, which never change (@session/session).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Holds the person's attention: at most one is active (@session/focus-session).
    Focus,
    /// Takes none: any number, no units (@session/background-session).
    Background,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Focus => "focus",
            Kind::Background => "background",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "focus" => Some(Kind::Focus),
            "background" => Some(Kind::Background),
            _ => None,
        }
    }
}

/// A session: a piece of work under one goal, with a result once it ends, in the domain of
/// its project when it started (@domain/session-domain), or in none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// Its session id (@session/session-id-next).
    pub id: Id,
    pub kind: Kind,
    /// The session it was started from (@session/parent).
    pub parent: Option<Id>,
    pub domain: Option<String>,
    pub project: Option<String>,
    pub task: Option<String>,
    /// The absolute path it works in (@project/folder); none for sessions from before folders.
    pub folder: Option<String>,
    pub branch: Option<String>,
    /// The id of the agent session it refers to (@workspace/agent-record).
    pub agent_session: Option<String>,
    pub goal: String,
    pub result: Option<String>,
    /// Ended without a result that none is wanted of (@session/cancelled-session).
    pub cancelled: bool,
    /// When its result was recorded (@domain/bu-count).
    pub result_at: Option<Ts>,
    pub started_at: Ts,
    /// `None` while the session is active.
    pub ended_at: Option<Ts>,
}

impl Session {
    pub fn is_active(&self) -> bool {
        self.ended_at.is_none()
    }

    /// Whether `ts` is one of its moments: from its start until it ends.
    pub fn holds(&self, ts: Ts) -> bool {
        self.started_at <= ts && self.ended_at.map_or(true, |e| ts < e)
    }
}

/// What starting a session records, besides its id and the time; its domain is its project's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSession {
    pub kind: Kind,
    pub parent: Option<Id>,
    pub project: Option<String>,
    pub task: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub goal: String,
    /// The agent session to refer to, recorded with this kind and in its folder unless it is
    /// recorded already (@workspace/agent-record, @workspace/agent-record-kind).
    pub agent: Option<NewAgent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewAgent {
    pub session: String,
    pub kind: String,
    /// The machine it runs on (@workspace/agent-record-kind).
    pub machine: Option<String>,
}

/// What a command that starts a session does to the sessions already there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ending {
    /// Ends the active focus session (`dwa move`), with this result, or without one.
    pub focus: Option<Option<String>>,
    /// Ends this active background session (`--parent`), with this result, or without one.
    pub background: Option<(Id, Option<String>)>,
    /// Cancels the session the result would be recorded for: the background session when one
    /// ends, else the focus session (@session/end-cancel).
    pub cancel: bool,
}

/// A span of the person's focused work. Each of its moments belongs to the focus session
/// active at that moment (@session/focus-unit), so it records no session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub id: Id,
    pub started_at: Ts,
    /// `None` while the unit runs.
    pub ended_at: Option<Ts>,
    /// Minutes added to the time it is meant to last (@session/extension).
    pub extension: i64,
    /// Minutes added to the time the break after it is meant to last.
    pub break_extension: i64,
    /// How many times `dwa extend` changed either extension: a pane shows a splash it closed
    /// again once this moves (@tui/splash-hold).
    pub extended: i64,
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

    /// The seconds of it, ended at `now` while it runs, that belong to `s`: its moments, so
    /// none of `pauses`, while `s` is active.
    pub fn within(&self, s: &Session, pauses: &[Pause], now: Ts) -> i64 {
        let end = self.ended_at.unwrap_or(now);
        let s_end = s.ended_at.unwrap_or(now.max(end));
        let (from, to) = (self.started_at.max(s.started_at), end.min(s_end));
        ((to - from) - paused_within(pauses, from, to, now)).max(0)
    }
}

/// A span within a focus unit or a break that its length leaves out (@session/pause). It ends
/// when they end (@session/pause-end), and a unit and a break never overlap, so it records
/// neither: whatever it falls in is what it pauses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pause {
    pub id: Id,
    pub started_at: Ts,
    /// `None` while it lasts.
    pub ended_at: Option<Ts>,
}

impl Pause {
    pub fn lasts(&self) -> bool {
        self.ended_at.is_none()
    }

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Working,
    Waiting,
    Closed,
}

impl AgentState {
    pub fn name(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Waiting => "waiting",
            AgentState::Closed => "closed",
        }
    }

    pub fn parse(s: &str) -> Option<AgentState> {
        match s {
            "working" => Some(AgentState::Working),
            "waiting" => Some(AgentState::Waiting),
            "closed" => Some(AgentState::Closed),
            _ => None,
        }
    }
}

/// An agent session dwa records (@workspace/agent-session).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSession {
    pub id: String,
    pub kind: String,
    pub folder: Option<String>,
    pub state: AgentState,
    /// When it came into its state.
    pub since: Ts,
    /// The machine it was recorded on; none for one recorded before dwa knew machines.
    pub machine: Option<String>,
}

/// How a domain counts its focus units on a day (@domain/strategy).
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

/// What `dwa edit` changes of a session (@session/edit, @session/reopen); `None` leaves a
/// field as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionEdit {
    pub goal: Option<String>,
    /// `Some(None)` takes its task away.
    pub task: Option<Option<String>>,
    pub result: Option<String>,
    pub start: Option<Ts>,
    pub end: Option<Ts>,
    /// Makes the ended session active again (@session/reopen); with nothing else.
    pub reopen: bool,
}

impl SessionEdit {
    pub fn is_empty(&self) -> bool {
        *self == SessionEdit::default()
    }
}

/// What `dwa revert` put back (@session/revert): the command whose change it reverted, such as
/// `end` or `stop`, and the sessions that change ended, changed or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reverted {
    pub action: String,
    pub sessions: Vec<Id>,
}
