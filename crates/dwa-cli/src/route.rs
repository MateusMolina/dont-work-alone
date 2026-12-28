//! `dwa route` and what goes with it (r-route, r-runs): the models file, what is left of each
//! pool, the starts a hook lets through, and what a transcript says an agent used.

use crate::shell::{self, Word};
use crate::{cmd, paths, programs, Svc};
use anyhow::{anyhow, bail, Context, Result};
use dwa_core::route::{self, AgentStart, Asked, Routed, Runner, AGENT, AGY, UNKNOWN};
use dwa_core::time::rfc3339;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
const BRIEF_AGY: &str = "       agy has failed when its `response` is empty or it lists `denied_actions`, whatever its `status` says.";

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
                println!("too little is left of {} for the agent of run {} to go on: route the task again, with another answer than warm", old.pool.as_deref().unwrap_or("its pool"), old.id);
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

/// The agents the tool call in `input` starts, those of a type that needs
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

/// `dwa hook PreToolUse`: what to print, to refuse the call.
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

/// `dwa hook SubagentStop`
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
