//! Reverting the latest revertible action (@session/revertible-action, @session/revert,
//! @session/revert-fail).
//!
//! An action is recorded, in its own transaction, with the sessions it changed as they were
//! before and after it, and the focus, units and pauses that it, or a hook after it, can have
//! changed: those it did change and those that were open. With them goes a fingerprint of the
//! state as the action left it. What `dwa agent` and `dwa hook` change moves the fingerprint
//! along ([`carry`]); any other change, here or merged from another machine, leaves it
//! behind, and the action can no longer be reverted.

use crate::model::*;
use crate::store::Store;
use crate::time::Ts;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How long after it an action can be reverted, in seconds.
const WINDOW: Ts = 10 * 60;

/// The rows a revert works with, as they were at one moment.
pub struct Before {
    sessions: Vec<Session>,
    agents: Vec<AgentSession>,
    spans: Vec<Span>,
    units: Vec<Unit>,
    pauses: Vec<Pause>,
    runs: Vec<Run>,
}

pub fn before(store: &impl Store) -> Result<Before> {
    Ok(Before {
        sessions: store.sessions()?,
        agents: store.agents()?,
        spans: store.spans_between(Ts::MIN, Ts::MAX)?,
        units: store.units_between(Ts::MIN, Ts::MAX)?,
        pauses: store.pauses_between(Ts::MIN, Ts::MAX)?,
        runs: store.runs()?,
    })
}

#[derive(Serialize, Deserialize)]
struct Action {
    action: String,
    at: Ts,
    fingerprint: i64,
    /// Each session it changed, before and after; without an after, one it removed.
    sessions: Vec<(Session, Option<Session>)>,
    /// The agent sessions it removed.
    agents: Vec<AgentSession>,
    /// The runs of the sessions it removed: (run, session).
    #[serde(default)]
    runs: Vec<(String, Id)>,
    /// As they were before it.
    spans: Vec<Span>,
    units: Vec<Unit>,
    pauses: Vec<Pause>,
    /// The greatest ids of spans, units and pauses before it, and of sessions after it:
    /// whatever has a greater one came later.
    last: [Id; 4],
}

fn max(ids: impl Iterator<Item = Id>) -> Id {
    ids.max().unwrap_or(0)
}

/// Those of `before` that `after` lacks or holds otherwise, or that were open.
fn worth_keeping<T: Copy + PartialEq>(before: &[T], after: &[T], id: impl Fn(&T) -> Id, open: impl Fn(&T) -> bool) -> Vec<T> {
    let after: BTreeMap<Id, &T> = after.iter().map(|x| (id(x), x)).collect();
    before.iter().filter(|x| open(x) || after.get(&id(x)) != Some(x)).copied().collect()
}

/// Records `action`, just made at `at`, as the one to revert, when it changed anything.
pub fn record(store: &impl Store, action: &str, at: Ts, before: &Before) -> Result<()> {
    let after = self::before(store)?;
    let now: BTreeMap<Id, &Session> = after.sessions.iter().map(|s| (s.id, s)).collect();
    let sessions: Vec<(Session, Option<Session>)> = before
        .sessions
        .iter()
        .filter(|s| now.get(&s.id) != Some(s))
        .map(|s| (s.clone(), now.get(&s.id).map(|s| (*s).clone())))
        .collect();
    if sessions.is_empty() && before.spans == after.spans && before.units == after.units && before.pauses == after.pauses {
        return Ok(());
    }
    let removed = |id: Id| sessions.iter().any(|(s, after)| s.id == id && after.is_none());
    let runs = before.runs.iter().filter_map(|r| Some((r.id.clone(), r.session.filter(|s| removed(*s))?))).collect();
    let record = Action {
        action: action.to_string(),
        at,
        fingerprint: store.fingerprint()?,
        sessions,
        runs,
        agents: before.agents.iter().filter(|a| after.agents.iter().all(|b| b.id != a.id)).cloned().collect(),
        spans: worth_keeping(&before.spans, &after.spans, |s| s.id, |s| s.ended_at.is_none()),
        units: worth_keeping(&before.units, &after.units, |u| u.id, |u| u.ended_at.is_none()),
        pauses: worth_keeping(&before.pauses, &after.pauses, |p| p.id, |p| p.ended_at.is_none()),
        last: [
            max(before.spans.iter().map(|s| s.id)),
            max(before.units.iter().map(|u| u.id)),
            max(before.pauses.iter().map(|p| p.id)),
            max(after.sessions.iter().map(|s| s.id)),
        ],
    };
    save(store, &record)
}

fn save(store: &impl Store, a: &Action) -> Result<()> {
    let text = serde_json::to_string(a).map_err(|e| Error::Storage(format!("the revert record: {e}")))?;
    store.set_action(Some(&text))
}

/// The recorded action; none when there is no record this dwa can read.
fn recorded(store: &impl Store) -> Result<Option<Action>> {
    Ok(store.action()?.and_then(|t| serde_json::from_str(&t).ok()))
}

/// Runs `f`, a change that no command the person gave makes: it does not stop the recorded
/// action from being reverted.
pub fn carry<T>(store: &impl Store, now: Ts, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let action = match recorded(store)?.filter(|a| now - a.at <= WINDOW) {
        Some(a) if a.fingerprint == store.fingerprint()? => Some(a),
        _ => None,
    };
    let out = f()?;
    if let Some(mut a) = action {
        let fingerprint = store.fingerprint()?;
        if fingerprint != a.fingerprint {
            a.fingerprint = fingerprint;
            save(store, &a)?;
        }
    }
    Ok(out)
}

/// `now`, with what differs between `before` and `after` as it was before.
fn put_back(now: Session, before: &Session, after: &Session) -> Session {
    macro_rules! fields {
        ($($f:ident),*) => { Session { $($f: if before.$f == after.$f { now.$f } else { before.$f.clone() },)* ..now } };
    }
    fields!(goal, task, result, result_at, cancelled, started_at, ended_at)
}

/// Puts back what the recorded action changed, if it is still the latest change and at most
/// `WINDOW` seconds old at `now`, and forgets it. What hooks changed since may leave the focus
/// with a session they ended: the caller cuts it (`timeline::one_attention`).
pub fn revert(store: &impl Store, now: Ts) -> Result<Reverted> {
    let a = recorded(store)?.ok_or_else(|| {
        Error::invalid("nothing to revert: no action that can be reverted was made on this machine since the last revert")
    })?;
    if now - a.at > WINDOW {
        return Err(Error::invalid(format!(
            "`dwa {}` was more than {} minutes ago: change the session with `dwa edit` instead",
            a.action,
            WINDOW / 60
        )));
    }
    if store.fingerprint()? != a.fingerprint {
        return Err(Error::invalid(format!(
            "the state has changed since `dwa {}`: reverting it would undo that too (change the session with `dwa edit` instead)",
            a.action
        )));
    }

    // The focus and the units as they were, but not what an agent was told of a unit since.
    let [span, unit, pause, session] = a.last;
    for s in store.spans_between(Ts::MIN, Ts::MAX)?.iter().filter(|s| s.id > span) {
        store.remove_span(s.id)?;
    }
    let units: BTreeMap<Id, Unit> = store.units_between(Ts::MIN, Ts::MAX)?.into_iter().map(|u| (u.id, u)).collect();
    for id in units.keys().filter(|id| **id > unit) {
        store.remove_unit(*id)?;
    }
    for p in store.pauses_between(Ts::MIN, Ts::MAX)?.iter().filter(|p| p.id > pause) {
        store.remove_pause(p.id)?;
    }
    for s in &a.spans {
        store.put_span(s)?;
    }
    for u in &a.units {
        let told = units.get(&u.id).filter(|n| n.started_at == u.started_at);
        store.put_unit(&Unit { alerted: told.map_or(u.alerted, |n| n.alerted), ..*u })?;
    }
    for p in &a.pauses {
        store.put_pause(p)?;
    }

    for g in &a.agents {
        if store.agent(&g.id)?.is_none() {
            store.put_agent(g)?;
        }
    }
    for (before, after) in &a.sessions {
        match (after, store.session(before.id)?) {
            (Some(after), Some(now)) => store.put_session(&put_back(now, before, after))?,
            (None, here) => {
                if let Some(mut other) = here {
                    // A hook started it since, under the id the removed one had: it gets the next.
                    other.id = max(store.sessions()?.iter().map(|s| s.id)) + 1;
                    store.put_session(&other)?;
                    for r in store.runs()?.into_iter().filter(|r| r.session == Some(before.id)) {
                        store.put_run(&Run { session: Some(other.id), ..r })?;
                    }
                }
                store.put_session(before)?;
                for r in store.runs()?.into_iter().filter(|r| a.runs.contains(&(r.id.clone(), before.id))) {
                    store.put_run(&Run { session: Some(before.id), ..r })?;
                }
            }
            // Closing its agent removed it since: only one that had ended before the action
            // (`dwa edit --reopen`) is there again.
            (Some(_), None) if !before.is_active() => store.put_session(before)?,
            (Some(_), None) => {}
        }
    }
    // A session a hook started since for an agent session that has its earlier one back.
    for s in store.sessions()?.into_iter().filter(|s| s.id > session) {
        let Some(agent) = &s.agent_session else { continue };
        if store.sessions_of(agent)?.iter().any(|o| o.id != s.id && o.is_active()) {
            store.remove_session(&s)?;
        }
    }
    store.set_action(None)?;
    Ok(Reverted { action: a.action, sessions: a.sessions.iter().map(|(s, _)| s.id).collect() })
}
