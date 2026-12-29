//! `dwa hook <event>`: what the hooks of agents run. It tells dwa what the agent
//! does, and refuses the start of a subagent without a route. An agent is told nothing else.
//!
//! It runs on every tool call, and the agent waits for it: it reaches no network, and a report
//! that changes nothing only reads.

use crate::{guard, mux, place, programs, subagent};
use anyhow::Result;
use dwa_core::model::{AgentState, Program};
use dwa_core::service::Report;
use dwa_provider::{Doing, Event, Provider, Step};
use serde_json::Value;
use std::io::{IsTerminal, Read, Write};
use std::panic::AssertUnwindSafe;

/// The agent kind and the event, when this process is `dwa hook [--agent <kind>] <event>`; not
/// for `dwa hook --help`.
pub fn event() -> Option<(String, String)> {
    let mut args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    if args.next()? != "hook" {
        return None;
    }
    let mut agent = dwa_provider::unnamed().name().to_string();
    let mut event = args.next().unwrap_or_default();
    if event == "--agent" {
        agent = args.next().unwrap_or_default();
        event = args.next().unwrap_or_default();
    }
    (!matches!(event.as_str(), "--help" | "-h")).then_some((agent, event))
}

/// Whatever fails, a panic included, it says nothing on standard error and succeeds.
pub fn run(agent: &str, event: &str) {
    let Some(p) = dwa_provider::named(agent) else { return };
    std::panic::set_hook(Box::new(|_| {}));
    mux::wait_at_most(std::time::Duration::from_secs(1));
    let done = std::panic::catch_unwind(AssertUnwindSafe(|| of(p, event)));
    let said = done.ok().and_then(Result::ok).flatten();
    if let Some(line) = said.or_else(|| p.nothing(event).map(str::to_string)) {
        let _ = writeln!(std::io::stdout(), "{line}");
    }
}

/// What to print, if anything.
fn of(p: &dyn Provider, event: &str) -> Result<Option<String>> {
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let input = input()?;
    let Some(said) = p.event(event, &input) else { return Ok(None) };
    if let Event::Permission { id, pending, idle } = &said {
        return permission(p, id, *pending, *idle).map(|()| None);
    }
    // What a subagent starts in its turn needs a route too, and is counted.
    let inside = subagent::inside();
    let program = if !inside && p.ends_unsaid() { programs::above(p.name()) } else { None };
    if !inside && !p.by_person(program.as_ref().map(|r| r.args.as_slice())) {
        return Ok(None);
    }
    match said {
        Event::Tool => return Ok(guard::check(p, &input).map(|v| p.answer(&v))),
        Event::Subagent { by, id, kind, ended } => guard::subagent(p, &by, &id, kind.as_deref(), ended, &input)?,
        Event::Agent(doing) if !inside => agent(p, &doing, program)?,
        _ => {}
    }
    Ok(None)
}

/// An agent does something. `program` is the process that runs it, when its end is not said (see
/// `programs`).
fn agent(p: &dyn Provider, doing: &Doing, program: Option<programs::Running>) -> Result<()> {
    let id = doing.id.as_str();
    // The state, and whether it may be new.
    let (state, opens) = match doing.step {
        Step::Opened => (AgentState::Done, true),
        Step::Began => (AgentState::Working, true),
        Step::Used | Step::GoesOn => (AgentState::Working, false),
        Step::Asked => (AgentState::Waiting, false),
        Step::Stopped => (AgentState::Done, false),
        Step::Closed => (AgentState::Closed, false),
    };
    let in_pane = mux::env_nonempty("TMUX_PANE").is_some();
    let cleared = in_pane && doing.cleared;
    if cleared && state == AgentState::Closed {
        return Ok(());
    }

    let svc = programs::open()?;
    if let Some(r) = &program {
        // Another conversation in the same program: the one before is over.
        let mut sys = sysinfo::System::new();
        for other in svc.programs()?.iter().filter(|o| o.agent != id && o.pid == r.pid && programs::runs(&mut sys, o.pid, o.started)) {
            programs::close(&svc, other, crate::sidebar::watched())?;
        }
        svc.put_program(&Program { agent: id.into(), pid: r.pid, started: r.started, seen_at: svc.now(), in_pane })?;
    }
    if cleared {
        if let Some(old) = mux::current_mark() {
            svc.cleared(&old, id)?;
        }
    }
    // A tool call mostly finds the agent working already; its pane has been marked since.
    if doing.step == Step::GoesOn || doing.step == Step::Used && svc.agent(id)?.is_none_or(|a| a.state == state) {
        return Ok(());
    }
    let open = if opens { place::opening_of(&svc, id, doing.cwd.clone())? } else { None };
    svc.report(Report { agent: id, kind: p.name(), state, open })?;
    if doing.alone {
        svc.no_subagents(id)?;
    }
    mux::mark_current_pane(id, state == AgentState::Closed);
    if doing.step == Step::Opened {
        started();
    }
    Ok(())
}

/// The agent `id` waits for a permission, or no longer does.
fn permission(p: &dyn Provider, id: &str, pending: bool, idle: bool) -> Result<()> {
    let svc = programs::open()?;
    let Some(agent) = svc.agent(id)? else { return Ok(()) };
    let state = match agent.state {
        AgentState::Working if pending => AgentState::Waiting,
        AgentState::Waiting if !pending && idle => AgentState::Done,
        AgentState::Waiting if !pending => AgentState::Working,
        _ => return Ok(()),
    };
    svc.report(Report { agent: id, kind: p.name(), state, open: None })?;
    Ok(())
}

/// An agent opens: the sidebar comes along, and a new release is looked for.
fn started() {
    crate::sidebar::auto();
    crate::update::look(crate::update::Why::Day);
}

fn input() -> Result<Value> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    Ok(serde_json::from_str(&input)?)
}
