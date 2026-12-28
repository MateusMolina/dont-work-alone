//! `dwa route` and what goes with it (::route): the models file, and what is left of each pool.

use crate::{cmd, paths, Svc};
use anyhow::{bail, Context, Result};
use dwa_core::route::{self, Routed, Runner, AGENT, AGY, UNKNOWN};
use dwa_core::time::rfc3339;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Names the file with what is left of the Claude plan, in this machine's config file.
pub const CLAUDE_STATUS_KEY: &str = "claude-status";
/// How old it may be, in seconds.
const STATUS_HOLDS: i64 = 30 * 60;
/// How long `agy` may take to say what is left, or which models it has.
const AGY_WAITS: Duration = Duration::from_secs(6);
/// Thousands of tokens to read above which another agent reads first.
const MUCH: u64 = 150;

// ------------------------------------------------------------------ the models file

const DEFAULT_MODELS: &str = include_str!("models.toml");

/// Which runners make a tier: the person's to edit, for models change every few months.
struct Models {
    /// Low to high.
    tiers: [Vec<Runner>; 3],
    unrouted: Vec<String>,
    free_types: Vec<String>,
}

fn models_file() -> Result<PathBuf> {
    Ok(paths::config_file()?.with_file_name("models.toml"))
}

/// The models file, written first when there is none.
fn models() -> Result<Models> {
    let file = models_file()?;
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::write(&file, DEFAULT_MODELS).with_context(|| format!("writing {}", file.display()))?;
            DEFAULT_MODELS.to_string()
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    parse_models(&text).with_context(|| format!("in {}", file.display()))
}

fn parse_models(text: &str) -> Result<Models> {
    let t: toml::Table = text.parse()?;
    let texts = |key: &str| -> Result<Vec<String>> {
        let Some(v) = t.get(key) else { return Ok(Vec::new()) };
        let list = v.as_array().with_context(|| format!("`{key}` is not a list"))?;
        list.iter().map(|v| v.as_str().map(str::to_string).with_context(|| format!("`{key}` holds something that is no text"))).collect()
    };
    let runners = |tier: &str| -> Result<Vec<Runner>> {
        let list = t.get(tier).and_then(|v| v.as_array()).with_context(|| format!("the tier `{tier}` has no list of runners"))?;
        let one = |v: &toml::Value| {
            let get = |k: &str| v.get(k).and_then(|v| v.as_str()).map(str::to_string).with_context(|| format!("a runner of `{tier}` has no `{k}`"));
            // A models file from before `dwa run` has "agent" for claude.
            let program = Some(get("runner")?).filter(|p| p != "agent").unwrap_or_else(|| AGENT.into());
            let r = Runner { program, model: get("model")?, pool: get("pool")? };
            if ![AGENT, AGY].contains(&r.program.as_str()) {
                bail!("the runner of {} is \"{AGENT}\" or \"{AGY}\", not \"{}\"", r.model, r.program);
            }
            if !POOLS.contains(&r.pool.as_str()) {
                bail!("the pool of {} is one of {}, not \"{}\"", r.model, POOLS.join(", "), r.pool);
            }
            Ok(r)
        };
        list.iter().map(one).collect()
    };
    let [low, middle, high] = route::TIERS;
    Ok(Models { tiers: [runners(low)?, runners(middle)?, runners(high)?], unrouted: texts("unrouted")?, free_types: texts("free-types")? })
}

/// Whether a subagent of Claude Code of this type only stands in for a tool. A models file that
/// cannot be read lets none through that the one dwa comes with does not.
pub fn needs_no_route(kind: &str) -> bool {
    models().or_else(|_| parse_models(DEFAULT_MODELS)).is_ok_and(|m| m.free_types.iter().any(|t| t == kind))
}

/// A model without its reasoning effort, which `agy` offers each with.
fn family(model: &str) -> &str {
    ["-low", "-medium", "-high", "-xhigh"].iter().find_map(|e| model.strip_suffix(e)).unwrap_or(model)
}

/// In what the models file differs from what `agy` offers, so that the person can bring it up to
/// date; nothing when `agy` does not say.
fn outdated(m: &Models) -> Vec<String> {
    let Answer::Said(out) = ask(AGY, &["models"], AGY_WAITS) else { return Vec::new() };
    let offered: BTreeSet<&str> = out.lines().filter_map(|l| l.split_once('\t')).map(|(m, _)| family(m.trim())).filter(|m| !m.is_empty() && !m.contains(' ')).collect();
    if offered.is_empty() {
        return Vec::new();
    }
    let routed = m.tiers.iter().flatten().filter(|r| r.program == AGY).map(|r| r.model.as_str());
    let named: BTreeSet<&str> = routed.chain(m.unrouted.iter().map(String::as_str)).map(family).collect();
    let new = offered.difference(&named).map(|m| format!("agy offers {m}, which it does not name"));
    new.chain(named.difference(&offered).map(|m| format!("agy no longer offers {m}"))).collect()
}

// ------------------------------------------------------------------ what is left

const POOLS: [&str; 3] = ["claude", "agy-claude", "agy-gemini"];

/// What is left of a pool.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Left {
    /// Percent, of its tighter window.
    Percent(f64),
    Unknown,
    /// The program that draws on it is not on this machine.
    Absent,
}

struct Quota(HashMap<&'static str, Left>);

impl Quota {
    fn of(&self, pool: &str) -> f64 {
        match self.0.get(pool) {
            Some(Left::Percent(p)) => *p,
            Some(Left::Absent) => 0.0,
            _ => UNKNOWN,
        }
    }
}

impl std::fmt::Display for Quota {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (i, pool) in POOLS.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            match self.0.get(pool) {
                Some(Left::Percent(p)) => write!(f, "{sep}{pool} {p:.0}%")?,
                Some(Left::Absent) => write!(f, "{sep}{pool} none (agy is not on this machine)")?,
                _ => write!(f, "{sep}{pool} not known (taken as {UNKNOWN:.0}%)")?,
            }
        }
        Ok(())
    }
}

pub enum Answer {
    Said(String),
    Nothing,
    Absent,
}

/// What `program` prints, if it does within `limit`.
pub fn ask(program: &str, args: &[&str], limit: Duration) -> Answer {
    let child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Answer::Absent,
        Err(_) => return Answer::Nothing,
    };
    let Some(mut out) = child.stdout.take() else { return Answer::Nothing };
    let (send, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = send.send(out.read_to_string(&mut text).map(|_| text));
    });
    let since = Instant::now();
    let text = said.recv_timeout(limit).ok().and_then(|r| r.ok());
    // It has closed its output, so it is about to end.
    while text.is_some() && since.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return text.map_or(Answer::Nothing, Answer::Said),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            _ => return Answer::Nothing,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Answer::Nothing
}

/// Free of the noise of a fraction: 0.29 is 29%, not 28.999999999999996%.
fn percent(p: f64) -> f64 {
    (p * 1e6).round() / 1e6
}

fn tighter(left: impl Iterator<Item = f64>) -> Left {
    left.reduce(f64::min).map_or(Left::Unknown, |p| Left::Percent(percent(p.clamp(0.0, 100.0))))
}

/// From what Claude Code gives a status line.
fn claude_left(status: &Value) -> Left {
    let used = ["five_hour", "seven_day"].iter().filter_map(|w| status["rate_limits"][w]["used_percentage"].as_f64());
    tighter(used.map(|u| 100.0 - u))
}

/// From `agy usage --json`: (agy-claude, agy-gemini).
fn agy_left(usage: &Value) -> (Left, Left) {
    let groups = usage["command"]["data"]["groups"].as_array().cloned().unwrap_or_default();
    let of = |gemini: bool| {
        let mine = groups.iter().filter(|g| g["name"].as_str().is_some_and(|n| n.starts_with("Gemini") == gemini));
        tighter(mine.flat_map(|g| g["buckets"].as_array().into_iter().flatten()).filter_map(|b| b["remaining_fraction"].as_f64()).map(|f| f * 100.0))
    };
    (of(false), of(true))
}

/// The file the status of the Claude plan is in: the one set, or the one the person's status
/// line writes, which dwa leaves alone when it must stay in `DWA_HOME`.
fn status_file() -> Result<Option<PathBuf>> {
    if let Some(f) = paths::read_value(&paths::config_file()?, CLAUDE_STATUS_KEY)? {
        return Ok(Some(PathBuf::from(f)));
    }
    let home = directories::BaseDirs::new().map(|b| b.home_dir().join(".claude").join("statusline-last.json"));
    Ok(home.filter(|_| !crate::isolated()))
}

/// `dwa config get|set|unset claude-status`
pub fn status_config(c: cmd::ConfigCmd) -> Result<()> {
    let file = paths::config_file()?;
    match c {
        cmd::ConfigCmd::Get { .. } => {}
        cmd::ConfigCmd::Set { value, .. } => {
            let path = std::path::absolute(value.trim()).context("claude-status is a file")?;
            paths::write_value(&file, CLAUDE_STATUS_KEY, Some(&path.to_string_lossy()))?;
        }
        cmd::ConfigCmd::Unset { .. } => paths::write_value(&file, CLAUDE_STATUS_KEY, None)?,
    }
    match status_file()? {
        Some(f) => println!("{CLAUDE_STATUS_KEY} = {}", f.display()),
        None => println!("{CLAUDE_STATUS_KEY} is not set"),
    }
    Ok(())
}

/// What is left of each pool; what is not known, or too old, counts as half.
fn quota(now: i64) -> Quota {
    let claude = || -> Option<Left> {
        let file = status_file().ok()??;
        let written = std::fs::metadata(&file).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        if now - written >= STATUS_HOLDS {
            return None;
        }
        Some(claude_left(&serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?))
    };
    let (agy_claude, agy_gemini) = match ask(AGY, &["usage", "--json"], AGY_WAITS) {
        Answer::Said(out) => serde_json::from_str(&out).map_or((Left::Unknown, Left::Unknown), |v| agy_left(&v)),
        Answer::Nothing => (Left::Unknown, Left::Unknown),
        Answer::Absent => (Left::Absent, Left::Absent),
    };
    let left = [claude().unwrap_or(Left::Unknown), agy_claude, agy_gemini];
    Quota(POOLS.into_iter().zip(left).collect())
}

// ------------------------------------------------------------------ dwa route

/// How to give a task away.
const BRIEF: &str = "brief: say what to do and why, by reference or excerpt; the files to touch, and where; the check that tells done from not;
       and to report in under 200 words. A computation of more than a few minutes is to be handed back as a command to run.";

pub struct Task {
    pub answer: Option<String>,
    pub kind: Option<String>,
    pub reading: Option<u64>,
    pub run: Option<String>,
}

pub fn route(svc: &Svc, t: Task) -> Result<()> {
    let (answer, kind) = route::answer_and_kind(t.answer.as_deref(), t.kind.as_deref())?;
    let old = match (answer.as_str(), &t.run) {
        ("warm", None) => bail!("dwa route warm --kind {kind} --run <id>: name the run whose subagent goes on (`dwa runs --json` lists them)"),
        ("warm", Some(id)) => Some(svc.run_of(id)?),
        _ => None,
    };
    let (now, models) = (svc.now(), models()?);
    // Both ask `agy`, and take their time.
    let (quota, outdated) = std::thread::scope(|s| {
        let outdated = s.spawn(|| outdated(&models));
        (quota(now), outdated.join().unwrap_or_default())
    });
    let left = |pool: &str| quota.of(pool);
    let agent = cmd::own_agent(svc)?;
    let done = match (answer.as_str(), &old) {
        ("meaning" | "small", _) => {
            println!("do it yourself: {}", route::ANSWERS.iter().find(|(a, _)| *a == answer).map_or("", |(_, what)| what));
            None
        }
        (_, Some(old)) => {
            let routed = svc.route_warm(&old.id, &kind, agent.as_deref(), &left)?;
            if routed.is_none() {
                println!("too little is left of {} for the subagent of run {} to go on: route the task again, with another answer than warm", old.pool.as_deref().unwrap_or("its pool"), old.id);
            }
            routed
        }
        _ => Some(svc.route(&answer, &kind, agent.as_deref(), &models.tiers, &left)?),
    };
    if let Some(r) = done {
        show(svc, &r, t.reading, old.map(|o| o.id));
    }
    println!("left: {quota}");
    if !outdated.is_empty() {
        println!("tell the person: the models file {} is out of date: {}", models_file()?.display(), outdated.join("; "));
    }
    Ok(())
}

fn show(svc: &Svc, r: &Routed, reading: Option<u64>, continues: Option<String>) {
    let run = &r.run;
    let usual = route::TIERS[r.usual];
    let moved = if run.answer != "warm" && usual != run.tier { format!(", not {usual}, by what came of earlier runs") } else { String::new() };
    println!("run {}: {} on {}{moved}", run.id, run.kind, run.tier);
    println!("start: write what it has to do in a file, and run this in the folder it works in, in the background:\n       dwa run {} brief.md", run.id);
    if let Some(old) = continues {
        println!("       the subagent of run {old} goes on: it has read the material");
    }
    if reading.is_some_and(|r| r > MUCH) && run.tier != route::TIERS[0] {
        println!("first: that is much to read; have a haiku subagent return the excerpts that matter (path:line), under a route of its own (mechanical), and work from them");
    }
    println!("{BRIEF}");
    let outcome = |run: &dwa_core::model::Run| format!("dwa outcome {} {}", run.id, route::OUTCOMES.join("|"));
    if run.answer != "mechanical" {
        println!("once you have checked what came back: {}", outcome(run));
        println!("       ok: taken as it was; fixed: taken after small fixes; redone: done again because it was not good enough");
    }
    for u in &r.unjudged {
        println!("not judged yet: {} on {}, routed {}: {}", u.kind, u.tier, &rfc3339(svc.clock(), u.at)[..16], outcome(u));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_models_dwa_comes_with() {
        let m = parse_models(DEFAULT_MODELS).unwrap();
        assert_eq!(m.tiers.each_ref().map(Vec::len), [2, 3, 3]);
        for (tier, runners) in route::TIERS.iter().zip(&m.tiers) {
            assert_eq!((runners[0].program.as_str(), runners[0].model.as_str()), (AGENT, *tier));
        }
        assert!(m.unrouted.len() == 5 && m.free_types.contains(&"web-fetch".to_string()));
        for bad in ["opus = 1", "haiku = []\nsonnet = []", &DEFAULT_MODELS.replace("\"agy\"", "\"x\""), &DEFAULT_MODELS.replace("agy-gemini", "x")] {
            assert!(parse_models(bad).is_err());
        }
    }

    #[test]
    fn the_tighter_window_counts() {
        assert_eq!(claude_left(&json!({"rate_limits": {"five_hour": {"used_percentage": 71}, "seven_day": {"used_percentage": 38.5}}})), Left::Percent(29.0));
        assert_eq!(claude_left(&json!({"rate_limits": {"seven_day": {"used_percentage": 100}}})), Left::Percent(0.0));
        assert_eq!(claude_left(&json!({})), Left::Unknown);
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"remaining_fraction": 0.29}, {"remaining_fraction": 1}]},
            {"name": "Claude and GPT models", "buckets": []}]}}});
        assert_eq!(agy_left(&usage), (Left::Unknown, Left::Percent(29.0)));
    }
}
