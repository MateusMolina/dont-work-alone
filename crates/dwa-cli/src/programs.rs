//! The programs of agents that do not say when they end, such as `agy`:
//! which process ran their hooks, whether it still runs, and what to do once it does not.

use crate::{mux, sidebar, Svc};
use anyhow::Result;
use dwa_core::model::Program;
use dwa_core::route::Process;
use std::ffi::OsString;
use std::path::Path;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A process that runs an agent.
pub struct Running {
    pub pid: i64,
    /// Tells it from a later one with the same number.
    pub started: i64,
    /// What it was started with, its own name left out.
    pub args: Vec<String>,
}

fn look_at(sys: &mut System, pid: Pid) -> Option<&sysinfo::Process> {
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
            return Some(Running { pid: i64::from(pid.as_u32()), started: started(p), args });
        }
        pid = p.parent()?;
    }
    None
}

/// When a process started, to tell it from a later one with the same number. On Linux in ticks
/// since the boot: its time of day is reckoned from that of the boot, which moves with every
/// correction of the clock.
fn started(p: &sysinfo::Process) -> i64 {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", p.pid())).ok();
    // The name, in brackets, may hold anything; the 20th word after it is the start.
    let ticks = stat.and_then(|s| s.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok());
    ticks.unwrap_or(p.start_time() as i64)
}

/// Whether the process `pid`, started then, still runs. An older dwa recorded the time of day.
pub fn runs(sys: &mut System, pid: i64, when: i64) -> bool {
    let is = |p: &sysinfo::Process| started(p) == when || (p.start_time() as i64 - when).abs() <= 2;
    u32::try_from(pid).is_ok_and(|pid| look_at(sys, Pid::from_u32(pid)).is_some_and(is))
}

/// This process.
pub fn this() -> Process {
    let pid = std::process::id();
    Process { pid: i64::from(pid), started: look_at(&mut System::new(), Pid::from_u32(pid)).map_or(0, started) }
}

/// Asks processes to end. One that was suspended hears it only when it goes on.
pub fn end(pids: &[&str]) {
    for signal in ["-TERM", "-CONT"].iter().filter(|_| !pids.is_empty()) {
        let _ = std::process::Command::new("kill").arg(signal).args(pids).stderr(std::process::Stdio::null()).status();
    }
}

/// Ends the process `pid` and all that it started: asks them to, or with `now` does not ask.
pub fn end_all(pid: u32, now: bool) {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut all = vec![Pid::from_u32(pid)];
    let mut at = 0;
    while let Some(of) = all.get(at).copied() {
        all.extend(sys.processes().values().filter(|p| p.parent() == Some(of) && p.thread_kind().is_none()).map(|p| p.pid()));
        at += 1;
    }
    let pids: Vec<String> = all.iter().map(ToString::to_string).collect();
    let pids: Vec<&str> = pids.iter().map(String::as_str).collect();
    if now {
        let _ = std::process::Command::new("kill").arg("-KILL").args(&pids).stderr(std::process::Stdio::null()).status();
    } else {
        end(&pids);
    }
}

/// Reports as closed the agents whose program has ended.
pub fn close_ended(svc: &Svc, watched: bool) -> Result<()> {
    let all = svc.programs()?;
    if all.is_empty() {
        return Ok(());
    }
    let mut sys = System::new();
    all.iter().filter(|p| !runs(&mut sys, p.pid, p.started)).try_for_each(|p| close(svc, p, watched))
}

/// Reports the agent of `p` as closed: at the present while the sidebar is `watched`,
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
        assert_eq!(of(&["/x/agy"]).unwrap(), Vec::<String>::new());
        assert_eq!(of(&["vim", "notes", "agy"]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn a_process_that_runs_and_one_that_does_not() {
        let mut sys = System::new();
        let me = this();
        assert!(runs(&mut sys, me.pid, me.started));
        assert!(!runs(&mut sys, me.pid, me.started - 100), "another had its number");
        let time = look_at(&mut sys, Pid::from_u32(std::process::id())).unwrap().start_time() as i64;
        assert!(runs(&mut sys, me.pid, time - 1), "as an older dwa recorded it, the clock corrected since");
        assert!(!runs(&mut sys, -1, 0));
    }
}
