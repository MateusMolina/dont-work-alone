//! What dwa records (model/model.medl).

use crate::time::Ts;

/// What time belongs to: a git repository, by the name of its remote, so that its clones and
/// worktrees are one; or a folder outside any.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Home {
    Repository(String),
    Folder(String),
}

impl Home {
    pub fn of(repository: Option<String>, folder: Option<String>) -> Home {
        repository.map(Home::Repository).unwrap_or_else(|| Home::Folder(folder.unwrap_or_default()))
    }

    pub fn repository(&self) -> Option<&str> {
        if let Home::Repository(r) = self { Some(r) } else { None }
    }

    pub fn folder(&self) -> Option<&str> {
        if let Home::Folder(f) = self { Some(f) } else { None }
    }

    /// Its name, with as much before it as tells it from the others `among` which it stands.
    pub fn label<'a>(&self, among: impl Iterator<Item = &'a Home>) -> String {
        let segments = |h: &'a Home| -> Vec<&'a str> {
            let (Home::Repository(of) | Home::Folder(of)) = h;
            of.split(['/', '\\']).filter(|s| !s.is_empty()).collect()
        };
        let (Home::Repository(of) | Home::Folder(of)) = self;
        let own: Vec<&str> = of.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        let others: Vec<Vec<&str>> = among.filter(|h| *h != self && h.name() == self.name()).map(segments).collect();
        if others.is_empty() {
            return self.name().to_string();
        }
        let last = |of: &[&str], n: usize| of[of.len().saturating_sub(n)..].join("/");
        let n = (2..own.len()).find(|n| others.iter().all(|o| last(o, *n) != last(&own, *n))).unwrap_or(own.len());
        last(&own, n)
    }

    /// The last segment of its name.
    pub fn name(&self) -> &str {
        let (Home::Repository(of) | Home::Folder(of)) = self;
        let last = of.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
        if last.is_empty() && of.is_empty() { "elsewhere" } else if last.is_empty() { of } else { last }
    }
}

/// Time in which the clock ran without a pause for one home and one agent, on one machine. The
/// clock stands still wherever there is none. Those of two machines may overlap: see `timeline`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stretch {
    pub id: String,
    pub machine: String,
    pub home: Home,
    /// The agent in the window looked at.
    pub agent: Option<String>,
    pub started_at: Ts,
    /// `None` while the clock runs.
    pub ended_at: Option<Ts>,
    /// While it runs, when it was last known to: written every few minutes, so that a machine
    /// that went off does not count on.
    pub seen_at: Ts,
}

/// A break. It ends too when the clock runs again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rest {
    pub id: String,
    pub started_at: Ts,
    pub ended_at: Option<Ts>,
    /// Minutes added to what it is meant to last.
    pub extension: i64,
}

/// What an agent is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// A conversation with an agent such as Claude Code or agy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// As its program names it.
    pub id: String,
    pub kind: String,
    pub repository: Option<String>,
    /// Where it was opened: it is resumed there.
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub machine: String,
    pub state: AgentState,
    /// When it came into its state.
    pub since: Ts,
    pub opened_at: Ts,
}

impl Agent {
    pub fn home(&self) -> Home {
        Home::of(self.repository.clone(), self.folder.clone())
    }
}

/// The process that runs an agent which does not say when it ends, such as agy: a record of
/// this machine, which sync does not carry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub agent: String,
    pub pid: i64,
    /// Tells it from a later one with the same number.
    pub started: i64,
    /// When it last ran a hook.
    pub seen_at: Ts,
    /// Whether it runs in a pane of tmux.
    pub in_pane: bool,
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
