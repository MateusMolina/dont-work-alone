//! `dwa hook <event>`: what Claude Code's hooks run (spec/agent.medl). It reports to dwa what
//! the agent does, and prints what the agent is told, which Claude Code puts in its context.
//!
//! It runs on every tool call, and the agent waits for it: it reaches no network, and a report
//! that changes nothing only reads.

use crate::{mux, place, programs, route};
use anyhow::Result;
use dwa_core::model::{AgentState, Program};
use dwa_core::service::{keys, Report};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read, Write};

/// The agent kind and the event, when this process is `dwa hook [--agent <kind>] <event>`; not
/// for `dwa hook --help`.
pub fn event() -> Option<(String, String)> {
    let mut args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    if args.next()? != "hook" {
        return None;
    }
    let mut agent = keys::CLAUDE.to_string();
    let mut event = args.next().unwrap_or_default();
    if event == "--agent" {
        agent = args.next().unwrap_or_default();
        event = args.next().unwrap_or_default();
    }
    (!matches!(event.as_str(), "--help" | "-h")).then_some((agent, event))
}

/// @agent/agent-hook-quiet, @agent/agy-output: whatever fails, a panic included, it says
/// nothing on standard error and succeeds.
pub fn run(agent: &str, event: &str) {
    std::panic::set_hook(Box::new(|_| {}));
    mux::wait_at_most(std::time::Duration::from_secs(1));
    let told = std::panic::catch_unwind(|| match agent {
        keys::CLAUDE => handle(event),
        keys::AGY => of_agy(event),
        _ => Ok(Vec::new()),
    });
    let mut told = told.ok().and_then(Result::ok).unwrap_or_default();
    if agent == keys::AGY && event != "title" {
        told = vec![for_agy(&told).to_string()];
    }
    let mut out = std::io::stdout();
    for line in told {
        let _ = writeln!(out, "{line}");
    }
}

/// What `agy` reads from a hook: steps to put before its next call of the model.
fn for_agy(told: &[String]) -> Value {
    if told.is_empty() {
        return json!({});
    }
    let steps: Vec<Value> = told.iter().map(|t| json!({"systemMessage": {"systemMessage": t}})).collect();
    json!({"injectSteps": steps})
}

/// Whether `agy` was started with these arguments to answer one prompt and end.
fn headless(args: &[String]) -> bool {
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let name = a.trim_start_matches('-').split('=').next().unwrap_or_default();
        match name {
            _ if !a.starts_with('-') => {}
            "p" | "print" | "prompt" => return true,
            // The next one is a prompt of the person's, whatever it starts with.
            "i" | "prompt-interactive" if !a.contains('=') => drop(args.next()),
            _ => {}
        }
    }
    false
}

/// A short digest, so that what the person writes is kept nowhere.
fn digest(text: &str) -> String {
    let h = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{h:016x}")
}

/// The hooks of `agy` (@agent/agy), and its `title` command (@agent/agy-waiting).
fn of_agy(event: &str) -> Result<Vec<String>> {
    if event == "title" {
        return of_agy_title();
    }
    if !matches!(event, "SessionStart" | "PreInvocation" | "Stop") || std::io::stdin().is_terminal() {
        return Ok(Vec::new());
    }
    let input = input()?;
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let Some(id) = text("conversationId") else { return Ok(Vec::new()) };
    // @agent/agy-orchestrator
    let program = programs::above(keys::AGY);
    if text("rootConversationId").is_some_and(|root| root != id) || program.as_ref().is_some_and(|p| headless(&p.args)) {
        return Ok(Vec::new());
    }
    let svc = programs::open()?;
    let was = svc.programs()?;
    // @agent/agy-prompt
    let before = was.iter().find(|p| p.agent == id);
    let mut prompt = before.map(|p| p.prompt.clone()).unwrap_or_default();
    let mut prompted = false;
    if event == "PreInvocation" {
        let now = digest(input["lastUserInput"].as_str().unwrap_or_default());
        prompted = now != prompt || svc.agent(id)?.is_none_or(|a| !matches!(a.state, AgentState::Working | AgentState::Waiting));
        prompt = now;
    }
    // @agent/agy-closed
    if let Some(p) = &program {
        for other in was.iter().filter(|o| o.agent != id && (o.pid, o.started) == (p.pid, p.started)) {
            programs::close(&svc, other, crate::sidebar::watched())?;
        }
        let in_pane = mux::env_nonempty("TMUX_PANE").is_some();
        svc.put_program(&Program { agent: id.into(), pid: p.pid, started: p.started, prompt, seen_at: svc.now(), in_pane })?;
    }
    // @agent/agy-report
    let (state, open) = match event {
        "SessionStart" => (AgentState::Done, true),
        "PreInvocation" => (AgentState::Working, true),
        _ if input["fullyIdle"] == true => (AgentState::Done, false),
        _ => return Ok(Vec::new()),
    };
    let open = if open && svc.session_of(id)?.is_none() { Some(place::opening(text("cwd").map(str::to_string))?) } else { None };
    let told = svc.report(Report { agent: id, kind: keys::AGY, state, open, prompt: prompted })?;
    mux::mark_current_pane(id, false);
    if event == "SessionStart" {
        started();
    }
    Ok(told)
}

/// @agent/agy-waiting: `dwa hook --agent agy title` reports `waiting` and back again.
fn of_agy_title() -> Result<Vec<String>> {
    if std::io::stdin().is_terminal() {
        return Ok(Vec::new());
    }
    let input = input()?;
    let Some(id) = input["conversation_id"].as_str().map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(Vec::new());
    };
    let svc = programs::open()?;
    let Some(agent) = svc.agent(id)? else {
        return Ok(Vec::new());
    };
    let pending = input["tool_confirmation_pending"] == true;
    let next = match agent.state {
        AgentState::Working if pending => AgentState::Waiting,
        AgentState::Waiting if !pending => {
            if input["agent_state"].as_str() == Some("idle") {
                AgentState::Done
            } else {
                AgentState::Working
            }
        }
        _ => return Ok(Vec::new()),
    };
    svc.report(Report { agent: id, kind: keys::AGY, state: next, open: None, prompt: false })?;
    Ok(Vec::new())
}

/// An agent session starts (@sidebar/sidebar-auto, @setup/update-auto).
fn started() {
    crate::sidebar::auto();
    crate::update::look(crate::update::Why::Day);
}

/// @agent/agent-orchestrator: whether the person opened this agent in a terminal, not a
/// program that runs it.
fn opened_by_the_person() -> bool {
    std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_none_or(|v| v == "cli")
}

fn input() -> Result<Value> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    Ok(serde_json::from_str(&input)?)
}

fn handle(event: &str) -> Result<Vec<String>> {
    if matches!(event, "PreToolUse" | "SubagentStop") {
        if !opened_by_the_person() || std::io::stdin().is_terminal() {
            return Ok(Vec::new());
        }
        let input = input()?;
        if event == "PreToolUse" {
            return Ok(route::before_tool(&input)?.into_iter().collect());
        }
        return route::agent_stopped(&input).map(|_| Vec::new());
    }
    // @agent/agent-report: the state, and whether it opens a session.
    let (state, open) = match event {
        "SessionStart" => (AgentState::Done, true),
        "UserPromptSubmit" => (AgentState::Working, true),
        "PostToolUse" => (AgentState::Working, false),
        "PermissionRequest" => (AgentState::Waiting, false),
        "Stop" => (AgentState::Done, false),
        "SessionEnd" => (AgentState::Closed, false),
        _ => return Ok(Vec::new()),
    };
    if !opened_by_the_person() || std::io::stdin().is_terminal() {
        return Ok(Vec::new());
    }
    let input = input()?;
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let Some(id) = text("session_id") else { return Ok(Vec::new()) };

    // @agent/agent-clear: clearing goes on with the same work, under a new id.
    let cleared = std::env::var_os("TMUX_PANE").is_some_and(|v| !v.is_empty())
        && matches!((event, text("source"), text("reason")), ("SessionStart", Some("clear"), _) | ("SessionEnd", _, Some("clear")));
    if cleared && state == AgentState::Closed {
        return Ok(Vec::new());
    }

    let svc = programs::open()?;
    if cleared {
        if let Some(old) = mux::current_mark() {
            svc.cleared(&old, id)?;
        }
    }
    // Seen from a window of another tmux over ssh, the clock is there, not here.
    let prompt = event == "UserPromptSubmit" && !crate::sidebar::clock_is_outside();
    // A tool call mostly finds the agent working already; its pane has been marked since.
    if event == "PostToolUse" && svc.agent(id)?.is_none_or(|a| a.state == state) {
        return Ok(Vec::new());
    }
    let open = if open && svc.session_of(id)?.is_none() { Some(place::opening(text("cwd").map(str::to_string))?) } else { None };
    let told = svc.report(Report { agent: id, kind: keys::CLAUDE, state, open, prompt })?;
    mux::mark_current_pane(id, state == AgentState::Closed);
    if event == "SessionStart" {
        started();
    }
    Ok(told)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agy_that_answers_one_prompt() {
        let of = |args: &[&str]| headless(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        for args in [&["-p", "hi"][..], &["--model", "m", "--print", "hi"], &["--prompt=hi"], &["-p=hi"]] {
            assert!(of(args), "{args:?}");
        }
        for args in [&[][..], &["-i", "hi"], &["-i", "-p is a flag"], &["-i", "--print"], &["--print-timeout", "5s"], &["-c"], &["p"]] {
            assert!(!of(args), "{args:?}");
        }
    }
}
