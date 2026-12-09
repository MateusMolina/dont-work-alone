//! The terminal multiplexer (`tmux` / `psmux`) and agent command templates
//! (spec/workspace.medl: @workspace/agent-kind-fill, @workspace/agent-mark,
//! @workspace/delegate-open, @workspace/window-session, @workspace/go, @workspace/go-resume).

use anyhow::{bail, Context, Result};
use std::process::Command;

/// The pane option holding an agent session's id (@workspace/mark).
pub const MARK: &str = "@dwa-agent-session";
/// The multiplexer session dwa opens windows in when it runs in none (@workspace/window-session).
pub const DEFAULT_SESSION: &str = "dwa";

/// A window of the terminal multiplexer, addressed by session name and window index so it
/// stays unique even on multiplexers (such as psmux) whose ids are per-session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub session: String,
    pub window: String,
    pub pane: String,
}

impl Window {
    pub fn window_target(&self) -> String {
        format!("{}:{}", self.session, self.window)
    }

    pub fn pane_target(&self) -> String {
        format!("{}:{}.{}", self.session, self.window, self.pane)
    }
}

/// Splits a command template at ASCII spaces outside double quotes, removes the quotes, and
/// replaces `{id}` with `id` and `{brief}` with `brief` as one argument, dropping a bare
/// `{brief}` token when there is no brief (@workspace/agent-kind-fill), and `{model}` with
/// `model`, dropping every token that contains it when there is none
/// (@workspace/agent-kind-fill-model).
pub fn fill(template: &str, id: &str, brief: Option<&str>, model: Option<&str>) -> Vec<String> {
    let brief = brief.filter(|b| !b.is_empty());
    let model = model.filter(|m| !m.is_empty());
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for c in template.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            ' ' if !in_quotes => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            _ => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }

    let mut out = Vec::with_capacity(tokens.len());
    for tok in tokens {
        if tok == "{brief}" && brief.is_none() {
            continue;
        }
        if model.is_none() && tok.contains("{model}") {
            continue;
        }
        let mut s = String::with_capacity(tok.len());
        let mut rest = tok.as_str();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("{id}") {
                s.push_str(id);
                rest = after;
            } else if let Some(after) = rest.strip_prefix("{model}") {
                if let Some(m) = model {
                    s.push_str(m);
                }
                rest = after;
            } else if let Some(after) = rest.strip_prefix("{brief}") {
                if let Some(b) = brief {
                    s.push_str(b);
                }
                rest = after;
            } else {
                let mut chars = rest.chars();
                if let Some(ch) = chars.next() {
                    s.push(ch);
                }
                rest = chars.as_str();
            }
        }
        out.push(s);
    }
    out
}

fn tmux(args: &[&str]) -> Result<String> {
    let out = Command::new("tmux")
        .args(args)
        .output()
        .context("running `tmux` (is tmux or psmux installed and on PATH?)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.is_empty() {
            bail!("tmux {} failed", args.first().copied().unwrap_or(""));
        }
        bail!("tmux: {err}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_string())
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// Sets or removes `@dwa-agent-session` on `pane` (@workspace/agent-mark).
pub fn mark_pane(pane: &str, id: &str, remove: bool) -> Result<()> {
    if remove {
        tmux(&["set-option", "-p", "-u", "-t", pane, MARK])?;
    } else {
        tmux(&["set-option", "-p", "-t", pane, MARK, id])?;
    }
    Ok(())
}

/// If `TMUX_PANE` is set, marks (or unmarks for `closed`) that pane (@workspace/agent-mark).
pub fn mark_current_pane(id: &str, remove: bool) {
    if let Some(pane) = env_nonempty("TMUX_PANE") {
        let _ = mark_pane(&pane, id, remove);
    }
}

/// Finds a window with a pane marked with `agent_session_id` across every multiplexer session.
pub fn find_window(agent_session_id: &str) -> Option<Window> {
    let out = tmux(&["list-panes", "-a", "-F", "#{session_name}\t#{window_index}\t#{pane_index}\t#{@dwa-agent-session}"]).ok()?;
    for line in out.lines() {
        let mut parts = line.splitn(4, '\t');
        let (Some(session), Some(window), Some(pane), Some(mark)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if mark == agent_session_id {
            return Some(Window { session: session.to_string(), window: window.to_string(), pane: pane.to_string() });
        }
    }
    None
}

fn parse_window(out: &str) -> Result<Window> {
    let line = out.lines().next().unwrap_or("");
    let mut parts = line.splitn(3, '\t');
    let (Some(session), Some(window), Some(pane)) = (parts.next(), parts.next(), parts.next()) else {
        bail!("unexpected tmux output: '{out}'");
    };
    Ok(Window { session: session.to_string(), window: window.to_string(), pane: pane.to_string() })
}

fn has_session(name: &str) -> bool {
    tmux(&["list-sessions", "-F", "#{session_name}"]).is_ok_and(|out| out.lines().any(|l| l == name))
}

/// The multiplexer session to open a window in: `TMUX_PANE`'s session when running in one,
/// or `dwa` otherwise (@workspace/window-session). Returns `(session, exists)`.
fn target_session() -> (String, bool) {
    if let Some(pane) = env_nonempty("TMUX_PANE") {
        if let Ok(sess) = tmux(&["display-message", "-p", "-t", &pane, "#{session_name}"]) {
            if !sess.is_empty() {
                return (sess, true);
            }
        }
    }
    let exists = has_session(DEFAULT_SESSION);
    (DEFAULT_SESSION.to_string(), exists)
}

/// Opens a new detached window in `folder` running `cmd` (from `fill`), in the target
/// multiplexer session (creating `dwa` if needed), and sets the mark for `agent_session_id`
/// on its pane (@workspace/delegate-open, @workspace/window-session, @workspace/go-resume).
pub fn open_window(folder: &str, cmd: &[String], agent_session_id: &str) -> Result<Window> {
    if cmd.is_empty() {
        bail!("the agent command template is empty");
    }
    let (sess, exists) = target_session();
    let fmt = "#{session_name}\t#{window_index}\t#{pane_index}";
    let target = format!("{sess}:");
    let mut args: Vec<&str> = if exists {
        vec!["new-window", "-d", "-t", &target, "-c", folder, "-P", "-F", fmt]
    } else {
        vec!["new-session", "-d", "-s", &sess, "-c", folder, "-P", "-F", fmt]
    };
    let name = window_name(cmd);
    args.extend(["-n", name.as_str()]);
    let launch = window_command(cmd);
    args.push(&launch);
    let out = tmux(&args)?;
    let win = parse_window(&out)?;
    mark_pane(&win.pane_target(), agent_session_id, false)?;
    Ok(win)
}

/// The hidden subcommand a window runs to start an agent: `dwa run-agent <hex>`.
pub const RUN_AGENT: &str = "run-agent";

/// The one command line a new window runs for `cmd`: `dwa run-agent <hex>`, the hex encoding
/// `cmd` as a JSON array. A multiplexer may join a window's command into one line and hand it to
/// a shell, and which shell (sh, bash, PowerShell) depends on the multiplexer and on who called
/// dwa, so `cmd` itself is never put on that line: the line holds only characters no shell
/// interprets, and `run_agent` starts `cmd` with its arguments exactly as `fill` made them
/// (@workspace/agent-kind-fill).
pub fn window_command(cmd: &[String]) -> String {
    let json = serde_json::to_string(cmd).expect("a list of strings serializes");
    let hex: String = json.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{} {RUN_AGENT} {hex}", self_command())
}

/// How the window names this executable: its path with forward slashes, which every shell
/// takes as it is, or `dwa` from `PATH` when the path holds a space or cannot be read.
fn self_command() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(|s| s.replace('\\', "/")))
        .filter(|s| !s.contains(' ') && !s.contains(['\'', '"', '$', '`', '(', ')', '&', ';', '#']))
        .unwrap_or_else(|| "dwa".to_string())
}

/// The window's name: the file stem of the agent's program, such as `claude`.
fn window_name(cmd: &[String]) -> String {
    std::path::Path::new(&cmd[0])
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("agent")
        .to_string()
}

/// Decodes what `window_command` encoded.
fn decode_command(hex: &str) -> Result<Vec<String>> {
    if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("run-agent: not a hex string");
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("checked hex"))
        .collect();
    let cmd: Vec<String> = serde_json::from_slice(&bytes).context("run-agent: not a command")?;
    if cmd.is_empty() {
        bail!("run-agent: empty command");
    }
    Ok(cmd)
}

/// Runs the agent command `window_command` encoded in `hex`, without a shell, and exits with
/// its exit status. When it fails, or cannot start, the window stays open until Enter, so the
/// person who goes to it reads why instead of seeing it vanish (as `claude --resume` does for a
/// conversation that never began).
pub fn run_agent(hex: &str) -> Result<()> {
    let cmd = decode_command(hex)?;
    let code = match Command::new(&cmd[0]).args(&cmd[1..]).status() {
        Ok(status) if status.success() => 0,
        Ok(status) => {
            let code = status.code().unwrap_or(1);
            hold(&format!("`{}` exited with status {code}", cmd[0]));
            code
        }
        Err(e) => {
            hold(&format!("could not run `{}`: {e}", cmd[0]));
            1
        }
    };
    std::process::exit(code);
}

fn hold(what: &str) {
    eprintln!("\ndwa: {what}. Press Enter to close this window.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// Shows `win` in the terminal multiplexer: selects it in its session, and when running inside
/// a client (`TMUX` set) switches the client to its session (@workspace/go).
pub fn show(win: &Window) -> Result<()> {
    tmux(&["select-window", "-t", &win.window_target()])?;
    if env_nonempty("TMUX").is_some() {
        tmux(&["switch-client", "-t", &win.session])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_splits_outside_quotes_and_substitutes_id_and_brief() {
        assert_eq!(
            fill("claude --session-id {id} {brief}", "abc-1", Some("fix the bug"), None),
            vec!["claude", "--session-id", "abc-1", "fix the bug"]
        );
        assert_eq!(
            fill("claude --session-id {id} {brief}", "abc-1", None, None),
            vec!["claude", "--session-id", "abc-1"]
        );
        assert_eq!(
            fill("claude --session-id {id} {brief}", "abc-1", Some(""), None),
            vec!["claude", "--session-id", "abc-1"]
        );
        assert_eq!(
            fill("claude --resume {id}", "abc-1", None, None),
            vec!["claude", "--resume", "abc-1"]
        );
    }

    #[test]
    fn fill_handles_quotes_spaces_and_does_not_reexpand_brief() {
        assert_eq!(
            fill(r#"my-agent  --name "hello world"  --id={id}  {brief}"#, "u1", Some("check {id} now"), None),
            vec!["my-agent", "--name", "hello world", "--id=u1", "check {id} now"]
        );
        assert_eq!(
            fill(r#"agent "" "{brief}""#, "u1", None, None),
            vec!["agent", ""]
        );
        assert_eq!(
            fill(r#"agent --msg="hi {brief}""#, "u1", Some("there"), None),
            vec!["agent", "--msg=hi there"]
        );
        assert_eq!(
            fill(r#"agent --msg="hi {brief}""#, "u1", None, None),
            vec!["agent", "--msg=hi "]
        );
    }

    #[test]
    fn window_command_keeps_the_brief_one_argument_whatever_the_shell() {
        let brief = r#"Write it (see spec/): the repository's #4; "quoted" $HOME & `x` | y"#;
        let cmd = fill("claude --session-id {id} --model={model} {brief}", "abc-1", Some(brief), Some("sonnet"));
        let line = window_command(&cmd);
        let mut words = line.split(' ');
        let (_exe, sub, hex) = (words.next().unwrap(), words.next().unwrap(), words.next().unwrap());
        assert_eq!(words.next(), None, "the line has three words: {line}");
        assert_eq!(sub, RUN_AGENT);
        assert!(
            line.chars().all(|c| c.is_ascii_alphanumeric() || " /:._-".contains(c)),
            "no character a shell interprets: {line}"
        );
        assert_eq!(decode_command(hex).unwrap(), cmd);
        assert_eq!(window_name(&cmd), "claude");
    }

    #[test]
    fn decode_command_rejects_what_window_command_cannot_make() {
        assert!(decode_command("zz").is_err());
        assert!(decode_command("616").is_err());
        assert!(decode_command(&"[]".bytes().map(|b| format!("{b:02x}")).collect::<String>()).is_err());
    }

    #[test]
    fn fill_leaves_out_arguments_with_model_when_there_is_none() {
        let open = "claude --session-id {id} --model={model} {brief}";
        assert_eq!(
            fill(open, "abc-1", Some("fix"), Some("sonnet")),
            vec!["claude", "--session-id", "abc-1", "--model=sonnet", "fix"]
        );
        assert_eq!(
            fill(open, "abc-1", Some("fix"), None),
            vec!["claude", "--session-id", "abc-1", "fix"]
        );
        assert_eq!(fill(open, "abc-1", None, Some("")), vec!["claude", "--session-id", "abc-1"]);
        assert_eq!(
            fill("agent --model {model}", "u1", None, Some("opus")),
            vec!["agent", "--model", "opus"]
        );
    }
}
