//! Routing (r-route, r-runs): who does a task that an agent, its orchestrator, gives away, and
//! the runs that record it. Which models make a tier, and what is left of each pool, come from
//! the frontend.
//!
//! A run is one task, with all the agents started or continued for it: a swarm is one run, and
//! its orchestrator judges what came back, not each agent that helped. A run that failed for
//! another reason than its work, such as a quota that ran out, has no outcome. The kinds are few
//! and the same in every repository, so that each gathers enough runs to learn from.

use crate::model::{Run, RunAgent};
use crate::service::{random_id, Service};
use crate::store::Store;
use crate::time::{rfc3339, Ts};
use crate::{Error, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What may be true of a task, each with what it means: the answer is the first that is.
pub const ANSWERS: [(&str, &str); 6] = [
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

/// The program that runs a model: the Agent tool of Claude Code, or `agy`.
pub const AGENT: &str = "agent";
pub const AGY: &str = "agy";

/// How long a route holds, since it was made or an agent was last started for it.
const HOLDS: Ts = 15 * 60;
/// Percentage points by which a pool may have less left than another and still be taken for its
/// Agent tool, and the least a pool should have left.
const CLOSE: f64 = 10.0;
const LEAST: f64 = 15.0;
/// What is left of a pool when it is not known.
pub const UNKNOWN: f64 = 50.0;

/// A model of a tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runner {
    /// `AGENT` or `AGY`.
    pub program: String,
    pub model: String,
    pub pool: String,
}

/// What an agent start asks for as its model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Model(String),
    /// None is named.
    None,
    /// Whichever: a fork, a conversation that goes on with its own, or one not known here.
    Any,
}

/// One agent about to start: a call of the Agent tool of Claude Code, or a shell command that
/// runs `agy` with a prompt.
#[derive(Clone, Debug)]
pub struct AgentStart {
    /// Names this start, and no other.
    pub id: String,
    pub program: &'static str,
    pub model: Asked,
    /// Its description, or its command, which may name a run.
    pub text: String,
    /// It continues a conversation, which needs no route.
    pub continues: bool,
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

/// A run and the agents started for it.
pub struct RunView {
    pub run: Run,
    pub agents: Vec<RunAgent>,
}

impl RunView {
    /// Whether everything started for it has finished. `agy` does not say when it has. Of the
    /// agents of an earlier run continued in this one, only those that went on count.
    pub fn finished(&self) -> bool {
        self.run.runner != AGY && self.agents.iter().any(|a| a.ended_at.is_some()) && self.agents.iter().all(|a| a.ended_at.is_some() || a.continued)
    }

    pub fn outcome(&self) -> Option<&str> {
        let mechanical = self.run.answer == "mechanical" && self.finished();
        self.run.outcome.as_deref().or(mechanical.then_some("ok"))
    }

    pub fn tokens(&self) -> Option<i64> {
        if self.run.tokens.is_some() {
            return self.run.tokens;
        }
        let known = self.agents.iter().any(|a| a.tokens.is_some()) && self.agents.iter().all(|a| a.tokens.is_some() || a.continued);
        known.then(|| self.agents.iter().filter_map(|a| a.tokens).sum())
    }

    fn minutes(&self) -> Option<i64> {
        if !self.finished() {
            return None;
        }
        let first = self.agents.iter().map(|a| a.started_at).min()?;
        let last = self.agents.iter().filter_map(|a| a.ended_at).max()?;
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

/// The runner whose pool has the most left, or one of the Agent tool that has little less;
/// `left` gives the percentage left of a pool.
pub fn pick<'a>(runners: &'a [Runner], left: &dyn Fn(&str) -> f64) -> Option<&'a Runner> {
    let has = |r: &&Runner| left(&r.pool);
    let enough: Vec<&Runner> = runners.iter().filter(|r| has(r) >= LEAST).collect();
    let among = if enough.is_empty() { runners.iter().collect() } else { enough };
    let most = among.iter().map(has).fold(f64::MIN, f64::max);
    let near = among.iter().filter(|r| r.program == AGENT && has(r) >= most - CLOSE).max_by(|a, b| has(a).total_cmp(&has(b)));
    near.or_else(|| among.iter().find(|r| has(r) >= most)).copied()
}

fn names(text: &str, id: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == id)
}

impl<S: Store> Service<S> {
    /// Every run with its agents, in the order they were routed.
    pub fn runs(&self) -> Result<Vec<RunView>> {
        let mut by: BTreeMap<String, Vec<RunAgent>> = BTreeMap::new();
        for a in self.store().run_agents()? {
            by.entry(a.run.clone()).or_default().push(a);
        }
        Ok(self.store().runs()?.into_iter().map(|run| RunView { agents: by.remove(&run.id).unwrap_or_default(), run }).collect())
    }

    pub fn run_of(&self, id: &str) -> Result<Run> {
        self.store().runs()?.into_iter().find(|r| r.id == id.trim()).ok_or_else(|| Error::invalid(format!("no run has the id '{id}' (dwa runs --json lists them)")))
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
            let back = v.finished() || r.runner == AGY && !v.agents.is_empty();
            r.by == run.by && r.outcome.is_none() && r.answer != "mechanical" && !r.asked && back
        };
        let unjudged: Vec<Run> = runs.into_iter().filter(asks).map(|v| v.run).collect();
        for r in &unjudged {
            self.store().put_run(&Run { asked: true, ..r.clone() })?;
        }
        self.store().put_run(&run)?;
        Ok(Routed { usual: usual_tier(&run.answer), run, unjudged })
    }

    /// `dwa route` for a task given away: `tiers` holds the runners of each tier, low to high.
    pub fn route(&self, answer: &str, kind: &str, agent: Option<&str>, tiers: &[Vec<Runner>; 3], left: &dyn Fn(&str) -> f64) -> Result<Routed> {
        self.store().atomically(|| {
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

    /// `dwa route warm`: the agent of the run `id` goes on; `None` when too little is left of the pool.
    pub fn route_warm(&self, id: &str, kind: &str, agent: Option<&str>, left: &dyn Fn(&str) -> f64) -> Result<Option<Routed>> {
        let old = self.run_of(id)?;
        if old.pool.as_deref().map_or(UNKNOWN, left) < LEAST {
            return Ok(None);
        }
        self.store().atomically(|| {
            let run = Run { id: String::new(), at: self.now(), kind: kind.into(), answer: "warm".into(), tokens: None, outcome: None, asked: false, ..old.clone() };
            let new = self.routed(run, agent)?;
            // An agent of the Agent tool goes on without a start; one of `agy` starts again.
            for a in self.store().run_agents()?.into_iter().filter(|a| a.run == old.id && old.runner != AGY) {
                let id = format!("{}:{}", new.run.id, a.start);
                self.store().put_run_agent(&RunAgent { id, run: new.run.id.clone(), started_at: new.run.at, ended_at: None, tokens: None, continued: true, ..a })?;
            }
            Ok(Some(new))
        })
    }

    /// Whether the agents about to start under `agent` may, and if so records
    /// them; `by` is the subagent that starts them, by
    /// its id and the start it came from. If not, the latest run that holds, if one does.
    pub fn admit(&self, agent: &str, by: Option<(&str, Option<&str>)>, starts: &[AgentStart]) -> Result<std::result::Result<(), Option<Run>>> {
        self.store().atomically(|| {
            let now = self.now();
            let runs = self.runs()?;
            let holds: Vec<&RunView> = runs
                .iter()
                .filter(|v| {
                    let last = v.agents.iter().map(|a| a.started_at).fold(v.run.at, Ts::max);
                    v.run.by.as_deref() == Some(agent) && now - last <= HOLDS
                })
                .collect();
            let of = by.and_then(|(id, start)| {
                let is = |a: &RunAgent| a.agent.as_deref() == Some(id) || start == Some(a.start.as_str());
                runs.iter().rfind(|v| v.agents.iter().any(is)).map(|v| v.run.id.as_str())
            });
            let mut records = Vec::new();
            for s in starts {
                let has = |v: &&&RunView| {
                    v.run.runner == s.program
                        && match &s.model {
                            Asked::Model(m) => v.run.model.as_ref() == Some(m),
                            Asked::None => false,
                            Asked::Any => true,
                        }
                };
                let through: Vec<&&RunView> = holds.iter().filter(has).collect();
                let named = through.iter().find(|v| names(&s.text, &v.run.id));
                let run = named.or_else(|| through.iter().find(|v| Some(v.run.id.as_str()) == of)).or(through.last());
                match run {
                    Some(v) => records.push(RunAgent { id: s.id.clone(), run: v.run.id.clone(), start: s.id.clone(), started_at: now, ..RunAgent::default() }),
                    None if s.continues => {}
                    None => return Ok(Err(holds.last().map(|v| v.run.clone()))),
                }
            }
            for r in &records {
                self.store().put_run_agent(r)?;
            }
            Ok(Ok(()))
        })
    }

    /// The agent `agent`, which the start `start` began, finished, with `tokens` in its
    /// transcript, all told: those counted with an earlier run it was started for are taken off.
    pub fn measure(&self, agent: &str, start: Option<&str>, model: Option<String>, tokens: Option<i64>) -> Result<()> {
        self.store().atomically(|| {
            let is = |a: &RunAgent| a.agent.as_deref() == Some(agent) || start == Some(a.start.as_str());
            let mut of: Vec<RunAgent> = self.runs()?.into_iter().flat_map(|v| v.agents).filter(is).collect();
            let Some(last) = of.pop() else { return Ok(()) };
            let earlier: i64 = of.iter().filter(|a| a.run != last.run).filter_map(|a| a.tokens).sum();
            let tokens = tokens.map(|t| (t - earlier).max(0)).or(last.tokens);
            self.store().put_run_agent(&RunAgent { agent: Some(agent.to_string()), model: model.or(last.model.clone()), tokens, ended_at: Some(self.now()), ..last })
        })
    }

    /// `dwa outcome`
    pub fn set_outcome(&self, id: &str, outcome: &str, tokens: Option<i64>) -> Result<Run> {
        let outcome = one_of(outcome, &OUTCOMES, "an outcome")?;
        self.store().atomically(|| {
            let run = self.run_of(id)?;
            if tokens.is_some() && run.runner != AGY {
                return Err(Error::invalid(format!("--tokens is for a run of agy: those of run {} are measured", run.id)));
            }
            let run = Run { outcome: Some(outcome), tokens: tokens.or(run.tokens), ..run };
            self.store().put_run(&run)?;
            Ok(run)
        })
    }

    /// `dwa runs --json`
    pub fn runs_json(&self) -> Result<Value> {
        let one = |v: &RunView| {
            json!({
                "id": v.run.id,
                "at": rfc3339(self.clock(), v.run.at),
                "by": v.run.by,
                "kind": v.run.kind,
                "answer": v.run.answer,
                "tier": v.run.tier,
                "model": v.model(),
                "runner": v.run.runner,
                "agents": v.agents.len(),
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
            let tier = TIERS.iter().position(|t| *t == v.run.tier).unwrap_or(0);
            by.entry((kind, tier)).or_default().push(v);
        }
        let plural = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let line = |vs: &Vec<RunView>| {
            let agents = vs.iter().map(|v| v.agents.len()).sum();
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
        let runners = [r(AGENT, "claude"), r(AGY, "agy-claude"), r(AGY, "agy-gemini")];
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
    fn an_id_is_named_as_a_word() {
        let id = random_id();
        assert!(id.len() == 8 && id != random_id());
        assert!(names(&format!("[{id}] fix it"), &id) && !names(&format!("x{id}"), &id));
    }
}
