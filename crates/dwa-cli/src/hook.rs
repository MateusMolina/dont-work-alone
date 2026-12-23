//! `dwa hook <event>`: what Claude Code's hooks run (spec/agent.medl). It reports to dwa what
//! the agent does, and prints what the agent is told, which Claude Code puts in its context.
//!
//! It runs on every tool call, and the agent waits for it: it reaches no network, and a report
//! that changes nothing only reads.

use crate::{mux, place, route};
use anyhow::Result;
use dwa_core::model::AgentState;
use dwa_core::service::{keys, Report};
use serde_json::Value;
use std::io::{IsTerminal, Read, Write};

/// The event, when this process is `dwa hook <event>`; not for `dwa hook --help`.
pub fn event() -> Option<String> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "hook" {
        return None;
    }
    let event = args.next().unwrap_or_default().to_string_lossy().into_owned();
    (!matches!(event.as_str(), "--help" | "-h")).then_some(event)
}

/// @agent/agent-hook-quiet: whatever fails, a panic included, it says nothing and succeeds.
pub fn run(event: &str) {
    std::panic::set_hook(Box::new(|_| {}));
    mux::wait_at_most(std::time::Duration::from_secs(1));
    if let Ok(Ok(told)) = std::panic::catch_unwind(|| handle(event)) {
        let mut out = std::io::stdout();
        for line in told {
            let _ = writeln!(out, "{line}");
        }
    }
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

    let svc = crate::open()?;
    if cleared {
        if let Some(old) = mux::current_mark() {
            svc.cleared(&old, id)?;
        }
    }
    let prompt = event == "UserPromptSubmit";
    // A tool call mostly finds the agent working already; its pane has been marked since.
    if event == "PostToolUse" && svc.agent(id)?.is_none_or(|a| a.state == state) {
        return Ok(Vec::new());
    }
    let open = if open && svc.session_of(id)?.is_none() { Some(place::opening(text("cwd").map(str::to_string))?) } else { None };
    let told = svc.report(Report { agent: id, kind: keys::CLAUDE, state, open, prompt })?;
    mux::mark_current_pane(id, state == AgentState::Closed);
    if event == "SessionStart" {
        crate::sidebar::auto();
    }
    Ok(told)
}
