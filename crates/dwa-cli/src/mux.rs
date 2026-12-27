//! The terminal multiplexer (`tmux`) and agent command templates.

use anyhow::{bail, Context, Result};
use dwa_core::time::Ts;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// The pane option holding an agent session's id.
pub const MARK: &str = "@dwa-agent-session";
/// The multiplexer session dwa opens windows in when it runs in none.
pub const DEFAULT_SESSION: &str = "dwa";

/// A window of the terminal multiplexer, addressed by session name and window index.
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

/// Splits a resume command at the spaces outside double quotes, removes the quotes, and
/// replaces `{id}` with `id`.
pub fn fill(template: &str, id: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut in_quotes = false;
    for c in template.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                cur.get_or_insert_default();
            }
            ' ' if !in_quotes => out.extend(cur.take()),
            _ => cur.get_or_insert_default().push(c),
        }
    }
    out.extend(cur);
    out.into_iter().map(|a| a.replace("{id}", id)).collect()
}

/// Milliseconds a call of tmux may take.
static LIMIT: AtomicU64 = AtomicU64::new(10_000);

/// From here on, waits no longer than `limit` for tmux.
pub fn wait_at_most(limit: Duration) {
    LIMIT.store(limit.as_millis() as u64, Ordering::Relaxed);
}

/// Runs tmux, and returns what it prints. One that does not answer is left behind, and not
/// waited for again.
pub fn tmux(args: &[&str]) -> Result<String> {
    let limit = LIMIT.load(Ordering::Relaxed);
    if limit == 0 {
        bail!("tmux does not answer");
    }
    let child = Command::new("tmux")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running `tmux` (is tmux installed and on PATH?)")?;
    let (send, answer) = mpsc::channel();
    std::thread::spawn(move || send.send(child.wait_with_output()));
    let Ok(out) = answer.recv_timeout(Duration::from_millis(limit)) else {
        LIMIT.store(0, Ordering::Relaxed);
        bail!("tmux does not answer");
    };
    let out = out.context("running `tmux`")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.is_empty() {
            bail!("tmux {} failed", args.first().copied().unwrap_or(""));
        }
        bail!("tmux: {err}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_string())
}

pub fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// Sets or removes `@dwa-agent-session` on `pane`.
pub fn mark_pane(pane: &str, id: &str, remove: bool) -> Result<()> {
    if remove {
        tmux(&["set-option", "-p", "-u", "-t", pane, MARK])?;
    } else {
        tmux(&["set-option", "-p", "-t", pane, MARK, id])?;
    }
    Ok(())
}

/// Removes the mark of an agent session from the pane that has it, if one does
pub fn unmark(id: &str) {
    if let Some(w) = find_window(id) {
        let _ = mark_pane(&w.pane_target(), id, true);
    }
}

/// If `TMUX_PANE` is set, marks (or unmarks for `closed`) that pane.
pub fn mark_current_pane(id: &str, remove: bool) {
    if let Some(pane) = env_nonempty("TMUX_PANE") {
        let _ = mark_pane(&pane, id, remove);
    }
}

/// The agent session whose mark is on the pane dwa runs in; none outside
/// the multiplexer.
pub fn current_mark() -> Option<String> {
    let pane = env_nonempty("TMUX_PANE")?;
    tmux(&["display-message", "-p", "-t", &pane, &format!("#{{{MARK}}}")]).ok().filter(|id| !id.is_empty())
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

/// Every pane of every multiplexer session, with its terminal.
pub fn terminals() -> Vec<(Window, String)> {
    let out = tmux(&["list-panes", "-a", "-F", "#{pane_tty}\t#{session_name}\t#{window_index}\t#{pane_index}"]).unwrap_or_default();
    out.lines().filter_map(|l| l.split_once('\t')).filter_map(|(tty, w)| Some((parse_window(w).ok()?, tty.to_string()))).collect()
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
/// or `dwa` otherwise. Returns `(session, exists)`.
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
/// on its pane.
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
/// a shell, and which shell (sh, bash, fish) depends on the multiplexer and on who called
/// dwa, so `cmd` itself is never put on that line: the line holds only characters no shell
/// interprets, and `run_agent` starts `cmd` with its arguments exactly as `fill` made them
pub fn window_command(cmd: &[String]) -> String {
    let json = serde_json::to_string(cmd).expect("a list of strings serializes");
    let hex: String = json.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{} {RUN_AGENT} {hex}", self_command())
}

/// How the window names this executable: its path, or `dwa` from `PATH` when the path holds a space or cannot be read.
fn self_command() -> String {
    crate::update::exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .filter(|s| !s.contains(' ') && !s.contains(['\'', '"', '$', '`', '(', ')', '&', ';', '#']))
        .unwrap_or_else(|| "dwa".to_string())
}

/// The path of this executable, or `dwa` from `PATH` when it cannot be read.
pub fn self_command_path() -> String {
    crate::update::exe().ok().and_then(|p| p.to_str().map(str::to_string)).unwrap_or_else(|| "dwa".to_string())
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
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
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

/// What `list-clients` says of a terminal, for `client`.
pub const CLIENTS: &str = "client #{client_control_mode} #{window_id} #{client_activity} #{?#{m:*focused*,#{client_flags}},1,0} #{?SSH_CONNECTION,1,0} #{client_name} #{client_session}";

/// A terminal that shows a tmux session.
#[derive(Clone, Debug, Default)]
pub struct Client {
    /// The window it shows.
    pub window: String,
    pub name: String,
    /// When something was last done in it, and whether it has the focus of the desktop, where
    /// the terminal tells.
    pub active: Ts,
    pub focused: bool,
    /// Whether it came over ssh: the person sits at another machine (r-one-clock).
    pub ssh: bool,
    pub session: String,
}

/// A line of `list-clients` in the format of `CLIENTS`, but not of a control client.
pub fn client(line: &str) -> Option<Client> {
    let f: Vec<&str> = line.strip_prefix("client 0 ")?.splitn(6, ' ').collect();
    let [window, active, focused, ssh, name, session] = f[..] else { return None };
    Some(Client { window: window.into(), active: active.parse().unwrap_or(0), focused: focused == "1", ssh: ssh == "1", name: name.into(), session: session.into() })
}

/// The terminal that shows the window of the pane dwa runs in, the one used last if several do.
pub fn here() -> Result<Option<Client>> {
    let Some(pane) = env_nonempty("TMUX_PANE") else { return Ok(None) };
    let here = tmux(&["display-message", "-p", "-t", &pane, "#{window_id}"])?;
    let clients = tmux(&["list-clients", "-F", CLIENTS])?;
    Ok(clients.lines().filter_map(client).filter(|c| c.window == here).max_by_key(|c| (c.active, c.focused)))
}

/// Goes to the window `window` (its id) in the terminal dwa runs in, in its own session if the
/// window is in it: no other terminal changes. False, with nothing done, when no terminal is
/// known to show it.
pub fn switch(window: &str) -> Result<bool> {
    let Some(c) = here()? else { return Ok(false) };
    let all = tmux(&["list-windows", "-a", "-F", "#{window_id}\t#{session_name}"])?;
    let sessions: Vec<&str> = all.lines().filter_map(|l| l.split_once('\t')).filter(|(w, _)| *w == window).map(|(_, s)| s).collect();
    let Some(session) = sessions.iter().find(|s| **s == c.session).or(sessions.first()) else { bail!("no window {window}") };
    tmux(&["switch-client", "-c", &c.name, "-t", &format!("={session}:{window}")])?;
    Ok(true)
}

/// Shows `win` in the terminal multiplexer: selects it in its session, with the agent's pane
/// active, not the sidebar beside it, and when running inside a client (`TMUX` set) switches
/// the client to its session, the one of the terminal this runs in when the window is in it.
pub fn show(win: &Window) -> Result<()> {
    let id = tmux(&["display-message", "-p", "-t", &win.window_target(), "#{window_id}"])?;
    if switch(&id)? {
        return tmux(&["select-pane", "-t", &format!("{id}.{}", win.pane)]).map(|_| ());
    }
    tmux(&["select-window", "-t", &win.window_target()])?;
    tmux(&["select-pane", "-t", &win.pane_target()])?;
    if env_nonempty("TMUX").is_some() {
        tmux(&["switch-client", "-t", &win.session])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_splits_outside_quotes_and_puts_the_id_in() {
        assert_eq!(fill("claude --resume {id}", "abc-1"), ["claude", "--resume", "abc-1"]);
        assert_eq!(
            fill(r#"my-agent  --name "hello world"  --id={id} "" "#, "u1"),
            ["my-agent", "--name", "hello world", "--id=u1", ""]
        );
    }

    #[test]
    fn window_command_keeps_each_argument_whatever_the_shell() {
        let odd = r#"Write it (see spec/): the repository's #4; "quoted" $HOME & `x` | y"#;
        let cmd = vec!["claude".to_string(), "--resume".to_string(), odd.to_string()];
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
}
