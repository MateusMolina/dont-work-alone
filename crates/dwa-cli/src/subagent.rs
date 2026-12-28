//! `dwa run`: starts a subagent, waits until it ends, and records what it used (::run). Claude Code
//! and agy are run alike: each answers one prompt, without a terminal, and says in JSON at its end what dwa records.

use crate::{cmd, mux, place, programs, Svc};
use anyhow::{bail, Context, Result};
use dwa_core::route::{Ending, AGENT, AGY};
use serde_json::Value;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// In all that `dwa run` starts: the run it is part of.
const RUN: &str = "DWA_RUN";

/// How many bytes of a brief are given as they are, and how long a subagent asked to end may take.
const LONG: usize = 100_000;
const ENDS: Duration = Duration::from_secs(5);

/// Whether this process is part of a run: nobody is there to ask.
pub fn inside() -> bool {
    mux::env_nonempty(RUN).is_some()
}

/// The agent at the top, which gave away the run that this process is part of.
pub fn top(svc: &Svc) -> Option<String> {
    svc.run_of(&mux::env_nonempty(RUN)?).ok()?.by
}

/// How `program` is asked to answer one prompt and end, going on with `conversation` if any. The
/// folder `also` is one it may write to beside its own.
fn arguments<'a>(program: &str, prompt: &'a str, model: &'a str, also: &'a str, conversation: Option<&'a str>) -> Vec<&'a str> {
    let (mode, goes_on) = if program == AGY { ("--mode", "--conversation") } else { ("--permission-mode", "--resume") };
    let mut args = vec!["-p", prompt, "--model", model, mode, "auto", "--output-format", "json", "--add-dir", also];
    args.extend(conversation.iter().flat_map(|c| [goes_on, c]));
    args
}

/// What either prints at its end says.
#[derive(Debug, Default, PartialEq)]
struct Told {
    /// Its answer, or all it printed when that holds none.
    answer: String,
    /// What it wanted to do and was not allowed.
    denied: Vec<String>,
    end: Ending,
}

fn told(said: &[u8]) -> Told {
    let whole = serde_json::from_slice::<Value>(said);
    // Claude Code set to be verbose lists all that happened, the result last.
    let last = |v: Value| if let Value::Array(mut all) = v { all.pop().unwrap_or_default() } else { v };
    let Ok(v) = whole.map(last) else {
        let end = Ending { failed: true, ..Ending::default() };
        return Told { answer: String::from_utf8_lossy(said).trim().into(), end, ..Told::default() };
    };
    let usage = &v["usage"];
    let parts: Vec<i64> = ["input_tokens", "output_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| usage[k].as_i64()).collect();
    let answer = ["result", "response"].iter().find_map(|k| v[k].as_str()).map(str::trim).filter(|a| !a.is_empty());
    // Only agy sums it up, and then over all turns of the conversation.
    let total = usage["total_tokens"].as_i64();
    Told {
        answer: answer.map_or_else(|| v.to_string(), str::to_string),
        end: Ending {
            conversation: ["conversation_id", "session_id"].iter().find_map(|k| v[k].as_str()).map(str::to_string),
            tokens: total.or((!parts.is_empty()).then(|| parts.iter().sum())),
            whole: total.is_some(),
            failed: v["is_error"] == true || answer.is_none(),
        },
        denied: ["permission_denials", "denied_actions"].iter().filter_map(|k| v[k].as_array()).flatten().map(action).collect(),
    }
}

/// One line for something that was denied: the tool, and what it was for.
fn action(v: &Value) -> String {
    let input = &v["tool_input"];
    let what = ["command", "file_path", "url"].iter().find_map(|k| input[k].as_str()).map(str::to_string);
    let text = match (v["tool_name"].as_str(), v.as_str()) {
        (Some(tool), _) => format!("{tool}: {}", what.unwrap_or_else(|| input.to_string())),
        (_, Some(text)) => text.to_string(),
        _ => v.to_string(),
    };
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 200 { line.chars().take(200).chain(['…']).collect() } else { line }
}

/// What a program prints, as it comes.
fn read(mut out: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (send, said) = channel();
    std::thread::spawn(move || {
        let mut part = [0; 65536];
        while let Ok(n @ 1..) = out.read(&mut part) {
            if send.send(part[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    said
}

/// Has the program of the run do what the file `brief` says, and gives the status to end with.
/// `what` is the id of a run, or with `no_route`, why there is none, `<program>:<model>`.
pub fn run(svc: &Svc, what: &str, brief: &Path, no_route: Option<&str>) -> Result<i32> {
    let text = std::fs::read_to_string(brief).with_context(|| format!("reading {}", brief.display()))?;
    if text.trim().is_empty() {
        bail!("{} is empty: it says what the subagent has to do", brief.display());
    }
    let id = match no_route.map(str::trim) {
        None => svc.run_of(what)?.id,
        Some(_) if inside() => bail!("without a route only the person lets a subagent start, and nobody can ask them here: run `dwa route`"),
        Some("") => bail!("--no-route says why no route fits"),
        Some(_) => {
            let known = what.split_once(':').filter(|(p, m)| [AGENT, AGY].contains(p) && !m.is_empty());
            let Some((program, model)) = known else { bail!("without a route, say who does it: {AGENT}:<model> or {AGY}:<model>, not '{what}'") };
            svc.unrouted(cmd::own_agent(svc)?.as_deref(), program, Some(model))?.id
        }
    };
    let (run, start) = svc.begin(&id, programs::this())?;
    let program = if run.runner == AGY { AGY } else { AGENT };
    // Where a worktree keeps its commits.
    let git = Command::new("git").args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).stderr(Stdio::null()).output();
    let also = git.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let also = also.map_or_else(place::cwd_string, Ok)?;
    // It names the run, and so never starts with a `-`. A long one is no argument for a program.
    let prompt = match text.len() {
        ..LONG => format!("[run {}] {text}", run.id),
        _ => format!("[run {}] Read the file {} and do what it says.", run.id, std::path::absolute(brief)?.display()),
    };
    let goes_on = svc.conversation(&run.id)?;
    let args = arguments(program, &prompt, run.model.as_deref().unwrap_or(&run.tier), &also, goes_on.as_deref());

    // Asked to end, it asks the subagent, and says how that ended.
    let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM])?;
    let child = Command::new(program).args(&args).env(RUN, &run.id).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            svc.over(&start, Ending { failed: true, ..Ending::default() })?;
            return Err(e).with_context(|| format!("starting {program}"));
        }
    };
    let pid = child.id();
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            programs::end_all(pid, false);
            std::thread::sleep(ENDS);
            programs::end_all(pid, true);
        }
    });
    let parts = child.stdout.take().map(read);
    // Passed on, not inherited: else what it leaves running would hold that of `dwa run` open.
    let errors = child.stderr.take().map(read);
    let passes = std::thread::spawn(move || {
        for part in errors.iter().flatten() {
            let _ = std::io::stderr().write_all(&part);
        }
    });
    let status = child.wait()?;
    // What it left running may hold its output open; all of its own is there.
    let said: Vec<u8> = parts.iter().flat_map(|p| std::iter::from_fn(|| p.recv_timeout(Duration::from_millis(500)).ok())).flatten().collect();
    let since = Instant::now();
    while !passes.is_finished() && since.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let told = told(&said);
    let failed = told.end.failed || !status.success();

    // The answer first: whatever becomes of the record, the work is not lost.
    let mut text = told.answer;
    if !told.denied.is_empty() {
        text += &format!("\ndwa: it was not allowed to do this, and could not ask the person: {}. Ask them, if it is needed.", told.denied.join("; "));
    }
    if failed {
        text += &format!("\ndwa: it failed ({}).", if status.success() { "it gave no answer".into() } else { status.to_string() });
    }
    let shown = writeln!(std::io::stdout(), "{text}");
    svc.over(&start, Ending { failed, ..told.end }).context("the answer is above, but it could not be recorded")?;
    shown?;
    Ok(match status.code() {
        Some(0) => i32::from(failed),
        code => code.unwrap_or(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_claude_and_agy_say_at_their_end() {
        let of = |v: Value| told(v.to_string().as_bytes());
        let claude = of(json!({"result": "done", "session_id": "c1", "is_error": false,
            "usage": {"input_tokens": 2, "output_tokens": 30, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 9000},
            "permission_denials": [{"tool_name": "Bash", "tool_use_id": "t", "tool_input": {"command": "git push\n origin x"}}]}));
        let end = |c: &str, tokens: i64, whole: bool| Ending { conversation: Some(c.into()), tokens: Some(tokens), whole, failed: false };
        assert_eq!(claude, Told { answer: "done".into(), denied: vec!["Bash: git push origin x".into()], end: end("c1", 132, false) });
        let agy = of(json!({"response": "done\n", "conversation_id": "c2", "usage": {"total_tokens": 41200}, "denied_actions": ["command(git push)"]}));
        assert_eq!(agy, Told { answer: "done".into(), denied: vec!["command(git push)".into()], end: end("c2", 41200, true) });
        assert!(of(json!({"response": "", "status": "SUCCESS"})).end.failed, "agy says so also when it did nothing");
        let limit = of(json!({"result": "Usage limit reached", "is_error": true}));
        assert!(limit.end.failed && limit.answer == "Usage limit reached");
        assert_eq!(of(json!([{"type": "system"}, {"type": "result", "result": "done"}])).answer, "done");
        let none = told(b"no JSON\n");
        assert!(none.end.failed && none.answer == "no JSON");
    }

    #[test]
    fn both_are_asked_alike() {
        let of = |program: &str, c: Option<&str>| arguments(program, "P", "m", "/x", c).join(" ");
        assert_eq!(of(AGENT, Some("c1")), "-p P --model m --permission-mode auto --output-format json --add-dir /x --resume c1");
        assert_eq!(of(AGY, None), "-p P --model m --mode auto --output-format json --add-dir /x");
    }
}
