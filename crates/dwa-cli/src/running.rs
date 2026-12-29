//! Whether an agent session still runs in a pane without a mark, such as
//! one opened before dwa's hooks were there. A program may record its conversations that run; one
//! that crashed leaves its record behind, so the process is looked at too.

use crate::mux::{self, Window};
use crate::{programs, Svc};
use dwa_core::service::Status;
use dwa_provider::{continued, Provider, Session, ALL};
use std::process::Command;

pub enum Place {
    /// The multiplexer's pane it runs in.
    Pane(Window),
    /// Its process id; it runs in no pane.
    Elsewhere(u32),
    /// Its process id; this program runs it without a terminal of the person's.
    Background(u32, &'static dyn Provider),
}

/// Where the program that runs `agent_session_id` is, when it records one that still
/// runs. When it runs twice, one that is in a pane.
pub fn find(agent_session_id: &str) -> Option<Place> {
    ALL.into_iter().find_map(|p| found(p, agent_session_id))
}

fn found(p: &'static dyn Provider, id: &str) -> Option<Place> {
    let mut recorded: Vec<(u32, bool)> = p.sessions().into_iter().filter(|s| s.id == id).filter_map(|s| Some((s.pid?, s.background))).collect();
    recorded.sort_unstable();
    let running: Vec<(u32, bool, String)> = recorded.into_iter().filter_map(|(pid, background)| Some((pid, background, tty(pid, p.name())?))).collect();
    let (first, ..) = running.first()?;
    let panes = mux::terminals();
    Some(match running.iter().find_map(|(_, _, tty)| pane_on(&panes, tty)) {
        Some(pane) => Place::Pane(pane),
        None => match running.iter().find(|(_, background, _)| !background) {
            Some((pid, ..)) => Place::Elsewhere(*pid),
            None => Place::Background(*first, p),
        },
    })
}

/// What the programs record of their conversations.
pub fn sessions() -> Vec<Session> {
    ALL.iter().flat_map(|p| p.sessions()).collect()
}

/// The status, with the subagents that work now (::subagents). A conversation that went on in the
/// background is there once, as the session it goes on in: the one before may never say that it
/// stopped (::windows).
pub fn status(svc: &Svc) -> dwa_core::Result<Status> {
    let mut st = svc.status()?;
    let mut sys = sysinfo::System::new();
    st.settle(|p| programs::runs(&mut sys, p.pid, p.started));
    if !st.agents.is_empty() {
        let sessions = sessions();
        st.agents.retain(|a| continued(&sessions, &a.id).is_none());
    }
    Ok(st)
}

/// The terminal of the process `pid`, when it runs `program`: another one may have got the
/// number since.
fn tty(pid: u32, program: &str) -> Option<String> {
    let out = Command::new("ps").args(["-o", "tty=,comm=", "-p", &pid.to_string()]).output().ok()?;
    tty_of(&String::from_utf8_lossy(&out.stdout), program)
}

fn tty_of(ps: &str, program: &str) -> Option<String> {
    let (tty, runs) = ps.trim().split_once(char::is_whitespace)?;
    let name = runs.trim().rsplit('/').next()?;
    name.starts_with(program).then(|| tty.to_string())
}

/// The pane whose terminal is `tty`, which `ps` names without `/dev/`.
fn pane_on(panes: &[(Window, String)], tty: &str) -> Option<Window> {
    panes.iter().find(|(_, t)| t.trim_start_matches("/dev/") == tty).map(|(w, _)| w.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_counts_only_while_it_is_claude() {
        assert_eq!(tty_of("ttys002  claude\n", "claude").as_deref(), Some("ttys002"));
        assert_eq!(tty_of("pts/3    /home/me/.local/bin/claude\n", "claude").as_deref(), Some("pts/3"));
        assert_eq!(tty_of("ttys002  vim\n", "claude"), None);
        assert_eq!(tty_of("", "claude"), None, "it has ended");
    }

    #[test]
    fn finds_the_pane_of_a_terminal() {
        let window = |n: &str| Window { session: "0".into(), window: n.into(), pane: "1".into() };
        let panes = [(window("0"), "/dev/ttys001".to_string()), (window("1"), "/dev/ttys002".into()), (window("2"), "/dev/pts/3".into())];
        assert_eq!(pane_on(&panes, "ttys002"), Some(window("1")));
        assert_eq!(pane_on(&panes, "pts/3"), Some(window("2")));
        assert_eq!(pane_on(&panes, "ttys00"), None);
        assert_eq!(pane_on(&panes, "??"), None);
    }
}
