//! Domain entities.

use crate::strategy::StrategyKind;
use crate::time::Ts;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

pub type Id = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    Focus,
    ShortBreak,
    LongBreak,
}

impl PhaseKind {
    pub fn label(&self) -> &'static str {
        match self {
            PhaseKind::Focus => "FOCUS",
            PhaseKind::ShortBreak => "SHORT BREAK",
            PhaseKind::LongBreak => "LONG BREAK",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseSpec {
    pub kind: PhaseKind,
    pub secs: u32,
}

/// The ordered phases of a session, snapshotted when the session starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub phases: Vec<PhaseSpec>,
}

impl Plan {
    /// FU, short break, FU, long break.
    pub fn standard(d: &Durations) -> Plan {
        Plan {
            phases: vec![
                PhaseSpec { kind: PhaseKind::Focus, secs: d.fu_secs },
                PhaseSpec { kind: PhaseKind::ShortBreak, secs: d.sb_secs },
                PhaseSpec { kind: PhaseKind::Focus, secs: d.fu_secs },
                PhaseSpec { kind: PhaseKind::LongBreak, secs: d.lb_secs },
            ],
        }
    }

    /// A single focus unit (used for warm-ups).
    pub fn single(fu_secs: u32) -> Plan {
        Plan { phases: vec![PhaseSpec { kind: PhaseKind::Focus, secs: fu_secs }] }
    }

    pub fn focus_count(&self) -> usize {
        self.phases.iter().filter(|p| p.kind == PhaseKind::Focus).count()
    }

    pub fn describe(&self) -> String {
        self.phases
            .iter()
            .map(|p| {
                // Under a minute only in test mode.
                let m = if p.secs < 60 { format!("{}s", p.secs) } else { format!("{}m", p.secs / 60) };
                match p.kind {
                    PhaseKind::Focus => format!("{m} focus"),
                    PhaseKind::ShortBreak => format!("{m} break"),
                    PhaseKind::LongBreak => format!("{m} long break"),
                }
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Durations {
    pub fu_secs: u32,
    pub sb_secs: u32,
    pub lb_secs: u32,
}

impl Default for Durations {
    fn default() -> Self {
        Durations { fu_secs: 45 * 60, sb_secs: 5 * 60, lb_secs: 25 * 60 }
    }
}

macro_rules! str_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        impl FromStr for $name {
            type Err = crate::Error;
            fn from_str(s: &str) -> crate::Result<Self> {
                match s.trim().to_ascii_lowercase().as_str() {
                    $($s => Ok($name::$variant),)+
                    other => Err(crate::Error::invalid(format!(
                        "unknown {} '{}' (expected one of: {})",
                        stringify!($name).to_ascii_lowercase(), other, [$($s),+].join(", ")
                    ))),
                }
            }
        }
    };
}

/// How loudly a domain may announce the end of a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyPolicy {
    Visual,
    Bell,
    Os,
}
str_enum!(NotifyPolicy { Visual => "visual", Bell => "bell", Os => "os" });

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Todo,
    Doing,
    Done,
    Dropped,
    Split,
}
str_enum!(TaskStatus { Todo => "todo", Doing => "doing", Done => "done", Dropped => "dropped", Split => "split" });

impl TaskStatus {
    pub fn is_open(&self) -> bool {
        matches!(self, TaskStatus::Todo | TaskStatus::Doing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagSource {
    User,
    Agent,
}
str_enum!(TagSource { User => "user", Agent => "agent" });

/// What a mention or tag is attached to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SrcType {
    Session,
    Log,
    Report,
}
str_enum!(SrcType { Session => "session", Log => "log", Report => "report" });

#[derive(Clone, Debug, PartialEq)]
pub struct Domain {
    pub id: Id,
    pub name: String,
    pub strategy: StrategyKind,
    pub notify: NotifyPolicy,
    pub durations: Durations,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: Id,
    pub domain_id: Id,
    pub slug: String,
    pub name: String,
    pub end_date: Option<String>,
    pub strategy: Option<StrategyKind>,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: Id,
    pub project_id: Id,
    pub parent_id: Option<Id>,
    pub slug: String,
    pub title: String,
    pub status: TaskStatus,
    pub created_at: Ts,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: Id,
    pub domain_id: Id,
    pub project_id: Option<Id>,
    pub task_id: Option<Id>,
    pub goal: String,
    pub plan: Plan,
    pub created_at: Ts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub id: Id,
    pub session_id: Id,
    pub at: Ts,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub id: Id,
    pub session_id: Id,
    pub at: Ts,
    pub body: String,
    /// Conversation id of the agent backend, to resume the chat later.
    pub agent_session: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTurn {
    pub at: Ts,
    /// `user`, `agent` or `action`.
    pub role: String,
    pub body: String,
}

/// An observation about patterns over time ("starts late after meetings"), logged by the
/// coach or the user. Trends are handed to every later agent conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trend {
    pub id: Id,
    pub at: Ts,
    pub domain_id: Option<Id>,
    pub project_id: Option<Id>,
    pub report_id: Option<Id>,
    pub source: TagSource,
    pub body: String,
}

/// A resolved mention, in the order it appears in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mention {
    pub ord: u32,
    pub project_id: Option<Id>,
    pub task_id: Option<Id>,
}

/// Formats a number of focus units as focus sessions (`3`, `3.5`).
pub fn fmt_fs(fu: u32) -> String {
    if fu.is_multiple_of(2) {
        format!("{}", fu / 2)
    } else {
        format!("{}.5", fu / 2)
    }
}

/// Parses a number of focus sessions (`3`, `3.5`) into focus units.
pub fn parse_fs(s: &str) -> crate::Result<u32> {
    let v: f64 = s
        .trim()
        .parse()
        .map_err(|_| crate::Error::invalid(format!("'{s}' is not a number of focus sessions")))?;
    let fu = v * 2.0;
    if v < 0.0 || (fu - fu.round()).abs() > 1e-9 {
        return Err(crate::Error::invalid("focus sessions must be a non-negative multiple of 0.5"));
    }
    Ok(fu.round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_roundtrip() {
        assert_eq!(parse_fs("3.5").unwrap(), 7);
        assert_eq!(fmt_fs(7), "3.5");
        assert_eq!(fmt_fs(8), "4");
        assert!(parse_fs("1.3").is_err());
        assert!("loud".parse::<NotifyPolicy>().is_err());
        assert_eq!("BELL".parse::<NotifyPolicy>().unwrap(), NotifyPolicy::Bell);
    }

    #[test]
    fn standard_plan_is_two_hours() {
        let p = Plan::standard(&Durations::default());
        assert_eq!(p.phases.iter().map(|p| p.secs).sum::<u32>(), 2 * 3600);
        assert_eq!(p.focus_count(), 2);
    }
}
