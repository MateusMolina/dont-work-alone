//! `dwa route` and what goes with it (spec/route.medl): the models file, what is left of each
//! pool, the starts a hook lets through, and what a transcript says an agent used.

use crate::shell::{self, Word};
use crate::{cmd, paths, programs, Svc};
use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use dwa_core::route::{self, AgentStart, Asked, Routed, Runner, AGENT, AGY, UNKNOWN};
use dwa_core::time::rfc3339;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The file with what is left of the Claude plan, kept in this machine's config file
/// (@route/route-quota).
pub const CLAUDE_STATUS_KEY: &str = "claude-status";
/// How old it may be, in seconds.
const STATUS_HOLDS: i64 = 30 * 60;
/// How long `agy` may take to say what is left, or which models it has.
const AGY_USAGE: Duration = Duration::from_secs(6);
const AGY_MODELS: Duration = Duration::from_secs(20);
/// Thousands of tokens to read above which another agent reads first (@route/route-reading).
const MUCH: u64 = 150;

#[derive(Subcommand)]
pub enum RunsCmd {
    /// Add a run for each line of a ledger of the delegate skill; one added before stays as it is
    Import { file: PathBuf },
}

// ------------------------------------------------------------------ the models file

const DEFAULT_MODELS: &str = include_str!("models.toml");

/// @route/models-file
struct Models {
    /// Low to high.
    tiers: [Vec<Runner>; 3],
    unrouted: Vec<String>,
    free_types: Vec<String>,
}

fn models_file() -> Result<PathBuf> {
    Ok(paths::config_file()?.with_file_name("models.toml"))
}

/// The models file, written first when there is none (@route/models-default).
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
            let r = Runner { program: get("runner")?, model: get("model")?, pool: get("pool")? };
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

/// A model without its reasoning effort, which `agy` offers each with.
fn family(model: &str) -> &str {
    ["-low", "-medium", "-high", "-xhigh"].iter().find_map(|e| model.strip_suffix(e)).unwrap_or(model)
}

/// `dwa models` (@route/route-models)
pub fn list_models() -> Result<()> {
    let m = models()?;
    let out = match ask(AGY, &["models"], AGY_MODELS) {
        Answer::Said(out) => out,
        Answer::Absent => bail!("agy is not on this machine: only the models of the Agent tool are routed to"),
        Answer::Nothing => bail!("agy does not say which models it offers"),
    };
    let offered: BTreeSet<&str> = out.lines().filter_map(|l| l.split_once('\t')).map(|(m, _)| family(m.trim())).filter(|m| !m.is_empty() && !m.contains(' ')).collect();
    if offered.is_empty() {
        bail!("agy does not say which models it offers");
    }
    let routed: BTreeSet<&str> = m.tiers.iter().flatten().filter(|r| r.program == AGY).map(|r| family(&r.model)).collect();
    let unrouted: BTreeSet<&str> = m.unrouted.iter().map(|m| family(m)).collect();
    let named: BTreeSet<&str> = routed.union(&unrouted).copied().collect();
    let file = models_file()?;
    for new in offered.difference(&named) {
        println!("offered by agy, not named: {new}");
    }
    for gone in named.difference(&offered) {
        println!("named, no longer offered by agy: {gone}");
    }
    if offered == named {
        println!("{} names what agy offers, and nothing else", file.display());
    } else {
        println!("edit {}", file.display());
    }
    Ok(())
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
/// line writes, which dwa leaves alone when it must stay in `DWA_HOME` (@dwa/test-home).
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

/// @route/route-quota
fn quota(now: i64) -> Quota {
    let claude = || -> Option<Left> {
        let file = status_file().ok()??;
        let written = std::fs::metadata(&file).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        if now - written >= STATUS_HOLDS {
            return None;
        }
        Some(claude_left(&serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?))
    };
    let (agy_claude, agy_gemini) = match ask(AGY, &["usage", "--json"], AGY_USAGE) {
        Answer::Said(out) => serde_json::from_str(&out).map_or((Left::Unknown, Left::Unknown), |v| agy_left(&v)),
        Answer::Nothing => (Left::Unknown, Left::Unknown),
        Answer::Absent => (Left::Absent, Left::Absent),
    };
    let left = [claude().unwrap_or(Left::Unknown), agy_claude, agy_gemini];
    Quota(POOLS.into_iter().zip(left).collect())
}

// ------------------------------------------------------------------ dwa route

/// @route/brief-advice
const BRIEF: &str = "brief: say what to do and why, by reference or excerpt; the files to touch, and where; the check that tells done from not;
       and to report in under 200 words. A computation of more than a few minutes is to be handed back as a command to run.";
const BRIEF_AGY: &str = "       agy refuses a folder it was never trusted in, such as a new worktree;\n       it has failed when its `response` is empty or it lists `denied_actions`, whatever its `status` says.";

pub struct Task {
    pub answer: Option<String>,
    pub kind: Option<String>,
    pub reading: Option<u64>,
    pub run: Option<String>,
}

pub fn route(svc: &Svc, t: Task) -> Result<()> {
    let (answer, kind) = route::answer_and_kind(t.answer.as_deref(), t.kind.as_deref())?;
    let old = match (answer.as_str(), &t.run) {
        ("warm", None) => bail!("dwa route warm --kind {kind} --run <id>: name the run whose agent goes on (`dwa runs --json` lists them)"),
        ("warm", Some(id)) => Some(svc.run_of(id)?),
        _ => None,
    };
    let quota = quota(svc.now());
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
                println!("too little is left of {} for the agent of run {} to go on: route the task again, with another answer than warm", old.pool.as_deref().unwrap_or("its pool"), old.id);
            }
            routed
        }
        _ => Some(svc.route(&answer, &kind, agent.as_deref(), &models()?.tiers, &left)?),
    };
    if let Some(r) = done {
        show(svc, &r, t.reading, old.map(|o| o.id));
    }
    println!("left: {quota}");
    Ok(())
}

fn show(svc: &Svc, r: &Routed, reading: Option<u64>, continues: Option<String>) {
    let run = &r.run;
    let usual = route::TIERS[r.usual];
    let moved = if run.answer != "warm" && usual != run.tier { format!(", not {usual}, by what came of earlier runs") } else { String::new() };
    println!("run {}: {} on {}{moved}", run.id, run.kind, run.tier);
    let model = run.model.as_deref().unwrap_or(&run.tier);
    match (run.runner == AGY, continues) {
        (false, None) => println!("start: the Agent tool, with model \"{model}\" and a description that starts with \"{}\"", run.id),
        (true, None) => println!(
            "start, in the folder it works in and in the background:\n       agy -p \"[run {}] $(cat brief.md)\" --model {model} --mode auto --output-format json --add-dir \"$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || pwd)\"",
            run.id
        ),
        (false, Some(old)) => println!("continue the agent of run {old} (SendMessage): it has read the material"),
        (true, Some(old)) => println!(
            "continue the conversation of run {old}, which has read the material (`conversation_id` in what it printed):\n       agy -p \"[run {}] $(cat brief.md)\" --conversation <id> --model {model} --mode auto --output-format json --add-dir \"$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || pwd)\"",
            run.id
        ),
    }
    if reading.is_some_and(|r| r > MUCH) && run.tier != route::TIERS[0] {
        println!("first: that is much to read; have a haiku agent return the excerpts that matter (path:line), under a route of its own (mechanical), and work from them");
    }
    println!("{BRIEF}");
    if run.runner == AGY {
        println!("{BRIEF_AGY}");
    }
    let outcome = |run: &dwa_core::model::Run| {
        let tokens = if run.runner == AGY { " --tokens <usage.total_tokens>" } else { "" };
        format!("dwa outcome {} {}{tokens}", run.id, route::OUTCOMES.join("|"))
    };
    if run.answer != "mechanical" {
        println!("once you have checked what came back: {}", outcome(run));
        println!("       ok: taken as it was; fixed: taken after small fixes; redone: done again because it was not good enough");
    }
    for u in &r.unjudged {
        println!("not judged yet: {} on {}, routed {}: {}", u.kind, u.tier, &rfc3339(svc.clock(), u.at)[..16], outcome(u));
    }
}

// ------------------------------------------------------------------ the hooks

/// The start in `args`, the words after `agy`, if it is given a prompt.
fn agy_start(args: &[Word]) -> Option<(Asked, bool)> {
    let mut model = Asked::None;
    let (mut prompt, mut continues) = (false, false);
    let mut words = args.iter();
    while let Some(w) = words.next() {
        let Some(option) = w.text.strip_prefix('-') else { continue };
        let option = option.strip_prefix('-').unwrap_or(option);
        let (name, value) = option.split_once('=').map_or((option, None), |(n, v)| (n, Some(v)));
        match name {
            "p" | "print" | "prompt" | "i" | "prompt-interactive" => {
                prompt = true;
                if value.is_none() {
                    words.next(); // which may start with a `-`
                }
            }
            "c" | "continue" => continues = true,
            "r" | "conversation" | "resume" => {
                continues = true;
                if value.is_none() {
                    words.next();
                }
            }
            "model" => {
                let given = match value {
                    Some(v) => Some((v.to_string(), w.open)),
                    None => words.next().map(|w| (w.text.clone(), w.open)),
                };
                model = match given {
                    Some((_, true)) => Asked::Any,
                    Some((m, false)) => Asked::Model(m),
                    None => Asked::None,
                };
            }
            _ => {}
        }
    }
    if continues && model == Asked::None {
        model = Asked::Any; // it goes on with its own
    }
    prompt.then_some((model, continues))
}

/// The agents the tool call in `input` starts (@route/agent-start), those of a type that needs
/// no route left out.
fn starts(input: &Value) -> Result<Vec<AgentStart>> {
    let tool = &input["tool_input"];
    let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
    let id = match text(&input["tool_use_id"]) {
        id if id.is_empty() => format!("{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()),
        id => id,
    };
    match input["tool_name"].as_str() {
        Some("Agent" | "Task") => {
            let (kind, model) = (text(&tool["subagent_type"]), text(&tool["model"]));
            if models()?.free_types.contains(&kind) {
                return Ok(Vec::new());
            }
            let model = match (kind.as_str(), model) {
                ("fork", _) => Asked::Any,
                (_, m) if m.is_empty() => Asked::None,
                (_, m) => Asked::Model(m),
            };
            Ok(vec![AgentStart { id, program: AGENT, model, text: text(&tool["description"]), continues: false }])
        }
        Some("Bash") => {
            let command = tool["command"].as_str().unwrap_or_default();
            // Every shell command comes by here: most are settled by this.
            if !command.contains(AGY) {
                return Ok(Vec::new());
            }
            let found = shell::runs_of(command, AGY).into_iter().filter_map(|args| agy_start(&args)).enumerate();
            Ok(found
                .map(|(i, (model, continues))| AgentStart {
                    id: if i == 0 { id.clone() } else { format!("{id}#{}", i + 1) },
                    program: AGY,
                    model,
                    text: command.to_string(),
                    continues,
                })
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

/// `dwa hook PreToolUse`: what to print, to refuse the call (@route/start-routed).
pub fn before_tool(input: &Value) -> Result<Option<String>> {
    let starts = starts(input)?;
    let Some(session) = input["session_id"].as_str().filter(|_| !starts.is_empty()) else { return Ok(None) };
    // Inside a subagent: the start it came from is beside its transcript.
    let by = input["agent_id"].as_str().filter(|a| !a.is_empty());
    let from = by.and_then(|a| {
        let main = Path::new(input["transcript_path"].as_str()?);
        let dir = main.with_extension("").join("subagents");
        started_by(&dir.join(format!("agent-{a}.jsonl")))
    });
    let Err(latest) = programs::open()?.admit(session, by.map(|a| (a, from.as_deref())), &starts)? else { return Ok(None) };

    let mut why = String::from("This agent has no route. ");
    if let Some(r) = latest {
        let runner = if r.runner == AGY { "agy" } else { "the Agent tool" };
        why.push_str(&format!("Run {} is for {runner} with the model {}, which this start does not name. ", r.id, r.model.as_deref().unwrap_or("?")));
    }
    why.push_str("Run `dwa route <answer> --kind <kind>` first, then start the agent as it says; it holds for every agent of the same task. ");
    why.push_str("<answer> is the first of these that is true of the task:\n");
    why.push_str(&route::meanings(&route::ANSWERS));
    let kinds: Vec<&str> = route::KINDS.iter().map(|(k, _)| *k).collect();
    why.push_str(&format!("<kind> is one of {}.", kinds.join(", ")));
    Ok(Some(
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": why}}).to_string(),
    ))
}

/// What Claude Code records beside the transcript of a subagent.
fn beside(transcript: &Path) -> Value {
    let text = std::fs::read_to_string(transcript.with_extension("meta.json")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// The tool call that started the subagent of that transcript.
fn started_by(transcript: &Path) -> Option<String> {
    beside(transcript)["toolUseId"].as_str().map(str::to_string)
}

/// `dwa hook SubagentStop` (@route/run-measure)
pub fn agent_stopped(input: &Value) -> Result<()> {
    let Some(agent) = input["agent_id"].as_str().filter(|a| !a.is_empty()) else { return Ok(()) };
    let transcript = input["agent_transcript_path"].as_str().map(Path::new);
    let meta = transcript.map(beside).unwrap_or(Value::Null);
    // The transcript of a fork starts with the orchestrator's, which is not its own work.
    let fork = [&input["agent_type"], &meta["agentType"]].iter().any(|t| t.as_str() == Some("fork"));
    let main = input["transcript_path"].as_str().map(Path::new).filter(|_| fork);
    let not = main.and_then(|p| used(p, &HashSet::new()).ok()).map(|u| u.messages).unwrap_or_default();
    let used = transcript.and_then(|t| used(t, &not).ok());
    let (model, tokens) = used.map_or((None, None), |u| (u.model, Some(u.tokens)));
    programs::open()?.measure(agent, meta["toolUseId"].as_str(), model, tokens).map_err(|e| anyhow!(e))
}

/// What a transcript says was used.
#[derive(Debug, Default)]
struct Used {
    messages: HashSet<String>,
    /// Of its last message.
    model: Option<String>,
    /// Input, output and cache writes. Cache reads, the same context read again at each step,
    /// would drown the rest.
    tokens: i64,
}

/// Sums a transcript, the messages `not` left out. A message takes several lines, each with its
/// usage so far: the last counts.
fn used(transcript: &Path, not: &HashSet<String>) -> Result<Used> {
    let file = std::fs::File::open(transcript).with_context(|| format!("reading {}", transcript.display()))?;
    let mut by: HashMap<String, i64> = HashMap::new();
    let mut model = None;
    for line in BufReader::new(file).split(b'\n') {
        let line = line?;
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        let m = &v["message"];
        let (Some("assistant"), Some(id)) = (v["type"].as_str(), m["id"].as_str()) else { continue };
        let Some(usage) = m["usage"].as_object().filter(|_| !not.contains(id)) else { continue };
        let sum = ["input_tokens", "output_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| usage.get(*k)?.as_i64()).sum();
        by.insert(id.to_string(), sum);
        // Claude Code's own messages, such as of an error, name a model in brackets.
        if let Some(name) = m["model"].as_str().filter(|m| !m.starts_with('<')) {
            model = Some(name.to_string());
        }
    }
    Ok(Used { tokens: by.values().sum(), messages: by.into_keys().collect(), model })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_start_and_the_model_it_names() {
        let of = |text: &str| shell::runs_of(text, AGY).iter().map(|a| agy_start(a)).next().flatten();
        let model = |m: &str| Asked::Model(m.to_string());
        assert_eq!(of("agy -p hi --model=m"), Some((model("m"), false)));
        assert_eq!(of("agy --model m --print '--model x'"), Some((model("m"), false)));
        assert_eq!(of("agy --prompt=hi"), Some((Asked::None, false)));
        assert_eq!(of("agy -i hi --model \"$M\""), Some((Asked::Any, false)));
        assert_eq!(of("agy -p hi --conversation c1"), Some((Asked::Any, true)));
        assert_eq!(of("agy -c -p hi --model m"), Some((model("m"), true)));
        assert_eq!(of("agy usage --json"), None);
        assert_eq!(of("agy --model m"), None);
    }

    #[test]
    fn a_transcript_counts_each_message_once() {
        let file = std::env::temp_dir().join(format!("dwa-transcript-{}.jsonl", std::process::id()));
        let line = |id: &str, model: &str, out: i64| {
            json!({"type": "assistant", "message": {"id": id, "model": model, "usage":
                {"input_tokens": 2, "output_tokens": out, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 9000}}})
            .to_string()
        };
        let text = [line("a", "m1", 1), "{\"type\":\"user\"}".into(), line("a", "m1", 10), line("b", "m2", 5), line("c", "<synthetic>", 0), "not json".into()];
        std::fs::write(&file, text.join("\n")).unwrap();
        let u = used(&file, &HashSet::new()).unwrap();
        assert_eq!((u.tokens, u.model.as_deref()), (112 + 107 + 102, Some("m2")));
        assert_eq!(used(&file, &HashSet::from(["a".to_string()])).unwrap().tokens, 107 + 102);
        std::fs::remove_file(&file).unwrap();
    }
}
