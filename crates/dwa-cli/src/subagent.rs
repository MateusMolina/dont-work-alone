//! `dwa run` and `dwa tell`: starts a subagent, passes on messages while it works, waits until it
//! ends, and records what it used (::run, ::tell). All programs are run alike: each takes JSON
//! lines on standard input, prints JSON lines on standard output, and stays open until its input
//! closes.

use crate::{cmd, mux, paths, place, programs, Svc};
use anyhow::{bail, Context, Result};
use dwa_provider::{Ending, Provider, Stream, Task, Tells, Told};
use dwa_route::Process;
use sha2::{Digest, Sha256};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// In all that `dwa run` starts: the run it is part of.
const RUN: &str = "DWA_RUN";

/// How many bytes of a brief are given as they are, and how long a subagent asked to end may take.
const LONG: usize = 100_000;
const ENDS: Duration = Duration::from_secs(5);
const ACK: u8 = b'k';
const MAX_TELL: u64 = 1_000_000;
const PROGRESS_MAX: usize = 120;
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// Formats one tool-progress line for standard error: one line, at most 120 characters.
fn progress_line(what: &str) -> String {
    let flat = what.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = format!("dwa: {flat}");
    if line.chars().count() > PROGRESS_MAX {
        line.chars().take(PROGRESS_MAX - 1).chain(['…']).collect()
    } else {
        line
    }
}

/// Whether this process is part of a run: nobody is there to ask.
pub fn inside() -> bool {
    mux::env_nonempty(RUN).is_some()
}

/// The agent at the top, which gave away the run that this process is part of.
pub fn top(svc: &Svc) -> Option<String> {
    svc.run_of(&mux::env_nonempty(RUN)?).ok()?.by
}

/// What a program prints on stderr, as it comes.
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

enum Out {
    Line(Vec<u8>),
    Eof,
}

/// What a program prints on stdout, one line at a time.
fn read_lines(out: impl Read + Send + 'static) -> Receiver<Out> {
    let (send, said) = channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(out);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => {
                    let _ = send.send(Out::Eof);
                    break;
                }
                Ok(_) => {
                    if send.send(Out::Line(std::mem::take(&mut buf))).is_err() {
                        break;
                    }
                }
            }
        }
    });
    said
}

/// Folder holding sockets for running subagents, accessible by the user alone.
fn tell_dir() -> Result<PathBuf> {
    let base = paths::location()?.dir().to_path_buf();
    let candidate = base.join("tell");
    // Unix socket paths are limited to ~104 bytes on macOS and 108 on Linux.
    let dir = if candidate.as_os_str().len() <= 75 {
        candidate
    } else {
        let mut hasher = Sha256::new();
        hasher.update(base.as_os_str().as_encoded_bytes());
        let hex = format!("{:x}", hasher.finalize());
        std::env::temp_dir().join(format!("dwa-tell-{}", &hex[..16]))
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// Removes sockets left behind by processes that crashed without cleaning up.
fn sweep_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let paths: Vec<(PathBuf, u32)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let pid: u32 = p.file_name()?.to_str()?.rsplit_once('.')?.1.parse().ok()?;
            Some((p, pid))
        })
        .collect();
    if paths.is_empty() {
        return;
    }
    let mut sys = System::new();
    let pids: Vec<Pid> = paths.iter().map(|(_, pid)| Pid::from_u32(*pid)).collect();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, ProcessRefreshKind::nothing());
    for (p, pid) in paths {
        if sys.process(Pid::from_u32(pid)).is_none() {
            let _ = std::fs::remove_file(p);
        }
    }
}

struct SocketGuard {
    path: PathBuf,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn bind_tell(run_id: &str) -> Result<(UnixListener, SocketGuard)> {
    let dir = tell_dir()?;
    sweep_stale(&dir);
    let path = dir.join(format!("{run_id}.{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok((listener, SocketGuard { path }))
}

fn close_socket(listener: &mut Option<UnixListener>, socket: &Option<SocketGuard>) {
    if let Some(s) = socket {
        let _ = std::fs::remove_file(&s.path);
    }
    listener.take();
}

/// Accepts any waiting `dwa tell` connections, passes each message on to the subagent's stdin, and
/// acknowledges only once written so no message is lost in silence.
fn accept_tells(listener: &UnixListener, stdin: &mut ChildStdin, by: &dyn Provider, pending: &mut usize) {
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let mut msg = String::new();
                if (&mut stream).take(MAX_TELL).read_to_string(&mut msg).is_err() || msg.trim().is_empty() {
                    continue;
                }
                let line = format!("{}\n", by.message(&msg));
                if stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_ok() {
                    if by.tells() == Tells::AfterTurn || *pending == 0 {
                        *pending += 1;
                    }
                    let _ = stream.write_all(&[ACK]);
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
}

/// Sends `message` to every running subagent of `id`, returning at once once handed over (::tell).
pub fn tell(svc: &Svc, id: &str, message: &str) -> Result<()> {
    let id = id.trim();
    if message.trim().is_empty() {
        bail!("message is empty: say what to tell run {id}");
    }
    let run = match svc.run_of(id) {
        Ok(r) => r,
        Err(_) => bail!("no run has the id '{id}' (to go on with an ended run: dwa route warm --kind <kind> --run <id>)"),
    };
    let dir = tell_dir()?;
    let prefix = format!("{}.", run.id);
    let mut sockets: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix)))
        .collect();
    sockets.sort();

    let mut sent = 0usize;
    for path in sockets {
        let mut stream = match UnixStream::connect(&path) {
            Ok(s) => s,
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        if stream.write_all(message.as_bytes()).is_ok() && stream.shutdown(Shutdown::Write).is_ok() {
            let mut ack = [0u8; 1];
            if stream.read_exact(&mut ack).is_ok() && ack == [ACK] {
                sent += 1;
            }
        }
    }

    if sent == 0 {
        bail!("run {} does not work any more, or cannot be told anything: to go on with it once it has ended, run `dwa route warm --kind {} --run {}`", run.id, run.kind, run.id);
    }
    let by = dwa_provider::named(&run.runner).unwrap_or_else(dwa_provider::unnamed);
    let when = match by.tells() {
        Tells::During => "seen during the work",
        Tells::AfterTurn => "seen after the present turn",
    };
    if sent == 1 {
        println!("told run {}: {when}", run.id);
    } else {
        println!("told {sent} subagents of run {}: {when}", run.id);
    }
    Ok(())
}

/// Fails while a `dwa run` still works in `conversation`: two at once would write to it.
pub fn free(svc: &Svc, conversation: &str) -> Result<()> {
    let mut sys = System::new();
    for v in svc.runs()? {
        let at_work = v.agents.iter().filter(|a| a.ended_at.is_none() && !a.continued && a.agent.as_deref() == Some(conversation));
        if at_work.filter_map(|a| Process::of(&a.start)).any(|p| programs::runs(&mut sys, p.pid, p.started)) {
            bail!("the subagent of run {} still works: wait until it ends, or end its `dwa run` first", v.run.id);
        }
    }
    Ok(())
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
        Some(_) if inside() && svc.routes()? => bail!("without a route only the person lets a subagent start, and nobody can ask them here: run `dwa route`"),
        Some("") => bail!("--no-route says why no route fits"),
        Some(_) => {
            let known = what.split_once(':').filter(|(p, m)| dwa_provider::named(p).is_some() && !m.is_empty());
            let Some((program, model)) = known else { bail!("without a route, say who does it: {}, not '{what}'", dwa_provider::choice("{}:<model>")) };
            svc.unrouted(cmd::own_agent(svc)?.as_deref(), program, Some(model))?.id
        }
    };
    if let Some(c) = svc.conversation(&id)? {
        free(svc, &c)?;
    }
    let (run, start) = svc.begin(&id, programs::this())?;
    let by = dwa_provider::named(&run.runner).unwrap_or_else(dwa_provider::unnamed);
    let program = by.name();
    // Where a worktree keeps its commits.
    let git = Command::new("git").args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).stderr(Stdio::null()).output();
    let also = git.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let also = also.map_or_else(place::cwd_string, Ok)?;
    // It names the run, and so never starts with a `-`. A long one is read from the file.
    let prompt = match text.len() {
        ..LONG => format!("[run {}] {text}", run.id),
        _ => format!("[run {}] Read the file {} and do what it says.", run.id, std::path::absolute(brief)?.display()),
    };
    let goes_on = svc.conversation(&run.id)?;
    let new = goes_on.is_none().then(|| by.new_conversation()).flatten();
    let args = by.arguments(&Task { model: run.model.as_deref().unwrap_or(&run.tier), also: &also, conversation: goes_on.as_deref(), new: new.as_deref() });
    let mut conversation = goes_on.clone().or_else(|| new.clone());
    // What it had used before, so that no token counts twice; None where that cannot be told.
    let before = match &goes_on {
        Some(c) => by.spent(c, &HashSet::new()).map(|(_, messages)| messages),
        None => Some(HashSet::new()),
    };

    // Asked to end, it asks the subagent, and says how that ended.
    let asked = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        signal_hook::flag::register(signal, asked.clone())?;
    }
    let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM])?;
    // Not every folder can hold a socket: then it works all the same, and `dwa tell` does not reach it.
    let (mut listener, socket) = bind_tell(&run.id).map_or((None, None), |(l, s)| (Some(l), Some(s)));

    let child = Command::new(program).args(&args).env(RUN, &run.id).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            close_socket(&mut listener, &socket);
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
    // Once it started: it may be killed, and `dwa run` with it.
    if let Some(c) = &conversation {
        // It works by now: what cannot be recorded does not stop it.
        let _ = svc.talks(&start, c);
    }

    let mut child_stdin = child.stdin.take();
    if let Some(stdin) = &mut child_stdin {
        let first = format!("{}\n", by.message(&prompt));
        let _ = stdin.write_all(first.as_bytes()).and_then(|()| stdin.flush());
    }

    let lines = child.stdout.take().map(read_lines);
    // Passed on, not inherited: else what it leaves running would hold that of `dwa run` open.
    let errors = child.stderr.take().map(read);
    let passes = std::thread::spawn(move || {
        for part in errors.iter().flatten() {
            let _ = std::io::stderr().write_all(&part);
        }
    });

    let mut pending: usize = 1;
    let mut results: Vec<Told> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    let mut last_step: Option<Instant> = None;
    let mut status = None;
    let mut eof = lines.is_none();

    let mut handle_line = |bytes: Vec<u8>, results: &mut Vec<Told>, raw: &mut Vec<u8>, conversation: &mut Option<String>, pending: &mut usize| {
        if results.is_empty() && raw.len() < 65536 {
            raw.extend_from_slice(&bytes);
        }
        let text = String::from_utf8_lossy(&bytes);
        for ev in by.stream(text.trim_end_matches(['\r', '\n'])) {
            match ev {
                Stream::Conversation(c) => {
                    if conversation.is_none() {
                        *conversation = Some(c.clone());
                        let _ = svc.talks(&start, &c);
                    }
                }
                Stream::Tool(what) => {
                    if !what.trim().is_empty() && last_step.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                        let mut err = std::io::stderr().lock();
                        let _ = writeln!(err, "{}", progress_line(&what));
                        let _ = err.flush();
                        last_step = Some(Instant::now());
                    }
                }
                Stream::Result(told) => {
                    if conversation.is_none() {
                        if let Some(c) = &told.end.conversation {
                            *conversation = Some(c.clone());
                            let _ = svc.talks(&start, c);
                        }
                    }
                    results.push(told);
                    *pending = pending.saturating_sub(1);
                }
            }
        }
    };

    if let Some(lines) = &lines {
        loop {
            match lines.recv_timeout(Duration::from_millis(20)) {
                Ok(Out::Line(bytes)) => {
                    handle_line(bytes, &mut results, &mut raw, &mut conversation, &mut pending);
                    while let Ok(msg) = lines.try_recv() {
                        match msg {
                            Out::Line(b) => handle_line(b, &mut results, &mut raw, &mut conversation, &mut pending),
                            Out::Eof => {
                                eof = true;
                                break;
                            }
                        }
                    }
                }
                Ok(Out::Eof) | Err(RecvTimeoutError::Disconnected) => eof = true,
                Err(RecvTimeoutError::Timeout) => {}
            }

            if eof {
                close_socket(&mut listener, &socket);
                child_stdin.take();
                break;
            }

            if let Ok(Some(s)) = child.try_wait() {
                status = Some(s);
                close_socket(&mut listener, &socket);
                child_stdin.take();
                break;
            }

            if let (Some(l), Some(s)) = (&listener, &mut child_stdin) {
                accept_tells(l, s, by, &mut pending);
            }

            if pending == 0 {
                close_socket(&mut listener, &socket);
                child_stdin.take();
                break;
            }
        }
    } else {
        close_socket(&mut listener, &socket);
        child_stdin.take();
    }

    let status = match status {
        Some(s) => s,
        None => loop {
            if let Ok(Some(s)) = child.try_wait() {
                break s;
            }
            if eof {
                break child.wait()?;
            }
            if let Some(lines) = &lines {
                match lines.recv_timeout(Duration::from_millis(20)) {
                    Ok(Out::Line(b)) => handle_line(b, &mut results, &mut raw, &mut conversation, &mut pending),
                    Ok(Out::Eof) | Err(RecvTimeoutError::Disconnected) => eof = true,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        },
    };

    // What it left running may hold its output open; all of its own is there.
    if !eof {
        if let Some(lines) = &lines {
            let deadline = Instant::now() + Duration::from_millis(500);
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match lines.recv_timeout(left) {
                    Ok(Out::Line(b)) => handle_line(b, &mut results, &mut raw, &mut conversation, &mut pending),
                    Ok(Out::Eof) | Err(_) => break,
                }
            }
        }
    }
    let since = Instant::now();
    while !passes.is_finished() && since.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut told = Told::combine(results, &raw);
    // One that was stopped says neither.
    let conversation = told.end.conversation.take().or(conversation);
    let failed = told.end.failed || !status.success();
    if let (Some(c), Some(before)) = (&conversation, &before) {
        if told.end.tokens.is_none() || (failed && !told.end.whole) {
            if let Some((used, _)) = by.spent(c, before) {
                told.end.tokens = Some(used.tokens);
            }
        }
    }
    told.end.conversation = conversation;

    // The answer first: whatever becomes of the record, the work is not lost.
    let mut text = told.answer;
    if !told.denied.is_empty() {
        text += &format!("\ndwa: it was not allowed to do this, and could not ask the person: {}. Ask them, if it is needed.", told.denied.join("; "));
    }
    if failed {
        text += &format!("\ndwa: it failed ({}).", if status.success() { "it gave no answer".into() } else { status.to_string() });
    }
    if asked.load(Ordering::Relaxed) && told.end.conversation.is_some() {
        text += &format!("\ndwa: asked to end. To go on with a correction: dwa route warm --kind {} --run {}", run.kind, run.id);
    }
    let shown = writeln!(std::io::stdout(), "{text}");
    svc.over(&start, Ending { failed, ..told.end }).context("the answer is above, but it could not be recorded")?;
    shown?;
    Ok(match status.code() {
        Some(0) => i32::from(failed),
        code => code.unwrap_or(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_line_is_one_line_and_at_most_120_chars() {
        assert_eq!(progress_line("Bash: echo hi\n  there"), "dwa: Bash: echo hi there");
        let long = progress_line(&format!("Bash: {}", "x".repeat(200)));
        assert_eq!(long.chars().count(), 120);
        assert!(long.ends_with('…'));
    }
}
