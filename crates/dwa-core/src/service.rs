//! The facade every frontend talks to.

use crate::agent::{Action, AgentReply, AgentRequest, TicketKind, SYSTEM_PROMPT};
use crate::focusmd::{self, SpanKind};
use crate::model::*;
use crate::store::Store;
use crate::strategy::{self, DayCtx, History, StrategyKind, Today};
use crate::time::{fmt_clock, Clock, Day, Ts};
use crate::timer::{fold, Event, EventKind, SessionState, Status};
use crate::{Error, Result};
use dwa_tickets::{NewTicket, Source as TicketSource, Status as TicketStatus, Ticket, TicketBoard, TicketId, Vote};
use std::collections::HashMap;

const DAY_SECS: i64 = 86_400;
const HISTORY_WINDOW: i64 = 30 * DAY_SECS;

pub mod keys {
    pub const DAY_START_HOUR: &str = "day_start_hour";
    pub const QUIET_UNTIL: &str = "quiet_until";
    pub const AGENT_ENABLED: &str = "agent.enabled";
    pub const AGENT_COMMAND: &str = "agent.command";
    pub const AGENT_MODEL: &str = "agent.model";
    pub const AGENT_HISTORY: &str = "agent.history";
    pub const TICKETS_PATH: &str = "tickets.path";
    /// Keys the user may set through `config set`.
    pub const USER: &[&str] = &[DAY_START_HOUR, AGENT_ENABLED, AGENT_COMMAND, AGENT_MODEL, AGENT_HISTORY, TICKETS_PATH];
    /// Keys whose default is a description rather than a value.
    pub const DESCRIBED_DEFAULT: &[&str] = &[AGENT_MODEL, TICKETS_PATH];

    /// The value used when a key is not set, as shown to the user.
    pub fn default_of(key: &str) -> &'static str {
        match key {
            DAY_START_HOUR => "4",
            AGENT_ENABLED => "true",
            AGENT_COMMAND => "claude",
            AGENT_MODEL => "the agent command's own default",
            AGENT_HISTORY => "8",
            TICKETS_PATH => "tickets.db next to the user data",
            _ => "",
        }
    }

    pub fn describe(key: &str) -> &'static str {
        match key {
            DAY_START_HOUR => "hour (0-23) at which a new day starts",
            AGENT_ENABLED => "run the coach after reports (true/false)",
            AGENT_COMMAND => "agent executable",
            AGENT_MODEL => "model passed to the agent, e.g. sonnet",
            AGENT_HISTORY => "past reports of the domain the coach sees (0-50)",
            TICKETS_PATH => "ticket board file (app feedback, kept apart from your data)",
            _ => "",
        }
    }
}

/// The public activity feed: what happened, for plugins such as the idle world.
/// Serializable and meant to stay stable.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActivityKind {
    SessionStarted,
    FuCompleted { minutes: u32 },
    BreakStarted,
    SessionFinished { focus_units: u32 },
    ReportWritten,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Activity {
    pub at: Ts,
    pub domain: String,
    #[serde(flatten)]
    pub kind: ActivityKind,
}

/// What was stored from an agent reply.
#[derive(Clone, Debug, Default)]
pub struct Recorded {
    pub new_tags: Vec<String>,
    pub new_trends: Vec<Trend>,
}

/// A session with everything needed to display it.
#[derive(Clone, Debug)]
pub struct SessionView {
    pub session: Session,
    pub state: SessionState,
    pub domain: Domain,
    pub project: Option<Project>,
    pub task: Option<Task>,
}

impl SessionView {
    /// Every focus unit of the session is behind it (the last one reached its time, or later
    /// phases are running): what is left are breaks. The report is due then, before the long
    /// break that rewards it.
    pub fn focus_done(&self) -> bool {
        let Some(last) = self.session.plan.phases.iter().rposition(|p| p.kind == PhaseKind::Focus) else {
            return false;
        };
        match self.state.status {
            Status::Finished => true,
            Status::NotStarted => false,
            _ => self.state.phase > last || (self.state.phase == last && self.state.current().is_some_and(|p| p.reached_at.is_some())),
        }
    }

    /// The current phase is the last focus unit, and a long break comes next: ending it is
    /// the moment for the report.
    pub fn report_before_break(&self) -> bool {
        let phases = &self.session.plan.phases;
        let i = self.state.phase;
        self.state.is_active()
            && phases.iter().rposition(|p| p.kind == PhaseKind::Focus) == Some(i)
            && phases.get(i + 1).is_some_and(|p| p.kind == PhaseKind::LongBreak)
    }
}

#[derive(Clone, Debug)]
pub struct TodayRow {
    pub domain: Domain,
    /// Set for projects that override their domain's strategy.
    pub project: Option<Project>,
    pub today: Today,
    pub strategy: StrategyKind,
}

#[derive(Clone, Debug)]
pub struct Overview {
    pub day: Day,
    pub active: Option<SessionView>,
    pub rows: Vec<TodayRow>,
    pub quiet_until: Option<Ts>,
}

/// What a frontend should do when a phase ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notification {
    /// Only change what is on screen.
    Visual,
    Bell,
    Os { title: String, body: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Text that replaces the partial token (including the sigil).
    pub replacement: String,
    pub label: String,
    pub detail: String,
    /// The token can be continued (a project can be followed by `/task`), so no space
    /// should be added after it.
    pub continues: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Resolved {
    pub mentions: Vec<Mention>,
    pub project_id: Option<Id>,
    pub task_id: Option<Id>,
    pub tags: Vec<String>,
    /// Mentions that match nothing (shown as warnings).
    pub unresolved: Vec<String>,
    pub created_tasks: Vec<Task>,
}

#[derive(Clone, Debug)]
pub struct ActionOutcome {
    /// 1-based decision number.
    pub decision: usize,
    pub text: String,
    /// Whether the app performed something (false: advice the user accepted).
    pub performed: bool,
    pub result: std::result::Result<String, String>,
}

pub struct Service<S: Store> {
    store: S,
    clock: Box<dyn Clock>,
    tickets: Option<Box<dyn TicketBoard>>,
    /// Test mode: real seconds per planned second (60 turns a minute into a second).
    time_scale: u32,
}

/// Version of the app, recorded on tickets.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

impl<S: Store> Service<S> {
    pub fn new(store: S, clock: Box<dyn Clock>) -> Self {
        Service { store, clock, tickets: None, time_scale: 1 }
    }

    /// Test mode: every phase (and every extension) lasts `scale` times shorter, so a
    /// 45-minute focus unit takes 45 seconds with a scale of 60.
    pub fn with_time_scale(mut self, scale: u32) -> Self {
        self.time_scale = scale.max(1);
        self
    }

    /// 1 normally; larger in test mode.
    pub fn time_scale(&self) -> u32 {
        self.time_scale
    }

    fn scaled(&self, secs: u32) -> u32 {
        if self.time_scale == 1 || secs == 0 {
            secs
        } else {
            (secs / self.time_scale).max(1)
        }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn now(&self) -> Ts {
        self.clock.now()
    }

    pub fn utc_offset(&self, ts: Ts) -> i32 {
        self.clock.utc_offset(ts)
    }

    /// `HH:MM` local time.
    pub fn fmt_time(&self, ts: Ts) -> String {
        let local = ts + i64::from(self.clock.utc_offset(ts));
        let s = local.rem_euclid(DAY_SECS);
        format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
    }

    /// The app day (`YYYY-MM-DD`) a timestamp belongs to.
    pub fn day_key(&self, ts: Ts) -> String {
        Day::of(self.clock.as_ref(), ts, self.day_start_hour()).key()
    }

    // ---------------------------------------------------------------- settings

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.store.setting(key)
    }

    /// Sets a user-facing setting, validating its value. `None` resets it.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        if !keys::USER.contains(&key) {
            return Err(Error::invalid(format!("unknown setting '{key}' (known: {})", keys::USER.join(", "))));
        }
        if let Some(v) = value {
            match key {
                keys::DAY_START_HOUR => {
                    let h: u32 = v.parse().map_err(|_| Error::invalid("day_start_hour must be 0-23"))?;
                    if h > 23 {
                        return Err(Error::invalid("day_start_hour must be 0-23"));
                    }
                }
                keys::AGENT_ENABLED => {
                    if v != "true" && v != "false" {
                        return Err(Error::invalid("agent.enabled must be true or false"));
                    }
                }
                keys::AGENT_HISTORY => {
                    if !v.parse::<u32>().is_ok_and(|n| n <= 50) {
                        return Err(Error::invalid("agent.history must be 0-50"));
                    }
                }
                _ => {}
            }
        }
        self.store.set_setting(key, value)
    }

    pub fn day_start_hour(&self) -> u32 {
        self.store
            .setting(keys::DAY_START_HOUR)
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4)
    }

    pub fn today(&self) -> Day {
        Day::of(self.clock.as_ref(), self.now(), self.day_start_hour())
    }

    pub fn agent_enabled(&self) -> bool {
        self.store.setting(keys::AGENT_ENABLED).ok().flatten().as_deref() != Some("false")
    }

    fn agent_history(&self) -> usize {
        self.store
            .setting(keys::AGENT_HISTORY)
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8)
    }

    pub fn quiet_until(&self) -> Result<Option<Ts>> {
        let until = self.store.setting(keys::QUIET_UNTIL)?.and_then(|v| v.parse::<Ts>().ok());
        Ok(until.filter(|&t| t > self.now()))
    }

    /// Quiet mode for `secs` seconds; `None` turns it off.
    pub fn set_quiet(&self, secs: Option<i64>) -> Result<Option<Ts>> {
        match secs {
            Some(s) if s > 0 => {
                let until = self.now() + s;
                self.store.set_setting(keys::QUIET_UNTIL, Some(&until.to_string()))?;
                Ok(Some(until))
            }
            _ => {
                self.store.set_setting(keys::QUIET_UNTIL, None)?;
                Ok(None)
            }
        }
    }

    // ---------------------------------------------------------------- domains

    pub fn add_domain(&self, name: &str, strategy: StrategyKind) -> Result<Domain> {
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(Error::invalid("domain names are single words, e.g. 'work' or 'guitar'"));
        }
        if self.find_domain(name)?.is_some() {
            return Err(Error::invalid(format!("domain '{name}' already exists")));
        }
        let mut d = Domain {
            id: 0,
            name: name.to_string(),
            strategy,
            notify: NotifyPolicy::Visual,
            durations: Durations::default(),
            archived: false,
        };
        d.id = self.store.insert_domain(&d)?;
        Ok(d)
    }

    pub fn domains(&self) -> Result<Vec<Domain>> {
        Ok(self.store.domains()?.into_iter().filter(|d| !d.archived).collect())
    }

    fn find_domain(&self, name: &str) -> Result<Option<Domain>> {
        Ok(self.store.domains()?.into_iter().find(|d| d.name.eq_ignore_ascii_case(name.trim())))
    }

    pub fn domain(&self, name: &str) -> Result<Domain> {
        self.find_domain(name)?.ok_or_else(|| {
            let names: Vec<String> = self.domains().unwrap_or_default().into_iter().map(|d| d.name).collect();
            if names.is_empty() {
                Error::not_found(format!("no domain '{name}'. Create one with `dwa domain add {name}`"))
            } else {
                Error::not_found(format!("no domain '{name}' (domains: {})", names.join(", ")))
            }
        })
    }

    fn domain_by_id(&self, id: Id) -> Result<Domain> {
        self.store
            .domains()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| Error::not_found(format!("domain {id} not found")))
    }

    pub fn update_domain(&self, d: &Domain) -> Result<()> {
        if d.durations.fu_secs == 0 {
            return Err(Error::invalid("a focus unit must be longer than 0 minutes"));
        }
        self.store.update_domain(d)
    }

    /// What deleting a domain would remove (shown before asking for confirmation).
    pub fn domain_usage(&self, name: &str) -> Result<(Domain, crate::store::DomainUsage)> {
        let d = self.domain(name)?;
        let usage = self.store.domain_usage(d.id)?;
        Ok((d, usage))
    }

    /// Deletes a domain and everything recorded in it. Frontends confirm first.
    pub fn delete_domain(&self, name: &str) -> Result<Domain> {
        let d = self.domain(name)?;
        if self.active()?.is_some_and(|a| a.domain.id == d.id) {
            return Err(Error::invalid(format!("a session is running in {}. Stop it first", d.name)));
        }
        self.store.delete_domain(d.id)?;
        Ok(d)
    }

    // ---------------------------------------------------------------- projects & tasks

    pub fn add_project(&self, domain: &str, slug: &str, name: Option<&str>, end_date: Option<&str>) -> Result<Project> {
        let d = self.domain(domain)?;
        let slug = focusmd::slugify(slug);
        if slug.is_empty() {
            return Err(Error::invalid("project slug can't be empty"));
        }
        if let Some(mut old) = self.find_project(&slug)? {
            if !old.archived {
                return Err(Error::invalid(format!("project '@{slug}' already exists")));
            }
            // A deleted project comes back (its history was kept).
            old.archived = false;
            old.domain_id = d.id;
            self.store.update_project(&old)?;
            return Ok(old);
        }
        if let Some(e) = end_date {
            chrono::NaiveDate::parse_from_str(e, "%Y-%m-%d")
                .map_err(|_| Error::invalid("end date must look like 2026-12-31"))?;
        }
        let mut p = Project {
            id: 0,
            domain_id: d.id,
            name: name.map(str::to_string).unwrap_or_else(|| focusmd::unslug(&slug)),
            slug,
            end_date: end_date.map(str::to_string),
            strategy: None,
            archived: false,
        };
        p.id = self.store.insert_project(&p)?;
        Ok(p)
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        Ok(self.store.projects()?.into_iter().filter(|p| !p.archived).collect())
    }

    fn find_project(&self, slug: &str) -> Result<Option<Project>> {
        let slug = slug.trim().trim_start_matches('@');
        Ok(self.store.projects()?.into_iter().find(|p| p.slug.eq_ignore_ascii_case(slug)))
    }

    pub fn project(&self, slug: &str) -> Result<Project> {
        self.find_project(slug)?.ok_or_else(|| Error::not_found(format!("no project '@{slug}'")))
    }

    fn project_by_id(&self, id: Id) -> Result<Option<Project>> {
        Ok(self.store.projects()?.into_iter().find(|p| p.id == id))
    }

    pub fn update_project(&self, p: &Project) -> Result<()> {
        self.store.update_project(p)
    }

    /// Renames a project (its slug and display name).
    pub fn rename_project(&self, slug: &str, new: &str) -> Result<Project> {
        let mut p = self.project(slug)?;
        let new_slug = focusmd::slugify(new);
        if new_slug.is_empty() {
            return Err(Error::invalid("project slug can't be empty"));
        }
        if !new_slug.eq_ignore_ascii_case(&p.slug) && self.find_project(&new_slug)?.is_some() {
            return Err(Error::invalid(format!("project '@{new_slug}' already exists")));
        }
        p.name = focusmd::unslug(&new_slug);
        p.slug = new_slug;
        self.store.update_project(&p)?;
        Ok(p)
    }

    /// Removes a project from every list. Its sessions, reports and tasks stay in the history
    /// (the stats keep counting them), and adding a project with the same name brings it back.
    pub fn delete_project(&self, slug: &str) -> Result<Project> {
        let mut p = self.project(slug)?;
        if self.active()?.is_some_and(|a| a.session.project_id == Some(p.id)) {
            return Err(Error::invalid(format!("a session is running in @{}. Stop it first", p.slug)));
        }
        p.archived = true;
        self.store.update_project(&p)?;
        Ok(p)
    }

    fn unique_task_slug(&self, project_id: Id, title: &str, except: Option<Id>) -> Result<String> {
        let base = {
            let s = focusmd::slugify(title);
            if s.is_empty() {
                "task".to_string()
            } else {
                s
            }
        };
        let taken: Vec<String> = self
            .store
            .tasks(Some(project_id))?
            .into_iter()
            .filter(|t| Some(t.id) != except)
            .map(|t| t.slug)
            .collect();
        let mut slug = base.clone();
        let mut n = 2;
        while taken.contains(&slug) {
            slug = format!("{base}-{n}");
            n += 1;
        }
        Ok(slug)
    }

    fn create_task(&self, project_id: Id, title: &str, parent_id: Option<Id>) -> Result<Task> {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::invalid("task title can't be empty"));
        }
        let mut t = Task {
            id: 0,
            project_id,
            parent_id,
            slug: self.unique_task_slug(project_id, title, None)?,
            title: title.to_string(),
            status: TaskStatus::Todo,
            created_at: self.now(),
        };
        t.id = self.store.insert_task(&t)?;
        Ok(t)
    }

    pub fn add_task(&self, project: &str, title: &str) -> Result<Task> {
        let p = self.project(project)?;
        self.create_task(p.id, title, None)
    }

    pub fn tasks(&self, project: Option<&str>) -> Result<Vec<Task>> {
        let pid = match project {
            Some(p) => Some(self.project(p)?.id),
            None => None,
        };
        self.store.tasks(pid)
    }

    pub fn task(&self, id: Id) -> Result<Task> {
        self.store.task(id)?.ok_or_else(|| Error::not_found(format!("no task {id}")))
    }

    /// Finds a task by `project/slug`, `slug` or numeric id.
    pub fn find_task(&self, reference: &str) -> Result<Task> {
        let r = reference.trim().trim_start_matches('@');
        if let Ok(id) = r.parse::<Id>() {
            return self.task(id);
        }
        let all = self.store.tasks(None)?;
        let found = if let Some((p, t)) = r.split_once('/') {
            let p = self.project(p)?;
            all.into_iter().find(|x| x.project_id == p.id && x.slug.eq_ignore_ascii_case(t))
        } else {
            let mut m: Vec<Task> = all.into_iter().filter(|x| x.slug.eq_ignore_ascii_case(r)).collect();
            m.sort_by_key(|t| (!t.status.is_open(), -t.created_at));
            m.into_iter().next()
        };
        found.ok_or_else(|| Error::not_found(format!("no task '{reference}'")))
    }

    pub fn set_task_status(&self, task_id: Id, status: TaskStatus) -> Result<Task> {
        let mut t = self.task(task_id)?;
        t.status = status;
        self.store.update_task(&t)?;
        Ok(t)
    }

    pub fn rename_task(&self, task_id: Id, title: &str) -> Result<Task> {
        let mut t = self.task(task_id)?;
        if title.trim().is_empty() {
            return Err(Error::invalid("task title can't be empty"));
        }
        t.slug = self.unique_task_slug(t.project_id, title, Some(t.id))?;
        t.title = title.trim().to_string();
        self.store.update_task(&t)?;
        Ok(t)
    }

    /// Marks the task as split and creates the parts as its children.
    pub fn split_task(&self, task_id: Id, titles: &[String]) -> Result<Vec<Task>> {
        let mut t = self.task(task_id)?;
        if titles.len() < 2 {
            return Err(Error::invalid("a split needs at least two parts"));
        }
        let parts = titles
            .iter()
            .map(|title| self.create_task(t.project_id, title, Some(t.id)))
            .collect::<Result<Vec<_>>>()?;
        t.status = TaskStatus::Split;
        self.store.update_task(&t)?;
        Ok(parts)
    }

    // ---------------------------------------------------------------- focus markdown

    fn recency_maps(&self) -> Result<(HashMap<Id, Ts>, HashMap<Id, Ts>)> {
        let mut projects = HashMap::new();
        let mut tasks = HashMap::new();
        for r in self.store.recency()? {
            if let Some(p) = r.project_id {
                let e = projects.entry(p).or_insert(r.at);
                *e = (*e).max(r.at);
            }
            if let Some(t) = r.task_id {
                let e = tasks.entry(t).or_insert(r.at);
                *e = (*e).max(r.at);
            }
        }
        Ok((projects, tasks))
    }

    /// Resolves the mentions of a focus-markdown text. With `create`, mentioned tasks that
    /// don't exist yet in a known project are created.
    pub fn resolve(&self, text: &str, create: bool) -> Result<Resolved> {
        let projects = self.projects()?;
        let mut tasks = self.store.tasks(None)?;
        let (_, task_recency) = self.recency_maps()?;
        let mut out = Resolved { tags: focusmd::tags(text), ..Default::default() };
        let mut context: Option<Id> = None;
        let mut ord = 0u32;
        let by_slug = |slug: &str| projects.iter().find(|p| p.slug.eq_ignore_ascii_case(slug)).cloned();
        for span in focusmd::parse(text) {
            let SpanKind::Mention { first, second } = span.kind else { continue };
            let raw = text[span.range.clone()].to_string();
            let mut mention = Mention { ord, project_id: None, task_id: None };
            match second {
                Some(task_slug) => match by_slug(&first) {
                    Some(p) => {
                        mention.project_id = Some(p.id);
                        let existing =
                            tasks.iter().find(|t| t.project_id == p.id && t.slug.eq_ignore_ascii_case(&task_slug));
                        match existing {
                            Some(t) => mention.task_id = Some(t.id),
                            None if create => {
                                let t = self.create_task(p.id, &focusmd::unslug(&task_slug), None)?;
                                mention.task_id = Some(t.id);
                                tasks.push(t.clone());
                                out.created_tasks.push(t);
                            }
                            None => out.unresolved.push(raw.clone()),
                        }
                    }
                    None => out.unresolved.push(raw.clone()),
                },
                None => {
                    if let Some(p) = by_slug(&first) {
                        mention.project_id = Some(p.id);
                    } else {
                        let mut matches: Vec<&Task> = tasks
                            .iter()
                            .filter(|t| t.slug.eq_ignore_ascii_case(&first))
                            .filter(|t| context.is_none_or(|c| t.project_id == c))
                            .collect();
                        matches.sort_by_key(|t| {
                            (!t.status.is_open(), -task_recency.get(&t.id).copied().unwrap_or(0), -t.created_at)
                        });
                        if let Some(t) = matches.first() {
                            mention.project_id = Some(t.project_id);
                            mention.task_id = Some(t.id);
                        } else if let (Some(c), true) = (context, create) {
                            let t = self.create_task(c, &focusmd::unslug(&first), None)?;
                            mention.project_id = Some(c);
                            mention.task_id = Some(t.id);
                            tasks.push(t.clone());
                            out.created_tasks.push(t);
                        } else {
                            out.unresolved.push(raw.clone());
                        }
                    }
                }
            }
            if mention.project_id.is_some() {
                context = context.or(mention.project_id);
                out.project_id = out.project_id.or(mention.project_id);
                out.task_id = out.task_id.or(mention.task_id);
                out.mentions.push(mention);
                ord += 1;
            }
        }
        Ok(out)
    }

    /// Autocomplete candidates for the token at `cursor`, following intuitive ordering:
    /// filter by the context already typed, then order by most recent focus.
    pub fn complete(&self, text: &str, cursor: usize) -> Result<Vec<Candidate>> {
        const LIMIT: usize = 8;
        let Some(partial) = focusmd::partial_at(text, cursor) else { return Ok(vec![]) };
        let typed = partial.text.to_lowercase();
        let matches = |s: &str| s.to_lowercase().contains(typed.rsplit('/').next().unwrap_or(""));
        let prefix = |s: &str, q: &str| s.to_lowercase().starts_with(q);

        if partial.sigil == '#' {
            let mut tags: Vec<(String, u32)> = Vec::new();
            for (name, _, n) in self.store.tag_counts(0)? {
                match tags.iter_mut().find(|(t, _)| *t == name) {
                    Some(e) => e.1 += n,
                    None => tags.push((name, n)),
                }
            }
            tags.retain(|(t, _)| t.contains(&typed));
            tags.sort_by_key(|(t, n)| (!prefix(t, &typed), std::cmp::Reverse(*n)));
            return Ok(tags
                .into_iter()
                .take(LIMIT)
                .map(|(t, n)| Candidate {
                    replacement: format!("#{t}"),
                    label: format!("#{t}"),
                    detail: format!("{n}×"),
                    continues: false,
                })
                .collect());
        }

        let projects = self.projects()?;
        let tasks: Vec<Task> = self.store.tasks(None)?.into_iter().filter(|t| t.status.is_open()).collect();
        let (p_rec, t_rec) = self.recency_maps()?;
        let slug_of = |pid: Id| projects.iter().find(|p| p.id == pid).map(|p| p.slug.clone()).unwrap_or_default();
        let task_key = |t: &Task, q: &str| (!prefix(&t.slug, q), -t_rec.get(&t.id).copied().unwrap_or(0), -t.created_at);
        let task_candidate = |t: &Task, qualified: bool| Candidate {
            replacement: if qualified { format!("@{}/{}", slug_of(t.project_id), t.slug) } else { format!("@{}", t.slug) },
            label: t.title.clone(),
            detail: format!("@{}/{}", slug_of(t.project_id), t.slug),
            continues: false,
        };

        if let Some((p, q)) = typed.split_once('/') {
            let Some(project) = projects.iter().find(|x| x.slug.eq_ignore_ascii_case(p)) else { return Ok(vec![]) };
            let mut ts: Vec<&Task> = tasks.iter().filter(|t| t.project_id == project.id && matches(&t.slug)).collect();
            ts.sort_by_key(|t| task_key(t, q));
            return Ok(ts.into_iter().take(LIMIT).map(|t| task_candidate(t, true)).collect());
        }

        // Context: the first project mentioned before the token.
        let before = &text[..partial.start];
        let context = self.resolve(before, false)?.project_id;
        let mut out = Vec::new();
        if let Some(c) = context {
            let mut ts: Vec<&Task> = tasks.iter().filter(|t| t.project_id == c && matches(&t.slug)).collect();
            ts.sort_by_key(|t| task_key(t, &typed));
            out.extend(ts.into_iter().map(|t| task_candidate(t, false)));
        }
        let mut ps: Vec<&Project> = projects.iter().filter(|p| matches(&p.slug) || matches(&p.name)).collect();
        ps.sort_by_key(|p| (!prefix(&p.slug, &typed), -p_rec.get(&p.id).copied().unwrap_or(0)));
        out.extend(ps.into_iter().map(|p| Candidate {
            replacement: format!("@{}", p.slug),
            label: p.name.clone(),
            detail: "project".into(),
            continues: true,
        }));
        if context.is_none() {
            let mut ts: Vec<&Task> = tasks.iter().filter(|t| matches(&t.slug)).collect();
            ts.sort_by_key(|t| task_key(t, &typed));
            out.extend(ts.into_iter().map(|t| task_candidate(t, true)));
        }
        out.truncate(LIMIT);
        Ok(out)
    }

    // ---------------------------------------------------------------- sessions

    fn view(&self, session: Session) -> Result<SessionView> {
        let events = self.store.events(session.id)?;
        let state = fold(&session.plan, &events, self.now());
        let domain = self.domain_by_id(session.domain_id)?;
        let project = match session.project_id {
            Some(id) => self.project_by_id(id)?,
            None => None,
        };
        let task = match session.task_id {
            Some(id) => self.store.task(id)?,
            None => None,
        };
        Ok(SessionView { session, state, domain, project, task })
    }

    /// The most recent session, finished or not.
    pub fn latest(&self) -> Result<Option<SessionView>> {
        match self.store.latest_session()? {
            Some(s) => Ok(Some(self.view(s)?)),
            None => Ok(None),
        }
    }

    pub fn session(&self, id: Id) -> Result<SessionView> {
        let s = self.store.session(id)?.ok_or_else(|| Error::not_found(format!("no session {id}")))?;
        self.view(s)
    }

    /// The running (or paused / overrun) session, if any.
    pub fn active(&self) -> Result<Option<SessionView>> {
        Ok(self.latest()?.filter(|v| v.state.is_active()))
    }

    fn require_active(&self) -> Result<SessionView> {
        self.active()?.ok_or_else(|| Error::invalid("no session is running. Start one with `dwa start`"))
    }

    /// The strategy that applies to a session in `domain`, optionally for `project`.
    pub fn effective_strategy(domain: &Domain, project: Option<&Project>) -> StrategyKind {
        project.and_then(|p| p.strategy.clone()).unwrap_or_else(|| domain.strategy.clone())
    }

    /// Starts a session. The domain is inferred from the goal's project when not given,
    /// or is the only domain there is.
    pub fn start(&self, domain: Option<&str>, goal: &str) -> Result<SessionView> {
        if let Some(a) = self.active()? {
            return Err(Error::invalid(format!(
                "a session is already running in {}. Use `dwa stop` first",
                a.domain.name
            )));
        }
        let resolved = self.resolve(goal, true)?;
        let project = match resolved.project_id {
            Some(id) => self.project_by_id(id)?,
            None => None,
        };
        let domain = match (domain, &project) {
            (Some(name), _) => self.domain(name)?,
            (None, Some(p)) => self.domain_by_id(p.domain_id)?,
            (None, None) => {
                let ds = self.domains()?;
                match ds.len() {
                    1 => ds.into_iter().next().unwrap(),
                    0 => return Err(Error::invalid("no domains yet. Create one with `dwa domain add work`")),
                    _ => return Err(Error::invalid("which domain? e.g. `dwa start work \"goal\"`")),
                }
            }
        };
        let project = project.filter(|p| p.domain_id == domain.id);
        let today = self.today_for(&domain, project.as_ref())?;
        let mut s = Session {
            id: 0,
            domain_id: domain.id,
            project_id: project.as_ref().map(|p| p.id),
            task_id: if project.is_some() { resolved.task_id } else { None },
            goal: goal.trim().to_string(),
            plan: Plan { phases: today.plan.phases.iter().map(|p| PhaseSpec { secs: self.scaled(p.secs), ..*p }).collect() },
            created_at: self.now(),
        };
        s.id = self.store.insert_session(&s)?;
        self.store.append_event(s.id, &Event { at: self.now(), kind: EventKind::Start })?;
        self.store.set_mentions(SrcType::Session, s.id, &resolved.mentions)?;
        self.store.add_tags(SrcType::Session, s.id, &resolved.tags, TagSource::User, self.now())?;
        if let Some(tid) = s.task_id {
            let t = self.task(tid)?;
            if t.status == TaskStatus::Todo {
                self.set_task_status(tid, TaskStatus::Doing)?;
            }
        }
        self.view(s)
    }

    fn push(&self, v: &SessionView, kind: EventKind) -> Result<SessionView> {
        self.store.append_event(v.session.id, &Event { at: self.now(), kind })?;
        self.session(v.session.id)
    }

    pub fn pause(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        if v.state.status == Status::Paused {
            return Err(Error::invalid("already paused"));
        }
        self.push(&v, EventKind::Pause)
    }

    pub fn resume(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        if v.state.status != Status::Paused {
            return Err(Error::invalid("not paused"));
        }
        self.push(&v, EventKind::Resume)
    }

    pub fn toggle_pause(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        let kind = if v.state.status == Status::Paused { EventKind::Resume } else { EventKind::Pause };
        self.push(&v, kind)
    }

    /// Acknowledges the end of the current phase (or skips it) and starts the next one.
    pub fn advance(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        self.push(&v, EventKind::Advance)
    }

    /// Ends the current phase now and starts the next one. Unlike skipping, a focus unit ended
    /// early counts as done, with the time spent on it.
    pub fn end_early(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        self.push(&v, EventKind::EndEarly)
    }

    pub fn stop(&self) -> Result<SessionView> {
        let v = self.require_active()?;
        self.push(&v, EventKind::Stop)
    }

    pub fn extend(&self, secs: u32) -> Result<SessionView> {
        let v = self.require_active()?;
        if secs == 0 {
            return Err(Error::invalid("extend by at least one minute"));
        }
        self.push(&v, EventKind::Extend { secs: self.scaled(secs) })
    }

    /// Call periodically from a frontend. Returns how to announce a phase that just ended;
    /// the announcement is recorded so other frontends don't repeat it.
    pub fn tick(&self) -> Result<Option<Notification>> {
        let Some(v) = self.active()? else { return Ok(None) };
        let Some(phase) = v.state.pending_notification() else { return Ok(None) };
        self.store.append_event(v.session.id, &Event { at: self.now(), kind: EventKind::Notified { phase } })?;
        if self.quiet_until()?.is_some() {
            return Ok(Some(Notification::Visual));
        }
        let kind = v.state.current().map(|p| p.kind).unwrap_or(PhaseKind::Focus);
        let next = v.session.plan.phases.get(phase + 1).map(|p| p.kind);
        let title = format!("{} done · {}", kind.label(), v.domain.name);
        let body = match next {
            Some(PhaseKind::Focus) => "Back to focus when you're ready.".to_string(),
            Some(PhaseKind::ShortBreak) => "Time for a short break.".to_string(),
            Some(PhaseKind::LongBreak) => "Time for a long break.".to_string(),
            None => "Session complete. How did it go?".to_string(),
        };
        Ok(Some(match v.domain.notify {
            NotifyPolicy::Visual => Notification::Visual,
            NotifyPolicy::Bell => Notification::Bell,
            NotifyPolicy::Os => Notification::Os { title, body },
        }))
    }

    // ---------------------------------------------------------------- today & strategies

    fn completed_focus(&self, since: Ts) -> Result<Vec<(Session, Vec<Ts>)>> {
        let sessions = self.store.sessions_since(since)?;
        let mut events: HashMap<Id, Vec<Event>> = HashMap::new();
        for (sid, ev) in self.store.events_since(since)? {
            events.entry(sid).or_default().push(ev);
        }
        let now = self.now();
        Ok(sessions
            .into_iter()
            .map(|s| {
                let evs = events.remove(&s.id).unwrap_or_default();
                let done = fold(&s.plan, &evs, now).completed_focus();
                (s, done)
            })
            .collect())
    }

    fn history(&self, done: &[(Session, Vec<Ts>)], domain: &Domain, project: Option<&Project>) -> Result<History> {
        let fu_done: Vec<Ts> = done
            .iter()
            .filter(|(s, _)| s.domain_id == domain.id && project.is_none_or(|p| s.project_id == Some(p.id)))
            .flat_map(|(_, t)| t.iter().copied())
            .collect();
        let last_practice = if fu_done.is_empty() && project.is_none() {
            self.store.last_activity(domain.id)?
        } else {
            None
        };
        Ok(History { fu_done, last_practice })
    }

    fn today_with(&self, done: &[(Session, Vec<Ts>)], domain: &Domain, project: Option<&Project>) -> Result<Today> {
        let day = self.today();
        let override_target = match project {
            None => self.store.daily_target(domain.id, &day.key())?,
            Some(_) => None,
        };
        let hist = self.history(done, domain, project)?;
        let ctx = DayCtx { now: self.now(), day_start: day.start, override_target };
        let kind = Self::effective_strategy(domain, project);
        Ok(strategy::today(&kind, &domain.durations, &hist, &ctx))
    }

    pub fn today_for(&self, domain: &Domain, project: Option<&Project>) -> Result<Today> {
        let done = self.completed_focus(self.now() - HISTORY_WINDOW)?;
        self.today_with(&done, domain, project)
    }

    pub fn overview(&self) -> Result<Overview> {
        let done = self.completed_focus(self.now() - HISTORY_WINDOW)?;
        let projects = self.projects()?;
        let mut rows = Vec::new();
        for d in self.domains()? {
            rows.push(TodayRow {
                today: self.today_with(&done, &d, None)?,
                strategy: d.strategy.clone(),
                project: None,
                domain: d.clone(),
            });
            for p in projects.iter().filter(|p| p.domain_id == d.id && p.strategy.is_some()) {
                rows.push(TodayRow {
                    today: self.today_with(&done, &d, Some(p))?,
                    strategy: p.strategy.clone().unwrap_or_default(),
                    project: Some(p.clone()),
                    domain: d.clone(),
                });
            }
        }
        Ok(Overview { day: self.today(), active: self.active()?, rows, quiet_until: self.quiet_until()? })
    }

    /// Sets today's target for a domain, in focus units. `None` goes back to the default.
    pub fn set_goal(&self, domain: &str, target_fu: Option<u32>) -> Result<Today> {
        let d = self.domain(domain)?;
        self.store.set_daily_target(d.id, &self.today().key(), target_fu)?;
        self.today_for(&d, None)
    }

    /// Changes today's target by `delta` focus units.
    pub fn adjust_goal(&self, domain: &str, delta: i32) -> Result<Today> {
        let d = self.domain(domain)?;
        let current = self.today_for(&d, None)?.target_fu.unwrap_or(0);
        let next = (i64::from(current) + i64::from(delta)).max(0) as u32;
        self.set_goal(domain, Some(next))
    }

    // ---------------------------------------------------------------- logs & reports

    /// Adds a log entry to the running session, or to the last one.
    pub fn log(&self, body: &str) -> Result<LogEntry> {
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::invalid("empty log entry"));
        }
        let v = self.latest()?.ok_or_else(|| Error::invalid("no session to log to yet"))?;
        let mut l = LogEntry { id: 0, session_id: v.session.id, at: self.now(), body: body.to_string() };
        l.id = self.store.insert_log(&l)?;
        let r = self.resolve(body, true)?;
        self.store.set_mentions(SrcType::Log, l.id, &r.mentions)?;
        self.store.add_tags(SrcType::Log, l.id, &r.tags, TagSource::User, self.now())?;
        Ok(l)
    }

    pub fn logs(&self, session_id: Id) -> Result<Vec<LogEntry>> {
        self.store.logs(session_id)
    }

    /// The last session if it has no report yet and is finished, or has only breaks left (the
    /// report comes before the long break).
    pub fn report_due(&self) -> Result<Option<SessionView>> {
        let Some(v) = self.latest()? else { return Ok(None) };
        if (v.state.is_active() && !v.focus_done()) || self.store.report_for_session(v.session.id)?.is_some() {
            return Ok(None);
        }
        Ok(Some(v))
    }

    /// Writes (or appends to) the report of a session; defaults to the last session.
    pub fn write_report(&self, session_id: Option<Id>, body: &str) -> Result<Report> {
        let v = match session_id {
            Some(id) => self.session(id)?,
            None => self.latest()?.ok_or_else(|| Error::invalid("no session to report on yet"))?,
        };
        let body = body.trim();
        let report = match self.store.report_for_session(v.session.id)? {
            Some(mut r) => {
                if !body.is_empty() {
                    r.body = if r.body.is_empty() { body.to_string() } else { format!("{}\n{}", r.body, body) };
                    self.store.update_report(&r)?;
                }
                r
            }
            None => {
                let mut r = Report {
                    id: 0,
                    session_id: v.session.id,
                    at: self.now(),
                    body: body.to_string(),
                    agent_session: None,
                };
                r.id = self.store.insert_report(&r)?;
                r
            }
        };
        let res = self.resolve(&report.body, true)?;
        self.store.set_mentions(SrcType::Report, report.id, &res.mentions)?;
        self.add_new_tags(report.id, &res.tags, TagSource::User)?;
        Ok(report)
    }

    pub fn report(&self, id: Id) -> Result<Report> {
        self.store.report(id)?.ok_or_else(|| Error::not_found(format!("no report {id}")))
    }

    pub fn report_for_session(&self, session_id: Id) -> Result<Option<Report>> {
        self.store.report_for_session(session_id)
    }

    pub fn report_tags(&self, report_id: Id) -> Result<Vec<(String, TagSource)>> {
        self.store.tags_of(SrcType::Report, report_id)
    }

    pub fn agent_turns(&self, report_id: Id) -> Result<Vec<AgentTurn>> {
        self.store.agent_turns(report_id)
    }

    fn add_new_tags(&self, report_id: Id, tags: &[String], source: TagSource) -> Result<Vec<String>> {
        let existing: Vec<String> = self.store.tags_of(SrcType::Report, report_id)?.into_iter().map(|(t, _)| t).collect();
        let new: Vec<String> = tags.iter().filter(|t| !existing.contains(t)).cloned().collect();
        self.store.add_tags(SrcType::Report, report_id, &new, source, self.now())?;
        Ok(new)
    }

    /// The context the agent gets about a report.
    pub fn report_context(&self, report_id: Id) -> Result<String> {
        let r = self.report(report_id)?;
        let v = self.session(r.session_id)?;
        let mut s = String::new();
        s.push_str(&format!("Domain: {}\n", v.domain.name));
        if let Some(p) = &v.project {
            s.push_str(&format!(
                "Project: @{} \"{}\" (project_id {}){}\n",
                p.slug,
                p.name,
                p.id,
                p.end_date.as_ref().map(|e| format!(", ends {e}")).unwrap_or_default()
            ));
        }
        if let Some(t) = &v.task {
            s.push_str(&format!("Task: \"{}\" (task_id {}, status {})\n", t.title, t.id, t.status));
        }
        s.push_str(&format!("Goal: {}\n", if v.session.goal.is_empty() { "(none)" } else { &v.session.goal }));
        let planned = v.session.plan.focus_count();
        let done = v.state.completed_focus().len();
        let overrun: i64 = v.state.phases.iter().map(|p| (-p.remaining()).max(0)).sum();
        let stopped_early = v.state.phase < v.session.plan.phases.len()
            || v.state.phases.len() < v.session.plan.phases.len();
        s.push_str(&format!(
            "Session: {}; focus units completed {done}/{planned}; overrun {}{}\n",
            v.session.plan.describe(),
            fmt_clock(overrun),
            if stopped_early { "; stopped early" } else { "" }
        ));
        let logs = self.store.logs(v.session.id)?;
        if !logs.is_empty() {
            s.push_str("Log entries:\n");
            for l in logs {
                s.push_str(&format!("- {} {}\n", self.fmt_time(l.at), l.body));
            }
        }
        if let Some(p) = &v.project {
            let open: Vec<Task> = self.store.tasks(Some(p.id))?.into_iter().filter(|t| t.status.is_open()).collect();
            if !open.is_empty() {
                s.push_str(&format!("Open tasks in @{}:\n", p.slug));
                for t in open {
                    s.push_str(&format!("- task_id {}: \"{}\" [{}]\n", t.id, t.title, t.status));
                }
            }
        }
        s.push_str(&format!("\nReport:\n{}\n", if r.body.is_empty() { "(empty)" } else { &r.body }));
        s.push_str(&self.history_context(&v, &r)?);
        Ok(s)
    }

    /// Earlier reports, tag counts and trend notes, so the agent can spot patterns.
    fn history_context(&self, v: &SessionView, current: &Report) -> Result<String> {
        const BODY_CHARS: usize = 300;
        let mut s = String::new();
        let past = self.store.recent_reports(v.domain.id, current.at + 1, self.agent_history() + 1)?;
        let past: Vec<Report> = past.into_iter().filter(|p| p.id != current.id).take(self.agent_history()).collect();
        if !past.is_empty() {
            s.push_str(&format!("\nEarlier reports in {} (newest first):\n", v.domain.name));
            for p in past {
                let pv = self.session(p.session_id)?;
                let day = self.day_key(pv.session.created_at);
                let mut head = format!("- {day} {}", self.fmt_time(pv.session.created_at));
                if let (Some(pr), Some(t)) = (&pv.project, &pv.task) {
                    head.push_str(&format!(" @{}/{}", pr.slug, t.slug));
                } else if let Some(pr) = &pv.project {
                    head.push_str(&format!(" @{}", pr.slug));
                }
                head.push_str(&format!(
                    " · FU {}/{}",
                    pv.state.completed_focus().len(),
                    pv.session.plan.focus_count()
                ));
                let tags: Vec<String> =
                    self.store.tags_of(SrcType::Report, p.id)?.into_iter().map(|(t, _)| format!("#{t}")).collect();
                if !tags.is_empty() {
                    head.push_str(&format!(" · {}", tags.join(" ")));
                }
                s.push_str(&head);
                s.push('\n');
                if !pv.session.goal.is_empty() {
                    s.push_str(&format!("  goal: {}\n", pv.session.goal));
                }
                let body: String = p.body.chars().take(BODY_CHARS).collect();
                let ellipsis = if p.body.chars().count() > BODY_CHARS { "…" } else { "" };
                s.push_str(&format!("  report: {}{ellipsis}\n", body.replace('\n', " / ")));
            }
        }
        let tags = self.tag_trends(30)?;
        if !tags.is_empty() {
            let mut counts: Vec<(String, u32)> = Vec::new();
            for (t, _, n) in tags {
                match counts.iter_mut().find(|(x, _)| *x == t) {
                    Some(e) => e.1 += n,
                    None => counts.push((t, n)),
                }
            }
            counts.sort_by_key(|(t, n)| (std::cmp::Reverse(*n), t.clone()));
            let list: Vec<String> = counts.iter().take(15).map(|(t, n)| format!("#{t} {n}")).collect();
            s.push_str(&format!("\nTag counts, last 30 days, all domains: {}\n", list.join(", ")));
        }
        let trends = self.store.trends(Some(v.domain.id), 12)?;
        if !trends.is_empty() {
            s.push_str("\nTrend notes logged so far (newest first):\n");
            for t in trends {
                let day = self.day_key(t.at);
                s.push_str(&format!("- {day} ({}): {}\n", t.source, t.body));
            }
        }
        s.push_str(&self.ticket_context()?);
        Ok(s)
    }

    /// The open ticket pool, so the agent votes instead of raising duplicates.
    fn ticket_context(&self) -> Result<String> {
        const MAX: usize = 40;
        let Some(board) = &self.tickets else {
            return Ok("\nTicket board: not connected.\n".into());
        };
        let open = board.list(false)?;
        if open.is_empty() {
            return Ok("\nOpen tickets about the app: none yet.\n".into());
        }
        let mut s = String::from("\nOpen tickets about the app (most voted first):\n");
        for t in open.iter().take(MAX) {
            s.push_str(&format!("- ticket_id {}: [{}] {} · {} vote(s)\n", t.id, t.kind, t.title, t.votes));
        }
        if open.len() > MAX {
            s.push_str(&format!("- …and {} less voted ones\n", open.len() - MAX));
        }
        Ok(s)
    }

    // ---------------------------------------------------------------- tickets
    //
    // Tickets are app-development business: they live on a separate `TicketBoard` and
    // carry no user records. Agent votes use the conversation id as voter key, so one
    // conversation counts once per ticket.

    /// Connects a ticket board (local file today, a central service later).
    pub fn with_tickets(mut self, board: Box<dyn TicketBoard>) -> Self {
        self.tickets = Some(board);
        self
    }

    pub fn ticket_board(&self) -> Result<&dyn TicketBoard> {
        self.tickets.as_deref().ok_or_else(|| Error::invalid("no ticket board connected"))
    }

    /// Raises a ticket about the app. If an open ticket has the same title, votes on it
    /// instead. Returns the ticket and whether it is new.
    pub fn raise_ticket(
        &self,
        kind: TicketKind,
        title: &str,
        body: &str,
        source: TicketSource,
        voter: Option<String>,
    ) -> Result<(Ticket, bool)> {
        let board = self.ticket_board()?;
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::invalid("a ticket needs a title"));
        }
        let open = board.list(false)?;
        if let Some(existing) = dwa_tickets::find_duplicate(&open, title) {
            let reason = if body.trim().is_empty() { "raised again".to_string() } else { body.trim().to_string() };
            let t = self.vote_ticket(existing.id, &reason, source, voter)?;
            return Ok((t, false));
        }
        let t = board.raise(&NewTicket {
            kind,
            title: title.to_string(),
            body: body.trim().to_string(),
            source,
            app_version: APP_VERSION.to_string(),
            first_vote: Vote { at: self.now(), source, reason: "raised".into(), voter },
        })?;
        Ok((t, true))
    }

    /// +1 on an open ticket. A voter key (e.g. a conversation) counts once per ticket.
    pub fn vote_ticket(&self, id: TicketId, reason: &str, source: TicketSource, voter: Option<String>) -> Result<Ticket> {
        let board = self.ticket_board()?;
        let (t, _) = self.ticket(id)?;
        if t.status != TicketStatus::Open {
            return Err(Error::invalid(format!("ticket {id} is closed")));
        }
        let vote = Vote { at: self.now(), source, reason: reason.trim().to_string(), voter };
        if !board.vote(id, &vote)? {
            return Err(Error::invalid(format!("this conversation already voted for ticket {id}")));
        }
        Ok(self.ticket(id)?.0)
    }

    pub fn tickets(&self, include_closed: bool) -> Result<Vec<Ticket>> {
        Ok(self.ticket_board()?.list(include_closed)?)
    }

    pub fn ticket(&self, id: TicketId) -> Result<(Ticket, Vec<Vote>)> {
        let board = self.ticket_board()?;
        let t = board.get(id)?.ok_or_else(|| Error::not_found(format!("no ticket {id}")))?;
        Ok((t, board.votes(id)?))
    }

    pub fn set_ticket_status(&self, id: TicketId, status: TicketStatus) -> Result<Ticket> {
        self.ticket_board()?.set_status(id, status)?;
        Ok(self.ticket(id)?.0)
    }

    // ---------------------------------------------------------------- trends

    /// Logs a trend note. `domain` None makes it global.
    pub fn add_trend(&self, domain: Option<&str>, body: &str, source: TagSource) -> Result<Trend> {
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::invalid("empty trend note"));
        }
        let domain_id = domain.map(|d| self.domain(d)).transpose()?.map(|d| d.id);
        let mut t = Trend { id: 0, at: self.now(), domain_id, project_id: None, report_id: None, source, body: body.into() };
        t.id = self.store.insert_trend(&t)?;
        Ok(t)
    }

    /// Trend notes, newest first. With a domain: that domain's and the global ones.
    pub fn trends(&self, domain: Option<&str>, limit: usize) -> Result<Vec<Trend>> {
        let domain_id = domain.map(|d| self.domain(d)).transpose()?.map(|d| d.id);
        self.store.trends(domain_id, limit)
    }

    /// Name of a domain by id (for display).
    pub fn domain_name(&self, id: Id) -> Option<String> {
        self.domain_by_id(id).ok().map(|d| d.name)
    }

    /// Builds the next request to the agent. `None` starts the conversation with the
    /// report context; `Some(text)` continues it with a chat message.
    pub fn agent_request(&self, report_id: Id, chat: Option<&str>) -> Result<AgentRequest> {
        let r = self.report(report_id)?;
        let (conversation, message) = match (chat, &r.agent_session) {
            (Some(text), Some(conv)) => (Some(conv.clone()), text.to_string()),
            (Some(text), None) => (None, format!("{}\nThe user says: {text}", self.report_context(report_id)?)),
            (None, _) => (None, self.report_context(report_id)?),
        };
        if let Some(text) = chat {
            self.store.append_agent_turn(report_id, &AgentTurn { at: self.now(), role: "user".into(), body: text.into() })?;
        }
        Ok(AgentRequest { conversation, system: SYSTEM_PROMPT.to_string(), message })
    }

    /// Stores an agent reply, applies its tags (autotagging) and logs its trend notes.
    pub fn record_agent_reply(&self, report_id: Id, conversation: &str, reply: &AgentReply) -> Result<Recorded> {
        let mut r = self.report(report_id)?;
        if r.agent_session.as_deref() != Some(conversation) {
            r.agent_session = Some(conversation.to_string());
            self.store.update_report(&r)?;
        }
        let body = serde_json::to_string(reply).map_err(|e| Error::Agent(e.to_string()))?;
        self.store.append_agent_turn(report_id, &AgentTurn { at: self.now(), role: "agent".into(), body })?;
        let new_tags = self.add_new_tags(report_id, &reply.tags, TagSource::Agent)?;

        let session = self.session(r.session_id)?.session;
        let known: Vec<String> =
            self.store.trends(Some(session.domain_id), 50)?.into_iter().map(|t| t.body.to_lowercase()).collect();
        let mut new_trends = Vec::new();
        for body in &reply.trends {
            if known.contains(&body.to_lowercase()) {
                continue;
            }
            let mut t = Trend {
                id: 0,
                at: self.now(),
                domain_id: Some(session.domain_id),
                project_id: session.project_id,
                report_id: Some(report_id),
                source: TagSource::Agent,
                body: body.clone(),
            };
            t.id = self.store.insert_trend(&t)?;
            new_trends.push(t);
        }
        Ok(Recorded { new_tags, new_trends })
    }

    /// Performs the selected decisions (1-based). Only whitelisted actions exist, and
    /// each is validated here; the agent never touches storage itself.
    pub fn apply_decisions(&self, report_id: Id, reply: &AgentReply, selected: &[usize]) -> Result<Vec<ActionOutcome>> {
        let mut out = Vec::new();
        for &n in selected {
            let Some(d) = reply.decisions.get(n.wrapping_sub(1)) else { continue };
            let (performed, result) = match &d.action {
                None => (false, Ok("noted".to_string())),
                Some(a) => (true, self.perform(report_id, a).map_err(|e| e.to_string())),
            };
            let body = match &result {
                Ok(m) => format!("{n}. {} -> {m}", d.text),
                Err(e) => format!("{n}. {} -> failed: {e}", d.text),
            };
            self.store.append_agent_turn(report_id, &AgentTurn { at: self.now(), role: "action".into(), body })?;
            out.push(ActionOutcome { decision: n, text: d.text.clone(), performed, result });
        }
        Ok(out)
    }

    fn perform(&self, report_id: Id, action: &Action) -> Result<String> {
        match action {
            Action::CreateTask { project_id, title } => {
                let p = self.project_by_id(*project_id)?.ok_or_else(|| Error::not_found("unknown project"))?;
                let t = self.create_task(p.id, title, None)?;
                Ok(format!("created @{}/{}", p.slug, t.slug))
            }
            Action::SplitTask { task_id, titles } => {
                let parts = self.split_task(*task_id, titles)?;
                Ok(format!("split into {}", parts.iter().map(|t| t.slug.as_str()).collect::<Vec<_>>().join(", ")))
            }
            Action::RenameTask { task_id, title } => {
                let t = self.rename_task(*task_id, title)?;
                Ok(format!("renamed to \"{}\"", t.title))
            }
            Action::SetTaskStatus { task_id, status } => {
                let t = self.set_task_status(*task_id, *status)?;
                Ok(format!("\"{}\" is now {}", t.title, t.status))
            }
            Action::AddTag { tag } => {
                self.add_new_tags(report_id, std::slice::from_ref(tag), TagSource::Agent)?;
                Ok(format!("tagged #{tag}"))
            }
            Action::RaiseTicket { kind, title, body } => {
                let voter = self.report(report_id)?.agent_session;
                let (t, new) = self.raise_ticket(*kind, title, body, TicketSource::Agent, voter)?;
                Ok(if new {
                    format!("raised ticket {} [{}] {}", t.id, t.kind, t.title)
                } else {
                    format!("ticket {} already existed: voted ({} votes)", t.id, t.votes)
                })
            }
            Action::VoteTicket { ticket_id, reason } => {
                let voter = self.report(report_id)?.agent_session;
                let t = self.vote_ticket(*ticket_id, reason, TicketSource::Agent, voter)?;
                Ok(format!("voted for ticket {} \"{}\" ({} votes)", t.id, t.title, t.votes))
            }
        }
    }

    /// Activity at or after `since`, in time order.
    pub fn activity_since(&self, since: Ts) -> Result<Vec<Activity>> {
        let window = since - 2 * DAY_SECS;
        let sessions = self.store.sessions_since(window)?;
        let mut events: HashMap<Id, Vec<Event>> = HashMap::new();
        for (sid, ev) in self.store.events_since(window)? {
            events.entry(sid).or_default().push(ev);
        }
        let domains: HashMap<Id, String> = self.store.domains()?.into_iter().map(|d| (d.id, d.name)).collect();
        let now = self.now();
        let mut out = Vec::new();
        for s in sessions {
            let domain = domains.get(&s.domain_id).cloned().unwrap_or_default();
            let st = fold(&s.plan, events.get(&s.id).map_or(&[][..], |v| v.as_slice()), now);
            let mut push = |at: Ts, kind: ActivityKind| {
                if at >= since {
                    out.push(Activity { at, domain: domain.clone(), kind });
                }
            };
            if let Some(at) = st.started_at {
                push(at, ActivityKind::SessionStarted);
            }
            for p in &st.phases {
                match p.kind {
                    PhaseKind::Focus => {
                        if let Some(at) = p.reached_at {
                            push(at, ActivityKind::FuCompleted { minutes: p.planned.saturating_mul(self.time_scale) / 60 });
                        }
                    }
                    PhaseKind::ShortBreak | PhaseKind::LongBreak => push(p.started_at, ActivityKind::BreakStarted),
                }
            }
            if let (Status::Finished, Some(at)) = (st.status, st.ended_at) {
                push(at, ActivityKind::SessionFinished { focus_units: st.completed_focus().len() as u32 });
            }
            if let Some(r) = self.store.report_for_session(s.id)? {
                push(r.at, ActivityKind::ReportWritten);
            }
        }
        out.sort_by_key(|a| a.at);
        Ok(out)
    }

    pub fn tag_trends(&self, days: i64) -> Result<Vec<(String, TagSource, u32)>> {
        self.store.tag_counts(self.now() - days * DAY_SECS)
    }
}
