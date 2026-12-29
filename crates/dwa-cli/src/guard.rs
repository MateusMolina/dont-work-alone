//! What the hooks of agents do about subagents: one that `dwa run` does not start is
//! refused where the person turned routing on, unless they let it through (::switch, ::ask), and then it is counted and recorded.

use crate::{programs, route, subagent};
use anyhow::Result;
use dwa_provider::{Provider, Verdict};
use serde_json::Value;

/// What `p` is to say to a tool call, if anything.
pub fn check(p: &dyn Provider, input: &Value) -> Option<Verdict> {
    // The state is opened only for the few calls that there is something to say to.
    dwa_route::guard::check(p, input, subagent::inside(), &route::needs_no_route).filter(|_| programs::open().and_then(|svc| Ok(svc.routes()?)).unwrap_or(false))
}

/// `p` started the subagent `id` itself, in the session `session`, or that ended.
pub fn subagent(p: &dyn Provider, session: &str, id: &str, kind: Option<&str>, ended: bool, input: &Value) -> Result<()> {
    if kind.is_some_and(route::needs_no_route) {
        return Ok(());
    }
    let svc = programs::open()?;
    if ended {
        let (model, tokens) = p.used(input).map_or((None, None), |u| (u.model, Some(u.tokens)));
        return Ok(svc.subagent_ended(id, model, tokens)?);
    }
    let by = subagent::top(&svc).unwrap_or_else(|| session.to_string());
    if svc.agent(&by)?.is_some() {
        svc.subagent_started(&by, p.name(), id)?;
    }
    Ok(())
}
