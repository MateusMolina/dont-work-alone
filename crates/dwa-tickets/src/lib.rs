//! App-development feedback, kept apart from user data.
//!
//! Tickets are suggestions about the app itself (features, bugs, friction), raised by the
//! coach from a conversation, by the idle world's keeper, or by the user. They belong to the people developing the app,
//! not to the user, so they live behind their own port, [`TicketBoard`], and never
//! reference user records (no report, session or task ids).
//!
//! - The types here are the wire schema ([`schema`] returns it as JSON Schema), so a
//!   board can be a local file today and a central, coordinated service later.
//! - The `sqlite` feature provides [`sqlite::SqliteBoard`], a local board in its own file.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[cfg(feature = "sqlite")]
pub mod sqlite;

pub type TicketId = i64;
/// Unix timestamp in seconds.
pub type Ts = i64;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("ticket board: {0}")]
    Board(String),
}

pub type Result<T> = std::result::Result<T, Error>;

macro_rules! str_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        impl FromStr for $name {
            type Err = Error;
            fn from_str(s: &str) -> Result<Self> {
                match s.trim().to_ascii_lowercase().as_str() {
                    $($s => Ok($name::$variant),)+
                    other => Err(Error::Invalid(format!(
                        "unknown {} '{}' (expected one of: {})",
                        stringify!($name).to_ascii_lowercase(), other, [$($s),+].join(", ")
                    ))),
                }
            }
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Feature,
    Bug,
    Friction,
}
str_enum!(Kind { Feature => "feature", Bug => "bug", Friction => "friction" });

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    Closed,
}
str_enum!(Status { Open => "open", Closed => "closed" });

/// Who wrote a ticket or vote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The coach, from a conversation about a report.
    Agent,
    User,
    /// The idle world's keeper, when it wants something the world format can't express.
    Keeper,
}
str_enum!(Source { Agent => "agent", User => "user", Keeper => "keeper" });

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub id: TicketId,
    pub created_at: Ts,
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub status: Status,
    pub source: Source,
    /// Version of the app that raised it.
    pub app_version: String,
    /// Number of votes, including the one from raising it.
    pub votes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vote {
    pub at: Ts,
    pub source: Source,
    pub reason: String,
    /// Opaque key that may vote only once per ticket (e.g. an agent conversation id).
    /// `None` for votes that are always counted.
    pub voter: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTicket {
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub source: Source,
    pub app_version: String,
    /// Raising a ticket is its first vote.
    pub first_vote: Vote,
}

/// Where tickets go. Implementations: a local SQLite file ([`sqlite::SqliteBoard`]);
/// later, a client of a central service.
pub trait TicketBoard {
    fn raise(&self, t: &NewTicket) -> Result<Ticket>;
    /// Adds a vote; returns false if `vote.voter` already voted for the ticket.
    fn vote(&self, id: TicketId, vote: &Vote) -> Result<bool>;
    fn set_status(&self, id: TicketId, status: Status) -> Result<()>;
    /// Most voted first; closed ones last.
    fn list(&self, include_closed: bool) -> Result<Vec<Ticket>>;
    fn get(&self, id: TicketId) -> Result<Option<Ticket>>;
    fn votes(&self, id: TicketId) -> Result<Vec<Vote>>;
    /// Human-readable location, e.g. a path or URL.
    fn location(&self) -> String;
}

/// Normalized title used to detect duplicates: `"Weekly HISTORY view!"` == `"weekly history view"`.
pub fn title_key(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim_end().to_string()
}

/// The open ticket with the same normalized title, if any.
pub fn find_duplicate<'a>(open: &'a [Ticket], title: &str) -> Option<&'a Ticket> {
    let key = title_key(title);
    open.iter().find(|t| t.status == Status::Open && title_key(&t.title) == key)
}

/// JSON Schema of the wire types, for a central board to validate against.
pub fn schema() -> serde_json::Value {
    let source = serde_json::json!({ "type": "string", "enum": ["agent", "user", "keeper"] });
    let vote = serde_json::json!({
        "type": "object",
        "properties": {
            "at": { "type": "integer" },
            "source": source,
            "reason": { "type": "string" },
            "voter": { "type": ["string", "null"] }
        },
        "required": ["at", "source", "reason", "voter"]
    });
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "dwa tickets",
        "$defs": {
            "kind": { "type": "string", "enum": ["feature", "bug", "friction"] },
            "status": { "type": "string", "enum": ["open", "closed"] },
            "source": source,
            "vote": vote,
            "new_ticket": {
                "type": "object",
                "properties": {
                    "kind": { "$ref": "#/$defs/kind" },
                    "title": { "type": "string", "minLength": 1 },
                    "body": { "type": "string" },
                    "source": { "$ref": "#/$defs/source" },
                    "app_version": { "type": "string" },
                    "first_vote": { "$ref": "#/$defs/vote" }
                },
                "required": ["kind", "title", "body", "source", "app_version", "first_vote"]
            },
            "ticket": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "created_at": { "type": "integer" },
                    "kind": { "$ref": "#/$defs/kind" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "status": { "$ref": "#/$defs/status" },
                    "source": { "$ref": "#/$defs/source" },
                    "app_version": { "type": "string" },
                    "votes": { "type": "integer", "minimum": 0 }
                },
                "required": ["id", "created_at", "kind", "title", "body", "status", "source", "app_version", "votes"]
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_titles() {
        assert_eq!(title_key("  Weekly HISTORY view! "), "weekly history view");
        let t = Ticket {
            id: 1,
            created_at: 0,
            kind: Kind::Feature,
            title: "Weekly history view".into(),
            body: String::new(),
            status: Status::Open,
            source: Source::User,
            app_version: "0.1.0".into(),
            votes: 1,
        };
        assert!(find_duplicate(std::slice::from_ref(&t), "weekly-history view").is_some());
        let closed = Ticket { status: Status::Closed, ..t };
        assert!(find_duplicate(&[closed], "weekly history view").is_none());
    }

    #[test]
    fn wire_format_is_stable() {
        let v = Vote { at: 1, source: Source::Agent, reason: "again".into(), voter: Some("c1".into()) };
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json, serde_json::json!({"at": 1, "source": "agent", "reason": "again", "voter": "c1"}));
        assert!(schema()["$defs"]["ticket"]["required"].as_array().unwrap().len() >= 9);
    }
}
