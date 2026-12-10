//! What every command does (spec/*.medl). Frontends parse and print; this decides.

use crate::model::*;
use crate::store::{Claim, Extended, Pausing, Store};
use crate::time::{rfc3339, Clock, Day, Ts};
use crate::{Error, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};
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
    /// The default agent kind (@workspace/agent-kind-set).
    pub const AGENT: &str = "agent";
    /// The settings that hold a whole number.
    pub const USER: &[&str] = &[DUE_LENGTH, BREAK_LENGTH, MIN_UNIT_LENGTH, DAY_START];
    /// The agent kind dwa knows until the person sets others (@workspace/agent-kind-default).
    pub const CLAUDE: &str = "claude";

    /// @dwa/setting-defaults, @workspace/agent-kind-default
    pub fn default_of(key: &str) -> Option<&'static str> {
        match key {
            DUE_LENGTH => Some("45"),
            BREAK_LENGTH => Some("10"),
            MIN_UNIT_LENGTH => Some("25"),
            DAY_START => Some("4"),
            AGENT => Some(CLAUDE),
            "agent.claude.open" => Some("claude --session-id {id} --model={model} {brief}"),
            "agent.claude.resume" => Some("claude --resume {id}"),
            _ => None,
        }
    }

    /// `agent.<kind>.open` and `agent.<kind>.resume`: the kind, and whether it is the open command.
    pub fn template(key: &str) -> Option<(&str, bool)> {
        let (kind, which) = key.strip_prefix("agent.")?.rsplit_once('.')?;
        if kind.trim().is_empty() {
            return None;
        }
        match which {
            "open" => Some((kind, true)),
            "resume" => Some((kind, false)),
            _ => None,
        }
    }

    pub fn template_key(kind: &str, open: bool) -> String {
        format!("agent.{kind}.{}", if open { "open" } else { "resume" })
    }
}

/// What a command that starts a session is given, its folder, project and branch already
/// decided by the frontend (@project/start-folder, @project/start-project,
/// @project/start-branch, @session/parent-defaults).
#[derive(Clone, Debug, Default)]
pub struct Start {
    pub goal: Option<String>,
    /// `--parent`
    pub parent: Option<Id>,
    /// `--result`: for the session the command ends.
    pub result: Option<String>,
    /// `--cancel`: cancels the session `--result` would be for (@session/end-cancel).
    pub cancel: bool,
    pub project: Option<String>,
    pub task: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    /// `--agent-session`, or the one `dwa delegate` opened.
    pub agent_session: Option<String>,
    /// `--agent`
    pub agent_kind: Option<String>,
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

/// The break (@session/break): after the latest ended unit, while a focus session is active.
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

/// The active focus session (@status/status-focus).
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

/// A domain's current day (@status/status-today); `domain: None` is no domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainDay {
    pub domain: Option<String>,
    /// `None` for no domain.
    pub strategy: Option<Strategy>,
    /// Ended focus units that count for the current day.
    pub done: u32,
    /// Per focus session in the domain with such a unit counted as its own, or active, in the
    /// order they started: how many of its units count.
    pub sessions: Vec<u32>,
    /// Background units that count for the current day (@domain/bu-count).
    pub background: u32,
    pub target: Option<u32>,
    /// The day of the latest focus unit or background unit that counts in it.
    pub last_day: Option<NaiveDate>,
}

/// Everything `dwa status` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    pub focus: Option<FocusView>,
    /// The active background sessions, in the order they started.
    pub background: Vec<SessionView>,
    pub today: Vec<DomainDay>,
    /// The sessions that ended without a result, the most recently ended first.
    pub awaiting_result: Vec<Session>,
    pub quiet_until: Option<Ts>,
}

pub struct Service<S: Store> {
    store: S,
    clock: Box<dyn Clock>,
    /// This machine's name, recorded with each new agent session (@workspace/agent-record-kind).
    machine: Option<String>,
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

/// A task given to `dwa edit`: `None` when empty (@project/start-task).
fn nonempty_some(s: String) -> Option<String> {
    nonempty(Some(s))
}

fn minutes(secs: i64) -> i64 {
    secs.max(0) / 60
}

/// The focus session a unit counts as one of: the one it ran longest in, the later of them on
/// a tie (@session/unit-session), its pauses no moments of it. `focus` must hold every focus
/// session the unit touches, and `pauses` every pause within it.
pub fn owner<'a>(u: &Unit, focus: &'a [Session], pauses: &[Pause], now: Ts) -> Option<&'a Session> {
    let end = u.ended_at.unwrap_or(now);
    focus
        .iter()
        .filter(|s| s.kind == Kind::Focus && s.started_at <= end && s.ended_at.map_or(true, |e| e >= u.started_at))
        .max_by_key(|s| (u.within(s, pauses, now), s.started_at, s.id))
}

/// The focus session a unit is counted as one of: its `owner` when it lasts at least `min_len`
/// seconds (@session/unit-session), none when it is shorter (@session/unit-short).
pub fn counted_owner<'a>(u: &Unit, focus: &'a [Session], pauses: &[Pause], now: Ts, min_len: i64) -> Option<&'a Session> {
    if u.length(pauses, now) < min_len {
        return None;
    }
    owner(u, focus, pauses, now)
}

impl<S: Store> Service<S> {
    pub fn new(store: S, clock: Box<dyn Clock>) -> Self {
        Service { store, clock, machine: None }
    }

    /// The machine new agent sessions are recorded on.
    pub fn on_machine(mut self, machine: String) -> Self {
        self.machine = Some(machine);
        self
    }

    pub fn machine(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    pub fn now(&self) -> Ts {
        self.clock.now()
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    // --- settings -----------------------------------------------------------------------

    fn unknown(key: &str) -> Error {
        Error::invalid(format!(
            "unknown setting '{key}' (one of: {}, {}, agent.<kind>.open, agent.<kind>.resume)",
            keys::USER.join(", "),
            keys::AGENT
        ))
    }

    /// A setting, or its default; fails for an unknown key and for an agent kind's template
    /// that is not set (@workspace/agent-kind-missing).
    pub fn setting(&self, key: &str) -> Result<String> {
        let known = keys::USER.contains(&key) || key == keys::AGENT || keys::template(key).is_some();
        if !known {
            return Err(Self::unknown(key));
        }
        if let Some(v) = self.store.setting(key)? {
            return Ok(v);
        }
        match (keys::default_of(key), keys::template(key)) {
            (Some(d), _) => Ok(d.to_string()),
            (None, Some((kind, open))) => Err(Error::invalid(format!(
                "the agent kind '{kind}' has no {} command: dwa config set {key} <template>",
                if open { "open" } else { "resume" }
            ))),
            (None, None) => unreachable!("every other known key has a default"),
        }
    }

    /// Sets a setting, or with `None` goes back to its default (@dwa/setting-set,
    /// @workspace/agent-kind-set).
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        if key == keys::AGENT || keys::template(key).is_some() {
            if let Some(v) = value {
                if v.trim().is_empty() {
                    return Err(Error::invalid(format!("{key} can't be empty")));
                }
                if key == keys::AGENT && v.trim().contains(char::is_whitespace) {
                    return Err(Error::invalid(format!("an agent kind is one word, not '{v}'")));
                }
                let v = if key == keys::AGENT { v.trim() } else { v };
                return self.store.set_setting(key, Some(v));
            }
            return self.store.set_setting(key, None);
        }
        if !keys::USER.contains(&key) {
            return Err(Self::unknown(key));
        }
        if let Some(v) = value {
            let n: u32 = v.trim().parse().map_err(|_| Error::invalid(format!("{key} must be a whole number, not '{v}'")))?;
            match key {
                keys::DUE_LENGTH | keys::BREAK_LENGTH if n == 0 => return Err(Error::invalid(format!("{key} must be at least 1 minute"))),
                keys::DAY_START if n > 23 => return Err(Error::invalid("day-start must be an hour from 0 to 23")),
                _ => {}
            }
            return self.store.set_setting(key, Some(&n.to_string()));
        }
        self.store.set_setting(key, None)
    }

    fn due_minutes(&self) -> Result<i64> {
        Ok(i64::from(self.setting(keys::DUE_LENGTH)?.parse::<u32>().unwrap_or(45)))
    }

    fn break_minutes(&self) -> Result<i64> {
        Ok(i64::from(self.setting(keys::BREAK_LENGTH)?.parse::<u32>().unwrap_or(10)))
    }

    /// The minimum unit length in seconds (@session/min-unit-length).
    fn min_unit_secs(&self) -> Result<i64> {
        Ok(i64::from(self.setting(keys::MIN_UNIT_LENGTH)?.parse::<u32>().unwrap_or(25)) * 60)
    }

    fn day_start(&self) -> Result<u32> {
        Ok(self.setting(keys::DAY_START)?.parse::<u32>().unwrap_or(4).min(23))
    }

    /// The default agent kind (@workspace/agent-kind-default).
    pub fn default_agent_kind(&self) -> Result<String> {
        self.setting(keys::AGENT)
    }

    /// The open (or resume) command template of an agent kind (@workspace/agent-kind-missing).
    pub fn agent_template(&self, kind: &str, open: bool) -> Result<String> {
        self.setting(&keys::template_key(kind, open))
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

    // --- sessions and units ---------------------------------------------------------------

    /// The session of that id (@session/session-name).
    pub fn session(&self, id: Id) -> Result<Session> {
        self.store.session(id)?.ok_or_else(|| Error::invalid(format!("no session has the id {id}")))
    }

    /// The new session's record, from what the command was given; `parent` is the session it
    /// names with `--parent`, whose agent session it refers to unless given another
    /// (@workspace/agent-record, @workspace/agent-record-kind).
    fn new_session(&self, kind: Kind, a: &Start, parent: Option<&Session>, inherit_agent: bool) -> Result<NewSession> {
        let goal = nonempty(a.goal.clone()).ok_or_else(|| Error::invalid("a session needs a goal (--goal)"))?;
        let agent = match nonempty(a.agent_session.clone()) {
            Some(id) => Some(NewAgent { session: id.trim().to_string(), kind: self.agent_kind(a)?, machine: self.machine.clone() }),
            // Recorded already: the store keeps its own kind and folder.
            None if inherit_agent => match parent.and_then(|p| p.agent_session.clone()) {
                Some(id) => Some(NewAgent { session: id, kind: self.default_agent_kind()?, machine: self.machine.clone() }),
                None => None,
            },
            None => None,
        };
        Ok(NewSession {
            kind,
            parent: parent.map(|p| p.id),
            project: nonempty(a.project.clone()),
            task: nonempty(a.task.clone()),
            folder: nonempty(a.folder.clone()),
            branch: nonempty(a.branch.clone()),
            goal,
            agent,
        })
    }

    fn agent_kind(&self, a: &Start) -> Result<String> {
        match nonempty(a.agent_kind.clone()) {
            Some(k) => Ok(k.trim().to_string()),
            None => self.default_agent_kind(),
        }
    }

    fn parent(&self, a: &Start) -> Result<Option<Session>> {
        a.parent.map(|id| self.session(id)).transpose()
    }

    fn started(claim: Claim<Session>, idle: &str) -> Result<Session> {
        match claim {
            Claim::Done(s) => Ok(s),
            Claim::Busy(s) => Err(Error::invalid(format!("a focus session is active: {} (session {})", s.goal, s.id))),
            Claim::Idle => Err(Error::invalid(idle.to_string())),
        }
    }

    /// The result a command is given, which `--cancel` leaves out (@session/end-cancel-result).
    fn result_of(a: &Start) -> Result<Option<String>> {
        let result = nonempty(a.result.clone());
        if a.cancel && result.is_some() {
            return Err(Error::invalid("--cancel takes no --result"));
        }
        Ok(result)
    }

    /// `dwa start`: @session/start, @session/start-goal, @session/start-one,
    /// @session/start-from, @session/start-result-from; in its project's domain
    /// (@domain/session-domain, in the store).
    pub fn start(&self, a: Start) -> Result<Session> {
        let parent = self.parent(&a)?;
        let new = self.new_session(Kind::Focus, &a, parent.as_ref(), true)?;
        if let Some(f) = self.store.active_focus()? {
            return Err(Error::invalid(format!("a focus session is active: {} (session {})", f.goal, f.id)));
        }
        let mut ending = Ending { cancel: a.cancel, ..Default::default() };
        let result = Self::result_of(&a)?;
        match &parent {
            Some(p) if p.kind == Kind::Background && p.is_active() => ending.background = Some((p.id, result)),
            _ if result.is_some() || a.cancel => {
                return Err(Error::invalid("--result and --cancel are for the session a command ends, and this one ends none"))
            }
            _ => {}
        }
        Self::started(self.store.start_session(&new, &ending, self.now())?, "")
    }

    /// `dwa move`: @session/move, @session/move-from, @session/move-carry, @session/move-none.
    pub fn move_on(&self, a: Start) -> Result<Session> {
        let named = self.parent(&a)?;
        let focus = self.store.active_focus()?.ok_or_else(|| Error::invalid("no focus session is active (dwa start)"))?;
        let result = Self::result_of(&a)?;
        let mut ending = Ending { cancel: a.cancel, ..Default::default() };
        let parent = match named {
            Some(p) if p.kind == Kind::Background && p.is_active() => {
                ending.background = Some((p.id, result));
                ending.focus = Some(None);
                p
            }
            Some(p) => {
                ending.focus = Some(result);
                p
            }
            None => {
                ending.focus = Some(result);
                focus.clone()
            }
        };
        let new = self.new_session(Kind::Focus, &a, Some(&parent), a.parent.is_some())?;
        Self::started(self.store.start_session(&new, &ending, self.now())?, "no focus session is active (dwa start)")
    }

    /// `dwa delegate`: @session/delegate. Its parent is the active focus session.
    pub fn delegate(&self, a: Start) -> Result<Session> {
        if nonempty(a.result.clone()).is_some() {
            return Err(Error::invalid("--result is for the session a command ends, and this one ends none"));
        }
        let focus = self.store.active_focus()?;
        let new = self.new_session(Kind::Background, &Start { parent: None, ..a }, focus.as_ref(), false)?;
        Self::started(self.store.start_session(&new, &Ending::default(), self.now())?, "")
    }

    /// Checks what `dwa delegate` is given before it opens a window: a goal.
    pub fn check_delegate(&self, a: &Start) -> Result<()> {
        nonempty(a.goal.clone()).map(|_| ()).ok_or_else(|| Error::invalid("a session needs a goal (--goal)"))
    }

    /// @session/unit-start, @session/unit-one, @session/pause-end
    pub fn start_unit(&self) -> Result<Unit> {
        match self.store.start_unit(self.now())? {
            Claim::Done(u) => Ok(u),
            Claim::Busy(s) => Err(Error::invalid(format!("a focus unit is running in: {}", s.goal))),
            Claim::Idle => Err(Error::invalid("no focus session is active (dwa start)")),
        }
    }

    /// @session/unit-stop, @session/pause-end: the unit ended, and its length in seconds.
    pub fn stop_unit(&self) -> Result<(Unit, i64)> {
        let u = self.store.end_unit(self.now())?.ok_or_else(|| Error::invalid("no focus unit is running"))?;
        let end = u.ended_at.unwrap_or(self.now());
        let pauses = self.store.pauses_between(u.started_at, end.saturating_add(1))?;
        Ok((u, u.length(&pauses, end)))
    }

    /// `dwa pause`: @session/pause-start, @session/pause-one.
    pub fn pause(&self) -> Result<Pausing> {
        match self.store.start_pause(self.now())? {
            Pausing::Idle => Err(Error::invalid("no focus session is active (dwa start)")),
            Pausing::Lasting(p) => {
                Err(Error::invalid(format!("paused already, for {} min (dwa resume goes on)", minutes(p.length(self.now())))))
            }
            done => Ok(done),
        }
    }

    /// `dwa resume`: @session/pause-resume, @session/pause-resume-none. The pause it ended.
    pub fn resume(&self) -> Result<Pause> {
        self.store.end_pause(self.now())?.ok_or_else(|| Error::invalid("nothing is paused"))
    }

    /// `dwa end [--session <id>]`: @session/end, @session/end-session, @session/end-result
    pub fn end(&self, id: Option<Id>, result: Option<String>) -> Result<Session> {
        self.end_as(id, nonempty(result), false)
    }

    /// `dwa end --cancel [--session <id>]`: @session/end-cancel
    pub fn cancel(&self, id: Option<Id>) -> Result<Session> {
        self.end_as(id, None, true)
    }

    fn end_as(&self, id: Option<Id>, result: Option<String>, cancelled: bool) -> Result<Session> {
        if let Some(id) = id {
            if !self.session(id)?.is_active() {
                return Err(Error::invalid(format!("session {id} has ended")));
            }
        }
        self.store.end_session(id, self.now(), result.as_deref(), cancelled)?.ok_or_else(|| match id {
            Some(id) => Error::invalid(format!("session {id} has ended")),
            None => Error::invalid("no focus session is active"),
        })
    }

    /// `dwa result <text> [--session <id>]`: @session/result-later, @session/result-session
    pub fn add_result(&self, id: Option<Id>, result: &str) -> Result<Session> {
        if result.trim().is_empty() {
            return Err(Error::invalid("the result is empty"));
        }
        if let Some(id) = id {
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
        }
        self.store.add_result(id, result, self.now())?.ok_or_else(|| match id {
            Some(id) => Error::invalid(format!("session {id} can't take a result")),
            None => Error::invalid("no ended session is awaiting a result"),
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
    /// @session/edit-result, @session/reopen, @session/reopen-fail, @session/trim.
    pub fn edit(&self, id: Id, goal: Option<String>, task: Option<String>, result: Option<String>, start: Option<String>, end: Option<String>, reopen: bool) -> Result<Session> {
        let s = self.session(id)?;
        for (what, v) in [("goal", &goal), ("result", &result)] {
            if v.as_deref().is_some_and(|v| v.trim().is_empty()) {
                return Err(Error::invalid(format!("the {what} is empty")));
            }
        }
        let start = start.map(|t| self.edit_time(&t, s.started_at)).transpose()?;
        let end = end.map(|t| self.edit_time(&t, s.ended_at.unwrap_or(s.started_at))).transpose()?;
        let edit = SessionEdit {
            goal: goal.map(|g| g.trim().to_string()),
            task: task.map(nonempty_some),
            result: result.map(|r| r.trim().to_string()),
            start,
            end,
            reopen,
        };
        if edit.is_empty() {
            return Err(Error::invalid("nothing to change: give --goal, --task, --result, --start, --end or --reopen"));
        }
        if reopen && edit != (SessionEdit { reopen: true, ..Default::default() }) {
            return Err(Error::invalid("--reopen takes no other change"));
        }
        self.store.edit_session(id, &edit, self.now())
    }

    /// `dwa delete <id>`: @session/delete, @session/delete-fail, @session/trim.
    pub fn delete(&self, id: Id) -> Result<Session> {
        self.session(id)?;
        self.store.delete_session(id, self.now())
    }

    /// `dwa revert`: @session/revert, @session/revert-fail.
    pub fn revert(&self) -> Result<Reverted> {
        self.store.revert(self.now())
    }

    /// @session/extend, @session/extend-fail: what was extended and its extension now.
    pub fn extend(&self, minutes: &str) -> Result<Extended> {
        let m: i64 = minutes
            .trim()
            .parse::<i32>()
            .map_err(|_| Error::invalid(format!("extend takes a whole number of minutes, not '{minutes}'")))?
            .into();
        match self.store.extend(m, self.due_minutes()?, self.break_minutes()?)? {
            Extended::Idle => Err(Error::invalid("no focus session is active")),
            Extended::TooShort => Err(Error::invalid("that would leave less than a minute")),
            done => Ok(done),
        }
    }

    // --- agents ---------------------------------------------------------------------------

    /// `dwa agent <state> --agent-session <id>`: @workspace/agent-state-set,
    /// @workspace/agent-state-unknown. `false` when dwa doesn't record that agent session.
    pub fn agent_report(&self, state: &str, id: &str) -> Result<(AgentState, bool)> {
        let st = AgentState::parse(state.trim())
            .ok_or_else(|| Error::invalid(format!("an agent state is working, waiting or closed, not '{state}'")))?;
        let id = id.trim();
        if id.is_empty() {
            return Err(Error::invalid("no agent session (--agent-session)"));
        }
        Ok((st, self.store.set_agent_state(id, st, self.now())?))
    }

    /// The session `dwa go` goes to and its agent session (@workspace/go, @workspace/go-fail).
    pub fn go_target(&self, id: Option<Id>) -> Result<(Session, AgentSession)> {
        let s = match id {
            Some(id) => self.session(id)?,
            None => self.store.active_focus()?.ok_or_else(|| Error::invalid("no focus session is active: name a session"))?,
        };
        let agent = s.agent_session.as_deref().map(|a| self.store.agent(a)).transpose()?.flatten();
        match agent {
            Some(a) => Ok((s, a)),
            None => Err(Error::invalid(format!("session {} refers to no agent session", s.id))),
        }
    }

    // --- projects, domains, targets ----------------------------------------------------

    /// @domain/domain-name
    fn domain_name(domain: &str) -> Result<&str> {
        let d = domain.trim();
        if d.is_empty() {
            return Err(Error::invalid("the domain is empty"));
        }
        Ok(d)
    }

    /// @project/project-domain-set: puts `project` in `domain`, or in none when it is empty;
    /// the active sessions of the project move with it (@domain/session-domain-switch).
    pub fn set_project_domain(&self, project: Option<String>, domain: &str) -> Result<(String, Option<String>)> {
        let project = Self::project_named(project)?;
        let domain = Some(domain.trim()).filter(|d| !d.is_empty()).map(str::to_string);
        self.store.set_project_domain(&project, domain.as_deref())?;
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

    fn strategy_of(&self, domain: &str) -> Result<Strategy> {
        Ok(self.store.strategies()?.into_iter().find(|(d, _)| d == domain).map(|(_, s)| s).unwrap_or_default())
    }

    /// @domain/strategy-set, @domain/strategy-default
    pub fn set_strategy(&self, domain: &str, strategy: &str) -> Result<Strategy> {
        let domain = Self::domain_name(domain)?;
        let s = Strategy::parse(strategy).ok_or_else(|| Error::invalid(format!("a strategy is `daily` or `free`, not '{strategy}'")))?;
        self.store.set_strategy(domain, s)?;
        Ok(s)
    }

    /// @domain/target-set, and with `today` @domain/target-today; @domain/target-free-set.
    pub fn set_target(&self, domain: &str, target: &str, today: bool) -> Result<u32> {
        let domain = Self::domain_name(domain)?;
        let n: u32 = target.trim().parse().map_err(|_| Error::invalid(format!("a target is a whole number of focus units, not '{target}'")))?;
        if self.strategy_of(domain)? == Strategy::Free {
            return Err(Error::invalid(format!("{domain} is free: it has no target (`dwa strategy {domain} daily` first)")));
        }
        if today {
            self.store.set_day_target(domain, &self.today()?.key(), n)?;
        } else {
            self.store.set_target(domain, n)?;
        }
        Ok(n)
    }

    // --- quiet ----------------------------------------------------------------------------

    /// @alert/quiet-set: quiet for `minutes` from now, or with `None` not quiet any more.
    pub fn set_quiet(&self, minutes: Option<i64>) -> Result<Option<Ts>> {
        match minutes {
            Some(m) if m <= 0 => Err(Error::invalid("quiet needs a positive number of minutes")),
            Some(m) => {
                let until = self.now() + m * 60;
                self.store.set_setting(keys::QUIET_UNTIL, Some(&until.to_string()))?;
                Ok(Some(until))
            }
            None => {
                self.store.set_setting(keys::QUIET_UNTIL, None)?;
                Ok(None)
            }
        }
    }

    pub fn quiet_until(&self) -> Result<Option<Ts>> {
        let until = self.store.setting(keys::QUIET_UNTIL)?.and_then(|v| v.parse::<Ts>().ok());
        Ok(until.filter(|u| *u > self.now()))
    }

    /// @alert/quiet-silent: the running unit that just fell due, with the focus session, if
    /// dwa should alert now. Marks it alerted, so one pane alerts once, whichever pane asks
    /// first. While quiet nothing is marked, so the alert comes once the quiet span ends.
    /// Nothing else alerts (@alert/alert-background).
    pub fn take_due_alert(&self) -> Result<Option<(Session, UnitView)>> {
        if self.quiet_until()?.is_some() {
            return Ok(None);
        }
        let Some(f) = self.focus()? else { return Ok(None) };
        let Some(r) = f.running else { return Ok(None) };
        if r.due && self.store.mark_alerted(r.unit.id)? {
            return Ok(Some((f.session, r)));
        }
        Ok(None)
    }

    // --- views ----------------------------------------------------------------------------

    fn agent_of(&self, s: &Session) -> Result<Option<AgentSession>> {
        s.agent_session.as_deref().map(|a| self.store.agent(a)).transpose().map(Option::flatten)
    }

    /// The units that touch `[from, to]`, every focus session they touch, and every pause within them.
    fn units_and_owners(&self, from: Ts, to: Ts) -> Result<(Vec<Unit>, Vec<Session>, Vec<Pause>)> {
        let now = self.now();
        let units = self.store.units_between(from, to.saturating_add(1))?;
        let lo = units.iter().map(|u| u.started_at).min().unwrap_or(from);
        let hi = units.iter().map(|u| u.ended_at.unwrap_or(now)).max().unwrap_or(to);
        Ok((units, self.store.focus_sessions_between(lo, hi)?, self.store.pauses_between(lo, hi.saturating_add(1))?))
    }

    pub fn focus(&self) -> Result<Option<FocusView>> {
        let Some(session) = self.store.active_focus()? else { return Ok(None) };
        let now = self.now();
        let (due, brk) = (self.due_minutes()?, self.break_minutes()?);
        let lasting = self.store.lasting_pause()?;
        let paused_for = lasting.map_or(0, |p| p.length(now));
        let running = match self.store.running_unit()? {
            Some(u) => {
                let length = u.length(&self.store.pauses_between(u.started_at, now.saturating_add(1))?, now);
                let meant = (due + u.extension) * 60;
                let due = lasting.is_none() && length >= meant;
                Some(UnitView { unit: u, length, meant, due, due_for: if due { length - meant } else { 0 }, paused: lasting, paused_for })
            }
            None => None,
        };
        let brk = match (running, self.store.last_ended_unit()?) {
            (None, Some(u)) => {
                let ended = u.ended_at.unwrap_or(now);
                let paused = paused_within(&self.store.pauses_between(ended, now.saturating_add(1))?, ended, now, now);
                let length = ((now - ended) - paused).max(0);
                let meant = (brk + u.break_extension) * 60;
                let over = lasting.is_none() && length >= meant;
                Some(BreakView { after: u, length, meant, over, over_for: if over { length - meant } else { 0 }, paused: lasting, paused_for })
            }
            _ => None,
        };
        let (units, focus, pauses) = self.units_and_owners(session.started_at, now)?;
        let min = self.min_unit_secs()?;
        let own = units.iter().filter(|u| counted_owner(u, &focus, &pauses, now, min).is_some_and(|o| o.id == session.id)).count();
        let agent = self.agent_of(&session)?;
        Ok(Some(FocusView { session, agent, units: own, running, brk }))
    }

    pub fn background(&self) -> Result<Vec<SessionView>> {
        self.store
            .active_background()?
            .into_iter()
            .map(|session| Ok(SessionView { agent: self.agent_of(&session)?, session }))
            .collect()
    }

    /// @status/status-today: every known domain (@domain/known-domain), by name, then no
    /// domain when a unit counts there today or an active session is there. A focus unit
    /// counts once it has ended, for the day it started on, in the domain of the focus session
    /// it counts as one of (@domain/unit-count); a background session's result counts on the
    /// day it was recorded (@domain/bu-count).
    pub fn today_by_domain(&self) -> Result<Vec<DomainDay>> {
        let h = self.day_start()?;
        let now = self.now();
        let day = self.today()?;
        let end = day.end(self.clock(), h);
        let key_day = day.key();
        let strategies: BTreeMap<String, Strategy> = self.store.strategies()?.into_iter().collect();
        let defaults: BTreeMap<String, u32> = self.store.targets()?.into_iter().collect();
        let day_targets: BTreeMap<String, u32> = self.store.day_targets(&key_day)?.into_iter().collect();
        let mut known: BTreeSet<String> = BTreeSet::new();
        known.extend(strategies.keys().cloned());
        known.extend(defaults.keys().cloned());
        known.extend(day_targets.keys().cloned());
        known.extend(self.store.projects()?.into_iter().filter_map(|(_, d)| d));
        known.extend(self.store.session_domains()?);

        // Per domain: (focus session's start, id) -> its units that count today.
        let mut groups: BTreeMap<Option<String>, BTreeMap<(Ts, Id), u32>> = BTreeMap::new();
        let (units, focus, pauses) = self.units_and_owners(day.start, now.min(end))?;
        let min = self.min_unit_secs()?;
        for u in units.iter().filter(|u| !u.is_running() && u.started_at >= day.start && u.started_at < end) {
            if let Some(o) = counted_owner(u, &focus, &pauses, now, min) {
                *groups.entry(o.domain.clone()).or_default().entry((o.started_at, o.id)).or_default() += 1;
            }
        }
        let mut none_active = false;
        if let Some(a) = self.store.active_focus()? {
            none_active |= a.domain.is_none();
            groups.entry(a.domain.clone()).or_default().entry((a.started_at, a.id)).or_default();
        }
        none_active |= self.store.active_background()?.iter().any(|b| b.domain.is_none());
        let mut background: BTreeMap<Option<String>, u32> = BTreeMap::new();
        for s in self.store.results_between(day.start, end)? {
            *background.entry(s.domain).or_default() += 1;
        }
        let last: BTreeMap<Option<String>, Ts> = self.store.last_counts(min)?.into_iter().collect();
        let row = |domain: Option<String>| -> DomainDay {
            let sessions: Vec<u32> = groups.get(&domain).map(|g| g.values().copied().collect()).unwrap_or_default();
            let strategy = domain.as_ref().map(|d| strategies.get(d).copied().unwrap_or_default());
            let target = match (&domain, strategy) {
                (Some(d), Some(Strategy::Daily)) => day_targets.get(d).or_else(|| defaults.get(d)).copied(),
                _ => None,
            };
            let last_day = last.get(&domain).map(|t| Day::of(self.clock(), *t, h).date);
            DomainDay {
                done: sessions.iter().sum(),
                sessions,
                background: background.get(&domain).copied().unwrap_or(0),
                strategy,
                target,
                last_day,
                domain,
            }
        };
        let mut rows: Vec<DomainDay> = known.into_iter().map(|d| row(Some(d))).collect();
        if none_active || groups.get(&None).is_some_and(|g| g.values().any(|n| *n > 0)) || background.contains_key(&None) {
            rows.push(row(None));
        }
        Ok(rows)
    }

    pub fn status(&self) -> Result<StatusView> {
        Ok(StatusView {
            focus: self.focus()?,
            background: self.background()?,
            today: self.today_by_domain()?,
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
            "parent": s.parent,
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

    /// @status/status-json, @status/status-focus, @status/status-session, @status/status-today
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
        let today: Vec<Value> = st
            .today
            .iter()
            .map(|d| {
                json!({
                    "domain": d.domain,
                    "strategy": d.strategy.map(Strategy::name),
                    "done": d.done,
                    "sessions": d.sessions,
                    "background": d.background,
                    "target": d.target,
                    "last_day": d.last_day.map(|d| d.format("%Y-%m-%d").to_string()),
                })
            })
            .collect();
        let awaiting: Vec<Value> = st.awaiting_result.iter().map(|s| json!({"id": s.id, "goal": s.goal})).collect();
        Ok(json!({
            "focus": focus,
            "background": background,
            "today": today,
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
            let (mut units, mut secs) = (0, 0);
            if s.kind == Kind::Focus {
                let (us, focus, pauses) = self.units_and_owners(s.started_at, until)?;
                let min = self.min_unit_secs()?;
                for u in us.iter().filter(|u| !u.is_running()) {
                    secs += u.within(&s, &pauses, now);
                    units += usize::from(counted_owner(u, &focus, &pauses, now, min).is_some_and(|o| o.id == s.id));
                }
            }
            out.push(json!({
                "id": s.id,
                "kind": s.kind.name(),
                "parent": s.parent,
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
        let now = self.now();
        // Per project: the project, its seconds, its background units and its tasks; no project last.
        let mut by: BTreeMap<Key, (Option<String>, i64, u32, Tasks)> = BTreeMap::new();
        let (units, focus, pauses) = self.units_and_owners(start, end)?;
        for u in units.iter().filter(|u| !u.is_running() && u.started_at >= start && u.started_at < end) {
            let own = owner(u, &focus, &pauses, now).map(|o| o.id);
            for s in &focus {
                let len = u.within(s, &pauses, now);
                if len == 0 && own != Some(s.id) {
                    continue;
                }
                let p = by.entry(key(&s.project)).or_insert_with(|| (s.project.clone(), 0, 0, BTreeMap::new()));
                p.1 += len;
                p.3.entry(key(&s.task)).or_insert_with(|| (s.task.clone(), 0, 0)).1 += len;
            }
        }
        for s in self.store.results_between(start, end)? {
            let p = by.entry(key(&s.project)).or_insert_with(|| (s.project.clone(), 0, 0, BTreeMap::new()));
            p.2 += 1;
            p.3.entry(key(&s.task)).or_insert_with(|| (s.task.clone(), 0, 0)).2 += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: Id, start: Ts, end: Option<Ts>) -> Session {
        Session {
            id,
            kind: Kind::Focus,
            parent: None,
            domain: None,
            project: None,
            task: None,
            folder: None,
            branch: None,
            agent_session: None,
            goal: String::new(),
            result: None,
            result_at: None,
            cancelled: false,
            started_at: start,
            ended_at: end,
        }
    }

    fn u(start: Ts, end: Option<Ts>) -> Unit {
        Unit { id: 1, started_at: start, ended_at: end, ..Default::default() }
    }

    #[test]
    fn a_unit_is_owned_by_the_session_it_ran_longest_in_the_later_on_a_tie() {
        let focus = [s(1, 0, Some(100)), s(2, 100, Some(300)), s(3, 300, None)];
        assert_eq!(owner(&u(50, Some(120)), &focus, &[], 1000).map(|o| o.id), Some(1));
        assert_eq!(owner(&u(80, Some(130)), &focus, &[], 1000).map(|o| o.id), Some(2));
        assert_eq!(owner(&u(50, Some(150)), &focus, &[], 1000).map(|o| o.id), Some(2), "50 and 50: the later");
        assert_eq!(owner(&u(290, None), &focus, &[], 400).map(|o| o.id), Some(3), "running: to the present");
        assert_eq!(owner(&u(100, Some(100)), &focus, &[], 1000).map(|o| o.id), Some(2), "no length: the later it touches");
        assert_eq!(u(50, Some(150)).within(&focus[0], &[], 1000), 50);
        assert_eq!(u(290, None).within(&focus[2], &[], 400), 100);
    }

    fn p(start: Ts, end: Option<Ts>) -> Pause {
        Pause { id: 1, started_at: start, ended_at: end }
    }

    #[test]
    fn a_pause_is_no_moment_of_the_unit() {
        // Paused from 60 to 90, and again from 130 to the present.
        let pauses = [p(60, Some(90)), p(130, None)];
        assert_eq!(u(0, None).length(&pauses, 150), 150 - 30 - 20);
        assert_eq!(u(0, Some(120)).length(&pauses, 150), 90);
        assert_eq!(paused_within(&pauses, 70, 140, 150), 20 + 10);
        // 60 of the unit's moments in session 1 (0..80 less 60..80), 30 in session 2 (80..120 less 80..90).
        let focus = [s(1, 0, Some(80)), s(2, 80, None)];
        assert_eq!(u(0, Some(120)).within(&focus[0], &pauses, 150), 60);
        assert_eq!(u(0, Some(120)).within(&focus[1], &pauses, 150), 30);
        assert_eq!(owner(&u(0, Some(120)), &focus, &pauses, 150).map(|o| o.id), Some(1));
        // Paused from 10 to 70 instead: 20 in session 1 against 40 in session 2.
        assert_eq!(owner(&u(0, Some(120)), &focus, &[p(10, Some(70))], 150).map(|o| o.id), Some(2));
    }

    #[test]
    fn agent_template_keys() {
        assert_eq!(keys::template("agent.claude.open"), Some(("claude", true)));
        assert_eq!(keys::template("agent.my.kind.resume"), Some(("my.kind", false)));
        assert_eq!(keys::template("agent..open"), None);
        assert_eq!(keys::template("agent.claude.other"), None);
        assert_eq!(keys::template("agent"), None);
    }
}
