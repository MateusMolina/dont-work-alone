//! What every command does (spec/*.medl). Frontends parse and print; this decides.

use crate::model::*;
use crate::store::{Claim, Extended, Store};
use crate::time::{rfc3339, Clock, Day, Ts};
use crate::{Error, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Setting keys (`dwa config set <key> <value>`).
pub mod keys {
    /// Minutes a work unit is meant to last (@session/due-length).
    pub const DUE_LENGTH: &str = "due-length";
    /// Minutes a pause is meant to last (@session/pause-length).
    pub const PAUSE_LENGTH: &str = "pause-length";
    /// Hour (0-23) at which a day starts.
    pub const DAY_START: &str = "day-start";
    /// End of the quiet span (internal, set by `dwa quiet`).
    pub const QUIET_UNTIL: &str = "quiet-until";
    pub const USER: &[&str] = &[DUE_LENGTH, PAUSE_LENGTH, DAY_START];

    /// @dwa/setting-defaults
    pub fn default_of(key: &str) -> Option<&'static str> {
        match key {
            DUE_LENGTH => Some("45"),
            PAUSE_LENGTH => Some("10"),
            DAY_START => Some("4"),
            _ => None,
        }
    }
}

/// What `dwa start` is given.
#[derive(Clone, Debug, Default)]
pub struct StartArgs {
    pub goal: Option<String>,
    pub expectation: Option<String>,
    pub project: Option<String>,
    pub task: Option<String>,
}

/// The running unit as the status shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitView {
    pub unit: Unit,
    pub length: i64,
    /// Seconds it is meant to last: the due length plus its extension.
    pub meant: i64,
    /// @session/due: its length is at least the due length plus its extension.
    pub due: bool,
    /// Seconds by which its length exceeds the due length plus its extension (0 when not due).
    pub due_for: i64,
}

/// The active session's pause (@session/pause): after its latest ended unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PauseView {
    /// The unit it follows; its `pause_extension` is the pause's extension.
    pub after: Unit,
    pub length: i64,
    /// Seconds it is meant to last: the pause length plus its extension.
    pub meant: i64,
    /// @session/over: its length is at least the pause length plus its extension.
    pub over: bool,
    /// Seconds by which its length exceeds the pause length plus its extension (0 when not over).
    pub over_for: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveView {
    pub session: WorkSession,
    pub units: usize,
    pub running: Option<UnitView>,
    /// `None` while a unit runs.
    pub pause: Option<PauseView>,
}

/// A domain's current day (@status/status-today); `domain: None` is no domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainDay {
    pub domain: Option<String>,
    /// `None` for no domain.
    pub strategy: Option<Strategy>,
    /// Ended units that count for the current day.
    pub done: u32,
    /// Per session in the domain with such a unit, or active, in the order they started:
    /// how many of its units count.
    pub sessions: Vec<u32>,
    pub target: Option<u32>,
    /// The day of the latest unit that counts in it.
    pub last_day: Option<NaiveDate>,
}

/// Everything `dwa status` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    pub active: Option<ActiveView>,
    pub today: Vec<DomainDay>,
    pub awaiting_result: Option<WorkSession>,
    pub quiet_until: Option<Ts>,
}

pub struct Service<S: Store> {
    store: S,
    clock: Box<dyn Clock>,
}

/// Sorts `None` last: (is none, value).
type Key = (bool, String);
/// Per task: the task and its seconds.
type Tasks = BTreeMap<Key, (Option<String>, i64)>;

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.trim().is_empty())
}

fn minutes(secs: i64) -> i64 {
    secs.max(0) / 60
}

impl<S: Store> Service<S> {
    pub fn new(store: S, clock: Box<dyn Clock>) -> Self {
        Service { store, clock }
    }

    pub fn now(&self) -> Ts {
        self.clock.now()
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    // --- settings -----------------------------------------------------------------------

    pub fn setting(&self, key: &str) -> Result<String> {
        let default = keys::default_of(key).ok_or_else(|| Error::invalid(format!("unknown setting '{key}' (one of: {})", keys::USER.join(", "))))?;
        Ok(self.store.setting(key)?.unwrap_or_else(|| default.to_string()))
    }

    /// Sets a setting, or with `None` goes back to its default (@dwa/setting-set).
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        keys::default_of(key).ok_or_else(|| Error::invalid(format!("unknown setting '{key}' (one of: {})", keys::USER.join(", "))))?;
        if let Some(v) = value {
            let n: u32 = v.trim().parse().map_err(|_| Error::invalid(format!("{key} must be a whole number, not '{v}'")))?;
            match key {
                keys::DUE_LENGTH | keys::PAUSE_LENGTH if n == 0 => return Err(Error::invalid(format!("{key} must be at least 1 minute"))),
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

    fn pause_minutes(&self) -> Result<i64> {
        Ok(i64::from(self.setting(keys::PAUSE_LENGTH)?.parse::<u32>().unwrap_or(10)))
    }

    fn day_start(&self) -> Result<u32> {
        Ok(self.setting(keys::DAY_START)?.parse::<u32>().unwrap_or(4).min(23))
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

    /// @session/start, @session/start-expectation, @session/start-one, @project/start-task;
    /// in its project's domain (@domain/session-domain, in the store). The project is decided
    /// by the caller (@project/start-project).
    pub fn start(&self, a: StartArgs) -> Result<WorkSession> {
        let goal = nonempty(a.goal).ok_or_else(|| Error::invalid("a work session needs a goal (--goal)"))?;
        let expectation = nonempty(a.expectation).ok_or_else(|| Error::invalid("a work session needs an expectation (--expect)"))?;
        let new = NewSession {
            project: nonempty(a.project),
            task: nonempty(a.task),
            goal,
            expectation,
        };
        match self.store.start_session(&new, self.now())? {
            Claim::Done(s) => Ok(s),
            Claim::Busy(s) => Err(Error::invalid(format!("a work session is active: {}", s.goal))),
            Claim::Idle => unreachable!("starting a session needs no active one"),
        }
    }

    /// @session/unit-start, @session/unit-one
    pub fn start_unit(&self) -> Result<Unit> {
        match self.store.start_unit(self.now())? {
            Claim::Done(u) => Ok(u),
            Claim::Busy(s) => Err(Error::invalid(format!("a work unit is running in: {}", s.goal))),
            Claim::Idle => Err(Error::invalid("no work session is active (dwa start)")),
        }
    }

    /// @session/unit-stop
    pub fn stop_unit(&self) -> Result<Unit> {
        self.store.end_unit(self.now())?.ok_or_else(|| Error::invalid("no work unit is running"))
    }

    /// @session/end, @session/end-result
    pub fn end(&self, result: Option<String>) -> Result<WorkSession> {
        let result = nonempty(result);
        self.store.end_session(self.now(), result.as_deref())?.ok_or_else(|| Error::invalid("no work session is active"))
    }

    /// @session/result-later
    pub fn add_result(&self, result: &str) -> Result<WorkSession> {
        if result.trim().is_empty() {
            return Err(Error::invalid("the result is empty"));
        }
        self.store.add_result(result)?.ok_or_else(|| Error::invalid("no ended work session is awaiting a result"))
    }

    /// @session/extend, @session/extend-fail: what was extended and its extension now.
    pub fn extend(&self, minutes: &str) -> Result<Extended> {
        let m: i64 = minutes
            .trim()
            .parse::<i32>()
            .map_err(|_| Error::invalid(format!("extend takes a whole number of minutes, not '{minutes}'")))?
            .into();
        match self.store.extend(m, self.due_minutes()?, self.pause_minutes()?)? {
            Extended::Idle => Err(Error::invalid("no work session is active")),
            Extended::TooShort => Err(Error::invalid("that would leave less than a minute")),
            done => Ok(done),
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
    /// the active session of the project moves with it (@domain/session-domain-switch).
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
        let n: u32 = target.trim().parse().map_err(|_| Error::invalid(format!("a target is a whole number of work units, not '{target}'")))?;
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

    /// @alert/quiet-silent: the running unit whose pause just fell due, if dwa should alert
    /// now. Marks it alerted, so one pane alerts once, whichever pane asks first. While quiet
    /// nothing is marked, so the alert comes once the quiet span ends.
    pub fn take_due_alert(&self) -> Result<Option<(WorkSession, UnitView)>> {
        if self.quiet_until()?.is_some() {
            return Ok(None);
        }
        let Some(active) = self.active()? else { return Ok(None) };
        let Some(r) = active.running else { return Ok(None) };
        if r.due && self.store.mark_alerted(r.unit.id)? {
            return Ok(Some((active.session, r)));
        }
        Ok(None)
    }

    // --- views ----------------------------------------------------------------------------

    pub fn active(&self) -> Result<Option<ActiveView>> {
        let Some(session) = self.store.active_session()? else { return Ok(None) };
        let units = self.store.units(session.id)?;
        let now = self.now();
        let (due, pause) = (self.due_minutes()?, self.pause_minutes()?);
        let running = units.iter().find(|u| u.is_running()).map(|u| {
            let length = u.length(now);
            let meant = (due + u.extension) * 60;
            UnitView { unit: *u, length, meant, due: length >= meant, due_for: (length - meant).max(0) }
        });
        let pause = if running.is_some() {
            None
        } else {
            units.iter().filter_map(|u| u.ended_at.map(|e| (e, u.id, *u))).max_by_key(|(e, id, _)| (*e, *id)).map(|(ended, _, u)| {
                let length = (now - ended).max(0);
                let meant = (pause + u.pause_extension) * 60;
                PauseView { after: u, length, meant, over: length >= meant, over_for: (length - meant).max(0) }
            })
        };
        Ok(Some(ActiveView { session, units: units.len(), running, pause }))
    }

    /// @status/status-today: every known domain (@domain/known-domain), by name, then no
    /// domain when a unit counts there today or the active session is there. A unit counts
    /// once it has ended, for the day it started on (@domain/unit-count).
    pub fn today_by_domain(&self) -> Result<Vec<DomainDay>> {
        let h = self.day_start()?;
        let day = self.today()?;
        let key = day.key();
        let strategies: BTreeMap<String, Strategy> = self.store.strategies()?.into_iter().collect();
        let defaults: BTreeMap<String, u32> = self.store.targets()?.into_iter().collect();
        let day_targets: BTreeMap<String, u32> = self.store.day_targets(&key)?.into_iter().collect();
        let mut known: BTreeSet<String> = BTreeSet::new();
        known.extend(strategies.keys().cloned());
        known.extend(defaults.keys().cloned());
        known.extend(day_targets.keys().cloned());
        known.extend(self.store.projects()?.into_iter().filter_map(|(_, d)| d));
        known.extend(self.store.session_domains()?);

        // Per domain: (session id, its start) -> units that count today.
        let mut groups: BTreeMap<Option<String>, BTreeMap<(Ts, Id), u32>> = BTreeMap::new();
        for (u, s) in self.store.units_started(day.start, day.end(self.clock(), h))? {
            if u.is_running() {
                continue;
            }
            *groups.entry(s.domain.clone()).or_default().entry((s.started_at, s.id)).or_default() += 1;
        }
        let active = self.store.active_session()?;
        if let Some(a) = &active {
            groups.entry(a.domain.clone()).or_default().entry((a.started_at, a.id)).or_default();
        }
        let last: BTreeMap<Option<String>, Ts> = self.store.last_units()?.into_iter().collect();
        let row = |domain: Option<String>| -> DomainDay {
            let sessions: Vec<u32> = groups.get(&domain).map(|g| g.values().copied().collect()).unwrap_or_default();
            let strategy = domain.as_ref().map(|d| strategies.get(d).copied().unwrap_or_default());
            let target = match (&domain, strategy) {
                (Some(d), Some(Strategy::Daily)) => day_targets.get(d).or_else(|| defaults.get(d)).copied(),
                _ => None,
            };
            let last_day = last.get(&domain).map(|t| Day::of(self.clock(), *t, h).date);
            DomainDay { done: sessions.iter().sum(), sessions, strategy, target, last_day, domain }
        };
        let mut rows: Vec<DomainDay> = known.into_iter().map(|d| row(Some(d))).collect();
        if groups.contains_key(&None) {
            rows.push(row(None));
        }
        Ok(rows)
    }

    pub fn status(&self) -> Result<StatusView> {
        Ok(StatusView {
            active: self.active()?,
            today: self.today_by_domain()?,
            awaiting_result: self.store.awaiting_result()?,
            quiet_until: self.quiet_until()?,
        })
    }

    /// @status/status-json, @status/status-active
    pub fn status_json(&self) -> Result<Value> {
        let st = self.status()?;
        let active = st.active.as_ref().map(|a| {
            let unit = a.running.map(|r| {
                json!({"minutes": minutes(r.length), "extension": r.unit.extension, "due": r.due, "due_minutes": minutes(r.due_for)})
            });
            let pause = a.pause.map(|p| {
                json!({"minutes": minutes(p.length), "extension": p.after.pause_extension, "over": p.over, "over_minutes": minutes(p.over_for)})
            });
            json!({
                "goal": a.session.goal,
                "expectation": a.session.expectation,
                "domain": a.session.domain,
                "project": a.session.project,
                "task": a.session.task,
                "units": a.units,
                "unit": unit,
                "pause": pause,
            })
        });
        let today: Vec<Value> = st
            .today
            .iter()
            .map(|d| {
                json!({
                    "domain": d.domain,
                    "strategy": d.strategy.map(Strategy::name),
                    "done": d.done,
                    "sessions": d.sessions,
                    "target": d.target,
                    "last_day": d.last_day.map(|d| d.format("%Y-%m-%d").to_string()),
                })
            })
            .collect();
        Ok(json!({
            "active": active,
            "today": today,
            "awaiting_result": st.awaiting_result.map(|s| s.goal),
            "quiet_until": st.quiet_until.map(|t| rfc3339(self.clock(), t)),
        }))
    }

    /// @report/sessions-list
    pub fn sessions_json(&self, from: &str, to: &str) -> Result<Value> {
        let (start, end) = self.day_range(from, to)?;
        let mut out = Vec::new();
        for s in self.store.sessions_started(start, end)? {
            let units = self.store.units(s.id)?;
            let secs: i64 = units.iter().filter(|u| !u.is_running()).map(|u| u.length(0)).sum();
            out.push(json!({
                "start": rfc3339(self.clock(), s.started_at),
                "domain": s.domain,
                "project": s.project,
                "task": s.task,
                "goal": s.goal,
                "expectation": s.expectation,
                "result": s.result,
                "units": units.len(),
                "minutes": minutes(secs),
            }));
        }
        Ok(Value::Array(out))
    }

    /// @report/time-report
    pub fn time_json(&self, from: &str, to: &str) -> Result<Value> {
        let (start, end) = self.day_range(from, to)?;
        // Per project: the project, its seconds and its tasks; no project last.
        let mut by: BTreeMap<Key, (Option<String>, i64, Tasks)> = BTreeMap::new();
        let key = |o: &Option<String>| -> Key { (o.is_none(), o.clone().unwrap_or_default()) };
        for (u, s) in self.store.units_started(start, end)? {
            if u.is_running() {
                continue;
            }
            let len = u.length(0);
            let p = by.entry(key(&s.project)).or_insert_with(|| (s.project.clone(), 0, BTreeMap::new()));
            p.1 += len;
            p.2.entry(key(&s.task)).or_insert_with(|| (s.task.clone(), 0)).1 += len;
        }
        let out: Vec<Value> = by
            .into_values()
            .map(|(project, secs, tasks)| {
                let tasks: Vec<Value> = tasks.into_values().map(|(task, secs)| json!({"task": task, "minutes": minutes(secs)})).collect();
                json!({"project": project, "minutes": minutes(secs), "tasks": tasks})
            })
            .collect();
        Ok(Value::Array(out))
    }
}
