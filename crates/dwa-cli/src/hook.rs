//! `dwa hook <event>`: what the hooks of Claude Code and agy run. It tells dwa what the agent
//! does, and refuses the start of a subagent without a route. An agent is told nothing else.
//!
//! It runs on every tool call, and the agent waits for it: it reaches no network, and a report
//! that changes nothing only reads.

use crate::guard;
use dwa_route::guard::{headless, none_left, Verdict};
use crate::{mux, place, programs, subagent};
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

/// Whatever fails, a panic included, it says nothing on standard error and succeeds.
pub fn run(agent: &str, event: &str) {
    std::panic::set_hook(Box::new(|_| {}));
    mux::wait_at_most(std::time::Duration::from_secs(1));
    let done = std::panic::catch_unwind(|| match (agent, event) {
        (keys::CLAUDE, _) => of_claude(event),
        (keys::AGY, "title") => of_agy_title().map(|()| None),
        (keys::AGY, "PreToolUse") => before_agy_tool(),
        (keys::AGY, _) => of_agy(event).map(|()| None),
        _ => Ok(None),
    });
    let said = done.ok().and_then(Result::ok).flatten();
    // agy reads an object from each hook but that of its title.
    let empty = (agent == keys::AGY && event != "title").then(|| "{}".to_string());
    if let Some(line) = said.or(empty) {
        let _ = writeln!(std::io::stdout(), "{line}");
    }
}

/// The hooks of `agy`. It runs them alike whether the person opened it or a program did, so only
/// how it was started tells the two apart; and it has none for its end (see `programs`), nor for
/// a permission it waits for (see `of_agy_title`).
fn of_agy(event: &str) -> Result<()> {
    if !matches!(event, "SessionStart" | "PreInvocation" | "Stop") || std::io::stdin().is_terminal() {
        return Ok(());
    }
    let input = input()?;
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let Some(id) = text("conversationId") else { return Ok(()) };
    let program = programs::above(keys::AGY);
    if program.as_ref().is_some_and(|p| headless(&p.args)) && !subagent::inside() {
        return Ok(());
    }
    if let Some(root) = text("rootConversationId").filter(|root| *root != id) {
        return match event {
            "Stop" if input["fullyIdle"] != true => Ok(()),
            "Stop" => Ok(programs::open()?.subagent_ended(id, None, None)?),
            _ => guard::started(&programs::open()?, keys::AGY, root, id),
        };
    }
    if subagent::inside() {
        return Ok(());
    }
    let svc = programs::open()?;
    if let Some(p) = &program {
        // Another conversation in the same program: the one before is over.
        let mut sys = sysinfo::System::new();
        for other in svc.programs()?.iter().filter(|o| o.agent != id && o.pid == p.pid && programs::runs(&mut sys, o.pid, o.started)) {
            programs::close(&svc, other, crate::sidebar::watched())?;
        }
        let in_pane = mux::env_nonempty("TMUX_PANE").is_some();
        svc.put_program(&Program { agent: id.into(), pid: p.pid, started: p.started, seen_at: svc.now(), in_pane })?;
    }
    let (state, opens) = match event {
        "SessionStart" => (AgentState::Done, true),
        "PreInvocation" => (AgentState::Working, true),
        _ if input["fullyIdle"] == true => (AgentState::Done, false),
        _ => return Ok(()),
    };
    let open = if opens { place::opening_of(&svc, id, text("cwd").map(str::to_string))? } else { None };
    svc.report(Report { agent: id, kind: keys::AGY, state, open })?;
    if state == AgentState::Done {
        svc.no_subagents(id)?;
    }
    mux::mark_current_pane(id, false);
    if event == "SessionStart" {
        started();
    }
    Ok(())
}

/// Before agy uses a tool. `force_ask` asks also where the person said always to allow such a call.
fn before_agy_tool() -> Result<Option<String>> {
    if std::io::stdin().is_terminal() || !subagent::inside() && programs::above(keys::AGY).is_some_and(|p| headless(&p.args)) {
        return Ok(None);
    }
    let said = guard::agy(&input()?).map(|v| match v {
        Verdict::Refuse(why) => ("deny", why),
        Verdict::Ask(why) => ("force_ask", why),
    });
    Ok(said.map(|(decision, reason)| json!({"decision": decision, "reason": reason}).to_string()))
}

/// Before Claude Code uses a tool. This goes before what the person allowed for good.
fn before_claude_tool(input: &Value) -> Option<String> {
    let (decision, reason) = match guard::claude(input)? {
        Verdict::Refuse(why) => ("deny", why),
        Verdict::Ask(why) => ("ask", why),
    };
    Some(json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": decision, "permissionDecisionReason": reason}}).to_string())
}

/// The command that makes the title of agy's terminal, which stays as it is while that prints
/// nothing: only it is told that agy waits for a permission.
fn of_agy_title() -> Result<()> {
    if std::io::stdin().is_terminal() {
        return Ok(());
    }
    let input = input()?;
    let Some(id) = input["conversation_id"].as_str().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(()) };
    let svc = programs::open()?;
    let Some(agent) = svc.agent(id)? else { return Ok(()) };
    let pending = input["tool_confirmation_pending"] == true;
    let state = match agent.state {
        AgentState::Working if pending => AgentState::Waiting,
        AgentState::Waiting if !pending && input["agent_state"].as_str() == Some("idle") => AgentState::Done,
        AgentState::Waiting if !pending => AgentState::Working,
        _ => return Ok(()),
    };
    svc.report(Report { agent: id, kind: keys::AGY, state, open: None })?;
    Ok(())
}

/// An agent opens: the sidebar comes along, and a new release is looked for.
fn started() {
    crate::sidebar::auto();
    crate::update::look(crate::update::Why::Day);
}

/// Whether the person opened this agent in a terminal, not a program that runs it: one that a
/// program runs is part of the work of whoever started it.
fn opened_by_the_person() -> bool {
    std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_none_or(|v| v == "cli")
}

fn input() -> Result<Value> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    Ok(serde_json::from_str(&input)?)
}

/// The hooks of Claude Code: what to print, if anything.
fn of_claude(event: &str) -> Result<Option<String>> {
    // What a subagent starts in its turn needs a route too, and is counted.
    let within = subagent::inside() && matches!(event, "PreToolUse" | "SubagentStart" | "SubagentStop");
    if subagent::inside() && !within || !opened_by_the_person() && !within || std::io::stdin().is_terminal() {
        return Ok(None);
    }
    // The state, and whether it may be new.
    let (state, opens) = match event {
        "PreToolUse" => return Ok(before_claude_tool(&input()?)),
        "SubagentStart" | "SubagentStop" => return guard::claude_subagent(&input()?, event == "SubagentStop").map(|()| None),
        "SessionStart" => (AgentState::Done, true),
        "UserPromptSubmit" => (AgentState::Working, true),
        "PostToolUse" => (AgentState::Working, false),
        "PermissionRequest" => (AgentState::Waiting, false),
        "Stop" => (AgentState::Done, false),
        "SessionEnd" => (AgentState::Closed, false),
        _ => return Ok(None),
    };
    let input = input()?;
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let Some(id) = text("session_id") else { return Ok(None) };

    // Clearing goes on with the same work, under a new id.
    let cleared = mux::env_nonempty("TMUX_PANE").is_some()
        && matches!((event, text("source"), text("reason")), ("SessionStart", Some("clear"), _) | ("SessionEnd", _, Some("clear")));
    if cleared && state == AgentState::Closed {
        return Ok(None);
    }

    let svc = programs::open()?;
    if cleared {
        if let Some(old) = mux::current_mark() {
            svc.cleared(&old, id)?;
        }
    }
    // A tool call mostly finds the agent working already; its pane has been marked since.
    if event == "PostToolUse" && svc.agent(id)?.is_none_or(|a| a.state == state) {
        return Ok(None);
    }
    let open = if opens { place::opening_of(&svc, id, text("cwd").map(str::to_string))? } else { None };
    svc.report(Report { agent: id, kind: keys::CLAUDE, state, open })?;
    if event == "SessionEnd" || event == "Stop" && none_left(&input) {
        svc.no_subagents(id)?;
    }
    mux::mark_current_pane(id, state == AgentState::Closed);
    if event == "SessionStart" {
        started();
    }
    Ok(None)
}
