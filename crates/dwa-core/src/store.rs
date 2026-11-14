//! Storage port. `dwa-store` implements it with SQLite; tests can use any implementation.

use crate::model::*;
use crate::time::Ts;
use crate::timer::Event;
use crate::Result;

/// Last time something (a project and/or task) was focused on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recency {
    pub project_id: Option<Id>,
    pub task_id: Option<Id>,
    pub at: Ts,
}

/// What deleting a domain would remove.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DomainUsage {
    pub sessions: u32,
    pub projects: u32,
    pub tasks: u32,
    pub reports: u32,
}

pub trait Store {
    // domains
    fn insert_domain(&self, d: &Domain) -> Result<Id>;
    fn update_domain(&self, d: &Domain) -> Result<()>;
    fn domains(&self) -> Result<Vec<Domain>>;
    fn domain_usage(&self, id: Id) -> Result<DomainUsage>;
    /// Deletes the domain and everything recorded in it (sessions, projects, tasks,
    /// logs, reports, mentions, tags, trends, targets), atomically.
    fn delete_domain(&self, id: Id) -> Result<()>;

    // projects
    fn insert_project(&self, p: &Project) -> Result<Id>;
    fn update_project(&self, p: &Project) -> Result<()>;
    fn projects(&self) -> Result<Vec<Project>>;

    // tasks
    fn insert_task(&self, t: &Task) -> Result<Id>;
    fn update_task(&self, t: &Task) -> Result<()>;
    fn task(&self, id: Id) -> Result<Option<Task>>;
    /// All tasks, or those of one project.
    fn tasks(&self, project_id: Option<Id>) -> Result<Vec<Task>>;

    // sessions and their events
    fn insert_session(&self, s: &Session) -> Result<Id>;
    fn session(&self, id: Id) -> Result<Option<Session>>;
    fn latest_session(&self) -> Result<Option<Session>>;
    /// Sessions created at or after `since`, oldest first.
    fn sessions_since(&self, since: Ts) -> Result<Vec<Session>>;
    fn append_event(&self, session_id: Id, ev: &Event) -> Result<()>;
    fn events(&self, session_id: Id) -> Result<Vec<Event>>;
    /// Events of all sessions created at or after `since`, ordered by session then time.
    fn events_since(&self, since: Ts) -> Result<Vec<(Id, Event)>>;
    /// Time of the last event of any session in the domain.
    fn last_activity(&self, domain_id: Id) -> Result<Option<Ts>>;

    // per-day targets
    fn set_daily_target(&self, domain_id: Id, day: &str, target_fu: Option<u32>) -> Result<()>;
    fn daily_target(&self, domain_id: Id, day: &str) -> Result<Option<u32>>;

    // logs, reports, agent transcript
    fn insert_log(&self, l: &LogEntry) -> Result<Id>;
    fn logs(&self, session_id: Id) -> Result<Vec<LogEntry>>;
    fn insert_report(&self, r: &Report) -> Result<Id>;
    fn update_report(&self, r: &Report) -> Result<()>;
    fn report(&self, id: Id) -> Result<Option<Report>>;
    fn report_for_session(&self, session_id: Id) -> Result<Option<Report>>;
    fn append_agent_turn(&self, report_id: Id, turn: &AgentTurn) -> Result<()>;
    fn agent_turns(&self, report_id: Id) -> Result<Vec<AgentTurn>>;
    /// Reports of sessions in `domain_id` written before `before`, newest first.
    fn recent_reports(&self, domain_id: Id, before: Ts, limit: usize) -> Result<Vec<Report>>;

    // trends
    fn insert_trend(&self, t: &Trend) -> Result<Id>;
    /// Newest first. With a domain: that domain's trends plus those without a domain.
    fn trends(&self, domain_id: Option<Id>, limit: usize) -> Result<Vec<Trend>>;

    // mentions and tags
    fn set_mentions(&self, src: SrcType, src_id: Id, mentions: &[Mention]) -> Result<()>;
    fn add_tags(&self, src: SrcType, src_id: Id, tags: &[String], source: TagSource, at: Ts) -> Result<()>;
    fn tags_of(&self, src: SrcType, src_id: Id) -> Result<Vec<(String, TagSource)>>;
    /// Tag counts since `since`, most used first.
    fn tag_counts(&self, since: Ts) -> Result<Vec<(String, TagSource, u32)>>;
    /// Most recent focus per project/task (from sessions and mentions), newest first.
    fn recency(&self) -> Result<Vec<Recency>>;

    // settings
    fn setting(&self, key: &str) -> Result<Option<String>>;
    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()>;
}
