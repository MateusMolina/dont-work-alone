//! `dwa run`: starts a subagent, waits until it ends, and records what it used (::run). All
//! programs are run alike: each answers one prompt, without a terminal, and says in JSON at its end what dwa records.

use crate::{cmd, mux, place, programs, Svc};
use anyhow::{bail, Context, Result};
use dwa_provider::{Ending, Task};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// In all that `dwa run` starts: the run it is part of.
const RUN: &str = "DWA_RUN";

/// How many bytes of a brief are given as they are, and how long a subagent asked to end may take.
const LONG: usize = 100_000;
const ENDS: Duration = Duration::from_secs(5);

/// Whether this process is part of a run: nobody is there to ask.
pub fn inside() -> bool {
    mux::env_nonempty(RUN).is_some()
}

/// The agent at the top, which gave away the run that this process is part of.
pub fn top(svc: &Svc) -> Option<String> {
    svc.run_of(&mux::env_nonempty(RUN)?).ok()?.by
}

/// What a program prints, as it comes.
fn read(mut out: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (send, said) = channel();
    std::thread::spawn(move || {
        let mut part = [0; 65536];
        while let Ok(n @ 1..) = out.read(&mut part) {
            if send.send(part[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    said
}

/// Has the program of the run do what the file `brief` says, and gives the status to end with.
/// `what` is the id of a run, or with `no_route`, why there is none, `<program>:<model>`.
pub fn run(svc: &Svc, what: &str, brief: &Path, no_route: Option<&str>) -> Result<i32> {
    let text = std::fs::read_to_string(brief).with_context(|| format!("reading {}", brief.display()))?;
    if text.trim().is_empty() {
        bail!("{} is empty: it says what the subagent has to do", brief.display());
    }
    let id = match no_route.map(str::trim) {
        None => svc.run_of(what)?.id,
        Some(_) if inside() => bail!("without a route only the person lets a subagent start, and nobody can ask them here: run `dwa route`"),
        Some("") => bail!("--no-route says why no route fits"),
        Some(_) => {
            let known = what.split_once(':').filter(|(p, m)| dwa_provider::named(p).is_some() && !m.is_empty());
            let Some((program, model)) = known else { bail!("without a route, say who does it: {}, not '{what}'", dwa_provider::choice("{}:<model>")) };
            svc.unrouted(cmd::own_agent(svc)?.as_deref(), program, Some(model))?.id
        }
    };
    let (run, start) = svc.begin(&id, programs::this())?;
    let by = dwa_provider::named(&run.runner).unwrap_or_else(dwa_provider::unnamed);
    let program = by.name();
    // Where a worktree keeps its commits.
    let git = Command::new("git").args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).stderr(Stdio::null()).output();
    let also = git.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let also = also.map_or_else(place::cwd_string, Ok)?;
    // It names the run, and so never starts with a `-`. A long one is no argument for a program.
    let prompt = match text.len() {
        ..LONG => format!("[run {}] {text}", run.id),
        _ => format!("[run {}] Read the file {} and do what it says.", run.id, std::path::absolute(brief)?.display()),
    };
    let goes_on = svc.conversation(&run.id)?;
    let args = by.arguments(&Task { prompt: &prompt, model: run.model.as_deref().unwrap_or(&run.tier), also: &also, conversation: goes_on.as_deref() });

    // Asked to end, it asks the subagent, and says how that ended.
    let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM])?;
    let child = Command::new(program).args(&args).env(RUN, &run.id).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            svc.over(&start, Ending { failed: true, ..Ending::default() })?;
            return Err(e).with_context(|| format!("starting {program}"));
        }
    };
    let pid = child.id();
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            programs::end_all(pid, false);
            std::thread::sleep(ENDS);
            programs::end_all(pid, true);
        }
    });
    let parts = child.stdout.take().map(read);
    // Passed on, not inherited: else what it leaves running would hold that of `dwa run` open.
    let errors = child.stderr.take().map(read);
    let passes = std::thread::spawn(move || {
        for part in errors.iter().flatten() {
            let _ = std::io::stderr().write_all(&part);
        }
    });
    let status = child.wait()?;
    // What it left running may hold its output open; all of its own is there.
    let said: Vec<u8> = parts.iter().flat_map(|p| std::iter::from_fn(|| p.recv_timeout(Duration::from_millis(500)).ok())).flatten().collect();
    let since = Instant::now();
    while !passes.is_finished() && since.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let told = by.told(&said);
    let failed = told.end.failed || !status.success();

    // The answer first: whatever becomes of the record, the work is not lost.
    let mut text = told.answer;
    if !told.denied.is_empty() {
        text += &format!("\ndwa: it was not allowed to do this, and could not ask the person: {}. Ask them, if it is needed.", told.denied.join("; "));
    }
    if failed {
        text += &format!("\ndwa: it failed ({}).", if status.success() { "it gave no answer".into() } else { status.to_string() });
    }
    let shown = writeln!(std::io::stdout(), "{text}");
    svc.over(&start, Ending { failed, ..told.end }).context("the answer is above, but it could not be recorded")?;
    shown?;
    Ok(match status.code() {
        Some(0) => i32::from(failed),
        code => code.unwrap_or(1),
    })
}
