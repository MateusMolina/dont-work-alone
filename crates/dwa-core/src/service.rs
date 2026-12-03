//! What every command does (spec/session.medl). Frontends parse and print; this decides.

use crate::model::*;
use crate::store::{Claim, Store};
use crate::time::{rfc3339, Clock, Day, Ts};
use crate::{Error, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Setting keys (`dwa config set <key> <value>`).
pub mod keys {
    /// Minutes of a work unit after which a pause is due.
    pub const DUE_LENGTH: &str = "due-length";
    /// Hour (0-23) at which a day starts.
    pub const DAY_START: &str = "day-start";
    /// End of the quiet span (internal, set by `dwa quiet`).
    pub const QUIET_UNTIL: &str = "quiet-until";
    pub const USER: &[&str] = &[DUE_LENGTH, DAY_START];

    pub fn default_of(key: &str) -> Option<&'static str> {
        match key {
            DUE_LENGTH => Some("45"),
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
    pub domain: Option<String>,
    pub project: Option<String>,
    pub task: Option<String>,
}

/// The running unit as the status shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitView {
    pub unit: Unit,
    pub length: i64,
    pub due: bool,
    /// Seconds since its length reached the due length (0 when not due).
    pub due_for: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveView {
    pub session: WorkSession,
    pub units: usize,
    pub running: Option<UnitView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainDay {
    pub domain: String,
    pub done: u32,
    pub target: Option<u32>,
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

    /// Sets a setting, or with `None` goes back to its default (@session/setting-set).
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        keys::default_of(key).ok_or_else(|| Error::invalid(format!("unknown setting '{key}' (one of: {})", keys::USER.join(", "))))?;
        if let Some(v) = value {
            let n: u32 = v.trim().parse().map_err(|_| Error::invalid(format!("{key} must be a whole number, not '{v}'")))?;
            match key {
                keys::DUE_LENGTH if n == 0 => return Err(Error::invalid("due-length must be at least 1 minute")),
                keys::DAY_START if n > 23 => return Err(Error::invalid("day-start must be an hour from 0 to 23")),
                _ => {}
            }
            return self.store.set_setting(key, Some(&n.to_string()));
        }
        self.store.set_setting(key, None)
    }

    fn due_secs(&self) -> Result<i64> {
        Ok(i64::from(self.setting(keys::DUE_LENGTH)?.parse::<u32>().unwrap_or(45)) * 60)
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

    /// @session/start, @session/start-expectation, @session/start-one, @session/start-domain,
    /// @session/start-task. The project is decided by the caller (@session/start-project).
    pub fn start(&self, a: StartArgs) -> Result<WorkSession> {
        let goal = nonempty(a.goal).ok_or_else(|| Error::invalid("a work session needs a goal (--goal)"))?;
        let expectation = nonempty(a.expectation).ok_or_else(|| Error::invalid("a work session needs an expectation (--expect)"))?;
        let new = NewSession {
            domain: nonempty(a.domain).unwrap_or_else(|| DEFAULT_DOMAIN.to_string()),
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

    /// @session/target-set
    pub fn set_target(&self, domain: &str, target: &str) -> Result<u32> {
        if domain.trim().is_empty() {
            return Err(Error::invalid("the domain is empty"));
        }
        let n: u32 = target.trim().parse().map_err(|_| Error::invalid(format!("a target is a whole number of work units, not '{target}'")))?;
        self.store.set_target(domain.trim(), n)?;
        Ok(n)
    }

    // --- quiet ----------------------------------------------------------------------------

    /// @session/quiet-set: quiet for `minutes` from now, or with `None` not quiet any more.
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

    /// @session/quiet-silent: the running unit whose pause just fell due, if dwa should alert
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
        let due = self.due_secs()?;
        let running = units.iter().find(|u| u.is_running()).map(|u| {
            let length = u.length(now);
            UnitView { unit: *u, length, due: length >= due, due_for: (length - due).max(0) }
        });
        Ok(Some(ActiveView { session, units: units.len(), running }))
    }

    /// @session/unit-count: per domain, the ended units that started today, with the targets.
    pub fn today_by_domain(&self) -> Result<Vec<DomainDay>> {
        let h = self.day_start()?;
        let day = self.today()?;
        let mut rows: BTreeMap<String, DomainDay> = BTreeMap::new();
        for (domain, target) in self.store.targets()? {
            rows.insert(domain.clone(), DomainDay { domain, done: 0, target: Some(target) });
        }
        for (u, s) in self.store.units_started(day.start, day.end(self.clock(), h))? {
            if u.is_running() {
                continue;
            }
            rows.entry(s.domain.clone()).or_insert_with(|| DomainDay { domain: s.domain.clone(), done: 0, target: None }).done += 1;
        }
        Ok(rows.into_values().collect())
    }

    pub fn status(&self) -> Result<StatusView> {
        Ok(StatusView {
            active: self.active()?,
            today: self.today_by_domain()?,
            awaiting_result: self.store.awaiting_result()?,
            quiet_until: self.quiet_until()?,
        })
    }

    /// @session/status-json
    pub fn status_json(&self) -> Result<Value> {
        let st = self.status()?;
        let active = st.active.as_ref().map(|a| {
            let unit = a.running.map(|r| json!({"minutes": minutes(r.length), "due": r.due, "due_minutes": minutes(r.due_for)}));
            json!({
                "goal": a.session.goal,
                "expectation": a.session.expectation,
                "domain": a.session.domain,
                "project": a.session.project,
                "task": a.session.task,
                "units": a.units,
                "unit": unit,
            })
        });
        let today: Vec<Value> = st.today.iter().map(|d| json!({"domain": d.domain, "done": d.done, "target": d.target})).collect();
        Ok(json!({
            "active": active,
            "today": today,
            "awaiting_result": st.awaiting_result.map(|s| s.goal),
            "quiet_until": st.quiet_until.map(|t| rfc3339(self.clock(), t)),
        }))
    }

    /// @session/sessions-list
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

    /// @session/time-report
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
