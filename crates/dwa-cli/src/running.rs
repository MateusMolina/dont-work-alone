//! Whether an agent session still runs in a pane without a mark, such as
//! one opened before dwa's hooks were there. Claude Code keeps `sessions/<pid>.json` for each of
//! its running programs; one that crashed leaves its file behind, so the process is looked at too.

use crate::mux::{self, Window};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
pub enum Place {
    /// The multiplexer's pane it runs in.
    Pane(Window),
    /// Its process id; it runs in no pane.
    Elsewhere(u32),
    /// Its process id; Claude Code runs it without a terminal of the person's.
    Background(u32),
}

/// Where the program that runs `agent_session_id` is, when Claude Code records one that still
/// runs. When it runs twice, one that is in a pane.
pub fn find(agent_session_id: &str) -> Option<Place> {
    if cfg!(windows) {
        return None; // it does not tell the terminal of a program
    }
    let running: Vec<(Recorded, String)> = recorded(&config_dir()?.join("sessions"), agent_session_id)
        .into_iter()
        .filter_map(|r| claude_tty(r.pid).map(|tty| (r, tty)))
        .collect();
    let (first, _) = running.first()?;
    let panes = mux::terminals();
    Some(match running.iter().find_map(|(_, tty)| pane_on(&panes, tty)) {
        Some(pane) => Place::Pane(pane),
        None if running.iter().all(|(r, _)| r.background) => Place::Background(first.pid),
        None => Place::Elsewhere(running.iter().find(|(r, _)| !r.background).map_or(first.pid, |(r, _)| r.pid)),
    })
}

/// The background session that the program of `agent_session_id` shows in place of its own, with
/// the pane titled `title`. Claude Code says of its program that it is parked, and of a background
/// session its name and whether nobody watches it. With its folder.
pub fn shown_by(agent_session_id: &str, title: &str) -> Option<(String, String)> {
    let files = std::fs::read_dir(config_dir()?.join("sessions")).ok()?;
    let all: Vec<Value> = files.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")).filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok()).collect();
    shown_among(&all, agent_session_id, title)
}

fn shown_among(all: &[Value], agent_session_id: &str, title: &str) -> Option<(String, String)> {
    all.iter().find(|v| v["sessionId"] == agent_session_id && v["parkedJobId"].is_string())?;
    let seen = |v: &&Value| v["kind"] == "bg" && v["unwatched"] != true && v["name"].as_str().is_some_and(|n| !n.is_empty() && title.ends_with(n));
    let v = all.iter().find(seen)?;
    Some((v["sessionId"].as_str()?.to_string(), v["cwd"].as_str().unwrap_or_default().to_string()))
}

fn config_dir() -> Option<PathBuf> {
    match mux::env_nonempty("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(dir.into()),
        None => directories::BaseDirs::new().map(|b| b.home_dir().join(".claude")),
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Recorded {
    pid: u32,
    background: bool,
}

/// The processes recorded in `dir` as running `agent_session_id`, still there or not.
fn recorded(dir: &Path, agent_session_id: &str) -> Vec<Recorded> {
    let Ok(files) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<Recorded> = files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| {
            let v: Value = serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok()?;
            if v["sessionId"].as_str() != Some(agent_session_id) {
                return None;
            }
            Some(Recorded { pid: v["pid"].as_u64()?.try_into().ok()?, background: v["kind"] == "bg" })
        })
        .collect();
    found.sort_unstable();
    found
}

/// The terminal of the process `pid`, when it runs and is Claude Code: another program may have
/// got the number since.
fn claude_tty(pid: u32) -> Option<String> {
    let out = Command::new("ps").args(["-o", "tty=,comm=", "-p", &pid.to_string()]).output().ok()?;
    claude_tty_of(&String::from_utf8_lossy(&out.stdout))
}

fn claude_tty_of(ps: &str) -> Option<String> {
    let (tty, program) = ps.trim().split_once(char::is_whitespace)?;
    let name = program.trim().rsplit('/').next()?;
    name.starts_with("claude").then(|| tty.to_string())
}

/// The pane whose terminal is `tty`, which `ps` names without `/dev/`.
fn pane_on(panes: &[(Window, String)], tty: &str) -> Option<Window> {
    panes.iter().find(|(_, t)| t.trim_start_matches("/dev/") == tty).map(|(w, _)| w.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_processes_recorded_for_a_conversation() {
        let dir = std::env::temp_dir().join(format!("dwa-running-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [
            ("12.json", r#"{"pid":12,"sessionId":"a"}"#),
            ("7.json", r#"{"pid":7,"sessionId":"a","kind":"bg"}"#),
            ("8.json", r#"{"pid":8,"sessionId":"b"}"#),
            ("9.json", "not json"),
            ("7.x.key", r#"{"pid":1,"sessionId":"a"}"#),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let found = recorded(&dir, "a");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [Recorded { pid: 7, background: true }, Recorded { pid: 12, background: false }]);
        assert!(recorded(&dir, "a").is_empty(), "no folder");
    }

    #[test]
    fn a_pane_that_shows_a_background_session() {
        let all = [
            serde_json::json!({"sessionId": "a", "kind": "interactive", "name": "Post", "parkedJobId": "b"}),
            serde_json::json!({"sessionId": "b", "kind": "bg", "name": "Post", "unwatched": true}),
            serde_json::json!({"sessionId": "c", "kind": "bg", "name": "Design", "cwd": "/x"}),
            serde_json::json!({"sessionId": "d", "kind": "interactive", "name": "Other"}),
        ];
        assert_eq!(shown_among(&all, "a", "✳ Design"), Some(("c".into(), "/x".into())));
        assert_eq!(shown_among(&all, "a", "Post"), None, "nobody watches it");
        assert_eq!(shown_among(&all, "d", "Design"), None, "it shows its own");
    }

    #[test]
    fn a_process_counts_only_while_it_is_claude() {
        assert_eq!(claude_tty_of("ttys002  claude\n").as_deref(), Some("ttys002"));
        assert_eq!(claude_tty_of("pts/3    /home/me/.local/bin/claude\n").as_deref(), Some("pts/3"));
        assert_eq!(claude_tty_of("ttys002  vim\n"), None);
        assert_eq!(claude_tty_of(""), None, "it has ended");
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
