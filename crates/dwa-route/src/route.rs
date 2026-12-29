//! Routing (spec/route.medl): who does a task that an agent, its orchestrator, gives away, and
//! the runs that record it. Which models make a tier, and what is left of each pool, come from
//! the frontend.
//!
//! A run is one task, with all the subagents started for it: a swarm is one run, and its
//! orchestrator judges what came back, not each subagent that helped. A run that failed for
//! another reason than its work, such as a quota that ran out, has no outcome. The kinds are few
//! and the same in every repository, so that each gathers enough runs to learn from.
//!
//! `dwa run` starts every subagent that has a route. One that the person let through without a
//! route is recorded too, as `UNROUTED`: dwa hears of it from the hooks of its program.

use crate::{Clock, Ending, Error, Result, Run, RunAgent, RunStore, Ts};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};

/// A subagent whose program has not said for this long that it ended is taken to have.
pub const LOST: Ts = 3 * 60 * 60;

const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

fn random_id() -> String {
    let mut n = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let mut out = String::new();
    for _ in 0..8 {
        out.push(LETTERS[(n % 32) as usize] as char);
        n /= 32;
    }
    out
}

/// What may be true of a task, each with what it means: the answer is the first that is.
pub const ANSWERS: [(&str, &str); 7] = [
    ("person", "the person asked for an agent to talk to, or the work needs what they think as it goes, such as a mock or a plan"),
    ("meaning", "it carries the person's meaning, such as their decisions or the wording of a specification"),
    ("small", "what it needs is in your context and the change is a few edits"),
    ("warm", "an agent that already read the material still answers (with --run <id>, its run)"),
    ("judgment", "it needs a design choice, an unknown cause found, or many parts held at once"),
    ("mechanical", "it is finding, collecting or a rote edit, checked at a glance"),
    ("settled", "anything else"),
];

/// What sort of work a task is, each with what it means.
pub const KINDS: [(&str, &str); 7] = [
    ("build", "make something new"),
    ("fix", "put right what is wrong"),
    ("refactor", "change the form and not what it does"),
    ("review", "judge what another made"),
    ("write", "text for people"),
    ("research", "find or work out an answer"),
    ("run", "carry out and report"),
];

/// Taken as it was, taken after small fixes, or done again because it was not good enough.
pub const OUTCOMES: [&str; 3] = ["ok", "fixed", "redone"];

/// The levels of model, from low to high.
pub const TIERS: [&str; 3] = ["haiku", "sonnet", "opus"];

/// In place of an answer, that of a run without a route, and the kind of such a one.
pub const UNROUTED: &str = "unrouted";
const OTHER: &str = "other";

/// How long a route holds, since it was made or a subagent was last started for it.
const HOLDS: Ts = 15 * 60;
/// Percentage points by which that of a preferred program may have less left than another and still be taken,
/// and the least a pool should have left.
const CLOSE: f64 = 10.0;
const LEAST: f64 = 15.0;
/// What is left of a pool when it is not known.
pub const UNKNOWN: f64 = 50.0;

/// A model of a tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runner {
    /// The name of a provider.
    pub program: String,
    pub model: String,
    pub pool: String,
}

/// The process of a `dwa run`. The start it records is named after it, so that one that was killed,
/// and could not say so, is noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: i64,
    /// Tells it from a later one with the same number.
    pub started: i64,
}

impl Process {
    fn start(self) -> String {
        format!("run-{}-{}-{}", self.pid, self.started, random_id())
    }

    /// The one that recorded the start `start`; `None` for a start that no `dwa run` made.
    pub fn of(start: &str) -> Option<Process> {
        let mut parts = start.strip_prefix("run-")?.split('-');
        Some(Process { pid: parts.next()?.parse().ok()?, started: parts.next()?.parse().ok()? })
    }
}

/// A run just recorded, and what goes with it.
#[derive(Clone, Debug)]
pub struct Routed {
    pub run: Run,
    /// The tier of the answer, before what earlier runs made of it.
    pub usual: usize,
    /// Runs of the same orchestrator that came back without an outcome; each is listed once.
    pub unjudged: Vec<Run>,
}

/// A run and the subagents started for it.
pub struct RunView {
    pub run: Run,
    pub agents: Vec<RunAgent>,
}

impl RunView {
    /// Those started for it that did their work or still do; not one that failed, nor the one of an
    /// earlier run that it can go on with.
    fn own(&self) -> impl Iterator<Item = &RunAgent> {
        self.agents.iter().filter(|a| !a.continued || a.ended_at.is_some())
    }

    /// Whether every subagent started for it has done its work.
    pub fn finished(&self) -> bool {
        self.own().next().is_some() && self.own().all(|a| a.ended_at.is_some())
    }

    pub fn outcome(&self) -> Option<&str> {
        let mechanical = self.run.answer == "mechanical" && self.finished();
        self.run.outcome.as_deref().or(mechanical.then_some("ok"))
    }

    pub fn tokens(&self) -> Option<i64> {
        if self.run.tokens.is_some() {
            return self.run.tokens;
        }
        let known = self.agents.iter().any(|a| a.tokens.is_some()) && self.own().all(|a| a.tokens.is_some());
        known.then(|| self.agents.iter().filter_map(|a| a.tokens).sum())
    }

    fn minutes(&self) -> Option<i64> {
        if !self.finished() {
            return None;
        }
        let first = self.own().map(|a| a.started_at).min()?;
        let last = self.own().filter_map(|a| a.ended_at).max()?;
        Some((last - first).max(0) / 60)
    }

    /// The model its agents ran on, as last measured, or else the one it was routed to.
    pub fn model(&self) -> Option<&str> {
        let last = self.agents.iter().filter(|a| a.model.is_some()).max_by_key(|a| a.ended_at);
        last.and_then(|a| a.model.as_deref()).or(self.run.model.as_deref())
    }
}

fn one_of(given: &str, of: &[&str], what: &str) -> Result<String> {
    of.iter().find(|o| **o == given.trim()).map(|o| o.to_string()).ok_or_else(|| Error::invalid(format!("{what} is one of {}, not '{given}'", of.join(", "))))
}

/// `names` with what each means, one a line.
pub fn meanings(names: &[(&str, &str)]) -> String {
    names.iter().map(|(n, what)| format!("  {n:<10}  {what}\n")).collect()
}

/// Both as given, or a list of those there are.
pub fn answer_and_kind(answer: Option<&str>, kind: Option<&str>) -> Result<(String, String)> {
    let find = |given: Option<&str>, among: &[(&str, &str)]| among.iter().find(|(n, _)| given.map(str::trim) == Some(n)).map(|(n, _)| n.to_string());
    let answer = find(answer, &ANSWERS)
        .ok_or_else(|| Error::invalid(format!("dwa route <answer> --kind <kind>, <answer> the first of these that is true of the task:\n{}", meanings(&ANSWERS))))?;
    // An agent for the person is no run, and has no kind.
    if answer == "person" {
        return Ok((answer, String::new()));
    }
    let kind = find(kind, &KINDS)
        .ok_or_else(|| Error::invalid(format!("dwa route {answer} --kind <kind>, <kind> what sort of work it is:\n{}", meanings(&KINDS))))?;
    Ok((answer, kind))
}

fn usual_tier(answer: &str) -> usize {
    match answer {
        "judgment" => 2,
        "mechanical" => 0,
        _ => 1,
    }
}

/// The tier of `answer`, moved by the outcomes, oldest first, of the runs of
/// the same kind of task and answer.
pub fn tier<'a>(answer: &str, outcomes: impl IntoIterator<Item = &'a str>) -> usize {
    let usual = usual_tier(answer);
    let (low, high) = (usual.saturating_sub(1), (usual + 1).min(TIERS.len() - 1));
    let mut at = usual;
    let mut since: Vec<&str> = Vec::new();
    for o in outcomes {
        since.push(o);
        let redone = since.iter().rev().take(5).filter(|o| **o == "redone").count();
        let ok = since.iter().rev().take_while(|o| **o == "ok").count();
        let to = if redone >= 2 || at < usual && redone >= 1 {
            (at + 1).min(high)
        } else if ok >= 10 {
            at.saturating_sub(1).max(low)
        } else {
            at
        };
        if to != at {
            at = to;
            since.clear();
        }
    }
    at
}

/// The runner whose pool has the most left, or one of a preferred program that has little less;
/// `left` gives the percentage left of a pool.
pub fn pick<'a>(runners: &'a [Runner], left: &dyn Fn(&str) -> f64) -> Option<&'a Runner> {
    let has = |r: &&Runner| left(&r.pool);
    let enough: Vec<&Runner> = runners.iter().filter(|r| has(r) >= LEAST).collect();
    let among = if enough.is_empty() { runners.iter().collect() } else { enough };
    let most = among.iter().map(has).fold(f64::MIN, f64::max);
    let preferred = |r: &Runner| dwa_provider::named(&r.program).is_some_and(|p| p.preferred());
    let near = among.iter().filter(|r| preferred(r) && has(r) >= most - CLOSE).max_by(|a, b| has(a).total_cmp(&has(b)));
    near.or_else(|| among.iter().find(|r| has(r) >= most)).copied()
}

pub struct Router<S, C> {
    store: S,
    clock: C,
}

impl<S: RunStore, C: Clock> Router<S, C> {
    pub fn new(store: S, clock: C) -> Self {
        Router { store, clock }
    }

    fn now(&self) -> Ts {
        self.clock.now()
    }

    /// Every run with its agents, in the order they were routed.
    pub fn runs(&self) -> Result<Vec<RunView>> {
        let mut by: BTreeMap<String, Vec<RunAgent>> = BTreeMap::new();
        for a in self.store.run_agents()? {
            by.entry(a.run.clone()).or_default().push(a);
        }
        Ok(self.store.runs()?.into_iter().map(|run| RunView { agents: by.remove(&run.id).unwrap_or_default(), run }).collect())
    }

    pub fn run_of(&self, id: &str) -> Result<Run> {
        self.store.runs()?.into_iter().find(|r| r.id == id.trim()).ok_or_else(|| Error::invalid(format!("no run has the id '{id}' (dwa runs --json lists them)")))
    }

    /// Records `run` for the orchestrator `agent`, with an id of its own.
    fn routed(&self, mut run: Run, agent: Option<&str>) -> Result<Routed> {
        run.by = agent.map(str::to_string);
        let runs = self.runs()?;
        while run.id.is_empty() || runs.iter().any(|r| r.run.id == run.id) {
            run.id = random_id();
        }
        let asks = |v: &RunView| {
            let r = &v.run;
            r.by == run.by && r.outcome.is_none() && !["mechanical", UNROUTED].contains(&r.answer.as_str()) && !r.asked && v.finished()
        };
        let unjudged: Vec<Run> = runs.into_iter().filter(asks).map(|v| v.run).collect();
        for r in &unjudged {
            self.store.put_run(&Run { asked: true, ..r.clone() })?;
        }
        self.store.put_run(&run)?;
        Ok(Routed { usual: usual_tier(&run.answer), run, unjudged })
    }

    /// `dwa route` for a task given away: `tiers` holds the runners of each tier, low to high.
    pub fn route(&self, answer: &str, kind: &str, agent: Option<&str>, tiers: &[Vec<Runner>; 3], left: &dyn Fn(&str) -> f64) -> Result<Routed> {
        self.store.atomically(|| {
            let runs = self.runs()?;
            let alike = runs.iter().filter(|v| v.run.kind == kind && v.run.answer == answer);
            let tier = tier(answer, alike.filter_map(RunView::outcome));
            let r = pick(&tiers[tier], left).ok_or_else(|| Error::invalid(format!("the models file names no runner of the tier {}", TIERS[tier])))?;
            let run = Run {
                at: self.now(),
                kind: kind.into(),
                answer: answer.into(),
                tier: TIERS[tier].into(),
                model: Some(r.model.clone()),
                runner: r.program.clone(),
                pool: Some(r.pool.clone()),
                ..Run::default()
            };
            self.routed(run, agent)
        })
    }

    /// `dwa route warm`: the subagent of the run `id` goes on, the last one if it had several;
    /// `None` when too little is left of the pool.
    pub fn route_warm(&self, id: &str, kind: &str, agent: Option<&str>, left: &dyn Fn(&str) -> f64) -> Result<Option<Routed>> {
        let old = self.run_of(id)?;
        let last = self.store.run_agents()?.into_iter().rfind(|a| a.run == old.id && a.agent.is_some() && Process::of(&a.start).is_some());
        let Some(last) = last else {
            return Err(Error::invalid(format!("no conversation of run {} can go on: route the task again, with another answer than warm", old.id)));
        };
        if old.pool.as_deref().map_or(UNKNOWN, left) < LEAST {
            return Ok(None);
        }
        self.store.atomically(|| {
            let run = Run { id: String::new(), at: self.now(), kind: kind.into(), answer: "warm".into(), tokens: None, outcome: None, asked: false, ..old.clone() };
            let new = self.routed(run, agent)?;
            let id = format!("{}:{}", new.run.id, last.start);
            self.store.put_run_agent(&RunAgent { id, run: new.run.id.clone(), started_at: new.run.at, ended_at: None, tokens: None, continued: true, ..last })?;
            Ok(Some(new))
        })
    }

    /// The conversation that the run `id` goes on with, if it is a warm one.
    pub fn conversation(&self, id: &str) -> Result<Option<String>> {
        Ok(self.store.run_agents()?.into_iter().rfind(|a| a.run == id && a.continued && a.id != a.start).and_then(|a| a.agent))
    }

    /// `dwa run`, the process `by`, starts a subagent for the run `id`, if its route still holds:
    /// the run, and the start, to be ended with `over`.
    pub fn begin(&self, id: &str, by: Process) -> Result<(Run, String)> {
        self.store.atomically(|| {
            let run = self.run_of(id)?;
            let last = self.store.run_agents()?.iter().filter(|a| a.run == run.id).map(|a| a.started_at).fold(run.at, Ts::max);
            if self.now() - last > HOLDS {
                return Err(Error::invalid(format!("the route of run {} is too old: route the task again", run.id)));
            }
            let start = by.start();
            self.store.put_run_agent(&RunAgent { id: start.clone(), run: run.id.clone(), start: start.clone(), started_at: self.now(), ..RunAgent::default() })?;
            Ok((run, start))
        })
    }

    /// The subagent of the start `start` has the conversation `conversation`: said as it starts, so
    /// that it can go on also when nothing says how it ended.
    pub fn talks(&self, start: &str, conversation: &str) -> Result<()> {
        self.store.atomically(|| {
            let Some(a) = self.store.run_agents()?.into_iter().find(|a| a.id == start) else { return Ok(()) };
            self.store.put_run_agent(&RunAgent { agent: Some(conversation.into()), ..a })
        })
    }

    /// The subagent of the start `start` ended.
    pub fn over(&self, start: &str, end: Ending) -> Result<()> {
        self.store.atomically(|| {
            let all = self.store.run_agents()?;
            let Some(a) = all.iter().find(|a| a.id == start).cloned() else { return Ok(()) };
            let same = |b: &&RunAgent| b.id != start && b.agent.is_some() && b.agent == end.conversation;
            let earlier: i64 = if end.whole { all.iter().filter(same).filter_map(|b| b.tokens).sum() } else { 0 };
            let model = self.run_of(&a.run)?.model;
            let tokens = end.tokens.map(|t| (t - earlier).max(0));
            self.store.put_run_agent(&RunAgent { agent: end.conversation.clone(), model, tokens, ended_at: (!end.failed).then(|| self.now()), continued: end.failed, ..a })
        })
    }

    /// A run without a route, which the person let through, for the agent `by`.
    pub fn unrouted(&self, by: Option<&str>, program: &str, model: Option<&str>) -> Result<Run> {
        let run = Run {
            at: self.now(),
            kind: OTHER.into(),
            answer: UNROUTED.into(),
            tier: "-".into(),
            model: model.map(str::to_string),
            runner: program.into(),
            ..Run::default()
        };
        Ok(self.routed(run, by)?.run)
    }

    fn subagent(&self, id: &str) -> Result<Option<RunAgent>> {
        Ok(self.store.run_agents()?.into_iter().rfind(|a| a.agent.as_deref() == Some(id) && Process::of(&a.start).is_none()))
    }

    /// `program` itself started the subagent `id` for the agent `by`, or has it go on. Said again of
    /// one at work, it only reads.
    pub fn subagent_started(&self, by: &str, program: &str, id: &str) -> Result<()> {
        if self.subagent(id)?.is_some_and(|a| a.ended_at.is_none()) {
            return Ok(());
        }
        self.store.atomically(|| {
            let a = match self.subagent(id)? {
                Some(a) => a,
                None => RunAgent { id: id.into(), run: self.unrouted(Some(by), program, None)?.id, start: id.into(), agent: Some(id.into()), ..RunAgent::default() },
            };
            self.store.put_run_agent(&RunAgent { started_at: self.now(), ended_at: None, ..a })
        })
    }

    /// The subagent `id` that its program started has finished, with what it used, all told.
    pub fn subagent_ended(&self, id: &str, model: Option<String>, tokens: Option<i64>) -> Result<()> {
        self.store.atomically(|| {
            let Some(a) = self.subagent(id)? else { return Ok(()) };
            self.store.put_run_agent(&RunAgent { model: model.or(a.model.clone()), tokens: tokens.or(a.tokens), ended_at: Some(self.now()), ..a })
        })
    }

    /// The program of the agent `by` runs no subagent any more: those that it did not say ended,
    /// such as when the person stopped them, have.
    pub fn no_subagents(&self, by: &str) -> Result<()> {
        let left = |a: &RunAgent| a.ended_at.is_none() && !a.continued && a.agent.is_some() && Process::of(&a.start).is_none();
        if !self.store.run_agents_at_work(self.now() - LOST)?.iter().any(left) {
            return Ok(());
        }
        self.store.atomically(|| {
            for v in self.runs()?.into_iter().filter(|v| v.run.by.as_deref() == Some(by)) {
                for a in v.agents.into_iter().filter(left) {
                    self.store.put_run_agent(&RunAgent { ended_at: Some(self.now()), ..a })?;
                }
            }
            Ok(())
        })
    }

    /// `dwa outcome`
    pub fn set_outcome(&self, id: &str, outcome: &str) -> Result<Run> {
        let outcome = one_of(outcome, &OUTCOMES, "an outcome")?;
        self.store.atomically(|| {
            let run = Run { outcome: Some(outcome), ..self.run_of(id)? };
            self.store.put_run(&run)?;
            Ok(run)
        })
    }

    /// `dwa runs --json`
    pub fn runs_json(&self) -> Result<Value> {
        let one = |v: &RunView| {
            json!({
                "id": v.run.id,
                "at": self.clock.rfc3339(v.run.at),
                "by": v.run.by,
                "kind": v.run.kind,
                "answer": v.run.answer,
                "tier": v.run.tier,
                "model": v.model(),
                "runner": v.run.runner,
                "agents": v.own().count(),
                "tokens": v.tokens(),
                "minutes": v.minutes(),
                "outcome": v.run.outcome,
            })
        };
        Ok(self.runs()?.iter().map(one).collect())
    }

    /// `dwa runs`, for people: a line for each kind of task and tier.
    pub fn runs_summary(&self) -> Result<Vec<String>> {
        let mut by: BTreeMap<(usize, usize), Vec<RunView>> = BTreeMap::new();
        for v in self.runs()? {
            let kind = KINDS.iter().position(|(k, _)| *k == v.run.kind).unwrap_or(KINDS.len());
            let tier = TIERS.iter().position(|t| *t == v.run.tier).unwrap_or(TIERS.len());
            by.entry((kind, tier)).or_default().push(v);
        }
        let plural = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let line = |vs: &Vec<RunView>| {
            let agents = vs.iter().map(|v| v.own().count()).sum();
            let known: Vec<i64> = vs.iter().filter_map(RunView::tokens).collect();
            let tokens = match known.len() {
                0 => "tokens not known".to_string(),
                n => format!("{}k tokens{}", known.iter().sum::<i64>() / 1000, if n < vs.len() { format!(" in {n} of them") } else { String::new() }),
            };
            let of = |o: Option<&str>| vs.iter().filter(|v| v.run.outcome.as_deref() == o).count();
            let mut came: Vec<String> = OUTCOMES.iter().map(|o| (of(Some(o)), *o)).filter(|(n, _)| *n > 0).map(|(n, o)| format!("{n} {o}")).collect();
            if of(None) > 0 {
                came.push(format!("{} without an outcome", of(None)));
            }
            format!("{:<8}  {:<6}  {}, {}, {tokens}: {}", vs[0].run.kind, vs[0].run.tier, plural(vs.len(), "run"), plural(agents, "agent"), came.join(", "))
        };
        Ok(by.values().map(line).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(answer: &str, outcomes: &[(&str, usize)]) -> &'static str {
        TIERS[tier(answer, outcomes.iter().flat_map(|(o, n)| std::iter::repeat_n(*o, *n)))]
    }

    #[test]
    fn a_tier_moves_on_what_came_of_earlier_runs() {
        assert_eq!([after("judgment", &[]), after("settled", &[]), after("mechanical", &[])], ["opus", "sonnet", "haiku"]);
        // Up after two redone among the last five.
        assert_eq!(after("settled", &[("redone", 1), ("ok", 3), ("redone", 1)]), "opus");
        assert_eq!(after("settled", &[("redone", 1), ("ok", 4), ("redone", 1)]), "sonnet");
        // Down after ten ok in a row, and up again at the first redone.
        assert_eq!(after("settled", &[("ok", 9)]), "sonnet");
        assert_eq!(after("settled", &[("ok", 9), ("fixed", 1), ("ok", 9)]), "sonnet");
        assert_eq!(after("settled", &[("ok", 10)]), "haiku");
        assert_eq!(after("settled", &[("ok", 10), ("fixed", 1), ("redone", 1)]), "sonnet");
        // Counted anew from each move.
        assert_eq!(after("settled", &[("ok", 10), ("redone", 2)]), "sonnet");
        assert_eq!(after("settled", &[("ok", 10), ("redone", 3)]), "opus");
        assert_eq!(after("settled", &[("redone", 2), ("ok", 10)]), "sonnet");
        assert_eq!(after("settled", &[("redone", 2), ("ok", 20)]), "haiku");
        // Never more than one from its own.
        assert_eq!(after("settled", &[("redone", 9)]), "opus");
        assert_eq!(after("judgment", &[("redone", 9)]), "opus");
        assert_eq!(after("judgment", &[("ok", 40)]), "sonnet");
        assert_eq!(after("mechanical", &[("ok", 40)]), "haiku");
        assert_eq!(after("mechanical", &[("redone", 9)]), "sonnet");
    }

    #[test]
    fn a_runner_is_chosen_by_what_is_left() {
        let r = |program: &str, pool: &str| Runner { program: program.into(), model: pool.into(), pool: pool.into() };
        let runners = [r("claude", "claude"), r("agy", "agy-claude"), r("agy", "agy-gemini")];
        let picked = |claude: f64, a: f64, g: f64| {
            let left = |p: &str| match p {
                "claude" => claude,
                "agy-claude" => a,
                _ => g,
            };
            pick(&runners, &left).unwrap().pool.clone()
        };
        assert_eq!(picked(50.0, 60.0, 55.0), "claude", "ten points less");
        assert_eq!(picked(50.0, 60.1, 55.0), "agy-claude");
        assert_eq!(picked(15.0, 15.0, 25.0), "claude");
        assert_eq!(picked(14.9, 15.0, 16.0), "agy-gemini", "less than 15% left");
        assert_eq!(picked(4.0, 0.0, 14.0), "claude", "all of them have less");
        assert_eq!(picked(3.0, 0.0, 14.0), "agy-gemini");
        assert!(pick(&[], &|_| 50.0).is_none());
    }

    #[test]
    fn a_start_names_the_process_that_made_it() {
        let p = Process { pid: 41, started: 1_798_000_000 };
        assert_eq!(Process::of(&p.start()), Some(p));
        assert_ne!(p.start(), p.start());
        assert!(Process::of("toolu_01").is_none() && Process::of("run-x-1").is_none());
    }
}
