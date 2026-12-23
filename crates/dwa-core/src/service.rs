//! What every command does (spec/*.medl). Frontends parse and print; this decides.

use crate::model::*;
use crate::revert;
use crate::store::Store;
use crate::time::{rfc3339, Clock, Day, Ts};
use crate::timeline::{due_at, one_attention, trim, Timeline};
use crate::{Error, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

/// Setting keys (`dwa config set <key> <value>`).
pub mod keys {
    /// Minutes a focus unit is meant to last (@session/due-length).
    pub const DUE_LENGTH: &str = "due-length";
    /// Minutes a break is meant to last (@session/break-length).
    pub const BREAK_LENGTH: &str = "break-length";
    /// Minutes a focus unit must last to be counted (@session/min-unit-length).
    pub const MIN_UNIT_LENGTH: &str = "min-unit-length";
    /// Hour (0-23) at which a day starts.
    pub const DAY_START: &str = "day-start";
    /// End of the quiet span (internal, set by `dwa quiet`).
    pub const QUIET_UNTIL: &str = "quiet-until";
    /// The default target (internal, set by `dwa target`, @domain/default-target).
    pub const TARGET: &str = "target";
    /// The settings that hold a whole number.
    pub const USER: &[&str] = &[DUE_LENGTH, BREAK_LENGTH, MIN_UNIT_LENGTH, DAY_START];
    /// The agent kinds dwa knows until the person sets others (@workspace/agent-kind-default).
    pub const CLAUDE: &str = "claude";
    pub const AGY: &str = "agy";

    /// @dwa/setting-defaults, @domain/target-default, @workspace/agent-kind-default
    pub fn default_of(key: &str) -> Option<&'static str> {
        match key {
            DUE_LENGTH => Some("45"),
            BREAK_LENGTH => Some("10"),
            MIN_UNIT_LENGTH => Some("25"),
            DAY_START => Some("4"),
            TARGET => Some("8"),
            "agent.claude.resume" => Some("claude --resume {id}"),
            "agent.agy.resume" => Some("agy --conversation {id}"),
            _ => None,
        }
    }

    /// The agent kind whose resume command `agent.<kind>.resume` sets.
    pub fn resume_kind(key: &str) -> Option<&str> {
        key.strip_prefix("agent.")?.strip_suffix(".resume").filter(|k| !k.trim().is_empty())
    }

    pub fn resume_key(kind: &str) -> String {
        format!("agent.{kind}.resume")
    }
}

/// What `dwa start` is given, its folder, project and branch already decided by the frontend
/// (@project/start-folder, @project/start-project, @project/start-branch).
#[derive(Clone, Debug, Default)]
pub struct Start {
    pub goal: Option<String>,
    pub project: Option<String>,
    pub task: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
}

/// Where the session that `dwa agent --open` starts works, and the machine its agent runs on.
#[derive(Clone, Debug, Default)]
pub struct Opening {
    pub folder: Option<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
    pub machine: Option<String>,
}

/// What an agent reports (@workspace/reporting).
#[derive(Clone, Debug)]
pub struct Report<'a> {
    /// The id of its agent session.
    pub agent: &'a str,
    pub kind: &'a str,
    pub state: AgentState,
    /// With `--open`: for the session to start when no active one refers to the agent session.
    pub open: Option<Opening>,
    /// Whether it reports a prompt of the person's (`UserPromptSubmit`).
    pub prompt: bool,
}

/// What `dwa edit` changes of a session (@session/edit-session, @session/reopen), as given;
/// `None` leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionEdit {
    pub goal: Option<String>,
    /// Empty: takes its task away.
    pub task: Option<String>,
    pub result: Option<String>,
    /// @session/edit-time
    pub start: Option<String>,
    pub end: Option<String>,
    /// Makes the ended session active again; with nothing else.
    pub reopen: bool,
}

/// How many focus units count towards the target of a day (@domain/target-count).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayView {
    pub target: u32,
    pub count: u32,
}

impl DayView {
    /// @domain/day-done
    pub fn done(&self) -> bool {
        self.target > 0 && self.count >= self.target
    }
}

/// The running unit as the status shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitView {
    pub unit: Unit,
    /// Its length in seconds, its pauses left out (@session/focus-unit).
    pub length: i64,
    /// Seconds it is meant to last: the due length plus its extension.
    pub meant: i64,
    /// @session/due: not paused, and its length is at least the due length plus its extension.
    pub due: bool,
    /// Seconds by which its length exceeds the due length plus its extension (0 when not due).
    pub due_for: i64,
    /// The pause of it that lasts (@session/pause).
    pub paused: Option<Pause>,
    /// The length in seconds of that pause, or 0.
    pub paused_for: i64,
}

/// The break (@session/break): after the latest ended unit, while a session has the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BreakView {
    /// The unit it follows; its `break_extension` is the break's extension.
    pub after: Unit,
    /// Its length in seconds, its pauses left out.
    pub length: i64,
    /// Seconds it is meant to last: the break length plus its extension.
    pub meant: i64,
    /// @session/over: not paused, and its length is at least the break length plus its extension.
    pub over: bool,
    /// Seconds by which its length exceeds the break length plus its extension (0 when not over).
    pub over_for: i64,
    /// The pause of it that lasts (@session/pause).
    pub paused: Option<Pause>,
    /// The length in seconds of that pause, or 0.
    pub paused_for: i64,
}

/// An active session and the agent session it refers to (@status/status-session).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub session: Session,
    pub agent: Option<AgentSession>,
}

/// The session that has the focus (@status/status-focus).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusView {
    pub session: Session,
    pub agent: Option<AgentSession>,
    /// The units counted as its own, the running one as if it ended now (@session/unit-session).
    pub units: usize,
    pub running: Option<UnitView>,
    /// The break; `None` while a unit runs.
    pub brk: Option<BreakView>,
}

/// What counts for the current day in a domain (@status/status-domain); `domain: None` is no
/// domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainDay {
    pub domain: Option<String>,
    /// `None` for no domain.
    pub strategy: Option<Strategy>,
    /// @domain/unit-count
    pub units: u32,
    /// @domain/bu-count
    pub background: u32,
    /// The day of the latest focus unit or background unit that counts in it.
    pub last_day: Option<NaiveDate>,
}

/// Everything `dwa status` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    pub focus: Option<FocusView>,
    /// The break that lasts, whether a session has the focus or not (@session/break).
    pub brk: Option<BreakView>,
    /// The other active sessions, in the order they started (@session/background-session).
    pub background: Vec<SessionView>,
    /// The seconds of the units of today, the running one too, that belong to each session.
    pub focused: BTreeMap<Id, i64>,
    /// Those of them that are over.
    pub closed: Vec<Session>,
    /// The seconds of focus that fill a circle, for the day and for each session.
    pub full: i64,
    /// Whether a circle got full since the latest break.
    pub break_due: bool,
    pub day: DayView,
    pub domains: Vec<DomainDay>,
    /// The sessions awaiting a result, the most recently ended first.
    pub awaiting_result: Vec<Session>,
    pub quiet_until: Option<Ts>,
}

pub struct Service<S: Store> {
    store: S,
    clock: Box<dyn Clock>,
    /// The moment at which something happened that is recorded only now.
    past: Cell<Option<Ts>>,
}

/// Sorts `None` last: (is none, value).
type Key = (bool, String);
/// Per task: the task, its seconds and its background units.
type Tasks = BTreeMap<Key, (Option<String>, i64, u32)>;

fn key(o: &Option<String>) -> Key {
    (o.is_none(), o.clone().unwrap_or_default())
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.trim().is_empty())
}

fn minutes(secs: i64) -> i64 {
    secs.max(0) / 60
}

impl<S: Store> Service<S> {
    pub fn new(store: S, clock: Box<dyn Clock>) -> Self {
        Service { store, clock, past: Cell::new(None) }
    }

    pub fn now(&self) -> Ts {
        self.past.get().unwrap_or_else(|| self.clock.now())
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    // --- settings -----------------------------------------------------------------------

    fn unknown(key: &str) -> Error {
        Error::invalid(format!("unknown setting '{key}' (one of: {}, agent.<kind>.resume)", keys::USER.join(", ")))
    }

    /// A setting, or its default; fails for an unknown key and for an agent kind that has no
    /// resume command (@workspace/go-fail).
    pub fn setting(&self, key: &str) -> Result<String> {
        let kind = keys::resume_kind(key);
        if !keys::USER.contains(&key) && kind.is_none() {
            return Err(Self::unknown(key));
        }
        if let Some(v) = self.store.setting(key)? {
            return Ok(v);
        }
        match keys::default_of(key) {
            Some(d) => Ok(d.to_string()),
            None => Err(Error::invalid(format!(
                "the agent kind '{}' has no resume command: dwa config set {key} <template>",
                kind.unwrap_or(key)
            ))),
        }
    }

    /// Sets a setting, or with `None` goes back to its default (@dwa/setting-set,
    /// @workspace/agent-kind-set).
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        let value = match value {
            _ if keys::resume_kind(key).is_some() => {
                if value.is_some_and(|v| v.trim().is_empty()) {
                    return Err(Error::invalid(format!("{key} can't be empty")));
                }
                value.map(str::to_string)
            }
            _ if !keys::USER.contains(&key) => return Err(Self::unknown(key)),
            Some(v) => {
                let n: u32 = v.trim().parse().map_err(|_| Error::invalid(format!("{key} must be a whole number, not '{v}'")))?;
                match key {
                    keys::DUE_LENGTH | keys::BREAK_LENGTH if n == 0 => return Err(Error::invalid(format!("{key} must be at least 1 minute"))),
                    keys::DAY_START if n > 23 => return Err(Error::invalid("day-start must be an hour from 0 to 23")),
                    _ => {}
                }
                Some(n.to_string())
            }
            None => None,
        };
        self.command(|| self.store.set_setting(key, value.as_deref()))
    }

    fn number(&self, key: &str) -> Result<u32> {
        let v = self.store.setting(key)?;
        let default = keys::default_of(key).unwrap_or("0");
        Ok(v.and_then(|v| v.parse().ok()).unwrap_or_else(|| default.parse().unwrap_or(0)))
    }

    /// The due length, in minutes (@session/due-length).
    pub fn due_minutes(&self) -> Result<i64> {
        self.number(keys::DUE_LENGTH).map(i64::from)
    }

    /// The break length, in minutes (@session/break-length).
    pub fn break_minutes(&self) -> Result<i64> {
        self.number(keys::BREAK_LENGTH).map(i64::from)
    }

    /// The minimum unit length in seconds (@session/min-unit-length).
    fn min_unit_secs(&self) -> Result<i64> {
        self.number(keys::MIN_UNIT_LENGTH).map(|m| i64::from(m) * 60)
    }

    fn day_start(&self) -> Result<u32> {
        self.number(keys::DAY_START).map(|h| h.min(23))
    }

    pub fn today(&self) -> Result<Day> {
        Ok(Day::of(self.clock(), self.now(), self.day_start()?))
    }

    /// The span `[start, end)` of the days `from` to `to`, both included (`YYYY-MM-DD`).
    pub fn day_range(&self, from: &str, to: &str) -> Result<(Ts, Ts)> {
        let parse = |s: &str| {
            NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| Error::invalid(format!("'{s}' is not a day (YYYY-MM-DD)")))
        };
        let h = self.day_start()?;
        let (a, b) = (parse(from)?, parse(to)?);
        if b < a {
            return Err(Error::invalid(format!("{to} is before {from}")));
        }
        let start = Day::on(self.clock(), a, h).start;
        let end = Day::on(self.clock(), b, h).end(self.clock(), h);
        Ok((start, end))
    }

    // --- the state, up to the present --------------------------------------------------

    /// Runs `f`, a command that changes the state, in one transaction on the state as it is at
    /// the present (@session/focus-day).
    fn command<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.store.atomically(|| {
            self.settle()?;
            f()
        })
    }

    /// `command`, for what an agent's hook runs: `dwa revert` can still revert what the person
    /// did before it (@session/revert).
    pub(crate) fn hook<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.store.atomically(|| {
            revert::carry(&self.store, self.now(), || {
                self.settle_now()?;
                f()
            })
        })
    }

    /// `command`, for a revertible action (@session/revertible-action).
    fn revertible<T>(&self, action: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.command(|| {
            let before = revert::before(&self.store)?;
            let out = f()?;
            revert::record(&self.store, action, self.now(), &before)?;
            Ok(out)
        })
    }

    /// For a command that only reads: from here on it reads the state as it is at the present,
    /// which `look_away` or the end of the process forgets again, so reading writes nothing.
    pub fn look(&self) -> Result<()> {
        if self.day_ended()?.is_some() {
            self.store.begin()?;
            self.settle_now()?;
        }
        Ok(())
    }

    pub fn look_away(&self) {
        let _ = self.store.rollback();
    }

    fn settle(&self) -> Result<()> {
        if self.day_ended()?.is_some() {
            revert::carry(&self.store, self.now(), || self.settle_now())?;
        }
        Ok(())
    }

    /// The focus held since before the current day started, and the day it was given on.
    fn day_ended(&self) -> Result<Option<(Span, Day)>> {
        let Some(f) = self.store.focus()? else { return Ok(None) };
        let h = self.day_start()?;
        let day = Day::of(self.clock(), f.started_at, h);
        Ok((self.now() >= day.end(self.clock(), h)).then_some((f, day)))
    }

    /// @session/focus-day
    fn settle_now(&self) -> Result<()> {
        let Some((f, day)) = self.day_ended()? else { return Ok(()) };
        let end = day.end(self.clock(), self.day_start()?);
        let mut lost = end;
        if let Some(u) = self.store.running_unit()? {
            let at = match self.store.lasting_pause()? {
                Some(p) => p.started_at,
                None => {
                    let pauses = self.store.pauses_between(u.started_at, end)?;
                    let due = due_at(&u, &pauses, (self.due_minutes()? + u.extension) * 60);
                    let prompt = self.session(f.session)?.agent_session.map(|a| self.store.agent(&a)).transpose()?.flatten().and_then(|a| a.prompted_at);
                    prompt.map_or(due, |p| p.max(due))
                }
            };
            let at = at.min(end).max(u.started_at);
            self.end_unit(&u, at)?;
            if self.day_view(&day)?.done() {
                lost = at;
            }
        }
        self.lose_focus(&f, lost)
    }

    /// `f` ends at `at`, and with it a pause of the break (@session/pause-end).
    fn lose_focus(&self, f: &Span, at: Ts) -> Result<()> {
        self.end_pause(at)?;
        self.store.put_span(&Span { ended_at: Some(at.max(f.started_at)), ..*f })
    }

    /// Ends the pause that lasts, if one does; one that has no moment is none.
    fn end_pause(&self, at: Ts) -> Result<Option<Pause>> {
        let Some(p) = self.store.lasting_pause()? else { return Ok(None) };
        let p = Pause { ended_at: Some(at), ..p };
        if at > p.started_at {
            self.store.put_pause(&p)?;
        } else {
            self.store.remove_pause(p.id)?;
        }
        Ok(Some(p))
    }

    /// @session/unit-stop, @session/pause-end
    fn end_unit(&self, u: &Unit, at: Ts) -> Result<Unit> {
        self.end_pause(at)?;
        let u = Unit { ended_at: Some(at), ..*u };
        self.store.put_unit(&u)?;
        Ok(u)
    }

    // --- sessions and units ---------------------------------------------------------------

    /// The session of that id (@session/session-name).
    pub fn session(&self, id: Id) -> Result<Session> {
        self.store.session(id)?.ok_or_else(|| Error::invalid(format!("no session has the id {id}")))
    }

    /// The span of the session that has the focus, or why there is nothing to do.
    fn focused(&self) -> Result<Span> {
        self.store.focus()?.ok_or_else(|| Error::invalid("no session has the focus (dwa focus <id>, or dwa start)"))
    }

    /// The session `dwa goal` and `dwa end` act on (@session/session-meant): the one named, or
    /// the active one of the agent session `agent` when a session refers to it, or the one that
    /// has the focus. It may have ended when it is named.
    fn meant(&self, id: Option<Id>, agent: Option<&str>) -> Result<Session> {
        if let Some(id) = id {
            return self.session(id);
        }
        let own = agent.map(|a| self.store.sessions_of(a)).transpose()?.unwrap_or_default();
        if own.is_empty() {
            return self.session(self.focused()?.session);
        }
        own.into_iter().rfind(Session::is_active).ok_or_else(|| Error::invalid("the session of this agent has ended: name one with --session <id>"))
    }

    /// `dwa start`: @session/start; in its project's domain (@domain/session-domain, in the
    /// store).
    pub fn start(&self, a: Start) -> Result<Session> {
        self.command(|| {
            let new = NewSession {
                project: nonempty(a.project),
                task: nonempty(a.task),
                folder: nonempty(a.folder),
                branch: nonempty(a.branch),
                goal: nonempty(a.goal),
                agent_session: None,
            };
            let s = self.store.add_session(&new, self.now())?;
            self.give_focus(s.id)?;
            Ok(s)
        })
    }

    /// `dwa goal <goal>`: @session/goal-set, @session/session-meant; replacing a goal can be
    /// reverted (@session/revertible-action).
    pub fn set_goal(&self, id: Option<Id>, agent: Option<&str>, goal: &str) -> Result<Session> {
        if goal.trim().is_empty() {
            return Err(Error::invalid("the goal is empty"));
        }
        let set = || {
            let s = self.meant(id, agent)?;
            if !s.is_active() {
                return Err(Error::invalid(format!("session {} has ended: `dwa edit {} --goal ...` changes it", s.id, s.id)));
            }
            let s = Session { goal: Some(goal.to_string()), ..s };
            self.store.put_session(&s)?;
            Ok(s)
        };
        self.store.atomically(|| {
            self.settle()?;
            if self.meant(id, agent)?.goal.is_none() {
                return set();
            }
            let before = revert::before(&self.store)?;
            let s = set()?;
            revert::record(&self.store, "goal", self.now(), &before)?;
            Ok(s)
        })
    }

    /// The session without an agent that the time spent in a repository, or without one in a
    /// folder, belongs to: a new one when there is none. It does not get the focus here.
    pub fn place_session(&self, project: Option<String>, folder: Option<String>, branch: Option<String>) -> Result<Session> {
        let find = || -> Result<Option<Session>> {
            let there = |s: &Session| s.agent_session.is_none() && s.project == project && (project.is_some() || s.folder == folder);
            Ok(self.store.active_sessions()?.into_iter().find(there))
        };
        if let Some(s) = find()? {
            return Ok(s);
        }
        self.command(|| {
            if let Some(s) = find()? {
                return Ok(s);
            }
            let new = NewSession { project: project.clone(), task: None, folder: folder.clone(), branch: branch.clone(), goal: None, agent_session: None };
            self.store.add_session(&new, self.now())
        })
    }

    /// `dwa focus <id>`: @session/focus-give
    pub fn focus_on(&self, id: Id) -> Result<Session> {
        self.command(|| {
            let s = self.session(id)?;
            if !s.is_active() {
                return Err(Error::invalid(format!("session {id} has ended: `dwa edit {id} --reopen` makes it active again")));
            }
            if self.store.focus()?.is_some_and(|f| f.session == id) {
                return Err(Error::invalid(format!("session {id} has the focus already")));
            }
            self.give_focus(id)?;
            Ok(s)
        })
    }

    /// Gives the active session `id` the focus: from the session that has it, with the unit or
    /// the break as it is (@session/focus-carry), or while none has it, with a first unit
    /// unless the break after the latest unit goes on (@session/focus-first-unit).
    fn give_focus(&self, id: Id) -> Result<()> {
        let now = self.now();
        let from = self.store.focus()?;
        if let Some(f) = &from {
            self.store.put_span(&Span { ended_at: Some(now), ..*f })?;
        }
        self.store.add_span(id, now, self.day_view(&self.today()?)?.done())?;
        if from.is_none() && !self.break_goes_on()? {
            self.store.add_unit(now)?;
        }
        Ok(())
    }

    fn break_goes_on(&self) -> Result<bool> {
        let today = self.today()?;
        let Some(u) = self.store.last_ended_unit()?.filter(|u| u.started_at >= today.start) else { return Ok(false) };
        let pauses = self.store.pauses_between(u.started_at, Ts::MAX)?;
        Ok(u.length(&pauses, self.now()) >= self.min_unit_secs()? && !self.break_view(u)?.over)
    }

    /// @session/unit-start, @session/pause-end
    pub fn start_unit(&self) -> Result<Unit> {
        self.command(|| {
            let f = self.focused()?;
            if self.store.running_unit()?.is_some() {
                return Err(Error::invalid(format!("a focus unit is running in: {}", self.session(f.session)?.title())));
            }
            self.next_unit()
        })
    }

    fn next_unit(&self) -> Result<Unit> {
        self.end_pause(self.now())?;
        self.store.add_unit(self.now())
    }

    /// `dwa stop`: @session/unit-stop, @session/pause-end, @session/unit-day-done. The unit
    /// ended, its length in seconds, and the day when that made it done; `by_agent` when an
    /// agent ran the command, and so has been told (@domain/day-done-said).
    pub fn stop_unit(&self, by_agent: bool) -> Result<(Unit, i64, Option<DayView>)> {
        self.revertible("stop", || {
            let u = self.store.running_unit()?.ok_or_else(|| Error::invalid("no focus unit is running"))?;
            let now = self.now();
            let u = self.end_unit(&u, now)?;
            let length = u.length(&self.store.pauses_between(u.started_at, now.saturating_add(1))?, now);
            let done = self.day_done_said(by_agent)?;
            if let (Some(_), Some(f)) = (&done, self.store.focus()?) {
                self.lose_focus(&f, now)?;
            }
            Ok((u, length, done))
        })
    }

    /// The current day when it is done, now that a unit has ended (@domain/day-done-said).
    fn day_done_said(&self, by_agent: bool) -> Result<Option<DayView>> {
        let today = self.today()?;
        let day = self.day_view(&today)?;
        if day.done() && by_agent {
            self.store.set_day_told(&today.key())?;
        }
        Ok(Some(day).filter(DayView::done))
    }

    /// `dwa pause`: @session/pause-start, @session/pause-one. Whether it pauses a unit, not
    /// the break.
    pub fn pause(&self) -> Result<bool> {
        self.command(|| {
            self.focused()?;
            if let Some(p) = self.store.lasting_pause()? {
                return Err(Error::invalid(format!("paused already, for {} min (dwa resume goes on)", minutes(p.length(self.now())))));
            }
            self.store.add_pause(self.now())?;
            Ok(self.store.running_unit()?.is_some())
        })
    }

    /// The person is away since `since`: the running unit stands still from then on, but from no
    /// earlier than it or its latest pause allows. Whether it ran.
    pub fn away(&self, since: Ts) -> Result<bool> {
        self.command(|| {
            let Some(u) = self.store.running_unit()? else { return Ok(false) };
            if self.store.lasting_pause()?.is_some() {
                return Ok(false);
            }
            let ends = self.store.pauses_between(u.started_at, Ts::MAX)?.into_iter().filter_map(|p| p.ended_at);
            let from = ends.fold(since.max(u.started_at), Ts::max).min(self.now());
            self.store.add_pause(from)?;
            Ok(true)
        })
    }

    /// `dwa resume`: @session/pause-resume, @session/pause-resume-none. The pause it ended.
    pub fn resume(&self) -> Result<Pause> {
        self.command(|| self.end_pause(self.now())?.ok_or_else(|| Error::invalid("nothing is paused")))
    }

    /// `dwa end`: @session/end, @session/end-result, @session/end-cancel. The session, and the
    /// day when the unit it ended made it done (@domain/day-done-said).
    pub fn end(&self, id: Option<Id>, agent: Option<&str>, result: Option<String>, cancel: bool, by_agent: bool) -> Result<(Session, Option<DayView>)> {
        let result = nonempty(result);
        if cancel && result.is_some() {
            return Err(Error::invalid("--cancel takes no --result"));
        }
        self.revertible(if cancel { "end --cancel" } else { "end" }, || {
            let s = self.meant(id, agent)?;
            if !s.is_active() {
                return Err(Error::invalid(format!("session {} has ended", s.id)));
            }
            let (s, unit) = self.end_session(s, result, cancel)?;
            Ok((s, if unit { self.day_done_said(by_agent)? } else { None }))
        })
    }

    /// Ends the active session `s`, taking the focus from it and then ending the running unit
    /// (@session/end); whether it ended one.
    fn end_session(&self, s: Session, result: Option<String>, cancelled: bool) -> Result<(Session, bool)> {
        let now = self.now();
        let mut unit = None;
        if let Some(f) = self.store.focus()?.filter(|f| f.session == s.id) {
            unit = self.store.running_unit()?;
            if let Some(u) = &unit {
                self.end_unit(u, now)?;
            }
            self.lose_focus(&f, now)?;
        }
        let s = Session { ended_at: Some(now), result_at: result.as_ref().map(|_| now), result, cancelled, ..s };
        self.store.put_session(&s)?;
        Ok((s, unit.is_some()))
    }

    /// `dwa result <text> [--session <id>]`: @session/result-later, @session/result-session
    pub fn add_result(&self, id: Option<Id>, result: &str) -> Result<Session> {
        if result.trim().is_empty() {
            return Err(Error::invalid("the result is empty"));
        }
        self.command(|| {
            let s = match id {
                None => self.store.awaiting_results()?.into_iter().next().ok_or_else(|| Error::invalid("no ended session is awaiting a result"))?,
                Some(id) => {
                    let s = self.session(id)?;
                    if s.is_active() {
                        return Err(Error::invalid(format!("session {id} is active: `dwa end --session {id} --result ...` ends it with one")));
                    }
                    if s.result.is_some() {
                        return Err(Error::invalid(format!("session {id} has a result already")));
                    }
                    if s.cancelled {
                        return Err(Error::invalid(format!("session {id} was cancelled")));
                    }
                    if s.goal.is_none() {
                        return Err(Error::invalid(format!("session {id} has no goal, so it awaits no result (`dwa edit {id}` gives it both)")));
                    }
                    s
                }
            };
            let s = Session { result: Some(result.to_string()), result_at: Some(self.now()), ..s };
            self.store.put_session(&s)?;
            Ok(s)
        })
    }

    /// A time `dwa edit` is given (@session/edit-time): a timestamp, or `HH:MM` of local time
    /// on the local date of `was`, the start or the end it changes.
    pub fn edit_time(&self, given: &str, was: Ts) -> Result<Ts> {
        let given = given.trim();
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(given) {
            return Ok(t.timestamp());
        }
        let hm = chrono::NaiveTime::parse_from_str(given, "%H:%M")
            .map_err(|_| Error::invalid(format!("'{given}' is not a time: give HH:MM, or a timestamp such as 2026-12-03T09:00:00+01:00")))?;
        let off = i64::from(self.clock.utc_offset(was));
        let date = chrono::DateTime::from_timestamp(was + off, 0).map(|d| d.date_naive()).unwrap_or_default();
        let guess = date.and_time(hm).and_utc().timestamp();
        Ok(guess - i64::from(self.clock.utc_offset(guess - off)))
    }

    /// `dwa edit <id>`: @session/edit-session, @session/edit-time, @session/edit-fail,
    /// @session/edit-result, @session/reopen, @session/trim.
    pub fn edit(&self, id: Id, e: SessionEdit) -> Result<Session> {
        if e == SessionEdit::default() {
            return Err(Error::invalid("nothing to change: give --goal, --task, --result, --start, --end or --reopen"));
        }
        if e.reopen && e != (SessionEdit { reopen: true, ..Default::default() }) {
            return Err(Error::invalid("--reopen takes no other change"));
        }
        for (what, v) in [("goal", &e.goal), ("result", &e.result)] {
            if v.as_deref().is_some_and(|v| v.trim().is_empty()) {
                return Err(Error::invalid(format!("the {what} is empty")));
            }
        }
        self.revertible("edit", || {
            let s = self.session(id)?;
            if e.reopen {
                self.reopen(s)
            } else {
                self.change(s, e)
            }
        })
    }

    /// @session/reopen
    fn reopen(&self, s: Session) -> Result<Session> {
        if s.is_active() {
            return Err(Error::invalid(format!("session {} is active", s.id)));
        }
        let own = s.agent_session.as_deref().map(|a| self.store.sessions_of(a)).transpose()?.unwrap_or_default();
        if let Some(o) = own.iter().find(|o| o.is_active()) {
            return Err(Error::invalid(format!("its agent carries session {} now: {}", o.id, o.title())));
        }
        let s = Session { ended_at: None, result: None, result_at: None, cancelled: false, ..s };
        self.store.put_session(&s)?;
        Ok(s)
    }

    fn change(&self, s: Session, e: SessionEdit) -> Result<Session> {
        let id = s.id;
        if s.is_active() && e.result.is_some() {
            return Err(Error::invalid(format!("session {id} is active: `dwa end --session {id} --result ...` ends it with one")));
        }
        if s.is_active() && e.end.is_some() {
            return Err(Error::invalid(format!("session {id} is active: it has no end to change")));
        }
        let now = self.now();
        let start = e.start.map(|t| self.edit_time(&t, s.started_at)).transpose()?.unwrap_or(s.started_at);
        let end = match (e.end, s.ended_at) {
            (Some(t), Some(was)) => Some(self.edit_time(&t, was)?),
            (_, was) => was,
        };
        if start > now || end.is_some_and(|x| x > now) {
            return Err(Error::invalid("a session can't start or end after the present"));
        }
        if end.is_some_and(|x| start > x) {
            return Err(Error::invalid("a session can't start after it ends"));
        }
        let mut new = Session { started_at: start, ended_at: end, ..s };
        if let Some(g) = e.goal {
            new.goal = Some(g.trim().to_string());
        }
        if let Some(t) = e.task {
            new.task = nonempty(Some(t));
        }
        if let Some(r) = e.result {
            // A result it had keeps the moment it was recorded (@domain/bu-count).
            new.result_at = new.result_at.filter(|_| new.result.is_some()).or(Some(now));
            new.result = Some(r.trim().to_string());
            new.cancelled = false;
        }
        self.store.put_session(&new)?;
        // The moments at which it has the focus outside its new start and end go.
        let spans = self.store.spans_of(id)?;
        for f in &spans {
            let from = f.started_at.max(start);
            let to = f.ended_at.into_iter().chain(end).min();
            if to.is_some_and(|t| t <= from) && (from, to) != (f.started_at, f.ended_at) {
                self.store.remove_span(f.id)?;
            } else {
                self.store.put_span(&Span { started_at: from, ended_at: to, ..*f })?;
            }
        }
        self.trim_to(&spans)?;
        Ok(new)
    }

    /// Trims the units and pauses that share a moment with `spans`, held before a change
    /// (@session/trim, @session/trim-gap).
    fn trim_to(&self, spans: &[Span]) -> Result<()> {
        match (spans.first(), spans.iter().map(|f| f.ended_at.unwrap_or(Ts::MAX)).max()) {
            (Some(first), Some(hi)) => trim(&self.store, first.started_at, hi, false),
            _ => Ok(()),
        }
    }

    /// `dwa delete <id>`: @session/delete, @session/trim.
    pub fn delete(&self, id: Id) -> Result<Session> {
        self.revertible("delete", || {
            let s = self.session(id)?;
            if s.is_active() {
                return Err(Error::invalid(format!("session {id} is active: end it, or cancel it (`dwa end --session {id} --cancel`)")));
            }
            let spans = self.store.spans_of(id)?;
            self.store.remove_session(&s)?;
            self.trim_to(&spans)?;
            Ok(s)
        })
    }

    /// `dwa revert`: @session/revert, @session/revert-fail.
    pub fn revert(&self) -> Result<Reverted> {
        self.command(|| {
            let done = revert::revert(&self.store, self.now())?;
            one_attention(&self.store)?;
            self.settle_now()?;
            Ok(done)
        })
    }

    /// @session/extend, @session/extend-fail: whether it extended the running unit, not the
    /// break, and the minutes that is meant to last now.
    pub fn extend(&self, given: &str) -> Result<(bool, i64)> {
        let m: i64 = given
            .trim()
            .parse::<i32>()
            .map_err(|_| Error::invalid(format!("extend takes a whole number of minutes, not '{given}'")))?
            .into();
        let meant = |length: i64| if length < 1 { Err(Error::invalid("that would leave less than a minute")) } else { Ok(length) };
        self.command(|| {
            self.focused()?;
            if let Some(u) = self.store.running_unit()? {
                let extension = u.extension + m;
                let length = meant(self.due_minutes()? + extension)?;
                // A unit extended is due anew, and alerted of once more.
                self.store.put_unit(&Unit { extension, alerted: u.alerted && m == 0, ..u })?;
                return Ok((true, length));
            }
            let u = self.store.last_ended_unit()?.ok_or_else(|| Error::invalid("there is no break to extend"))?;
            let break_extension = u.break_extension + m;
            let length = meant(self.break_minutes()? + break_extension)?;
            self.store.put_unit(&Unit { break_extension, ..u })?;
            Ok((false, length))
        })
    }

    // --- agents ---------------------------------------------------------------------------

    /// The agent session dwa records under that id.
    pub fn agent(&self, id: &str) -> Result<Option<AgentSession>> {
        self.store.agent(id)
    }

    /// Whether a session, active or ended, refers to agent session `id`.
    pub fn known(&self, id: &str) -> Result<bool> {
        Ok(!self.store.sessions_of(id)?.is_empty())
    }

    /// The active session that refers to agent session `id`.
    pub fn session_of(&self, id: &str) -> Result<Option<Session>> {
        Ok(self.store.sessions_of(id)?.into_iter().rfind(Session::is_active))
    }

    /// `dwa agent`, and `dwa hook` with it (@workspace/reporting, @agent/agent-report). On a
    /// prompt, what the agent is told (@agent/telling).
    pub fn report(&self, r: Report) -> Result<Vec<String>> {
        if r.agent.trim().is_empty() {
            return Err(Error::invalid("no agent session (--agent-session)"));
        }
        self.hook(|| {
            let now = self.now();
            let mut session = self.session_of(r.agent)?;
            let mut started = false;
            if let (None, Some(o)) = (&session, r.open) {
                if self.store.agent(r.agent)?.is_none() {
                    self.store.put_agent(&AgentSession {
                        id: r.agent.to_string(),
                        kind: r.kind.to_string(),
                        folder: o.folder.clone(),
                        state: r.state,
                        since: now,
                        machine: o.machine,
                        prompted_at: None,
                    })?;
                }
                let new = NewSession {
                    project: nonempty(o.project),
                    folder: o.folder,
                    branch: o.branch,
                    agent_session: Some(r.agent.to_string()),
                    ..Default::default()
                };
                session = Some(self.store.add_session(&new, now)?);
                started = true;
            }
            let Some(mut a) = self.store.agent(r.agent)? else { return Ok(Vec::new()) };
            if a.state != r.state || r.prompt {
                if a.state != r.state {
                    (a.state, a.since) = (r.state, now);
                }
                if r.prompt {
                    a.prompted_at = Some(now);
                }
                self.store.put_agent(&a)?;
            }
            match session {
                Some(s) if r.state == AgentState::Closed => self.close(s).map(|_| Vec::new()),
                Some(s) if r.prompt => self.prompted(s, started),
                _ => Ok(Vec::new()),
            }
        })
    }

    // --- the programs of agents that do not say when they end (@agent/agy-closed) ---

    pub fn programs(&self) -> Result<Vec<Program>> {
        self.store.programs()
    }

    pub fn put_program(&self, p: &Program) -> Result<()> {
        self.store.put_program(p)
    }

    /// The program `p` ended, or went on to another conversation, at `at`: its agent session is
    /// closed since then, or since the latest moment recorded of its session when that is later.
    pub fn program_ended(&self, p: &Program, at: Ts) -> Result<()> {
        let mut at = at;
        if let Some(s) = self.session_of(&p.agent)? {
            let spans = self.store.spans_of(s.id)?;
            let mut known = vec![s.started_at];
            known.extend(spans.iter().map(|f| f.ended_at.unwrap_or(f.started_at)));
            if spans.iter().any(|f| f.ended_at.is_none()) {
                known.extend(self.store.running_unit()?.map(|u| u.started_at));
                known.extend(self.store.lasting_pause()?.map(|p| p.started_at));
            }
            at = known.into_iter().fold(at, Ts::max);
        }
        self.past.set(Some(at.min(self.clock.now())));
        let done = self.report(Report { agent: &p.agent, kind: keys::AGY, state: AgentState::Closed, open: None, prompt: false });
        self.past.set(None);
        done?;
        self.store.remove_program(&p.agent)
    }

    /// @workspace/agent-close
    fn close(&self, s: Session) -> Result<()> {
        // The time of focus is the person's, and goes on without this session.
        if self.store.focus()?.is_some_and(|f| f.session == s.id) {
            if let Some(next) = self.store.active_sessions()?.into_iter().rev().find(|o| o.id != s.id) {
                self.give_focus(next.id)?;
            }
        }
        let (s, _) = self.end_session(s, None, false)?;
        if self.store.spans_of(s.id)?.is_empty() {
            self.store.remove_session(&s)?;
        }
        Ok(())
    }

    /// The conversation `old` was cleared, and goes on as `new` (@agent/agent-clear).
    pub fn cleared(&self, old: &str, new: &str) -> Result<()> {
        self.hook(|| match (self.session_of(old)?, self.session_of(new)?) {
            (Some(s), None) => self.store.rename_agent(s.id, old, new),
            _ => Ok(()),
        })
    }

    /// The person prompted the agent of the active session `s`, which that prompt `started`:
    /// what it does to the focus and the units, and what the agent is told.
    fn prompted(&self, s: Session, started: bool) -> Result<Vec<String>> {
        let today = self.today()?;
        let day = self.day_view(&today)?;
        // @agent/agent-takes-focus
        let free = match self.store.focus()? {
            None => true,
            Some(f) if f.session == s.id => false,
            Some(f) => self.agent_of(&self.session(f.session)?)?.is_some_and(|a| a.state == AgentState::Closed),
        };
        if free && !day.done() {
            self.give_focus(s.id)?;
        }
        let Some(f) = self.store.focus()? else {
            // @agent/agent-day-done
            if !day.done() || self.store.day_told(&today.key())? {
                return Ok(Vec::new());
            }
            self.store.set_day_told(&today.key())?;
            return Ok(vec![format!(
                "dwa: {} focus units count towards today's target of {}. Tell the person that the day is done; if they want to go on, run `dwa focus {}`.",
                day.count, day.target, s.id
            )]);
        };
        if f.session != s.id {
            return Ok(Vec::new());
        }
        let mut told = Vec::new();
        // @agent/agent-next-unit
        if self.store.running_unit()?.is_none() && (!day.done() || f.day_done) {
            let over = self.store.last_ended_unit()?.map(|u| self.break_view(u)).transpose()?.is_none_or(|b| b.over);
            if over {
                self.next_unit()?;
            }
        }
        // @agent/agent-ask-goal
        let again = started && self.store.sessions_of(s.agent_session.as_deref().unwrap_or_default())?.iter().any(|o| !o.is_active());
        if s.goal.is_none() && !s.goal_told && !again {
            self.store.put_session(&Session { goal_told: true, ..s })?;
            told.push(
                "dwa: this session has no goal yet. Before you do anything else, ask the person what they expect to have when it ends, \
                 and record their answer in their own words with `dwa goal \"<their words>\"`; go on without one when they give none."
                    .to_string(),
            );
        }
        Ok(told)
    }

    /// The session `dwa go` goes to and its agent session (@workspace/go, @workspace/go-fail).
    pub fn go_target(&self, id: Option<Id>) -> Result<(Session, AgentSession)> {
        let id = match id {
            Some(id) => id,
            None => self.store.focus()?.ok_or_else(|| Error::invalid("no session has the focus: name one"))?.session,
        };
        let s = self.session(id)?;
        match self.agent_of(&s)? {
            Some(a) => Ok((s, a)),
            None => Err(Error::invalid(format!("session {id} refers to no agent session"))),
        }
    }

    // --- projects, domains, targets ----------------------------------------------------

    /// @project/project-domain-set: puts `project` in `domain`, or in none when it is empty;
    /// the active sessions of the project move with it (@domain/session-domain-switch).
    pub fn set_project_domain(&self, project: Option<String>, domain: &str) -> Result<(String, Option<String>)> {
        let project = Self::project_named(project)?;
        let domain = Some(domain.trim()).filter(|d| !d.is_empty()).map(str::to_string);
        self.command(|| self.store.set_project_domain(&project, domain.as_deref()))?;
        Ok((project, domain))
    }

    fn project_named(project: Option<String>) -> Result<String> {
        nonempty(project)
            .map(|p| p.trim().to_string())
            .ok_or_else(|| Error::invalid("no project: name one, or run this in a git repository"))
    }

    /// @project/project-show
    pub fn project_json(&self, project: Option<String>) -> Result<Value> {
        let project = Self::project_named(project)?;
        let domain = self.store.project_domain(&project)?;
        Ok(json!({"project": project, "domain": domain}))
    }

    /// @project/projects-list
    pub fn projects_json(&self) -> Result<Value> {
        let out: Vec<Value> = self.store.projects()?.into_iter().map(|(p, d)| json!({"project": p, "domain": d})).collect();
        Ok(Value::Array(out))
    }

    /// @domain/strategy-set, @domain/strategy-default
    pub fn set_strategy(&self, domain: &str, strategy: &str) -> Result<Strategy> {
        let domain = domain.trim();
        if domain.is_empty() {
            return Err(Error::invalid("the domain is empty"));
        }
        let s = Strategy::parse(strategy).ok_or_else(|| Error::invalid(format!("a strategy is `daily` or `free`, not '{strategy}'")))?;
        self.command(|| self.store.set_strategy(domain, s))?;
        Ok(s)
    }

    fn strategies(&self) -> Result<BTreeMap<String, Strategy>> {
        Ok(self.store.strategies()?.into_iter().collect())
    }

    /// @domain/target-set
    pub fn set_target(&self, target: &str, today: bool) -> Result<u32> {
        let n: u32 = target.trim().parse().map_err(|_| Error::invalid(format!("a target is a whole number of focus units, not '{target}'")))?;
        self.command(|| {
            if today {
                self.store.set_day_target(&self.today()?.key(), n)
            } else {
                self.store.set_setting(keys::TARGET, Some(&n.to_string()))
            }
        })?;
        Ok(n)
    }

    /// @domain/target-count
    fn counts_towards_target(&self, s: &Session, strategies: &BTreeMap<String, Strategy>) -> bool {
        s.domain.as_ref().and_then(|d| strategies.get(d)) != Some(&Strategy::Free)
    }

    /// The ended units that count for `day` (@domain/unit-count): how many in each session.
    fn units_of(&self, day: &Day) -> Result<Vec<(Session, u32)>> {
        let end = day.end(self.clock(), self.day_start()?);
        let t = self.timeline(day.start, end)?;
        let mut by: BTreeMap<Id, u32> = BTreeMap::new();
        for u in t.units.iter().filter(|u| !u.is_running() && u.started_at >= day.start && u.started_at < end) {
            if let Some(id) = t.counted(u) {
                *by.entry(id).or_default() += 1;
            }
        }
        by.into_iter().map(|(id, n)| Ok((self.session(id)?, n))).collect()
    }

    /// The target of `day` and what counts towards it (@domain/target-day, @domain/target-count).
    fn day_view(&self, day: &Day) -> Result<DayView> {
        let target = match self.store.day_target(&day.key())? {
            Some(t) => t,
            None => self.number(keys::TARGET)?,
        };
        let strategies = self.strategies()?;
        let count = self.units_of(day)?.iter().filter(|(s, _)| self.counts_towards_target(s, &strategies)).map(|(_, n)| n).sum();
        Ok(DayView { target, count })
    }

    // --- quiet ----------------------------------------------------------------------------

    /// @alert/quiet-set: quiet for `minutes` from now, or with `None` not quiet any more.
    pub fn set_quiet(&self, minutes: Option<i64>) -> Result<Option<Ts>> {
        match minutes {
            Some(m) if m <= 0 => Err(Error::invalid("quiet needs a positive number of minutes")),
            Some(m) => {
                let until = self.now() + m * 60;
                self.command(|| self.store.set_setting(keys::QUIET_UNTIL, Some(&until.to_string())))?;
                Ok(Some(until))
            }
            None => {
                self.command(|| self.store.set_setting(keys::QUIET_UNTIL, None))?;
                Ok(None)
            }
        }
    }

    pub fn quiet_until(&self) -> Result<Option<Ts>> {
        let until = self.store.setting(keys::QUIET_UNTIL)?.and_then(|v| v.parse::<Ts>().ok());
        Ok(until.filter(|u| *u > self.now()))
    }

    /// @alert/quiet-silent: the running unit that just fell due, with the session that has the
    /// focus, if dwa should alert now. Marks it alerted, so one frontend alerts once, whichever
    /// asks first. While quiet nothing is marked, so the alert comes once the quiet span ends.
    /// Nothing else alerts (@alert/alert-background).
    pub fn take_due_alert(&self) -> Result<Option<(Session, UnitView)>> {
        if self.quiet_until()?.is_some() || self.store.running_unit()?.is_none_or(|u| u.alerted) {
            return Ok(None);
        }
        self.hook(|| {
            let Some(f) = self.focus()? else { return Ok(None) };
            let Some(r) = f.running.filter(|r| r.due && !r.unit.alerted) else { return Ok(None) };
            self.store.put_unit(&Unit { alerted: true, ..r.unit })?;
            Ok(Some((f.session, r)))
        })
    }

    // --- views ----------------------------------------------------------------------------

    fn agent_of(&self, s: &Session) -> Result<Option<AgentSession>> {
        s.agent_session.as_deref().map(|a| self.store.agent(a)).transpose().map(Option::flatten)
    }

    fn timeline(&self, from: Ts, to: Ts) -> Result<Timeline> {
        Timeline::load(&self.store, from, to, self.now(), self.min_unit_secs()?)
    }

    /// @session/due
    fn unit_view(&self, unit: Unit) -> Result<UnitView> {
        let now = self.now();
        let paused = self.store.lasting_pause()?;
        let length = unit.length(&self.store.pauses_between(unit.started_at, now.saturating_add(1))?, now);
        let meant = (self.due_minutes()? + unit.extension) * 60;
        let due = paused.is_none() && length >= meant;
        let due_for = if due { length - meant } else { 0 };
        Ok(UnitView { unit, length, meant, due, due_for, paused, paused_for: paused.map_or(0, |p| p.length(now)) })
    }

    /// The break after the ended unit `after` (@session/break, @session/over).
    fn break_view(&self, after: Unit) -> Result<BreakView> {
        let now = self.now();
        let paused = self.store.lasting_pause()?;
        let ended = after.ended_at.unwrap_or(now);
        let pauses = self.store.pauses_between(ended, now.saturating_add(1))?;
        let length = ((now - ended) - paused_within(&pauses, ended, now, now)).max(0);
        let meant = (self.break_minutes()? + after.break_extension) * 60;
        let over = paused.is_none() && length >= meant;
        let over_for = if over { length - meant } else { 0 };
        Ok(BreakView { after, length, meant, over, over_for, paused, paused_for: paused.map_or(0, |p| p.length(now)) })
    }

    /// The break after the latest unit, until the next one starts or the day ends.
    fn current_break(&self) -> Result<Option<BreakView>> {
        if self.store.running_unit()?.is_some() {
            return Ok(None);
        }
        let today = self.today()?;
        let last = self.store.last_ended_unit()?.filter(|u| u.ended_at.is_some_and(|at| at >= today.start));
        last.map(|u| self.break_view(u)).transpose()
    }

    pub fn focus(&self) -> Result<Option<FocusView>> {
        let Some(f) = self.store.focus()? else { return Ok(None) };
        let session = self.session(f.session)?;
        let running = self.store.running_unit()?.map(|u| self.unit_view(u)).transpose()?;
        let brk = match running {
            Some(_) => None,
            None => self.store.last_ended_unit()?.map(|u| self.break_view(u)).transpose()?,
        };
        let units = self.units_in(session.id)?.0;
        Ok(Some(FocusView { agent: self.agent_of(&session)?, session, units, running, brk }))
    }

    /// The units counted as one of session `id`, a running one as if it ended now, how many of
    /// them have ended, and the seconds of ended units that belong to it.
    fn units_in(&self, id: Id) -> Result<(usize, usize, i64)> {
        let (mut all, mut ended, mut secs) = (0, 0, 0);
        let spans = self.store.spans_of(id)?;
        let Some(first) = spans.first() else { return Ok((0, 0, 0)) };
        let last = spans.iter().map(|s| s.ended_at.unwrap_or(self.now())).max().unwrap_or(first.started_at);
        let t = self.timeline(first.started_at, last)?;
        for u in &t.units {
            let own = usize::from(t.counted(u) == Some(id));
            all += own;
            if !u.is_running() {
                ended += own;
                secs += t.share(u, id);
            }
        }
        Ok((all, ended, secs))
    }

    /// Of `sessions`, ended with a result, those that count a background unit
    /// (@domain/bu-count).
    fn background_units(&self, sessions: Vec<Session>) -> Result<Vec<Session>> {
        let mut out = Vec::new();
        for s in sessions {
            if self.units_in(s.id)?.0 == 0 {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub fn background(&self) -> Result<Vec<SessionView>> {
        let focus = self.store.focus()?.map(|f| f.session);
        self.store
            .active_sessions()?
            .into_iter()
            .filter(|s| Some(s.id) != focus)
            .map(|session| Ok(SessionView { agent: self.agent_of(&session)?, session }))
            .collect()
    }

    /// Every known domain (@domain/known-domain), by name, then no domain when something counts
    /// there today or an active session is there (@status/status-json, @status/status-domain).
    fn domains(&self) -> Result<Vec<DomainDay>> {
        let today = self.today()?;
        let end = today.end(self.clock(), self.day_start()?);
        let strategies = self.strategies()?;
        let sessions: BTreeMap<Id, Session> = self.store.sessions()?.into_iter().map(|s| (s.id, s)).collect();

        // Per domain: its units and background units of today, and the latest moment one counted at.
        let mut by: BTreeMap<Option<String>, (u32, u32, Option<Ts>)> = BTreeMap::new();
        let mut count = |s: &Session, at: Ts, background: bool| {
            let e = by.entry(s.domain.clone()).or_default();
            if at >= today.start && at < end {
                *(if background { &mut e.1 } else { &mut e.0 }) += 1;
            }
            e.2 = e.2.max(Some(at));
        };
        let t = self.timeline(Ts::MIN, Ts::MAX - 1)?;
        let mut with_units: BTreeSet<Id> = BTreeSet::new();
        for u in &t.units {
            let Some(s) = t.counted(u).and_then(|id| sessions.get(&id)) else { continue };
            with_units.insert(s.id);
            if !u.is_running() {
                count(s, u.started_at, false);
            }
        }
        for s in sessions.values().filter(|s| !s.is_active() && s.result.is_some() && !with_units.contains(&s.id)) {
            if let Some(at) = s.result_at {
                count(s, at, true);
            }
        }

        let mut known: BTreeSet<String> = strategies.keys().cloned().collect();
        known.extend(self.store.projects()?.into_iter().filter_map(|(_, d)| d));
        known.extend(sessions.values().filter_map(|s| s.domain.clone()));
        let none_now = by.get(&None).is_some_and(|(u, b, _)| u + b > 0) || sessions.values().any(|s| s.is_active() && s.domain.is_none());
        let h = self.day_start()?;
        Ok(known
            .into_iter()
            .map(Some)
            .chain(none_now.then_some(None))
            .map(|domain| {
                let (units, background, last) = by.get(&domain).copied().unwrap_or_default();
                DomainDay {
                    strategy: domain.as_ref().map(|d| strategies.get(d).copied().unwrap_or_default()),
                    units,
                    background,
                    last_day: last.map(|t| Day::of(self.clock(), t, h).date),
                    domain,
                }
            })
            .collect())
    }

    /// The seconds of focus of today by session, and those of all before the latest break.
    fn focused_today(&self) -> Result<(BTreeMap<Id, i64>, i64)> {
        let start = self.today()?.start;
        let t = self.timeline(start, self.now())?;
        let (mut by, mut before) = (BTreeMap::new(), 0);
        for u in t.units.iter().filter(|u| u.started_at >= start) {
            for (id, secs) in t.shares(u) {
                *by.entry(id).or_default() += secs;
                before += if u.is_running() { 0 } else { secs };
            }
        }
        by.retain(|_, secs| *secs > 0);
        Ok((by, before))
    }

    pub fn status(&self) -> Result<StatusView> {
        let (focused, before) = self.focused_today()?;
        let full = (self.due_minutes()? * 60).max(60);
        let mut closed = Vec::new();
        for id in focused.keys() {
            closed.extend(self.store.session(*id)?.filter(|s| s.ended_at.is_some()));
        }
        let break_due = focused.values().sum::<i64>() / full > before / full;
        Ok(StatusView {
            focus: self.focus()?,
            brk: self.current_break()?,
            background: self.background()?,
            focused,
            closed,
            full,
            break_due,
            day: self.day_view(&self.today()?)?,
            domains: self.domains()?,
            awaiting_result: self.store.awaiting_results()?,
            quiet_until: self.quiet_until()?,
        })
    }

    /// @status/status-session
    fn session_json(&self, s: &Session, agent: &Option<AgentSession>) -> serde_json::Map<String, Value> {
        let agent = agent.as_ref().map(|a| {
            json!({"kind": a.kind, "session": a.id, "state": a.state.name(), "minutes": minutes(self.now() - a.since), "machine": a.machine})
        });
        let v = json!({
            "id": s.id,
            "goal": s.goal,
            "domain": s.domain,
            "project": s.project,
            "task": s.task,
            "folder": s.folder,
            "branch": s.branch,
            "agent": agent,
        });
        match v {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    /// @status/status-json, @status/status-focus, @status/status-session, @status/status-day,
    /// @status/status-domain
    pub fn status_json(&self) -> Result<Value> {
        let st = self.status()?;
        let focus = st.focus.as_ref().map(|f| {
            let mut m = self.session_json(&f.session, &f.agent);
            let unit = f.running.map(|r| {
                json!({
                    "minutes": minutes(r.length),
                    "extension": r.unit.extension,
                    "due": r.due,
                    "due_minutes": minutes(r.due_for),
                    "paused": r.paused.is_some(),
                    "paused_minutes": minutes(r.paused_for),
                })
            });
            let brk = f.brk.map(|b| {
                json!({
                    "minutes": minutes(b.length),
                    "extension": b.after.break_extension,
                    "over": b.over,
                    "over_minutes": minutes(b.over_for),
                    "paused": b.paused.is_some(),
                    "paused_minutes": minutes(b.paused_for),
                })
            });
            m.insert("units".into(), json!(f.units));
            m.insert("unit".into(), unit.unwrap_or(Value::Null));
            m.insert("break".into(), brk.unwrap_or(Value::Null));
            Value::Object(m)
        });
        let background: Vec<Value> = st.background.iter().map(|b| Value::Object(self.session_json(&b.session, &b.agent))).collect();
        let domains: Vec<Value> = st
            .domains
            .iter()
            .map(|d| {
                json!({
                    "domain": d.domain,
                    "strategy": d.strategy.map(Strategy::name),
                    "units": d.units,
                    "background": d.background,
                    "last_day": d.last_day.map(|d| d.format("%Y-%m-%d").to_string()),
                })
            })
            .collect();
        let awaiting: Vec<Value> = st.awaiting_result.iter().map(|s| json!({"id": s.id, "goal": s.goal})).collect();
        Ok(json!({
            "focus": focus,
            "background": background,
            "day": {"target": st.day.target, "count": st.day.count, "done": st.day.done()},
            "domains": domains,
            "awaiting_result": awaiting,
            "quiet_until": st.quiet_until.map(|t| rfc3339(self.clock(), t)),
        }))
    }

    /// @report/sessions-list: the sessions active at some moment of the range.
    pub fn sessions_json(&self, from: &str, to: &str) -> Result<Value> {
        let (start, end) = self.day_range(from, to)?;
        let now = self.now();
        let mut out = Vec::new();
        for s in self.store.sessions_between(start, end)? {
            let until = s.ended_at.unwrap_or(now);
            if !(until > start || s.started_at >= start) || s.started_at > now {
                continue;
            }
            let (_, units, secs) = self.units_in(s.id)?;
            out.push(json!({
                "id": s.id,
                "start": rfc3339(self.clock(), s.started_at),
                "end": s.ended_at.map(|t| rfc3339(self.clock(), t)),
                "domain": s.domain,
                "project": s.project,
                "task": s.task,
                "folder": s.folder,
                "branch": s.branch,
                "agent_session": s.agent_session,
                "goal": s.goal,
                "result": s.result,
                "cancelled": s.cancelled,
                "units": units,
                "minutes": minutes(secs),
            }));
        }
        Ok(Value::Array(out))
    }

    /// @report/time-report
    pub fn time_json(&self, from: &str, to: &str) -> Result<Value> {
        let (start, end) = self.day_range(from, to)?;
        // Per project: the project, its seconds, its background units and its tasks; no project last.
        let mut by: BTreeMap<Key, (Option<String>, i64, u32, Tasks)> = BTreeMap::new();
        let mut add = |s: &Session, secs: i64, background: u32| {
            let p = by.entry(key(&s.project)).or_insert_with(|| (s.project.clone(), 0, 0, BTreeMap::new()));
            p.1 += secs;
            p.2 += background;
            let t = p.3.entry(key(&s.task)).or_insert_with(|| (s.task.clone(), 0, 0));
            t.1 += secs;
            t.2 += background;
        };
        let sessions: BTreeMap<Id, Session> = self.store.sessions()?.into_iter().map(|s| (s.id, s)).collect();
        let t = self.timeline(start, end)?;
        for u in t.units.iter().filter(|u| !u.is_running() && u.started_at >= start && u.started_at < end) {
            for (i, (id, secs)) in t.shares(u).into_iter().enumerate() {
                if let Some(s) = sessions.get(&id).filter(|_| secs > 0 || i == 0) {
                    add(s, secs, 0);
                }
            }
        }
        for s in self.background_units(self.store.results_between(start, end)?)? {
            add(&s, 0, 1);
        }
        let out: Vec<Value> = by
            .into_values()
            .map(|(project, secs, bu, tasks)| {
                let tasks: Vec<Value> = tasks
                    .into_values()
                    .map(|(task, secs, bu)| json!({"task": task, "minutes": minutes(secs), "background": bu}))
                    .collect();
                json!({"project": project, "minutes": minutes(secs), "background": bu, "tasks": tasks})
            })
            .collect();
        Ok(Value::Array(out))
    }
}
