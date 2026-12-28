//! What the hooks of claude and agy do about subagents: one that `dwa run` does not start is
//! refused, unless the person lets it through (::ask), and then it is counted and recorded.

use crate::{programs, route, shell, subagent, Svc};
use anyhow::{Context, Result};
use dwa_core::route::{self as rules, AGENT, AGY};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;

/// What an agent writes with a start that is to have no route.
const NO_ROUTE: &str = "no route:";
/// The same of `dwa run`.
const OPTION: &str = "--no-route";

/// What is said to a start without a route; how, is up to each program.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Refuse(String),
    /// Its program asks the person, and nobody else lets it through.
    Ask(String),
}

/// How a tool call starts a subagent past `dwa route`.
#[derive(Debug, PartialEq)]
enum Start {
    /// With the tool of the program, or by `dwa run --no-route`, and why, if it says so.
    Tool(Option<String>),
    Run(Option<String>),
    /// By a shell command: `claude -p` or `agy -p`.
    Shell,
    /// More than one that the person should let through.
    Several,
}

/// The first words of `claude` and `agy` after which no prompt comes.
const OTHER: [&str; 20] = [
    "acp", "agent", "agents", "agentview", "auth", "changelog", "config", "conversations", "doctor", "help", "install", "login", "logout", "mcp", "models", "plugin", "plugins",
    "setup-token", "update", "usage",
];

/// Whether `claude` or `agy`, started with these arguments, answers one prompt and ends.
pub fn headless(args: &[String]) -> bool {
    let own: Vec<&String> = args.iter().take_while(|a| *a != "--").collect();
    if own.first().is_some_and(|a| OTHER.contains(&a.as_str())) || own.iter().any(|a| ["--help", "-h", "--version"].contains(&a.as_str())) {
        return false;
    }
    let mut args = own.into_iter();
    while let Some(a) = args.next() {
        let name = a.trim_start_matches('-').split('=').next().unwrap_or_default();
        match name {
            _ if !a.starts_with('-') => {}
            "p" | "print" | "prompt" => return true,
            // Joined, as Claude Code takes them: `-cp`.
            _ if !a.starts_with("--") && a.len() <= 4 && a.contains('p') && name.chars().all(|c| "cpr".contains(c)) => return true,
            // The next one is a prompt of the person's, whatever it starts with.
            "i" | "prompt-interactive" if !a.contains('=') => drop(args.next()),
            _ => {}
        }
    }
    false
}

/// What follows `NO_ROUTE` in one of the texts in `v`.
fn why(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let (_, why) = s.split_once(NO_ROUTE)?;
            Some(why.lines().next().unwrap_or_default().trim().to_string()).filter(|w| !w.is_empty())
        }
        Value::Array(of) => of.iter().find_map(why),
        Value::Object(of) => of.values().find_map(why),
        _ => None,
    }
}

fn in_shell(command: &str) -> Option<Start> {
    // Every shell command comes by here: most are settled by this.
    if ![AGY, AGENT, OPTION].iter().any(|w| command.contains(w)) {
        return None;
    }
    let runs = |program: &str| shell::runs_of(command, program).into_iter().map(|words| words.into_iter().map(|w| w.text).collect::<Vec<_>>());
    if runs(AGENT).chain(runs(AGY)).any(|args| headless(&args)) {
        return Some(Start::Shell);
    }
    let mut unrouted = runs("dwa").filter(|args| args.first().is_some_and(|a| a == "run")).filter_map(|args| {
        let at = args.iter().position(|a| a.split('=').next() == Some(OPTION))?;
        let why = args[at].split_once('=').map(|(_, w)| w.to_string()).or_else(|| args.get(at + 1).cloned());
        Some(Start::Run(why.filter(|w| !w.trim().is_empty())))
    });
    let first = unrouted.next()?;
    Some(if unrouted.next().is_some() { Start::Several } else { first })
}

/// The start in a call of Claude Code's tools.
fn by_claude(input: &Value) -> Option<Start> {
    let given = &input["tool_input"];
    match input["tool_name"].as_str()? {
        "Agent" | "Task" => {
            let kind = given["subagent_type"].as_str().unwrap_or_default().trim();
            (!route::needs_no_route(kind)).then(|| Start::Tool(why(given)))
        }
        "Bash" | "Monitor" => in_shell(given["command"].as_str()?),
        _ => None,
    }
}

/// The start in a call of agy's tools.
fn by_agy(input: &Value) -> Option<Start> {
    let call = &input["toolCall"];
    match call["name"].as_str()? {
        "invoke_subagent" => {
            let why = why(&call["args"]);
            let several = why.is_some() && call["args"]["Subagents"].as_array().is_some_and(|s| s.len() > 1);
            Some(if several { Start::Several } else { Start::Tool(why) })
        }
        "run_command" => in_shell(call["args"]["CommandLine"].as_str()?),
        _ => None,
    }
}

fn verdict(start: Start, asks: bool) -> Verdict {
    let because = match &start {
        Start::Tool(why) | Start::Run(why) => why.as_deref(),
        Start::Shell | Start::Several => None,
    };
    if start == Start::Several && asks {
        return Verdict::Refuse("Start them one at a time, each with its own reason: the person decides on each.".into());
    }
    if let Some(why) = because.filter(|_| asks) {
        return Verdict::Ask(format!("dwa: this starts a subagent without a route, on a model and a quota that dwa did not choose. The agent says why: {why}"));
    }
    let kinds: Vec<&str> = rules::KINDS.iter().map(|(k, _)| *k).collect();
    let mut said = format!(
        "This starts a subagent without a route. Run `dwa route <answer> --kind <kind>` first, and start it as that says, with `dwa run`. <answer> is the first of these that is true of the task:\n{}<kind> is one of {}.",
        rules::meanings(&rules::ANSWERS),
        kinds.join(", ")
    );
    if asks {
        said.push_str(&format!("\nOnly if no route fits: `dwa run {AGENT}:<model> brief.md {OPTION} \"<why>\"`, or {AGY}:<model>"));
        if matches!(start, Start::Tool(_)) {
            said.push_str(&format!(", or this tool with `{NO_ROUTE} <why>` in the description"));
        }
        said.push_str(". The person is then asked, and decides.");
    }
    Verdict::Refuse(said)
}

/// `dwa hook PreToolUse` of Claude Code: what to say to the call, if anything.
pub fn claude(input: &Value) -> Option<Verdict> {
    // Set to never ask, Claude Code may take a question for a yes.
    let asks = !subagent::inside() && !matches!(input["permission_mode"].as_str(), Some("bypassPermissions" | "dontAsk"));
    by_claude(input).map(|s| verdict(s, asks))
}

/// The same of agy.
pub fn agy(input: &Value) -> Option<Verdict> {
    by_agy(input).map(|s| verdict(s, !subagent::inside()))
}

// ------------------------------------------------------------------ those let through

/// `program` started the subagent `id` itself, in the session `session`.
pub fn started(svc: &Svc, program: &str, session: &str, id: &str) -> Result<()> {
    let by = subagent::top(svc).unwrap_or_else(|| session.to_string());
    if svc.agent(&by)?.is_some() {
        svc.subagent_started(&by, program, id)?;
    }
    Ok(())
}

/// `dwa hook SubagentStart` and `SubagentStop` of Claude Code, which also runs agents for features of
/// its own, without a type.
pub fn claude_subagent(input: &Value, ended: bool) -> Result<()> {
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let (Some(session), Some(id), Some(kind)) = (text("session_id"), text("agent_id"), text("agent_type")) else { return Ok(()) };
    if route::needs_no_route(kind) {
        return Ok(());
    }
    let svc = programs::open()?;
    if !ended {
        return started(&svc, AGENT, session, id);
    }
    let transcript = text("agent_transcript_path").map(Path::new);
    // The transcript of a fork starts with that of its agent, which is not its own work.
    let main = text("transcript_path").map(Path::new).filter(|_| kind == "fork");
    let not = main.and_then(|p| used(p, &HashSet::new()).ok()).map(|u| u.messages).unwrap_or_default();
    let used = transcript.and_then(|t| used(t, &not).ok());
    let (model, tokens) = used.map_or((None, None), |u| (u.model, Some(u.tokens)));
    Ok(svc.subagent_ended(id, model, tokens)?)
}

/// Whether Claude Code, at the end of an answer, runs no subagent any more; it says what runs.
pub fn none_left(input: &Value) -> bool {
    input["background_tasks"].as_array().is_some_and(|all| !all.iter().any(|t| matches!(t["type"].as_str(), Some("subagent" | "teammate" | "workflow"))))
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
    use serde_json::json;

    #[test]
    fn one_that_answers_one_prompt() {
        let of = |args: &[&str]| headless(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        for args in [&["-p", "hi"][..], &["--model", "m", "--print", "hi"], &["--prompt=hi"], &["-p=hi"]] {
            assert!(of(args), "{args:?}");
        }
        for args in [&[][..], &["-i", "hi"], &["-i", "-p is a flag"], &["-i", "--print"], &["--print-timeout", "5s"], &["-c"], &["p"]] {
            assert!(!of(args), "{args:?}");
        }
    }

    #[test]
    fn a_start_in_a_shell_command() {
        for c in ["claude -cp more", "tmux new-window -d 'claude -p hi'", "tmux split-window agy -p hi", "agy -p hi", "/x/bin/agy --print hi", "cd x && env A=1 timeout -k 5 600 agy -p \"$(cat brief.md)\" --model m", "bash -lc 'claude -p hi'",
                  "echo $(agy --prompt=hi)", "agy -p more --conversation c-1", "claude -p hi # no route: x", "dwa run r b.md & claude -p hi"] {
            assert_eq!(in_shell(c), Some(Start::Shell), "{c}");
        }
        for c in ["claude mcp add db -- docker run -p 5432:5432 img", "claude mcp add x -p y", "claude -p --help", "claude -- -p", "tmux new-window -n claude 'claude \"plan\"'", "echo 'agy -p hi'", "agy usage --json", "agy -i hi", "grep -rn \"claude -p\" . | head", "ls ~/.claude", "cat > n.md <<'EOF'\nagy -p is run\nEOF",
                  "claude --version", "claude 'plan it with me'", "dwa run k3f9x2ab brief.md", "dwa route settled # --no-route"] {
            assert_eq!(in_shell(c), None, "{c}");
        }
        for (c, why) in [("dwa run claude:opus b.md --no-route 'it needs a browser'", Some("it needs a browser")), ("/x/dwa run --no-route=browser agy:m b.md", Some("browser")),
                         ("dwa run claude:opus b.md --no-route", None), ("dwa run claude:opus b.md --no-route ''", None)] {
            assert_eq!(in_shell(c), Some(Start::Run(why.map(str::to_string))), "{c}");
        }
    }

    #[test]
    fn rule_ask_a_yes_is_for_one_start() {
        let two = in_shell("dwa run claude:opus a.md --no-route x; dwa run claude:opus b.md --no-route y").unwrap();
        assert!(matches!(verdict(two, true), Verdict::Refuse(why) if why.contains("one at a time")));
        let agy = |n: usize| json!({"toolCall": {"name": "invoke_subagent", "args": {"Subagents": vec![json!({"Role": "no route: x"}); n]}}});
        assert_eq!((by_agy(&agy(1)), by_agy(&agy(2))), (Some(Start::Tool(Some("x".into()))), Some(Start::Several)));
    }

    #[test]
    fn nothing_is_left_when_it_says_so() {
        assert!(none_left(&json!({"background_tasks": [{"type": "shell"}]})));
        assert!(!none_left(&json!({"background_tasks": [{"type": "subagent"}]})));
        assert!(!none_left(&json!({})), "an older one does not say");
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
