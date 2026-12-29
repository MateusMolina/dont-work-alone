//! The rules of the page (spec/dwa.medl) for the clock, the breaks, the day and the agents.
//! Those for the work agents give away are in `dwa_route`. Frontends draw; this decides.

use crate::model::*;
use crate::store::Store;
use crate::time::{rfc3339, Clock, Day, Ts};
use crate::timeline::{self, parts, within};
use crate::{Error, Result};
use dwa_route::{Ending, Process, Routed, Router, RunView, Runner, LOST};
use serde_json::{json, Value};
use std::hash::{BuildHasher, Hasher};

/// Setting keys (`dwa config set <key> <value>`).
pub mod keys {
    /// Minutes in a circle.
    pub const CIRCLE: &str = "circle-length";
    /// Minutes the break after a full circle is meant to last.
    pub const BREAK: &str = "break-length";
    /// Minutes without input after which the person is away.
    pub const AWAY: &str = "away-after";
    /// Hour (0-23) at which a day starts.
    pub const DAY_START: &str = "day-start";
    /// Full circles a day should have (set by `dwa target`).
    pub const TARGET: &str = "target";
    /// Whether the sidebar shows what git says of each window: `on` or `off`.
    pub const GIT: &str = "show-git";
    /// Whether a subagent needs a route: `on` or `off`.
    pub const ROUTE: &str = "route";
    pub const USER: &[&str] = &[CIRCLE, BREAK, AWAY, DAY_START, GIT, ROUTE];

    pub fn default_of(key: &str) -> Option<&'static str> {
        match key {
            CIRCLE => Some("45"),
            BREAK => Some("10"),
            AWAY => Some("5"),
            DAY_START => Some("4"),
            TARGET => Some("8"),
            GIT => Some("on"),
            ROUTE => Some("off"),
            _ => Some(dwa_provider::named(resume_kind(key)?)?.resume()),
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

/// How often a running stretch is written as seen. Each write goes out with the next sync.
const SEEN: i64 = 5 * 60;

/// Older ones that `dwa run` waits for are not looked for.
const LONGEST: i64 = 7 * 24 * 60 * 60;

/// How the id of a break begins that started because the person left a machine.
const LEFT: &str = "away-";

/// How the id of a break begins that the person started. The id says it, so that the format of
/// the state stays the same for every machine that syncs.
const OWN: &str = "own-";

/// What is typed in the first two seconds of a break still belongs to its start. Times are whole
/// seconds, so that it takes one more.
const GRACE: i64 = 3;

/// What the person looks at in tmux, and does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Looks {
    /// Of the window looked at last.
    pub home: Home,
    pub agent: Option<String>,
    /// When something was last done in tmux.
    pub typed: Ts,
    /// When there was last input on this machine, in whatever app.
    pub used: Ts,
    pub presence: Presence,
}

/// Whether the person is at this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Here,
    /// Away since then.
    Away(Ts),
    /// Here again, after the machine slept since then.
    Slept(Ts),
}

/// What an agent reports it does.
#[derive(Clone, Debug)]
pub struct Report<'a> {
    pub agent: &'a str,
    pub kind: &'a str,
    pub state: AgentState,
    /// Where it is, when this may open it; one that is not known otherwise stays unknown.
    pub open: Option<Opening>,
}

#[derive(Clone, Debug, Default)]
pub struct Opening {
    pub repository: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub machine: String,
}

/// Whether a full circle started the break: only then it is meant to last a while. Any other is
/// overdue from its start.
fn has_length(r: &Rest) -> bool {
    !r.id.starts_with(LEFT) && !r.id.starts_with(OWN)
}

/// The break that lasts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestView {
    pub id: String,
    /// Seconds since it started, and those it is meant to last: 0 unless a circle was full.
    pub length: i64,
    pub meant: i64,
}

impl RestView {
    pub fn overdue(&self) -> bool {
        self.length >= self.meant
    }
}

/// The seconds that the clock ran today for one home and one agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spent {
    pub home: Home,
    pub agent: Option<String>,
    pub secs: i64,
}

/// A subagent at work. One that a subagent started belongs to the agent at the top too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegate {
    /// The agent at the top.
    pub by: String,
    /// The `dwa run` that waits for it, which may have been killed. None for one that the program
    /// of the agent started itself.
    pub process: Option<Process>,
}

/// All that the sidebar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub spent: Vec<Spent>,
    /// What the clock runs for, when it runs, on whichever machine.
    pub running: Option<Stretch>,
    pub rest: Option<RestView>,
    /// The agents that are not closed, in the order they were opened.
    pub agents: Vec<Agent>,
    /// The subagents at work: only the frontend can say whether the process of each still runs.
    pub delegates: Vec<Delegate>,
    /// The seconds in a circle.
    pub full: i64,
    /// 0 is none.
    pub target: u32,
}

impl Status {
    /// Drops the subagents whose process is gone. An agent that is done while some still work is
    /// working (::subagents).
    pub fn settle(&mut self, runs: impl FnMut(Process) -> bool) {
        let mut runs = runs;
        self.delegates.retain(|d| d.process.is_none_or(&mut runs));
        for a in self.agents.iter_mut().filter(|a| a.state == AgentState::Done) {
            if self.delegates.iter().any(|d| d.by == a.id) {
                a.state = AgentState::Working;
            }
        }
    }

    /// How many subagents of `agent` work.
    pub fn subagents(&self, agent: &str) -> usize {
        self.delegates.iter().filter(|d| d.by == agent).count()
    }

    /// The seconds of the day.
    pub fn total(&self) -> i64 {
        self.spent.iter().map(|s| s.secs).sum()
    }

    /// The full circles of the day.
    pub fn count(&self) -> u32 {
        (self.total() / self.full) as u32
    }

    pub fn reached(&self) -> bool {
        self.target > 0 && self.count() >= self.target
    }

    pub fn in_home(&self, home: &Home) -> i64 {
        self.spent.iter().filter(|s| s.home == *home).map(|s| s.secs).sum()
    }
}

/// What a turn of the clock changes.
#[derive(Debug, PartialEq)]
enum Change {
    Put(Stretch),
    Remove(String),
    Rest(Rest),
}

pub struct Service<S: Store> {
    store: S,
    clock: Box<dyn Clock>,
}

/// Letters and digits that are not taken for one another.
const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// Eight of them, at random: machines that sync give no two records the same.
pub(crate) fn random_id() -> String {
    let mut n = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let mut out = String::new();
    for _ in 0..8 {
        out.push(LETTERS[(n % 32) as usize] as char);
        n /= 32;
    }
    out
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

    pub fn store(&self) -> &S {
        &self.store
    }

    // --- settings -----------------------------------------------------------------------

    fn unknown(key: &str) -> Error {
        Error::invalid(format!("unknown setting '{key}' (one of: {}, agent.<kind>.resume)", keys::USER.join(", ")))
    }

    /// A setting, or its default.
    pub fn setting(&self, key: &str) -> Result<String> {
        let kind = keys::resume_kind(key);
        if !keys::USER.contains(&key) && kind.is_none() {
            return Err(Self::unknown(key));
        }
        if let Some(v) = self.store.setting(key)? {
            return Ok(v);
        }
        keys::default_of(key).map(str::to_string).ok_or_else(|| {
            Error::invalid(format!("the agent kind '{}' has no resume command: dwa config set {key} <template>", kind.unwrap_or(key)))
        })
    }

    /// Sets a setting, or with `None` goes back to its default.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        let value = match value {
            _ if keys::resume_kind(key).is_some() => {
                if value.is_some_and(|v| v.trim().is_empty()) {
                    return Err(Error::invalid(format!("{key} can't be empty")));
                }
                value.map(str::to_string)
            }
            _ if !keys::USER.contains(&key) => return Err(Self::unknown(key)),
            Some(v) if [keys::GIT, keys::ROUTE].contains(&key) => match v.trim() {
                v @ ("on" | "off") => Some(v.to_string()),
                _ => return Err(Error::invalid(format!("{key} is on or off, not '{v}'"))),
            },
            Some(v) => {
                let n: u32 = v.trim().parse().map_err(|_| Error::invalid(format!("{key} must be a whole number, not '{v}'")))?;
                match key {
                    keys::CIRCLE | keys::BREAK | keys::AWAY if !(1..=24 * 60).contains(&n) => return Err(Error::invalid(format!("{key} must be from 1 minute to a day"))),
                    keys::DAY_START if n > 23 => return Err(Error::invalid("day-start must be an hour from 0 to 23")),
                    _ => {}
                }
                Some(n.to_string())
            }
            None => None,
        };
        self.store.atomically(|| self.store.set_setting(key, value.as_deref()))
    }

    fn number(&self, key: &str) -> Result<u32> {
        let v = self.store.setting(key)?;
        let default = keys::default_of(key).unwrap_or("0");
        Ok(v.and_then(|v| v.parse().ok()).unwrap_or_else(|| default.parse().unwrap_or(0)))
    }

    pub fn shows_git(&self) -> Result<bool> {
        Ok(self.store.setting(keys::GIT)?.as_deref() != Some("off"))
    }

    /// Whether a subagent that `dwa run` does not start is refused.
    pub fn routes(&self) -> Result<bool> {
        Ok(self.routing_chosen()? == Some(true))
    }

    /// The same as the person chose it, if they did.
    pub fn routing_chosen(&self) -> Result<Option<bool>> {
        Ok(self.store.setting(keys::ROUTE)?.map(|v| v == "on"))
    }

    /// The seconds without input after which the person is away.
    pub fn away_after(&self) -> Result<i64> {
        self.number(keys::AWAY).map(|m| i64::from(m.max(1)) * 60)
    }

    /// The seconds in a circle.
    pub(crate) fn full(&self) -> Result<i64> {
        self.number(keys::CIRCLE).map(|m| i64::from(m.max(1)) * 60)
    }

    pub(crate) fn day_start(&self) -> Result<u32> {
        self.number(keys::DAY_START).map(|h| h.min(23))
    }

    pub fn today(&self) -> Result<Day> {
        Ok(Day::of(self.clock(), self.now(), self.day_start()?))
    }

    /// The target of each day, or with `today` of this one alone; 0 is none.
    pub fn set_target(&self, target: &str, today: bool) -> Result<u32> {
        let n: u32 = target.trim().parse().map_err(|_| Error::invalid(format!("a target is a whole number of circles, not '{target}'")))?;
        self.store.atomically(|| {
            if today {
                self.store.set_day_target(&self.today()?.key(), n)
            } else {
                self.store.set_setting(keys::TARGET, Some(&n.to_string()))
            }
        })?;
        Ok(n)
    }

    // --- the clock ------------------------------------------------------------------------

    /// The break that lasts: the latest, unless it ended, the clock ran since, or another day
    /// began.
    fn rest(&self, today: &Day, stretches: &[Stretch]) -> Result<Option<Rest>> {
        let last = self.store.last_rest()?.filter(|r| r.ended_at.is_none() && r.started_at >= today.start);
        Ok(last.filter(|r| stretches.iter().all(|s| s.started_at < r.started_at)))
    }

    fn view(&self, r: &Rest) -> Result<RestView> {
        let meant = if has_length(r) { (i64::from(self.number(keys::BREAK)?) + r.extension) * 60 } else { 0 };
        Ok(RestView { id: r.id.clone(), length: (self.now() - r.started_at).max(0), meant })
    }

    /// The seconds the clock ran today until `until`.
    fn ran(&self, today: &Day, stretches: &[Stretch], until: Ts) -> i64 {
        parts(stretches, self.now()).iter().map(|(_, p)| within(p, today.start, until)).sum()
    }

    /// Brings the clock of the machine `machine` to what it should be by what the person `looks`
    /// at; without tmux there is nothing to look at. Whether anything changed. It is called about
    /// every second, and writes only what changes.
    pub fn turn(&self, machine: &str, looks: Option<&Looks>) -> Result<bool> {
        if self.changes(machine, looks)?.is_empty() {
            return Ok(false);
        }
        self.store.atomically(|| {
            let changes = self.changes(machine, looks)?;
            for c in &changes {
                match c {
                    Change::Put(s) => self.store.put_stretch(s)?,
                    Change::Remove(id) => self.store.remove_stretch(id)?,
                    Change::Rest(r) => self.store.put_rest(r)?,
                }
            }
            Ok(!changes.is_empty())
        })
    }

    fn changes(&self, machine: &str, looks: Option<&Looks>) -> Result<Vec<Change>> {
        let (now, today) = (self.now(), self.today()?);
        let stretches = self.store.stretches_since(today.start)?;
        let mut out = Vec::new();
        let own: Vec<&Stretch> = stretches.iter().filter(|s| s.machine == machine && s.ended_at.is_none()).collect();
        let running = own.last().copied();
        let end = |s: &Stretch, at: Ts| {
            // One that no process kept up, as after a crash, did not run on until now.
            let at = at.min(s.seen_at + SEEN);
            if at > s.started_at { Change::Put(Stretch { ended_at: Some(at), ..s.clone() }) } else { Change::Remove(s.id.clone()) }
        };
        let end_all = |at: Ts| own.iter().map(|s| end(s, at)).collect::<Vec<_>>();

        // ::leave: without tmux nothing counts.
        let Some(looks) = looks else { return Ok(end_all(now)) };
        // ::away: who leaves this machine for another one, which has the clock since, has no break.
        let taken = |own: &Stretch| stretches.iter().any(|s| s.machine != machine && s.ended_at.is_none() && s.started_at >= own.started_at && timeline::end(s, now) == now);
        let left = match looks.presence {
            Presence::Away(since) => Some((since, true)),
            Presence::Slept(since) => running.map(|_| (since, false)),
            Presence::Here => None,
        };
        if let Some((since, away)) = left {
            // The machine was last seen up to some seconds before it slept: a key typed in them was
            // before the break, and does not end it.
            let since = if (since..since + GRACE).contains(&looks.typed) { looks.typed } else { since }.min(now);
            let starts = running.is_some_and(|s| !taken(s)) && since >= today.start && self.rest(&today, &stretches)?.is_none();
            if away || starts {
                out.extend(end_all(since));
                if starts {
                    let after = stretches.iter().map(|s| s.started_at + 1).max().unwrap_or(since);
                    out.push(Change::Rest(Rest { id: format!("{LEFT}{}", random_id()), started_at: since.max(after), ended_at: None, extension: 0 }));
                }
                return Ok(out);
            }
        }
        // ::break, ::break-end
        if let Some(r) = self.rest(&today, &stretches)? {
            // ::one-clock: the person left another machine and is at this one, which did not know.
            if r.id.starts_with(LEFT) && running.is_some() {
                return Ok(vec![Change::Rest(Rest { ended_at: Some(r.started_at), ..r })]);
            }
            out.extend(end_all(r.started_at));
            let view = self.view(&r)?;
            if !view.overdue() || looks.typed < r.started_at + view.meant.max(GRACE) {
                return Ok(out);
            }
            out.push(Change::Rest(Rest { ended_at: Some(now), ..r }));
            if !own.is_empty() {
                return Ok(out);
            }
        }
        // ::one-clock: another machine was used since this one was.
        let other = stretches.iter().rfind(|s| s.machine != machine && s.ended_at.is_none() && timeline::end(s, now) == now);
        if let Some(o) = other.filter(|o| looks.used <= o.started_at) {
            out.extend(end_all(o.started_at));
            return Ok(out);
        }
        let stale = |s: &Stretch| now - s.seen_at > SEEN + 60 || s.started_at < today.start;
        let same = |s: &Stretch| s.home == looks.home && s.agent == looks.agent;
        let goes_on = running.filter(|s| own.len() == 1 && !stale(s) && !matches!(looks.presence, Presence::Slept(_)));
        // ::circle: a full one starts a break, at the moment it was full.
        if goes_on.is_some() {
            let last = self.store.last_rest()?.map_or(today.start, |r| r.started_at.max(today.start));
            let (full, all) = (self.full()?, self.ran(&today, &stretches, now));
            let own = goes_on.map_or(0, |s| now - s.started_at);
            if all / full > self.ran(&today, &stretches, last) / full {
                // More is over when a sync brought time in.
                let over = Some(all % full).filter(|o| *o < own.min(60)).unwrap_or(0);
                out.extend(end_all(now - over));
                out.push(Change::Rest(Rest { id: random_id(), started_at: now - over, ended_at: None, extension: 0 }));
                return Ok(out);
            }
        }
        // Used again after another machine took the clock: a stretch that starts now takes it back.
        let overtaken = |s: &Stretch| other.is_some_and(|o| o.started_at >= s.started_at);
        match goes_on {
            // ::focus
            Some(s) if same(s) && !overtaken(s) => {
                if now - s.seen_at >= SEEN {
                    out.push(Change::Put(Stretch { seen_at: now, ..s.clone() }));
                }
                return Ok(out);
            }
            Some(_) => out.extend(end_all(now)),
            None => {
                // Asleep, or into another day.
                let at = if let Presence::Slept(since) = looks.presence { since.min(now) } else { now };
                out.extend(own.iter().map(|s| end(s, if s.started_at < today.start { at.min(today.start) } else { at })));
            }
        }
        // ::start: something was done in tmux on this day.
        if looks.typed >= today.start {
            out.push(Change::Put(Stretch {
                id: random_id(),
                machine: machine.into(),
                home: looks.home.clone(),
                agent: looks.agent.clone(),
                started_at: now,
                ended_at: None,
                seen_at: now,
            }));
        }
        Ok(out)
    }

    /// Starts a break, or ends the one that lasts: the clock then goes on with the next `turn`.
    pub fn space(&self, machine: &str) -> Result<()> {
        self.store.atomically(|| {
            let (now, today) = (self.now(), self.today()?);
            let stretches = self.store.stretches_since(today.start)?;
            if let Some(r) = self.rest(&today, &stretches)? {
                return self.store.put_rest(&Rest { ended_at: Some(now), ..r });
            }
            for s in stretches.iter().filter(|s| s.machine == machine && s.ended_at.is_none()) {
                self.store.put_stretch(&Stretch { ended_at: Some(timeline::end(s, now)), ..s.clone() })?;
            }
            // After whatever began in this very second, so that it lasts.
            let last = self.store.last_rest()?.map(|r| r.started_at).max(stretches.last().map(|s| s.started_at));
            let started_at = last.map_or(now, |t| now.max(t + 1));
            self.store.put_rest(&Rest { id: format!("{OWN}{}", random_id()), started_at, ended_at: None, extension: 0 })
        })
    }

    /// Ends the break `id`, unless something else did already.
    pub fn end_break(&self, id: &str) -> Result<()> {
        self.store.atomically(|| {
            let today = self.today()?;
            match self.rest(&today, &self.store.stretches_since(today.start)?)? {
                Some(r) if r.id == id => self.store.put_rest(&Rest { ended_at: Some(self.now()), ..r }),
                _ => Ok(()),
            }
        })
    }

    /// Gives the break that lasts `minutes` more, or fewer when negative.
    pub fn extend(&self, minutes: i64) -> Result<()> {
        self.store.atomically(|| {
            let today = self.today()?;
            let Some(r) = self.rest(&today, &self.store.stretches_since(today.start)?)? else { return Err(Error::invalid("there is no break")) };
            if !has_length(&r) {
                return Err(Error::invalid("only the break after a full circle has a length"));
            }
            let extension = r.extension + minutes;
            if i64::from(self.number(keys::BREAK)?) + extension < 1 {
                return Err(Error::invalid("that would leave less than a minute"));
            }
            self.store.put_rest(&Rest { extension, ..r })
        })
    }

    /// The state of all; `Status::settle` has yet to be told which processes run.
    pub fn status(&self) -> Result<Status> {
        let (now, today) = (self.now(), self.today()?);
        let stretches = self.store.stretches_since(today.start)?;
        let mut spent: Vec<Spent> = Vec::new();
        for (s, parts) in parts(&stretches, now) {
            let secs = within(&parts, today.start, now);
            match spent.iter_mut().find(|t| t.home == s.home && t.agent == s.agent) {
                Some(t) => t.secs += secs,
                None => spent.push(Spent { home: s.home.clone(), agent: s.agent.clone(), secs }),
            }
        }
        spent.retain(|s| s.secs > 0);
        let rest = self.rest(&today, &stretches)?.map(|r| self.view(&r)).transpose()?;
        let runs = |s: &&Stretch| s.started_at >= today.start && s.ended_at.is_none() && timeline::end(s, now) == now;
        Ok(Status {
            spent,
            running: stretches.iter().rfind(runs).filter(|_| rest.is_none()).cloned(),
            rest,
            delegates: self.delegates()?,
            agents: self.store.open_agents()?,
            full: self.full()?,
            target: self.store.day_target(&today.key())?.map_or_else(|| self.number(keys::TARGET), Ok)?,
        })
    }

    pub fn runs(&self) -> Result<Vec<RunView>> {
        Ok(self.router().runs()?)
    }

    pub fn run_of(&self, id: &str) -> Result<Run> {
        Ok(self.router().run_of(id)?)
    }

    pub fn route(&self, answer: &str, kind: &str, agent: Option<&str>, tiers: &[Vec<Runner>; 3], left: &dyn Fn(&str) -> f64) -> Result<Routed> {
        Ok(self.router().route(answer, kind, agent, tiers, left)?)
    }

    pub fn route_warm(&self, id: &str, kind: &str, agent: Option<&str>, left: &dyn Fn(&str) -> f64) -> Result<Option<Routed>> {
        Ok(self.router().route_warm(id, kind, agent, left)?)
    }

    pub fn conversation(&self, id: &str) -> Result<Option<String>> {
        Ok(self.router().conversation(id)?)
    }

    pub fn begin(&self, id: &str, by: Process) -> Result<(Run, String)> {
        Ok(self.router().begin(id, by)?)
    }

    pub fn talks(&self, start: &str, conversation: &str) -> Result<()> {
        Ok(self.router().talks(start, conversation)?)
    }

    pub fn over(&self, start: &str, end: Ending) -> Result<()> {
        Ok(self.router().over(start, end)?)
    }

    pub fn unrouted(&self, by: Option<&str>, program: &str, model: Option<&str>) -> Result<Run> {
        Ok(self.router().unrouted(by, program, model)?)
    }

    pub fn subagent_started(&self, by: &str, program: &str, id: &str) -> Result<()> {
        Ok(self.router().subagent_started(by, program, id)?)
    }

    pub fn subagent_ended(&self, id: &str, model: Option<String>, tokens: Option<i64>) -> Result<()> {
        Ok(self.router().subagent_ended(id, model, tokens)?)
    }

    pub fn no_subagents(&self, by: &str) -> Result<()> {
        Ok(self.router().no_subagents(by)?)
    }

    pub fn set_outcome(&self, id: &str, outcome: &str) -> Result<Run> {
        Ok(self.router().set_outcome(id, outcome)?)
    }

    pub fn runs_json(&self) -> Result<Value> {
        Ok(self.router().runs_json()?)
    }

    pub fn runs_summary(&self) -> Result<Vec<String>> {
        Ok(self.router().runs_summary()?)
    }

    pub fn router(&self) -> Router<impl dwa_route::RunStore + '_, impl dwa_route::Clock + '_> {
        Router::new(StoreRuns(&self.store), CoreClock(&*self.clock))
    }

    /// Of the agents that are open on this machine.
    fn delegates(&self) -> Result<Vec<Delegate>> {
        let now = self.now();
        let at_work = |a: &RunAgent| match Process::of(&a.start) {
            Some(_) => !a.continued,
            None => a.agent.is_some() && !a.continued && a.started_at > now - LOST,
        };
        let open: Vec<_> = self.store.run_agents_at_work(now - LONGEST)?.into_iter().filter(at_work).collect();
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let (runs, agents) = (self.store.runs()?, self.store.open_agents()?);
        let of = |a: &RunAgent| {
            let by = runs.iter().find(|r| r.id == a.run)?.by.clone()?;
            agents.iter().any(|o| o.id == by).then(|| Delegate { by, process: Process::of(&a.start) })
        };
        Ok(open.iter().filter_map(of).collect())
    }

    /// For status lines and scripts.
    pub fn status_json(&self, st: &Status) -> Result<Value> {
        let agents: Vec<Value> = st
            .agents
            .iter()
            .map(|a| {
                json!({"id": a.id, "kind": a.kind, "state": a.state.name(), "seconds": (self.now() - a.since).max(0),
                       "repository": a.repository, "folder": a.folder, "branch": a.branch, "machine": a.machine,
                       "subagents": st.subagents(&a.id)})
            })
            .collect();
        Ok(json!({
            "clock": {"seconds": st.total() % st.full, "of": st.full, "running": st.running.is_some()},
            "break": st.rest.as_ref().map(|r| json!({"seconds": r.length, "of": r.meant, "overdue": r.overdue()})),
            "day": {"seconds": st.total(), "circles": st.count(), "target": st.target},
            "agents": agents,
        }))
    }

    // --- agents ---------------------------------------------------------------------------

    pub fn agent(&self, id: &str) -> Result<Option<Agent>> {
        self.store.agent(id)
    }

    /// An agent says what it does. A report that changes nothing only reads.
    pub fn report(&self, r: Report) -> Result<()> {
        if r.agent.trim().is_empty() {
            return Err(Error::invalid("which agent? (--id)"));
        }
        if self.store.agent(r.agent)?.is_some_and(|a| a.state == r.state) {
            return Ok(());
        }
        self.store.atomically(|| {
            let now = self.now();
            let known = self.store.agent(r.agent)?;
            let agent = match (known, r.open) {
                (Some(a), _) if a.state == r.state => return Ok(()),
                // What an agent that was closed still says is late, unless it opens again.
                (Some(a), None) if a.state == AgentState::Closed => return Ok(()),
                (Some(a), Some(o)) if a.state == AgentState::Closed => {
                    Agent { state: r.state, since: now, opened_at: now, machine: o.machine, repository: o.repository, folder: o.folder, branch: o.branch, ..a }
                }
                (Some(a), _) => Agent { state: r.state, since: now, ..a },
                (None, Some(o)) if r.state != AgentState::Closed => Agent {
                    id: r.agent.into(),
                    kind: r.kind.into(),
                    repository: o.repository,
                    folder: o.folder,
                    branch: o.branch,
                    machine: o.machine,
                    state: r.state,
                    since: now,
                    opened_at: now,
                },
                (None, _) => return Ok(()),
            };
            self.store.put_agent(&agent)
        })
    }

    /// The conversation `old` was cleared, and goes on as `new`.
    pub fn cleared(&self, old: &str, new: &str) -> Result<()> {
        self.store.atomically(|| match (self.store.agent(old)?, self.store.agent(new)?) {
            (Some(_), None) => self.store.rename_agent(old, new),
            _ => Ok(()),
        })
    }

    pub fn programs(&self) -> Result<Vec<Program>> {
        self.store.programs()
    }

    pub fn put_program(&self, p: &Program) -> Result<()> {
        self.store.put_program(p)
    }

    /// The program `p` ended, or went on to another conversation, at `at`.
    pub fn program_ended(&self, p: &Program, at: Ts) -> Result<()> {
        self.store.atomically(|| {
            if let Some(a) = self.store.agent(&p.agent)?.filter(|a| a.state != AgentState::Closed) {
                self.store.put_agent(&Agent { state: AgentState::Closed, since: at.max(a.since).min(self.now()), ..a })?;
            }
            self.store.remove_program(&p.agent)
        })
    }
}

fn route_err(e: Error) -> dwa_route::Error {
    match e {
        Error::Invalid(s) => dwa_route::Error::Invalid(s),
        Error::Storage(s) => dwa_route::Error::Storage(s),
    }
}

struct StoreRuns<'a, S>(&'a S);

impl<S: Store> dwa_route::RunStore for StoreRuns<'_, S> {
    fn begin(&self) -> dwa_route::Result<()> {
        self.0.begin().map_err(route_err)
    }
    fn commit(&self) -> dwa_route::Result<()> {
        self.0.commit().map_err(route_err)
    }
    fn rollback(&self) -> dwa_route::Result<()> {
        self.0.rollback().map_err(route_err)
    }
    fn runs(&self) -> dwa_route::Result<Vec<Run>> {
        self.0.runs().map_err(route_err)
    }
    fn put_run(&self, r: &Run) -> dwa_route::Result<()> {
        self.0.put_run(r).map_err(route_err)
    }
    fn run_agents(&self) -> dwa_route::Result<Vec<RunAgent>> {
        self.0.run_agents().map_err(route_err)
    }
    fn run_agents_at_work(&self, since: Ts) -> dwa_route::Result<Vec<RunAgent>> {
        self.0.run_agents_at_work(since).map_err(route_err)
    }
    fn put_run_agent(&self, a: &RunAgent) -> dwa_route::Result<()> {
        self.0.put_run_agent(a).map_err(route_err)
    }
}

struct CoreClock<'a>(&'a dyn Clock);

impl dwa_route::Clock for CoreClock<'_> {
    fn now(&self) -> Ts {
        self.0.now()
    }
    fn rfc3339(&self, ts: Ts) -> String {
        rfc3339(self.0, ts)
    }
}
