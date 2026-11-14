//! Agent protocol for the report loop.
//!
//! Every agent reply is a short message, up to 4 numbered decisions (each may
//! carry an [`Action`] the app can perform) and tags for the report. The user
//! either selects decisions (`12`, `1-4`, `1,3`, `all`, `*`) or keeps talking:
//! any other text is a chat message and produces a new reply.

use crate::model::{Id, TaskStatus};
pub use dwa_tickets::Kind as TicketKind;
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_DECISIONS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    CreateTask { project_id: Id, title: String },
    SplitTask { task_id: Id, titles: Vec<String> },
    RenameTask { task_id: Id, title: String },
    SetTaskStatus { task_id: Id, status: TaskStatus },
    AddTag { tag: String },
    /// A new ticket about the app itself.
    RaiseTicket { kind: TicketKind, title: String, body: String },
    /// +1 on an existing open ticket.
    VoteTicket { ticket_id: Id, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub text: String,
    pub action: Option<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentReply {
    pub message: String,
    pub decisions: Vec<Decision>,
    pub tags: Vec<String>,
    /// New trend observations, logged automatically and handed to later agents.
    #[serde(default)]
    pub trends: Vec<String>,
}

pub const MAX_TRENDS: usize = 2;
const MAX_TREND_CHARS: usize = 240;

/// The wire format: actions are flat objects so the JSON schema stays simple.
#[derive(Deserialize)]
struct RawReply {
    #[serde(default)]
    message: String,
    #[serde(default)]
    decisions: Vec<RawDecision>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    trends: Vec<String>,
}

#[derive(Deserialize)]
struct RawDecision {
    text: String,
    #[serde(default)]
    action: Option<RawAction>,
}

#[derive(Deserialize)]
struct RawAction {
    #[serde(rename = "type")]
    kind: String,
    task_id: Option<Id>,
    project_id: Option<Id>,
    title: Option<String>,
    titles: Option<Vec<String>>,
    status: Option<String>,
    tag: Option<String>,
    ticket_id: Option<Id>,
    ticket_kind: Option<String>,
    body: Option<String>,
    reason: Option<String>,
}

impl RawAction {
    fn into_action(self) -> Option<Action> {
        let nonempty = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Some(match self.kind.as_str() {
            "none" => return None,
            "create_task" => Action::CreateTask { project_id: self.project_id?, title: nonempty(self.title)? },
            "split_task" => {
                let titles: Vec<String> = self
                    .titles?
                    .into_iter()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                if titles.len() < 2 {
                    return None;
                }
                Action::SplitTask { task_id: self.task_id?, titles }
            }
            "rename_task" => Action::RenameTask { task_id: self.task_id?, title: nonempty(self.title)? },
            "set_task_status" => {
                Action::SetTaskStatus { task_id: self.task_id?, status: self.status?.parse().ok()? }
            }
            "add_tag" => Action::AddTag { tag: crate::focusmd::slugify(&nonempty(self.tag)?) },
            "raise_ticket" => Action::RaiseTicket {
                kind: self.ticket_kind.and_then(|k| k.parse().ok()).unwrap_or(TicketKind::Feature),
                title: nonempty(self.title)?,
                body: nonempty(self.body).unwrap_or_default(),
            },
            "vote_ticket" => {
                Action::VoteTicket { ticket_id: self.ticket_id?, reason: nonempty(self.reason).unwrap_or_default() }
            }
            _ => return None,
        })
    }
}

impl AgentReply {
    /// Parses the structured output of an agent. Malformed actions are dropped
    /// (the decision stays, as plain advice); extra decisions are cut.
    pub fn from_json(v: &Value) -> Result<AgentReply> {
        let raw: RawReply = serde_json::from_value(v.clone())
            .map_err(|e| crate::Error::Agent(format!("unexpected reply format: {e}")))?;
        let decisions = raw
            .decisions
            .into_iter()
            .filter(|d| !d.text.trim().is_empty())
            .take(MAX_DECISIONS)
            .map(|d| Decision { text: d.text.trim().to_string(), action: d.action.and_then(RawAction::into_action) })
            .collect();
        let tags = raw
            .tags
            .iter()
            .map(|t| crate::focusmd::slugify(t))
            .filter(|t| !t.is_empty())
            .take(5)
            .collect();
        let trends = raw
            .trends
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .take(MAX_TRENDS)
            .map(|t| t.chars().take(MAX_TREND_CHARS).collect())
            .collect();
        Ok(AgentReply { message: raw.message.trim().to_string(), decisions, tags, trends })
    }
}

/// JSON schema of [`AgentReply`], for backends that support structured output.
pub fn reply_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "description": "At most 2 short sentences." },
            "decisions": {
                "type": "array",
                "maxItems": MAX_DECISIONS,
                "items": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "description": "One line, imperative." },
                        "action": {
                            "type": "object",
                            "description": "Optional. Only when the app can perform the decision.",
                            "properties": {
                                "type": { "type": "string", "enum": ["create_task", "split_task", "rename_task", "set_task_status", "add_tag", "raise_ticket", "vote_ticket"] },
                                "ticket_id": { "type": "integer" },
                                "ticket_kind": { "type": "string", "enum": ["feature", "bug", "friction"] },
                                "body": { "type": "string" },
                                "reason": { "type": "string" },
                                "task_id": { "type": "integer" },
                                "project_id": { "type": "integer" },
                                "title": { "type": "string" },
                                "titles": { "type": "array", "items": { "type": "string" } },
                                "status": { "type": "string", "enum": ["todo", "doing", "done", "dropped"] },
                                "tag": { "type": "string" }
                            },
                            "required": ["type"]
                        }
                    },
                    "required": ["text"]
                }
            },
            "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 3 },
            "trends": {
                "type": "array",
                "items": { "type": "string" },
                "maxItems": MAX_TRENDS,
                "description": "New or changed patterns across sessions, one sentence each. Usually empty."
            }
        },
        "required": ["message", "decisions", "tags", "trends"]
    })
}

pub const SYSTEM_PROMPT: &str = "\
You are the coach inside \"Don't Work Alone\", a focus app. After a focus session the user writes a \
report; you help them decide what to do next. Be brief: never more than 2 short sentences in `message`.

Offer at most 4 decisions (less is more; 0 is fine when nothing needs deciding). Each decision is one \
short imperative line. Attach an `action` only if the app can perform it:
- create_task {project_id, title}
- split_task {task_id, titles: [at least 2]}  (the original task is marked as split)
- rename_task {task_id, title}
- set_task_status {task_id, status: todo|doing|done|dropped}
- add_tag {tag}  (tags the report)
- raise_ticket {ticket_kind: feature|bug|friction, title, body}  (a ticket about this app itself)
- vote_ticket {ticket_id, reason}  (+1 on an open ticket)
Use only ids given in the context. Decisions without an action are plain advice.

Tickets are for the app's developer, who is testing it. When the user or the conversation reveals \
something about the app itself (a missing feature, a bug, friction, an idea for the app), first check the \
open tickets in the context: if one already covers it, offer vote_ticket with a short reason; otherwise \
offer raise_ticket with a short title and a body that says what happened and what would help. Never \
raise a ticket that duplicates an open one. Don't create tickets about the user's own work; that is \
what tasks are for. Tickets leave the user's private data and may go to a shared board: describe the \
app behaviour only, never names, projects, tasks or other personal details. If the context says the \
ticket board is not connected, don't offer ticket actions.

The user answers by selecting decisions or by chatting. When they chat, answer briefly and return an \
updated list of decisions.

Always return 1-3 `tags` for the report: lowercase kebab-case themes useful to spot trends over time \
(e.g. too-big, interrupted, flow, unclear-goal, tired, meetings). Reuse existing tags when they fit.

The context includes recent reports of the same domain, tag counts and trend notes logged earlier (by you, \
other agents or the user). Use them: a suggestion that addresses a recurring pattern beats one about this \
session alone, and you may name the pattern in one short clause. When you notice a pattern that is new or \
has changed (it needs evidence from at least 2 sessions), log it in `trends`: one plain sentence a future \
agent can act on, e.g. \"Sessions right after meetings rarely finish the first FU\". Don't repeat existing \
trend notes; most replies log none.";

/// What the user typed in answer to a reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Selected decisions, 1-based, sorted and unique.
    Select(Vec<usize>),
    /// End the loop.
    Done,
    /// Keep talking to the agent.
    Chat(String),
    /// Looked like a selection but referenced decisions that don't exist.
    Invalid(String),
}

/// Parses `12`, `1-4`, `1,3`, `1 3`, `all`, `*`; empty means done; anything else is chat.
pub fn parse_answer(input: &str, decisions: usize) -> Answer {
    let s = input.trim();
    if s.is_empty() {
        return Answer::Done;
    }
    let lower = s.to_ascii_lowercase();
    if lower == "all" || s == "*" {
        return if decisions == 0 {
            Answer::Invalid("there are no decisions to select".into())
        } else {
            Answer::Select((1..=decisions).collect())
        };
    }
    if !s.chars().all(|c| c.is_ascii_digit() || c == '-' || c == ',' || c == ' ') || !s.chars().any(|c| c.is_ascii_digit()) {
        return Answer::Chat(s.to_string());
    }
    let mut picked = Vec::new();
    for part in s.split([',', ' ']).filter(|p| !p.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) else {
                return Answer::Invalid(format!("can't read '{part}'"));
            };
            if a > b {
                return Answer::Invalid(format!("can't read '{part}'"));
            }
            picked.extend(a..=b);
        } else {
            picked.extend(part.chars().filter_map(|c| c.to_digit(10)).map(|d| d as usize));
        }
    }
    picked.sort_unstable();
    picked.dedup();
    if let Some(bad) = picked.iter().find(|&&n| n == 0 || n > decisions) {
        return Answer::Invalid(format!("there is no decision {bad}"));
    }
    Answer::Select(picked)
}

/// A request to an agent backend.
#[derive(Clone, Debug)]
pub struct AgentRequest {
    /// `None` starts a new conversation.
    pub conversation: Option<String>,
    pub system: String,
    pub message: String,
}

/// A backend that can hold a conversation and answer in [`AgentReply`] form.
pub trait AgentBackend: Send + Sync {
    /// Sends a message and asks for JSON matching `schema`; returns the conversation id and the JSON.
    fn turn_json(&self, req: &AgentRequest, schema: &Value) -> Result<(String, Value)>;

    /// Sends a message; returns the conversation id and the coach reply.
    fn turn(&self, req: &AgentRequest) -> Result<(String, AgentReply)> {
        let (conversation, v) = self.turn_json(req, &reply_schema())?;
        Ok((conversation, AgentReply::from_json(&v)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(parse_answer("12", 4), Answer::Select(vec![1, 2]));
        assert_eq!(parse_answer("1-3", 4), Answer::Select(vec![1, 2, 3]));
        assert_eq!(parse_answer("3, 1", 4), Answer::Select(vec![1, 3]));
        assert_eq!(parse_answer("all", 2), Answer::Select(vec![1, 2]));
        assert_eq!(parse_answer("*", 3), Answer::Select(vec![1, 2, 3]));
        assert_eq!(parse_answer("  ", 3), Answer::Done);
        assert!(matches!(parse_answer("5", 3), Answer::Invalid(_)));
        assert_eq!(parse_answer("why 2?", 3), Answer::Chat("why 2?".into()));
        assert_eq!(parse_answer("-", 3), Answer::Chat("-".into()));
    }

    #[test]
    fn parses_reply_and_drops_bad_actions() {
        let v = json!({
            "message": "Too big. Split it.",
            "decisions": [
                {"text": "Split the task", "action": {"type": "split_task", "task_id": 3, "titles": ["a", "b"]}},
                {"text": "Rename it", "action": {"type": "rename_task", "task_id": 3}},
                {"text": "Mark done", "action": {"type": "set_task_status", "task_id": 3, "status": "done"}},
                {"text": "Tag it", "action": {"type": "add_tag", "tag": "Too Big"}},
                {"text": "Fifth is cut"}
            ],
            "tags": ["Too Big", "flow"]
        });
        let r = AgentReply::from_json(&v).unwrap();
        assert_eq!(r.decisions.len(), 4);
        assert_eq!(r.decisions[0].action, Some(Action::SplitTask { task_id: 3, titles: vec!["a".into(), "b".into()] }));
        assert_eq!(r.decisions[1].action, None);
        assert_eq!(r.decisions[2].action, Some(Action::SetTaskStatus { task_id: 3, status: TaskStatus::Done }));
        assert_eq!(r.decisions[3].action, Some(Action::AddTag { tag: "too-big".into() }));
        assert_eq!(r.tags, vec!["too-big", "flow"]);
        assert!(r.trends.is_empty(), "trends are optional on the wire");

        let v = json!({"message": "", "tags": [], "decisions": [
            {"text": "Raise", "action": {"type": "raise_ticket", "ticket_kind": "bug", "title": " Timer drifts ", "body": "after sleep"}},
            {"text": "Raise, kind defaults", "action": {"type": "raise_ticket", "title": "Dark mode"}},
            {"text": "No title", "action": {"type": "raise_ticket", "body": "x"}},
            {"text": "Vote", "action": {"type": "vote_ticket", "ticket_id": 4, "reason": "again"}}
        ]});
        let r = AgentReply::from_json(&v).unwrap();
        assert_eq!(
            r.decisions[0].action,
            Some(Action::RaiseTicket { kind: TicketKind::Bug, title: "Timer drifts".into(), body: "after sleep".into() })
        );
        assert!(matches!(r.decisions[1].action, Some(Action::RaiseTicket { kind: TicketKind::Feature, .. })));
        assert_eq!(r.decisions[2].action, None);
        assert_eq!(r.decisions[3].action, Some(Action::VoteTicket { ticket_id: 4, reason: "again".into() }));
        let v = json!({"message": "", "decisions": [], "tags": [], "trends": [" a ", "", "b", "c"]});
        assert_eq!(AgentReply::from_json(&v).unwrap().trends, vec!["a", "b"]);
    }
}
