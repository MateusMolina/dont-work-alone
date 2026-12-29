//! Asking Claude Code and agy what is left of each pool.

use crate::route::{AGY, UNKNOWN};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How Claude Code is asked for what is left, by what its SDK uses: no model runs, no session is
/// kept, and the person's hooks and servers stay out of it.
const CLAUDE_ARGS: [&str; 10] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--settings",
    "{\"disableAllHooks\":true}",
];
const CLAUDE_ASKED: &str = "{\"type\":\"control_request\",\"request_id\":\"dwa\",\"request\":{\"subtype\":\"get_usage\",\"skip_behaviors\":true}}\n";
/// How long a program may take to say what is left, or which models it has.
pub const WAITS: Duration = Duration::from_secs(6);

pub const CLAUDE: &str = "claude";
pub const AGY_CLAUDE: &str = "agy-claude";
pub const AGY_GEMINI: &str = "agy-gemini";
pub const POOLS: [&str; 3] = [CLAUDE, AGY_CLAUDE, AGY_GEMINI];

/// What is left of a pool.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Left {
    /// Percent, of its tighter window.
    Percent(f64),
    Unknown,
    /// The program that draws on it is not on this machine.
    Absent,
}

pub struct Quota(HashMap<&'static str, Left>);

impl Quota {
    pub fn of(&self, pool: &str) -> f64 {
        match self.0.get(pool) {
            Some(Left::Percent(p)) => *p,
            Some(Left::Absent) => 0.0,
            _ => UNKNOWN,
        }
    }
}

impl std::fmt::Display for Quota {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (i, pool) in POOLS.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            match self.0.get(pool) {
                Some(Left::Percent(p)) => write!(f, "{sep}{pool} {p:.0}%")?,
                Some(Left::Absent) => write!(f, "{sep}{pool} none (agy is not on this machine)")?,
                _ => write!(f, "{sep}{pool} not known (taken as {UNKNOWN:.0}%)")?,
            }
        }
        Ok(())
    }
}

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
fn ask_with(program: &str, args: &[&str], input: Option<&str>, limit: Duration) -> Answer {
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
fn percent(p: f64) -> f64 {
    (p * 1e6).round() / 1e6
}

/// A window of a pool, as its program gives it.
#[derive(Debug, PartialEq)]
struct Window {
    pool: &'static str,
    /// Percent.
    used: f64,
}

/// From what Claude Code answers to `CLAUDE_ASKED`.
fn claude_windows(said: &str) -> Vec<Window> {
    let mut lines = said.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let Some(answer) = lines.find(|v| v["type"] == "control_response") else { return Vec::new() };
    let limits = &answer["response"]["response"]["rate_limits"];
    let one = |name: &str| {
        let w = &limits[name];
        let used = w["utilization_precise"].as_f64().or(w["utilization"].as_f64())?;
        Some(Window { pool: CLAUDE, used: percent(used) })
    };
    ["five_hour", "seven_day"].into_iter().filter_map(one).collect()
}

/// From `agy usage --json`.
fn agy_windows(usage: &Value) -> Vec<Window> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let of = |g: Value| {
        let pool = if g["name"].as_str()?.starts_with("Gemini") { AGY_GEMINI } else { AGY_CLAUDE };
        let one = |b: &Value| Some(Window { pool, used: percent(100.0 - b["remaining_fraction"].as_f64()? * 100.0) });
        Some(list(&g["buckets"]).iter().filter_map(one).collect::<Vec<_>>())
    };
    list(&usage["command"]["data"]["groups"]).into_iter().filter_map(of).flatten().collect()
}

/// What is left of a pool: of its tighter window.
fn left(windows: &[Window], pool: &str) -> Left {
    let of = windows.iter().filter(|w| w.pool == pool).map(|w| 100.0 - w.used);
    of.reduce(f64::min).map_or(Left::Unknown, |p| Left::Percent(percent(p.clamp(0.0, 100.0))))
}

/// What is left of each pool, as the programs say; what is not known counts as half.
pub fn quota() -> Quota {
    let (claude, agy) = std::thread::scope(|s| {
        let claude = s.spawn(|| ask_with(CLAUDE, &CLAUDE_ARGS, Some(CLAUDE_ASKED), WAITS));
        (claude.join().unwrap_or(Answer::Nothing), ask(AGY, &["usage", "--json"], WAITS))
    });
    let mut windows = match &claude {
        Answer::Said(said) => claude_windows(said),
        _ => Vec::new(),
    };
    if let Answer::Said(said) = &agy {
        windows.extend(serde_json::from_str(said).map_or(Vec::new(), |v| agy_windows(&v)));
    }
    let one = |pool| match agy {
        Answer::Absent if pool != CLAUDE => Left::Absent,
        _ => left(&windows, pool),
    };
    Quota(POOLS.into_iter().map(|p| (p, one(p))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_tighter_window_counts() {
        let claude = |limits: Value| {
            let said = json!({"type": "control_response", "response": {"subtype": "success", "response": {"rate_limits": limits}}});
            left(&claude_windows(&format!("{{\"type\":\"system\"}}\nnot json\n{said}\n")), CLAUDE)
        };
        assert_eq!(claude(json!({"five_hour": {"utilization": 71, "utilization_precise": 70.6}, "seven_day": {"utilization": 38.5}})), Left::Percent(29.4));
        assert_eq!(claude(json!({"five_hour": null, "seven_day": {"utilization": 100}})), Left::Percent(0.0));
        assert_eq!(claude(Value::Null), Left::Unknown);
        let refused = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"error\":\"Unsupported\"}}";
        assert_eq!(claude_windows(refused), Vec::new());
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"remaining_fraction": 0.29}, {"remaining_fraction": 1}]},
            {"name": "Claude and GPT models", "buckets": []}]}}});
        let agy = agy_windows(&usage);
        assert_eq!((left(&agy, AGY_CLAUDE), left(&agy, AGY_GEMINI)), (Left::Unknown, Left::Percent(29.0)));
    }
}
