//! The programs of agents that do not say when they end, such as `agy` (@agent/agy-closed):
//! which process ran their hooks, whether it still runs, and what to do once it does not.

use crate::{mux, sidebar, Svc};
use anyhow::Result;
use dwa_core::model::Program;
use std::ffi::OsString;
use std::path::Path;
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A process that runs an agent.
pub struct Running {
    pub pid: i64,
    /// Tells it from a later one with the same number.
    pub started: i64,
    /// What it was started with, its own name left out.
    pub args: Vec<String>,
}

fn look_at(sys: &mut System, pid: Pid) -> Option<&Process> {
    let what = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, what);
    sys.process(pid)
}

/// The arguments of `name` when the command line `cmd` runs it, itself or as a script.
fn args_of(cmd: &[OsString], name: &str) -> Option<Vec<String>> {
    let at = cmd.iter().take(2).position(|a| Path::new(a).file_stem().is_some_and(|s| s == name))?;
    Some(cmd[at + 1..].iter().map(|a| a.to_string_lossy().into_owned()).collect())
}

/// The nearest process above this one that runs `name`.
pub fn above(name: &str) -> Option<Running> {
    let mut sys = System::new();
    let mut pid = look_at(&mut sys, Pid::from_u32(std::process::id()))?.parent()?;
    for _ in 0..8 {
        let p = look_at(&mut sys, pid)?;
        if let Some(args) = args_of(p.cmd(), name) {
            return Some(Running { pid: i64::from(pid.as_u32()), started: p.start_time() as i64, args });
        }
        pid = p.parent()?;
    }
    None
}

fn runs(sys: &mut System, p: &Program) -> bool {
    u32::try_from(p.pid).is_ok_and(|pid| look_at(sys, Pid::from_u32(pid)).is_some_and(|q| q.start_time() as i64 == p.started))
}

/// Reports as closed the agent sessions whose program has ended.
pub fn close_ended(svc: &Svc, watched: bool) -> Result<()> {
    let all = svc.programs()?;
    if all.is_empty() {
        return Ok(());
    }
    let mut sys = System::new();
    all.iter().filter(|p| !runs(&mut sys, p)).try_for_each(|p| close(svc, p, watched))
}

/// Reports the agent session of `p` as closed: at the present while the sidebar is `watched`,
/// which would have noticed, and otherwise at its last hook event.
pub fn close(svc: &Svc, p: &Program, watched: bool) -> Result<()> {
    svc.program_ended(p, if watched { svc.now() } else { p.seen_at })?;
    if p.in_pane {
        mux::unmark(&p.agent);
    }
    Ok(())
}

/// The state, for a command or a hook, once what ended before it is recorded.
pub fn open() -> Result<Svc> {
    let svc = crate::open()?;
    close_ended(&svc, sidebar::watched())?;
    Ok(svc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_that_runs_it() {
        let of = |cmd: &[&str]| args_of(&cmd.iter().map(OsString::from).collect::<Vec<_>>(), "agy");
        assert_eq!(of(&["agy", "-p", "hi"]).unwrap(), ["-p", "hi"]);
        assert_eq!(of(&["/bin/sh", "/x/agy", "-i"]).unwrap(), ["-i"]);
        assert_eq!(of(&["/x/agy.exe"]).unwrap(), Vec::<String>::new());
        assert_eq!(of(&["vim", "notes", "agy"]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn a_process_that_runs_and_one_that_does_not() {
        let mut sys = System::new();
        let me = look_at(&mut sys, Pid::from_u32(std::process::id())).unwrap().start_time() as i64;
        let p = |pid: i64, started: i64| Program { pid, started, ..Program::default() };
        assert!(runs(&mut sys, &p(i64::from(std::process::id()), me)));
        assert!(!runs(&mut sys, &p(i64::from(std::process::id()), me - 100)), "another had its number");
        assert!(!runs(&mut sys, &p(-1, 0)));
    }
}
