//! What the hooks of claude and agy do about subagents: one that `dwa run` does not start is
//! refused, unless the person lets it through (::ask), and then it is counted and recorded.

use crate::{programs, route, subagent, Svc};
use anyhow::Result;
use dwa_route::guard::{self, Verdict};
use dwa_route::AGENT;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// `dwa hook PreToolUse` of Claude Code: what to say to the call, if anything.
pub fn claude(input: &Value) -> Option<Verdict> {
    guard::claude(input, subagent::inside(), &route::needs_no_route)
}

/// The same of agy.
pub fn agy(input: &Value) -> Option<Verdict> {
    guard::agy(input, subagent::inside())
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
    let not = main.and_then(|p| guard::used(p, &HashSet::new()).ok()).map(|u| u.messages).unwrap_or_default();
    let used = transcript.and_then(|t| guard::used(t, &not).ok());
    let (model, tokens) = used.map_or((None, None), |u| (u.model, Some(u.tokens)));
    Ok(svc.subagent_ended(id, model, tokens)?)
}
