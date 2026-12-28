//! `dwa route` and what goes with it (::route): the models file, and what is left of each pool.

use crate::{cmd, paths, Svc};
use anyhow::{bail, Context, Result};
use dwa_core::route::{self, Routed, Runner, AGENT, AGY, UNKNOWN};
use dwa_core::time::rfc3339;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How Claude Code is asked for what is left, by what its SDK uses: no model runs, no session is
/// kept, and the person's hooks and servers stay out of it.
const CLAUDE_ARGS: [&str; 10] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--settings",
    "{\"disableAllHooks\":true}",
];
const CLAUDE_ASKED: &str = "{\"type\":\"control_request\",\"request_id\":\"dwa\",\"request\":{\"subtype\":\"get_usage\",\"skip_behaviors\":true}}\n";
/// How long a program may take to say what is left, or which models it has.
const WAITS: Duration = Duration::from_secs(6);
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
    let Answer::Said(out) = ask(AGY, &["models"], WAITS) else { return Vec::new() };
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

const CLAUDE: &str = "claude";
const AGY_CLAUDE: &str = "agy-claude";
const AGY_GEMINI: &str = "agy-gemini";
const POOLS: [&str; 3] = [CLAUDE, AGY_CLAUDE, AGY_GEMINI];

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
    ask_with(program, args, None, limit)
}

/// `ask`, with `input` on its standard input.
fn ask_with(program: &str, args: &[&str], input: Option<&str>, limit: Duration) -> Answer {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let child = Command::new(program).args(args).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Answer::Absent,
        Err(_) => return Answer::Nothing,
    };
    // One that reads nothing may have ended before; dropped, it says that no more comes.
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        let _ = stdin.write_all(input.as_bytes());
    }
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

/// A window of a pool, as its program gives it.
#[derive(Debug, PartialEq)]
struct Window {
    pool: &'static str,
    /// Percent.
    used: f64,
}

/// From what Claude Code answers to `CLAUDE_ASKED`.
fn claude_windows(said: &str) -> Vec<Window> {
    let mut lines = said.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let Some(answer) = lines.find(|v| v["type"] == "control_response") else { return Vec::new() };
    let limits = &answer["response"]["response"]["rate_limits"];
    let one = |name: &str| {
        let w = &limits[name];
        let used = w["utilization_precise"].as_f64().or(w["utilization"].as_f64())?;
        Some(Window { pool: CLAUDE, used: percent(used) })
    };
    ["five_hour", "seven_day"].into_iter().filter_map(one).collect()
}

/// From `agy usage --json`.
fn agy_windows(usage: &Value) -> Vec<Window> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let of = |g: Value| {
        let pool = if g["name"].as_str()?.starts_with("Gemini") { AGY_GEMINI } else { AGY_CLAUDE };
        let one = |b: &Value| Some(Window { pool, used: percent(100.0 - b["remaining_fraction"].as_f64()? * 100.0) });
        Some(list(&g["buckets"]).iter().filter_map(one).collect::<Vec<_>>())
    };
    list(&usage["command"]["data"]["groups"]).into_iter().filter_map(of).flatten().collect()
}

/// What is left of a pool: of its tighter window.
fn left(windows: &[Window], pool: &str) -> Left {
    let of = windows.iter().filter(|w| w.pool == pool).map(|w| 100.0 - w.used);
    of.reduce(f64::min).map_or(Left::Unknown, |p| Left::Percent(percent(p.clamp(0.0, 100.0))))
}

/// What is left of each pool, as the programs say; what is not known counts as half.
fn quota() -> Quota {
    let (claude, agy) = std::thread::scope(|s| {
        let claude = s.spawn(|| ask_with(CLAUDE, &CLAUDE_ARGS, Some(CLAUDE_ASKED), WAITS));
        (claude.join().unwrap_or(Answer::Nothing), ask(AGY, &["usage", "--json"], WAITS))
    });
    let mut windows = match &claude {
        Answer::Said(said) => claude_windows(said),
        _ => Vec::new(),
    };
    if let Answer::Said(said) = &agy {
        windows.extend(serde_json::from_str(said).map_or(Vec::new(), |v| agy_windows(&v)));
    }
    let one = |pool| match agy {
        Answer::Absent if pool != CLAUDE => Left::Absent,
        _ => left(&windows, pool),
    };
    Quota(POOLS.into_iter().map(|p| (p, one(p))).collect())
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
    let models = models()?;
    // Both ask the programs, and take their time.
    let (quota, outdated) = std::thread::scope(|s| {
        let outdated = s.spawn(|| outdated(&models));
        (quota(), outdated.join().unwrap_or_default())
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
        let claude = |limits: Value| {
            let said = json!({"type": "control_response", "response": {"subtype": "success", "response": {"rate_limits": limits}}});
            left(&claude_windows(&format!("{{\"type\":\"system\"}}\nnot json\n{said}\n")), CLAUDE)
        };
        assert_eq!(claude(json!({"five_hour": {"utilization": 71, "utilization_precise": 70.6}, "seven_day": {"utilization": 38.5}})), Left::Percent(29.4));
        assert_eq!(claude(json!({"five_hour": null, "seven_day": {"utilization": 100}})), Left::Percent(0.0));
        assert_eq!(claude(Value::Null), Left::Unknown);
        let refused = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"error\":\"Unsupported\"}}";
        assert_eq!(claude_windows(refused), Vec::new());
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"remaining_fraction": 0.29}, {"remaining_fraction": 1}]},
            {"name": "Claude and GPT models", "buckets": []}]}}});
        let agy = agy_windows(&usage);
        assert_eq!((left(&agy, AGY_CLAUDE), left(&agy, AGY_GEMINI)), (Left::Unknown, Left::Percent(29.0)));
    }
}
