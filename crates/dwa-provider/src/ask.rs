//! Asking a program something that needs no model, and what is left of the pools.

use crate::Left;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a program may take to say what is left, or which models it has.
pub const WAITS: Duration = Duration::from_secs(6);

pub enum Answer {
    Said(String),
    Nothing,
    Absent,
}

/// What `program` prints, if it does within `limit`.
pub fn ask(program: &str, args: &[&str], limit: Duration) -> Answer {
    ask_with(program, args, None, limit)
}

/// `ask`, with `input` on its standard input.
pub(crate) fn ask_with(program: &str, args: &[&str], input: Option<&str>, limit: Duration) -> Answer {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let child = Command::new(program).args(args).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Answer::Absent,
        Err(_) => return Answer::Nothing,
    };
    // One that reads nothing may have ended before; dropped, it says that no more comes.
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        let _ = stdin.write_all(input.as_bytes());
    }
    let Some(mut out) = child.stdout.take() else { return Answer::Nothing };
    let (send, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = send.send(out.read_to_string(&mut text).map(|_| text));
    });
    let since = Instant::now();
    let text = said.recv_timeout(limit).ok().and_then(|r| r.ok());
    // It has closed its output, so it is about to end.
    while text.is_some() && since.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return text.map_or(Answer::Nothing, Answer::Said),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            _ => return Answer::Nothing,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Answer::Nothing
}

/// Free of the noise of a fraction: 0.29 is 29%, not 28.999999999999996%.
pub(crate) fn percent(p: f64) -> f64 {
    (p * 1e6).round() / 1e6
}

/// A window of a pool, as its program gives it.
#[derive(Debug, PartialEq)]
pub(crate) struct Window {
    pub(crate) pool: &'static str,
    /// Percent.
    pub(crate) used: f64,
}

/// What is left of a pool: of its tighter window.
pub(crate) fn left(windows: &[Window], pool: &str) -> Left {
    let of = windows.iter().filter(|w| w.pool == pool).map(|w| 100.0 - w.used);
    of.reduce(f64::min).map_or(Left::Unknown, |p| Left::Percent(percent(p.clamp(0.0, 100.0))))
}
