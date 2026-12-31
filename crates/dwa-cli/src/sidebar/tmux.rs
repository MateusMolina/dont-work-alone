//! What the sidebar does to a tmux server: its panes, its hooks, and the
//! icons in the names of windows.
//!
//! One operation, `place`, brings every window to what it should have, whatever happened
//! before; the hooks run it after everything that may call for it, and it changes nothing when
//! nothing is to be done. A lock keeps two from running at once.
//!
//! Placing panes and setting hooks is adapted from workmux (https://github.com/raine/workmux),
//! src/command/sidebar/tmux/{hooks,panes}.rs: Copyright (c) 2025 workmux contributors, MIT
//! licence; see THIRD_PARTY_LICENSES.

use super::float::{self, Rect, Spot};
use super::layout;
use super::view::Window;
pub use crate::mux::Client;
use crate::mux::{client, env_nonempty, self_command_path, tmux, CLIENTS, MARK};
use dwa_sync::lock::{self, Lock};
use anyhow::{Context, Result};
use dwa_core::model::Home;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// The width of the sidebar, and of the narrowest window that has one.
pub const WIDTH: u16 = 30;
/// Its width when it is thin, as it always is in a narrower window.
pub const THIN: u16 = 3;
const NARROWEST: u16 = 100;

/// An option of the server, `shown`, `thin`, or `off` once the person quit; none before it came.
const STATE: &str = "@dwa-sidebar";
/// On its panes: that they are its, the layout of the window before it and right after, the
/// last layout tried to give it its width, and how many other panes the window had.
const PANE: &str = "@dwa-sidebar-pane";
const BEFORE: &str = "@dwa-sidebar-before";
const AFTER: &str = "@dwa-sidebar-after";
const TRIED: &str = "@dwa-sidebar-tried";
const OTHERS: &str = "@dwa-sidebar-others";
/// On its pane while it floats: the size of its window, where tmux put it, and where dwa asked for.
/// Anywhere else in a window of that size, the person moved it.
const PUT: &str = "@dwa-sidebar-put";
/// On a window whose size changed since: then tmux may have moved the pane, and not the person.
const RESIZED: &str = "@dwa-sidebar-resized";
/// What tmux says of where a pane is, for `PUT`.
const GOT: &str = "#{window_width}x#{window_height} #{pane_left} #{pane_top} #{pane_width} #{pane_height}";
/// Beside the state of this machine: a file that is there while the sidebar floats, and one that
/// says where.
const FLOATS: &str = "float";
const SPOT: &str = "spot";
/// In the environment of a floating pane.
pub const FLOATS_ENV: &str = "DWA_SIDEBAR_FLOATS";
const OFF: &str = "off";
/// On a session, `1` when the sidebar is hidden there; none otherwise.
const HIDDEN: &str = "@dwa-sidebar-hidden";
/// On the panes of agents: the icon the name of their window shows.
const ICON: &str = "@dwa-sidebar-icon";

/// On the server, while the prefix key and `KEY` lead to the sidebar.
const BOUND: &str = "@dwa-sidebar-key";
const KEY: &str = "a";
/// On the server, while the screen of `q` is to come, now or in 5 minutes: which one.
const MORE: &str = "@dwa-sidebar-more";
/// The pane of the sidebar in the current window, or nothing.
const HERE: &str = "#{P:#{?#{@dwa-sidebar-pane},#{pane_id},}}";

/// The active pane of the current window, and the one that was before; nothing when that is the
/// sidebar.
const ACTIVE: &str = "#{P:#{?pane_active,#{?#{@dwa-sidebar-pane},,#{pane_id}},}}";
const LAST: &str = "#{P:#{?pane_last,#{?#{@dwa-sidebar-pane},,#{pane_id}},}}";

/// What is put before the name of a window: the icons of its panes.
const TOKEN: &str = "#{P:#{@dwa-sidebar-icon}}";
const FORMATS: [&str; 2] = ["window-status-format", "window-status-current-format"];

/// The index of our hooks, which leaves alone those of the person and of other programs.
const INDEX: &str = "[7077]";
/// After any of these a window may need the sidebar, or not any more, or another width; or
/// another window is looked at.
const HOOKS: [&str; 9] = [
    "window-linked",
    "window-resized",
    "window-layout-changed",
    "pane-exited",
    "session-window-changed",
    "window-pane-changed",
    "client-session-changed",
    "client-attached",
    "client-detached",
];

/// One of these comes whenever the person chooses a window, be it with a key, the mouse, or in a list
/// of tmux, and be it the one they are in. Not the keys: those are theirs to bind.
const CHOSEN: [&str; 3] = ["after-select-window", "session-window-changed", "client-session-changed"];
const CHOSEN_INDEX: &str = "[7078]";

/// The folder of what the panes of the sidebar share, beside the state and never synced.
pub fn dir() -> Result<PathBuf> {
    let loc = crate::paths::location()?;
    loc.check()?;
    let dir = loc.dir().join(".sidebar");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

fn locked() -> Result<Lock> {
    lock::exclusive(&dir()?.join("place"))
}

/// The lock of the one pane that does what is done once on this server.
pub fn lead_file() -> String {
    let socket = env_nonempty("TMUX").unwrap_or_default();
    let name = socket.split(',').next().and_then(|p| p.rsplit('/').next()).unwrap_or_default();
    format!("lead-{name}")
}

/// Changes when another program is in the place of the one the panes run.
pub fn renewed() -> String {
    dir().ok().and_then(|d| std::fs::read_to_string(d.join("renewed")).ok()).unwrap_or_default()
}

/// Tells every pane of the sidebar to look at tmux again.
pub fn nudge() {
    if let Ok(d) = dir() {
        let _ = std::fs::write(d.join("nudge"), "");
    }
}

/// `s` as one word of a shell.
fn shell_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The shell command that runs `dwa sidebar <what>` on the same state, wherever tmux runs it.
fn command(what: &str) -> String {
    let mut out = String::new();
    for key in [crate::HOME_ENV, crate::NOW_ENV] {
        if let Some(v) = env_nonempty(key) {
            out.push_str(&format!("{key}={} ", shell_word(&v)));
        }
    }
    if !out.is_empty() {
        out.insert_str(0, "env ");
    }
    format!("{out}{} sidebar {what}", shell_word(&self_command_path()))
}

/// `command`, as a tmux command that runs it in the background.
fn run_shell(command: &str) -> String {
    let mut quoted = String::new();
    for c in command.chars() {
        match c {
            '\\' | '"' | '$' => quoted.extend(['\\', c]),
            '#' => quoted.push_str("##"), // run-shell expands formats
            _ => quoted.push(c),
        }
    }
    format!("run-shell -b \"{quoted}\"")
}

/// Has tmux run `dwa sidebar <what>`, without waiting for it.
pub fn have_run(what: &str) -> Result<()> {
    tmux(&["run-shell", "-b", &command(what).replace('#', "##")]).map(|_| ())
}

/// A process in the foreground of a terminal, or suspended there.
struct Job {
    /// Without `/dev/`.
    tty: String,
    pid: String,
    suspended: bool,
    command: String,
}

impl Job {
    /// Whether it is an agent of the kind `kind`, itself or as a script; not `vim claude.md`.
    fn is(&self, kind: &str) -> bool {
        let base = |w: &str| w.rsplit('/').next().unwrap_or_default().to_string();
        let mut words = self.command.split_whitespace().map(base);
        let first = words.next().unwrap_or_default();
        let runs_scripts = ["sh", "bash", "dash", "zsh", "node", "bun", "deno"].contains(&first.as_str()) || first.to_lowercase().starts_with("python");
        first.contains(kind) || runs_scripts && words.next().is_some_and(|w| w.contains(kind))
    }

    /// The name of the program or of the script it runs; `None` for a shell that does neither.
    fn program(&self) -> Option<&str> {
        let base = |w: &'_ str| -> usize { w.rfind('/').map_or(0, |i| i + 1) };
        let mut words = self.command.split_whitespace();
        let first = words.next()?;
        let name = &first[base(first)..];
        // It waits for the agent of its window.
        if name == "dwa" && words.clone().next() == Some(crate::mux::RUN_AGENT) {
            return None;
        }
        if !matches!(name.trim_start_matches('-'), "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "tcsh" | "nu") {
            return Some(name);
        }
        while let Some(w) = words.next() {
            match w {
                // What this has it do are processes of their own.
                "-c" | "-lc" | "-ic" => return None,
                "--rcfile" | "--init-file" => drop(words.next()),
                _ if w.starts_with(['-', '+']) => {}
                script => return Some(&script[base(script)..]),
            }
        }
        None
    }
}

/// What runs in the terminals of this machine.
pub struct Jobs(Vec<Job>);

impl Jobs {
    pub fn now() -> Jobs {
        let ps = std::process::Command::new("ps").args(["-axww", "-o", "tty=,pid=,stat=,command="]).output();
        Jobs::parse(&ps.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default())
    }

    fn parse(ps: &str) -> Jobs {
        let one = |l: &str| {
            let mut words = l.split_whitespace();
            let (tty, pid, stat) = (words.next()?, words.next()?, words.next()?);
            let suspended = stat.starts_with('T');
            (stat.contains('+') || suspended).then(|| Job { tty: tty.into(), pid: pid.into(), suspended, command: words.collect::<Vec<_>>().join(" ") })
        };
        Jobs(ps.lines().filter_map(one).collect())
    }

    fn on<'a>(&'a self, tty: &'a str) -> impl Iterator<Item = &'a Job> {
        self.0.iter().filter(move |j| j.tty == tty)
    }

    /// The process of an agent of the kind `kind` in the terminal `tty`.
    pub fn agent<'a>(&'a self, tty: &'a str, kind: &str) -> Option<&'a str> {
        let of = |suspended: bool| self.on(tty).find(move |j| j.suspended == suspended && j.is(kind));
        of(false).or_else(|| of(true)).map(|j| j.pid.as_str())
    }

    /// The programs in the terminal `tty` beside the process `agent`, by process and name. What else
    /// is in the foreground with an agent is its own, and its to end.
    pub fn programs<'a>(&'a self, tty: &'a str, agent: Option<&'a str>) -> impl Iterator<Item = (&'a str, &'a str)> {
        let in_front = self.on(tty).any(|j| !j.suspended && Some(j.pid.as_str()) == agent);
        let beside = move |j: &&Job| Some(j.pid.as_str()) != agent && (j.suspended || !in_front);
        self.on(tty).filter(beside).filter_map(|j| Some((j.pid.as_str(), j.program()?)))
    }
}

/// Goes to a window of this tmux session.
pub fn select(window: &str) -> Result<()> {
    if crate::mux::switch(window)? {
        return Ok(());
    }
    tmux(&["select-window", "-t", window]).map(|_| ())
}

/// Opens the screen of a break on `client`.
pub fn splash(client: &str) -> Result<()> {
    popup(&["-c", client, "-B", "-w", "100%", "-h", "100%", &command("break")])
}

/// Opens the screen of `q` on the terminal used last, and waits until it is closed. With `again`
/// only when those are still the minutes the person asked for, and then until it could be shown:
/// tmux shows one popup at a time, and none without a terminal. Without, `q` then just quits.
pub fn goodbye(again: Option<String>) -> Result<()> {
    let more = || tmux(&["show-options", "-sqv", MORE]);
    let id = match &again {
        Some(id) => id.clone(),
        // One that failed halfway is finished.
        None if off() => return quit(),
        None => {
            let id = dwa_sync::seen::millis().to_string();
            tmux(&["set-option", "-s", MORE, &id])?;
            id
        }
    };
    let what = command(if again.is_some() { "bye --again" } else { "bye" });
    // The screen takes the id away once it is there.
    while more()? == id && !off() {
        std::process::Command::new("tmux").args(["display-popup", "-E", "-B", "-w", "100%", "-h", "100%", &what]).output()?;
        if more()? != id {
            break;
        }
        if again.is_none() {
            return quit();
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Ok(())
}

/// The screen of `q` is there.
pub fn bye_shown() -> Result<()> {
    tmux(&["set-option", "-su", MORE]).map(|_| ())
}

/// Presses `q` once more for the person, in 5 minutes.
pub fn bye_later() -> Result<()> {
    let id = dwa_sync::seen::millis().to_string();
    tmux(&["set-option", "-s", MORE, &id])?;
    tmux(&["run-shell", "-b", "-d", "300", &command(&format!("goodbye --again {id}")).replace('#', "##")])?;
    message("5 minutes more, then dwa asks again");
    Ok(())
}

/// Opens the stats over the window this pane is in.
pub fn stats() -> Result<()> {
    popup(&["-T", " stats ", "-w", "100", "-h", "85%", &command("stats")])
}

/// tmux answers only once the popup is closed.
fn popup(args: &[&str]) -> Result<()> {
    let mut child = std::process::Command::new("tmux")
        .args(["display-popup", "-E"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn state() -> Result<String> {
    tmux(&["show-options", "-sqv", STATE])
}

pub fn started() -> Result<bool> {
    Ok(matches!(state()?.as_str(), "shown" | "thin"))
}

/// Whether the person quit it on this tmux server.
pub fn off() -> bool {
    state().is_ok_and(|s| is_off(&s))
}

/// `hidden` is what a dwa before this one left there.
fn is_off(state: &str) -> bool {
    matches!(state, OFF | "hidden")
}

/// Whether every terminal that shows this tmux server came over ssh; before there is one, whether
/// the server was started so.
fn over_ssh() -> Result<bool> {
    let clients = tmux(&["list-clients", "-F", "#{client_control_mode}#{?SSH_CONNECTION,1,0}"])?;
    let mut real = clients.lines().filter_map(|l| l.strip_prefix('0')).peekable();
    if real.peek().is_some() {
        return Ok(real.all(|ssh| ssh == "1"));
    }
    Ok(tmux(&["show-environment", "-g"])?.lines().any(|l| l.starts_with("SSH_CONNECTION=")))
}

/// Shows the sidebar, as thin as the person has made it; with `auto`, not after they quit.
pub fn show(auto: bool) -> Result<()> {
    let _lock = locked()?;
    let state = state()?;
    if auto && is_off(&state) {
        return Ok(());
    }
    // ::one-clock: only at the machine the person sits at.
    let new = state.is_empty() || is_off(&state);
    if new && over_ssh()? {
        if auto {
            return Ok(());
        }
        anyhow::bail!("this tmux is reached over ssh: dwa runs on the machine you sit at");
    }
    // It comes as it was left on this machine.
    let thin = state == "thin" || new && dir()?.join("thin").exists();
    tmux(&["set-option", "-s", STATE, if thin { "thin" } else { "shown" }])?;
    hook_up()?;
    place_all(thin)?;
    nudge();
    super::track::tend();
    Ok(())
}

/// Has tmux run this program when it must: its hooks, its key, and the names of windows.
fn hook_up() -> Result<()> {
    let place = run_shell(&command("place"));
    for hook in HOOKS {
        tmux(&["set-hook", "-g", &format!("{hook}{INDEX}"), &place])?;
    }
    // Who chooses a window goes to it, and not to its sidebar, also when it is the one they are in (::go).
    let leave = format!("if-shell -F \"#{{{PANE}}}\" {{ {} }}", back());
    for hook in CHOSEN {
        tmux(&["set-hook", "-g", &format!("{hook}{CHOSEN_INDEX}"), &leave])?;
    }
    edit_formats(with_token)?;
    bind()
}

/// The same in a tmux where the sidebar is, for a program that took the place of another there:
/// what that one set may be other than what this one needs.
pub fn hook_up_again() -> Result<()> {
    let _lock = locked()?;
    let state = state()?;
    if state.is_empty() || is_off(&state) {
        return Ok(());
    }
    hook_up()
}

/// Makes it thin, or wide again; whether it is thin now (::thin).
pub fn toggle() -> Result<bool> {
    let _lock = locked()?;
    let thin = state()? != "thin";
    if floats() {
        // Where the person just moved it, as it is now.
        place_all(!thin)?;
    }
    tmux(&["set-option", "-s", STATE, if thin { "thin" } else { "shown" }])?;
    let kept = dir()?.join("thin");
    let _ = if thin { std::fs::write(kept, "") } else { std::fs::remove_file(kept) };
    place_all(thin)?;
    nudge();
    Ok(thin)
}

/// Makes the sidebar of a window its active pane.
fn go_to(window: &str) -> Result<()> {
    let bar = tmux(&["display-message", "-p", "-t", window, HERE])?;
    tmux(&["select-pane", "-t", &bar]).map(|_| ())
}

/// Whether the person wants it to float, on this machine.
pub fn floats() -> bool {
    dir().is_ok_and(|d| d.join(FLOATS).exists())
}

/// Makes it a floating pane, or one beside the others again (::float).
pub fn float() -> Result<()> {
    let _lock = locked()?;
    // tmux knows no such thing before it has floating panes.
    if tmux(&["display-message", "-p", "#{pane_floating_flag}"])?.is_empty() {
        message("this tmux has no floating panes");
        return Ok(());
    }
    let kept = dir()?.join(FLOATS);
    if kept.exists() {
        std::fs::remove_file(kept)?;
    } else {
        std::fs::write(kept, "")?;
    }
    place_all(state()? == "thin")?;
    nudge();
    Ok(())
}

/// Makes it wide, if the person made it thin; whether it is wide now.
pub fn not_thin() -> bool {
    state().is_ok_and(|s| s == "thin") && toggle().is_ok()
}

/// The process of the tmux server that `TMUX` names.
pub fn server() -> String {
    std::env::var("TMUX").unwrap_or_default().split(',').nth(1).unwrap_or_default().to_string()
}

/// Whether that process runs.
pub fn server_lives() -> bool {
    let pid = server();
    !pid.is_empty() && std::process::Command::new("ps").args(["-o", "pid=", "-p", &pid]).output().is_ok_and(|o| o.status.success())
}

/// Quits on this tmux server: leaves nothing of it there but that it is off, until `dwa` or a new
/// server. What counts sees it and stops the clock (::quit). A window that is zoomed keeps
/// its pane until it is no longer: the pane sees to that itself.
pub fn quit() -> Result<()> {
    let _lock = locked()?;
    tmux(&["set-option", "-s", STATE, OFF])?;
    // tmux lists the hooks of windows apart.
    for scope in ["-g", "-gw"] {
        for hook in our_hooks(&tmux(&["show-hooks", scope])?) {
            tmux(&["set-hook", "-gu", &hook])?;
        }
    }
    edit_formats(without_token)?;
    if is_ours(&bound()?) {
        tmux(&["unbind-key", "-T", "prefix", KEY])?;
    }
    tmux(&["set-option", "-su", BOUND])?;
    tmux(&["set-option", "-su", MORE])?;
    if let Ok(sessions) = tmux(&["list-sessions", "-F", &format!("#{{session_id}}\t#{{{HIDDEN}}}")]) {
        for (id, _) in sessions.lines().filter_map(|l| l.split_once('\t')).filter(|(_, h)| !h.is_empty()) {
            let _ = tmux(&["set-option", "-u", "-t", id, HIDDEN]);
        }
    }
    for p in snapshot()?.panes.iter().filter(|p| !p.icon.is_empty()) {
        set_icon(&p.id, "");
    }
    remove_all()?;
    nudge();
    // It says nothing: tmux would freeze the terminal, and the screen of `q` with it, for as long.
    Ok(())
}

fn remove_all() -> Result<()> {
    let windows = windows()?;
    for w in windows.iter().filter(|w| w.resized) {
        let _ = tmux(&["set-option", "-wu", "-t", &w.id, RESIZED]);
    }
    for w in windows.iter().filter(|w| !w.zoomed) {
        for b in w.panes.iter().filter(|p| p.sidebar) {
            let _ = remove(w, b);
        }
    }
    Ok(())
}

/// Our hooks among those `show-hooks` prints.
fn our_hooks(listed: &str) -> Vec<String> {
    let ours = |(name, command): &(&str, &str)| {
        name.ends_with(INDEX) && command.contains("sidebar place") || name.ends_with(CHOSEN_INDEX) && command.contains(PANE)
    };
    listed.lines().filter_map(|l| l.split_once(' ')).filter(ours).map(|(name, _)| name.to_string()).collect()
}

/// Says something on the terminals, where the pane is too thin for it.
pub fn message(what: &str) {
    let _ = tmux(&["display-message", "-d", "4000", &what.replace('#', "##")]);
}

/// What the hooks run.
pub fn place() -> Result<()> {
    let _lock = locked()?;
    let state = state()?;
    if state == OFF {
        remove_all()?;
    } else if !state.is_empty() {
        place_all(state == "thin")?;
    }
    nudge();
    Ok(())
}

/// Hides or shows the sidebar in the tmux session of the terminal it runs in, or without one in
/// a session of the pane; toggles when `hide` is None.
pub fn session(hide: Option<bool>) -> Result<()> {
    let Some(pane) = env_nonempty("TMUX_PANE") else {
        anyhow::bail!("not in a tmux pane");
    };
    let _lock = locked()?;
    let at = crate::mux::here()?.map_or(pane, |c| format!("={}:", c.session));
    let info = tmux(&["display-message", "-p", "-t", &at, &format!("#{{session_id}}\t#{{{HIDDEN}}}")])?;
    let Some((session, current)) = info.split_once('\t') else {
        anyhow::bail!("no tmux session for this pane");
    };
    let hide = hide.unwrap_or(current != "1");
    if hide {
        tmux(&["set-option", "-t", session, HIDDEN, "1"])?;
    } else {
        tmux(&["set-option", "-u", "-t", session, HIDDEN])?;
    }
    let state = state()?;
    if !state.is_empty() && !is_off(&state) {
        place_all(state == "thin")?;
    }
    nudge();
    Ok(())
}

// --- the key --------------------------------------------------------------------------------

/// What the prefix key and `KEY` do; nothing when they do nothing.
fn bound() -> Result<String> {
    Ok(binding(&tmux(&["list-keys", "-T", "prefix"])?))
}

/// The line of `KEY` among the bindings `list-keys` prints, which given a key prints nothing
/// in some versions of tmux.
fn binding(listed: &str) -> String {
    let of_key = |l: &&str| {
        let mut words = l.split_whitespace().skip_while(|w| *w != "prefix");
        words.nth(1) == Some(KEY)
    };
    listed.lines().find(of_key).unwrap_or_default().to_string()
}

fn is_ours(binding: &str) -> bool {
    binding.contains("@dwa-sidebar-pane")
}

/// From the sidebar back to where the person was in its window. Run twice at once, as when two hooks
/// tell of the same, it does no more than once: it names the pane, where `last-pane` would return. Which
/// one is active the window has to say: what a hook takes for it may be so no longer.
fn back() -> String {
    let to = format!("#{{?{ACTIVE},{ACTIVE},#{{?{LAST},{LAST},:.+}}}}");
    format!("run-shell -C 'select-pane -t \"{to}\"'")
}

/// The key that leads there, unless the person has given the key another meaning.
fn bind() -> Result<()> {
    let old = bound()?;
    if !old.is_empty() && !is_ours(&old) {
        tmux(&["set-option", "-su", BOUND])?;
        return Ok(());
    }
    let go = format!("if-shell -F \"{HERE}\" {{ run-shell -C 'select-pane -t \"{HERE}\"' }}");
    tmux(&["bind-key", "-T", "prefix", KEY, "if-shell", "-F", &format!("#{{{PANE}}}"), &back(), &go])?;
    tmux(&["set-option", "-s", BOUND, "1"])?;
    Ok(())
}

// --- the names of windows -------------------------------------------------------------------

fn edit_formats(edit: fn(&str) -> String) -> Result<()> {
    for option in FORMATS {
        let old = tmux(&["show-options", "-gwv", option])?;
        let new = edit(&old);
        if new != old {
            tmux(&["set-option", "-gw", option, &new])?;
        }
    }
    Ok(())
}

fn without_token(format: &str) -> String {
    format.replace(TOKEN, "")
}

/// The format of a window's name with the icons before the name: `#W`, `#{window_name}` or one
/// made of it; or, when it shows no name outside a condition, before all but its style.
fn with_token(format: &str) -> String {
    let mut out = without_token(format);
    let at = name_at(&out).unwrap_or_else(|| after_style(&out));
    out.insert_str(at, TOKEN);
    out
}

/// Where the format shows the name of the window, outside every other `#{...}`.
fn name_at(format: &str) -> Option<usize> {
    let bytes = format.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        match bytes[i + 1] {
            b'W' => return Some(i),
            b'{' => {
                let end = closing(bytes, i + 1);
                let inner = &format[i + 2..end];
                // Not a condition or a comparison, in which the icons would change its meaning.
                if inner.ends_with("window_name") && !inner.starts_with('?') && !inner.contains("#{") {
                    return Some(i);
                }
                i = end;
            }
            _ => i += 2,
        }
    }
    None
}

/// The `}` that closes the `{` at `open`, or the end.
fn closing(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0;
    for (i, b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'{' => depth += 1,
            b'}' if depth == 1 => return i,
            b'}' => depth -= 1,
            _ => {}
        }
    }
    bytes.len()
}

fn after_style(format: &str) -> usize {
    let mut at = 0;
    while format[at..].starts_with("#[") {
        match format[at..].find(']') {
            Some(end) => at += end + 1,
            None => break,
        }
    }
    at
}

/// Shows `icon` in the name of the window of a pane; none when it is empty.
pub fn set_icon(pane: &str, icon: &str) {
    let _ = if icon.is_empty() {
        tmux(&["set-option", "-pu", "-t", pane, ICON])
    } else {
        tmux(&["set-option", "-p", "-t", pane, ICON, icon])
    };
}

/// Makes the pane that was active before, or when that is gone the one beside, active in the
/// window of the sidebar pane `me`, when that is.
pub fn leave(me: &str) {
    let last = "#{P:#{?pane_last,1,}}";
    let go = format!("if-shell -F -t {me} '{last}' 'last-pane -t {me}' 'select-pane -R -t {me}'");
    let _ = tmux(&["if-shell", "-F", "-t", me, "#{pane_active}", &go]);
}

// --- panes ----------------------------------------------------------------------------------

/// A pane as the panes of the sidebar see it.
#[derive(Clone, Debug, Default)]
pub struct Pane {
    pub id: String,
    pub window: String,
    /// The tmux sessions its window is in, and its number in each.
    pub numbers: Vec<(String, u32)>,
    /// Whether a client shows its window.
    pub seen: bool,
    /// Whether it is the active one of its window, or was before that one.
    pub active: bool,
    pub last: bool,
    /// Whether a client is attached to a session of its window.
    pub attached: bool,
    pub sidebar: bool,
    pub zoomed: bool,
    /// The agent session it is marked with, or nothing.
    pub mark: String,
    /// The agent that was opened in it, when its conversation went on in the background.
    pub parked: String,
    pub icon: String,
    /// The name of its window, or the program in it when tmux names the window itself.
    pub name: String,
    pub folder: String,
    pub tty: String,
    pub title: String,
}

/// What the panes of the sidebar need to know of the server.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub shown: bool,
    /// The prefix key, when it and `KEY` lead to the sidebar.
    pub prefix: String,
    pub panes: Vec<Pane>,
    pub clients: Vec<Client>,
    /// The process of the server.
    pub server: String,
}

impl Snapshot {
    pub fn pane(&self, id: &str) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    /// Whether no other pane is left in the window of `id`.
    pub fn alone(&self, id: &str) -> bool {
        self.pane(id).is_some_and(|me| self.panes.iter().all(|p| p.window != me.window || p.sidebar))
    }

    /// The agent session of the window of `id`, that of the pane active last when it has several.
    pub fn mark_beside(&self, id: &str) -> Option<&str> {
        let window = &self.pane(id)?.window;
        let marked = self.panes.iter().filter(|p| p.window == *window && !p.sidebar && !p.mark.is_empty());
        marked.min_by_key(|p| (!p.active, !p.last)).map(|p| p.mark.as_str())
    }

    /// The windows of the tmux session of the pane `id`, by their numbers; `home` tells what a
    /// folder belongs to.
    pub fn windows(&self, id: &str, mut home: impl FnMut(&str) -> Home) -> Vec<Window> {
        let Some((own, _)) = self.pane(id).and_then(|p| p.numbers.first()) else { return Vec::new() };
        let mut windows: BTreeMap<u32, Vec<&Pane>> = BTreeMap::new();
        for p in self.panes.iter().filter(|p| !p.sidebar) {
            if let Some((_, n)) = p.numbers.iter().find(|(s, _)| s == own) {
                windows.entry(*n).or_default().push(p);
            }
        }
        let window = |(number, panes): (u32, Vec<&Pane>)| {
            let main = panes.iter().min_by_key(|p| (!p.active, !p.last))?;
            let marks = panes.iter().filter(|p| !p.mark.is_empty()).map(|p| p.mark.clone()).collect();
            Some(Window { id: main.window.clone(), number, marks, name: main.name.clone(), home: home(&main.folder) })
        };
        windows.into_iter().filter_map(window).collect()
    }

    /// The agent sessions in windows of other tmux sessions than that of the pane `id`, and where:
    /// `<tmux session>:<number>`.
    pub fn elsewhere(&self, id: &str) -> HashMap<String, String> {
        let Some((own, _)) = self.pane(id).and_then(|p| p.numbers.first()) else { return HashMap::new() };
        let others = self.panes.iter().filter(|p| !p.mark.is_empty() && p.numbers.iter().all(|(s, _)| s != own));
        others.filter_map(|p| p.numbers.first().map(|(s, n)| (p.mark.clone(), format!("{s}:{n}")))).collect()
    }

    /// What closing a window would end besides the work of the agent chosen: by the id of the window,
    /// and by each agent there, whose kind `kind` tells.
    pub fn loses(&self, jobs: &Jobs, kind: impl Fn(&str) -> Option<String>) -> HashMap<String, String> {
        let mut loses = HashMap::new();
        for p in self.panes.iter().filter(|p| !p.sidebar) {
            // A pane whose agent ended or crashed has what runs there since.
            let agent = |o: &'_ Pane| kind(&o.mark).and_then(|k| jobs.agent(&o.tty, &k).map(str::to_string));
            let mut names: Vec<String> = Vec::new();
            for o in self.of(&p.window) {
                names.extend(jobs.programs(&o.tty, agent(o).as_deref()).next().map(|(_, name)| name.to_string()));
            }
            // A window is a line of its own only without an agent; then its marks are left over.
            for of in [&p.window, &p.mark].into_iter().filter(|of| !of.is_empty()) {
                let other = *of == p.mark && self.of(&p.window).any(|o| !o.mark.is_empty() && o.mark != p.mark);
                let names: Vec<&str> = names.iter().map(String::as_str).chain(other.then_some("another agent")).collect();
                let mut why = match names[..] {
                    [] => Vec::new(),
                    [one] => vec![format!("{one} runs in it")],
                    _ => vec![format!("{} run in it", names.join(" and "))],
                };
                let last = |s: &&(String, u32)| !self.panes.iter().any(|o| o.window != p.window && o.numbers.iter().any(|(n, _)| *n == s.0));
                why.extend(p.numbers.iter().find(last).map(|(s, _)| format!("the last window, {s} ends with it")));
                if !why.is_empty() {
                    loses.insert(of.clone(), why.join(", "));
                }
            }
        }
        loses
    }

    /// The panes of a window, but for the sidebar.
    pub fn of<'a>(&'a self, window: &'a str) -> impl Iterator<Item = &'a Pane> {
        self.panes.iter().filter(move |p| p.window == window && !p.sidebar)
    }

    /// The folder of each agent, and of each window that of the pane used last in it.
    pub fn folders(&self) -> HashMap<&str, &str> {
        let mut panes: Vec<&Pane> = self.panes.iter().filter(|p| !p.sidebar).collect();
        panes.sort_by_key(|p| (!p.active, !p.last));
        let mut folders = HashMap::new();
        for p in panes {
            for of in [&p.mark, &p.window].into_iter().filter(|of| !of.is_empty()) {
                folders.entry(of.as_str()).or_insert(p.folder.as_str());
            }
        }
        folders
    }

}

/// How long what runs in a window may take to end by itself.
const ENDS: std::time::Duration = std::time::Duration::from_secs(5);

/// Closes a window, in every tmux session that shows it, once what runs in its panes has ended: the
/// processes `asked` are asked to. Does not wait for that.
pub fn shut(s: &Snapshot, window: &str, asked: &[&str]) {
    crate::programs::end(asked);
    let (ttys, window) = (s.of(window).map(|p| p.tty.clone()).collect::<Vec<_>>(), window.to_string());
    std::thread::spawn(move || {
        let since = std::time::Instant::now();
        let still = |jobs: &Jobs| ttys.iter().any(|t| jobs.programs(t, None).next().is_some());
        while since.elapsed() < ENDS && still(&Jobs::now()) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // It may have closed with its programs.
        let _ = tmux(&["kill-window", "-t", &window]);
        nudge();
    });
}

/// Reads it in one call of tmux.
pub fn snapshot() -> Result<Snapshot> {
    let format = format!(
        "#{{pane_id}}\t#{{window_id}}\t#{{session_name}}:#{{window_index}}\t#{{window_active}}\t#{{?pane_active,active,#{{?pane_last,last,}}}}\t#{{session_attached}}\t#{{{PANE}}}\t#{{window_zoomed_flag}}\t#{{{MARK}}}\t#{{{ICON}}}\t#{{?automatic-rename,#{{pane_current_command}},#{{window_name}}}}\t#{{pane_current_path}}\t#{{pane_tty}}\t#{{?#{{==:#{{pane_title}},#{{host}}}},,#{{pane_title}}}}"
    );
    let key = format!("prefix #{{?{BOUND},#{{prefix}},}}");
    let out = tmux(&["show-options", "-sqv", STATE, ";", "display-message", "-p", &key, ";", "display-message", "-p", "server #{pid}", ";", "list-panes", "-a", "-F", &format, ";", "list-clients", "-F", CLIENTS])?;
    let mut s = parse_snapshot(&out);
    // Its own conversation, gone on in the background, is still that of the pane (::focus).
    if s.panes.iter().any(|p| !p.mark.is_empty()) {
        let sessions = crate::running::sessions();
        for p in s.panes.iter_mut().filter(|p| !p.mark.is_empty()) {
            if let Some(next) = dwa_provider::continued(&sessions, &p.mark) {
                p.parked = std::mem::replace(&mut p.mark, next);
            }
        }
    }
    Ok(s)
}

fn parse_snapshot(out: &str) -> Snapshot {
    let mut s = Snapshot::default();
    for line in out.lines() {
        let f: Vec<&str> = line.splitn(14, '\t').collect();
        let [id, window, number, current, turn, clients, sidebar, zoomed, mark, icon, name, folder, tty, title] = f[..] else {
            s.shown |= line == "shown" || line == "thin";
            if let Some(key) = line.strip_prefix("prefix ") {
                s.prefix = key.trim().to_string();
            }
            if let Some(pid) = line.strip_prefix("server ") {
                s.server = pid.trim().to_string();
            }
            s.clients.extend(client(line));
            continue;
        };
        let attached = !matches!(clients, "" | "0");
        let seen = attached && current == "1";
        let number = number.rsplit_once(':').and_then(|(s, n)| Some((s.to_string(), n.parse().ok()?)));
        // A window linked into several sessions is listed in each.
        if let Some(p) = s.panes.iter_mut().find(|p| p.id == id) {
            p.seen |= seen;
            p.attached |= attached;
            p.numbers.extend(number);
            continue;
        }
        s.panes.push(Pane {
            id: id.into(),
            window: window.into(),
            numbers: number.into_iter().collect(),
            seen,
            active: turn == "active",
            last: turn == "last",
            attached,
            sidebar: sidebar == "1",
            zoomed: zoomed == "1",
            mark: mark.into(),
            parked: String::new(),
            icon: icon.into(),
            name: name.into(),
            folder: folder.into(),
            tty: tty.trim_start_matches("/dev/").into(),
            title: title.into(),
        });
    }
    s
}

/// A pane as `place` sees it.
struct Placed {
    id: String,
    sidebar: bool,
    active: bool,
    last: bool,
    before: String,
    after: String,
    tried: String,
    others: String,
    /// Whether it floats; none in a tmux without floating panes.
    floating: Option<bool>,
    /// Of a floating pane.
    at: Rect,
    put: String,
}

impl Placed {
    fn floats(&self) -> bool {
        self.sidebar && self.floating == Some(true)
    }
}

struct Win {
    id: String,
    width: u16,
    height: u16,
    zoomed: bool,
    layout: String,
    hidden: bool,
    /// Whether a terminal shows it.
    seen: bool,
    resized: bool,
    panes: Vec<Placed>,
}

fn windows() -> Result<Vec<Win>> {
    let format = format!(
        "#{{window_id}}\t#{{window_width}}\t#{{window_zoomed_flag}}\t#{{window_layout}}\t#{{{HIDDEN}}}\t#{{pane_id}}\t#{{{PANE}}}\t#{{pane_active}}\t#{{pane_last}}\t#{{{BEFORE}}}\t#{{{AFTER}}}\t#{{{TRIED}}}\t#{{{OTHERS}}}\t#{{pane_floating_flag}}\t#{{pane_left}} #{{pane_top}} #{{pane_width}} #{{pane_height}}\t#{{{PUT}}}\t#{{window_height}}\t#{{&&:#{{window_active}},#{{session_attached}}}}\t#{{{RESIZED}}}"
    );
    let out = tmux(&["list-panes", "-a", "-F", &format])?;
    let mut by: BTreeMap<String, Win> = BTreeMap::new();
    for line in out.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let [window, width, zoomed, layout, hidden, id, sidebar, active, last, before, after, tried, others, floating, at, put, height, seen, resized] = f[..] else { continue };
        let w = by.entry(window.to_string()).or_insert_with(|| Win {
            id: window.to_string(),
            width: width.parse().unwrap_or(0),
            height: height.parse().unwrap_or(0),
            zoomed: zoomed == "1",
            layout: layout::old(layout),
            hidden: hidden == "1",
            seen: false,
            resized: resized == "1",
            panes: Vec::new(),
        });
        // A window shared by grouped sessions keeps the sidebar while one unmarked session shows it.
        w.hidden &= hidden == "1";
        w.seen |= seen == "1";
        if w.panes.iter().any(|p| p.id == id) {
            continue; // of a window in several sessions
        }
        w.panes.push(Placed {
            id: id.to_string(),
            sidebar: sidebar == "1",
            active: active == "1",
            last: last == "1",
            before: before.to_string(),
            after: after.to_string(),
            tried: tried.to_string(),
            others: others.to_string(),
            floating: (!floating.is_empty()).then_some(floating == "1"),
            at: match at.split(' ').map(str::parse).collect::<Result<Vec<i32>, _>>().as_deref() {
                Ok(&[x, y, w, h]) => Rect::around(x, y, w, h),
                _ => Rect::default(),
            },
            put: put.to_string(),
        });
    }
    Ok(by.into_values().collect())
}

/// Brings every window to what it must be; one that fails, such as one with no room for a
/// split, does not keep the others from it.
fn place_all(thin: bool) -> Result<()> {
    let windows = at_rest()?;
    if windows.iter().flat_map(|w| &w.panes).any(|p| p.floating.is_some()) && floats() {
        return float_all(&windows, thin);
    }
    for w in windows {
        let _ = place_in(&w, if thin || w.width < NARROWEST { THIN } else { WIDTH });
    }
    Ok(())
}

/// What `PUT` says: the size of the window, and the pane as tmux gave it and as dwa asked for it, which
/// are not always the same.
struct Put<'a> {
    size: &'a str,
    got: Rect,
    asked: Rect,
}

impl Placed {
    fn put(&self) -> Option<Put<'_>> {
        let (size, rest) = self.put.split_once(' ')?;
        let n = rest.split(' ').map(str::parse).collect::<Result<Vec<i32>, _>>().ok()?;
        let [x, y, w, h, ax, ay, aw, ah] = n[..] else { return None };
        Some(Put { size, got: Rect::around(x, y, w, h), asked: Rect { x: ax, y: ay, w: aw, h: ah } })
    }
}

/// Has tmux note where the pane `id` is, asked to be at `at`.
fn note(id: &str, at: Rect) -> String {
    format!("set-option -p -F -t {id} {PUT} '{GOT} {} {} {} {}' ; set-option -wu -t {id} {RESIZED}", at.x, at.y, at.w, at.h)
}

impl Win {
    fn size(&self) -> (i32, i32) {
        (self.width.into(), self.height.into())
    }

    /// Its floating sidebar, when the person moved it or gave it another width. Not its height, which
    /// goes with what it shows.
    fn moved(&self) -> Option<&Placed> {
        let place = |r: Rect| (r.x, r.y, r.w);
        let by_person = |p: &&Placed| p.put().is_some_and(|put| put.size == format!("{}x{}", self.width, self.height) && place(put.got) != place(p.at));
        self.panes.iter().filter(|p| p.floats() && !self.zoomed && !self.resized).find(by_person)
    }
}

/// How long a floating pane stays where it is before it counts as put there, and how long that is
/// waited for.
const RESTS: std::time::Duration = std::time::Duration::from_millis(300);
const DRAGS: u32 = 100;

/// The windows, once the person has let go of a floating sidebar that is seen: tmux ends a drag when
/// the pane is given another place or size.
fn at_rest() -> Result<Vec<Win>> {
    let drags = |windows: &[Win]| windows.iter().filter(|w| w.seen).find_map(|w| w.moved()).map(|b| (b.id.clone(), b.at));
    let mut now = windows()?;
    for _ in 0..DRAGS {
        let Some(before) = drags(&now) else { break };
        std::thread::sleep(RESTS);
        now = windows()?;
        if drags(&now).as_ref() == Some(&before) {
            break;
        }
    }
    Ok(now)
}

fn spot() -> Spot {
    let kept = dir().ok().and_then(|d| std::fs::read_to_string(d.join(SPOT)).ok());
    kept.map(|s| Spot::read(&s)).unwrap_or_default()
}

/// Puts the floating pane `b` at `at`, when dwa did not do so already, and unless the person moved it
/// in the meantime: the next look at it notices that.
fn put_at(w: &Win, b: &Placed, at: Rect) -> Result<()> {
    let size = format!("{}x{}", w.width, w.height);
    if !w.resized && b.put().is_some_and(|put| put.size == size && put.asked == at && put.got == b.at) {
        return Ok(());
    }
    let (id, [x, y, wide, _]) = (&b.id, b.at.inside());
    let there = format!("#{{==:#{{pane_left}} #{{pane_top}} #{{pane_width}},{x} {y} {wide}}}");
    let go = format!("resize-pane -t {id} -x {} -y {} ; move-pane -t {id} -X {} -Y {} ; {}", at.w, at.h, at.x, at.y, note(id, at));
    tmux(&["if-shell", "-F", "-t", id, &there, &go]).map(|_| ())
}

/// Gives the floating pane `me` room for `lines` lines. Takes note of where the person moved it, too.
pub fn fit(me: &str, lines: u16) -> Result<()> {
    let _lock = locked()?;
    let thin = state()? == "thin";
    let mut windows = at_rest()?;
    if windows.iter().any(|w| w.moved().is_some()) {
        float_all(&windows, thin)?;
        nudge();
        windows = self::windows()?;
    }
    let Some((w, b)) = windows.iter().find_map(|w| Some((w, w.panes.iter().find(|p| p.id == me && p.floats())?))) else { return Ok(()) };
    if w.zoomed || w.moved().is_some() {
        return Ok(());
    }
    put_at(w, b, spot().at(w.size(), thin, i32::from(lines) + float::BORDER))
}

fn float_all(windows: &[Win], thin: bool) -> Result<()> {
    let mut spot = spot();
    // Moved in one window, it is there in all.
    if let Some((w, b)) = windows.iter().find_map(|w| Some((w, w.moved()?))) {
        spot = spot.moved(b.at, w.size(), thin);
        std::fs::write(dir()?.join(SPOT), spot.write())?;
    }
    for w in windows {
        let _ = float_in(w, thin, spot);
    }
    Ok(())
}

fn float_in(w: &Win, thin: bool, spot: Spot) -> Result<()> {
    let (bars, others): (Vec<&Placed>, Vec<&Placed>) = w.panes.iter().partition(|p| p.sidebar);
    if w.zoomed && !others.is_empty() {
        return Ok(());
    }
    let keep = bars.iter().find(|b| b.floats() && !w.hidden && !others.is_empty());
    for b in bars.iter().filter(|b| keep.is_none_or(|k| k.id != b.id)) {
        remove(w, b)?;
    }
    if w.hidden || others.is_empty() {
        return Ok(());
    }
    let count = others.len().to_string();
    let at = spot.at(w.size(), thin, keep.and_then(|b| b.put()).map_or(float::TALL, |put| put.asked.h));
    let Some(b) = keep else {
        let [x, y, wide, high] = [at.x, at.y, at.w, at.h].map(|n| n.to_string());
        let env = format!("{FLOATS_ENV}=1");
        let id = tmux(&["new-pane", "-d", "-P", "-F", "#{pane_id}", "-T", "dwa", "-B", "single", "-e", &env, "-X", &x, "-Y", &y, "-x", &wide, "-y", &high, "-t", &others[0].id, &command("run")])?;
        for (option, value) in [(PANE, "1"), ("remain-on-exit", "off"), (OTHERS, &count)] {
            tmux(&["set-option", "-p", "-t", &id, option, value])?;
        }
        tmux(&["if-shell", "-F", "1", &note(&id, at)])?;
        let mark = format!("run-shell -C 'set-option -w -t #{{hook_window}} {RESIZED} 1' ; {}", run_shell(&command("place")));
        tmux(&["set-hook", "-g", &format!("window-resized{INDEX}"), &mark])?;
        // The person was in the one beside the panes.
        if bars.iter().any(|b| b.active) {
            tmux(&["select-pane", "-t", &id])?;
        }
        return Ok(());
    };
    back_from(b, &others)?;
    if b.others != count {
        tmux(&["set-option", "-p", "-t", &b.id, OTHERS, &count])?;
    }
    put_at(w, b, at)
}

/// A pane closed, and tmux made the sidebar `b` the active one: another takes its place.
fn back_from(b: &Placed, others: &[&Placed]) -> Result<()> {
    if b.active && b.others.parse().is_ok_and(|before: usize| others.len() < before) {
        let to = others.iter().find(|p| p.last).unwrap_or(&others[0]);
        tmux(&["select-pane", "-t", &to.id])?;
    }
    Ok(())
}

fn place_in(w: &Win, wide: u16) -> Result<()> {
    let (bars, others): (Vec<&Placed>, Vec<&Placed>) = w.panes.iter().partition(|p| p.sidebar);
    if others.is_empty() {
        for b in bars {
            tmux(&["kill-pane", "-t", &b.id])?;
        }
        return Ok(());
    }
    let count = others.len().to_string();
    if let Some(b) = bars.iter().find(|b| b.active) {
        back_from(b, &others)?;
    }
    if w.zoomed {
        return Ok(());
    }
    if w.hidden {
        for b in bars {
            remove(w, b)?;
        }
        return Ok(());
    }
    // One that floated, until now.
    if let Some(b) = bars.iter().find(|b| b.floats()) {
        remove(w, b)?;
        if bars.len() == 1 {
            add(w, &others, &count, wide)?;
            if b.active {
                go_to(&w.id)?;
            }
        }
        return Ok(());
    }
    match bars[..] {
        [] => add(w, &others, &count, wide),
        [b, ref more @ ..] => {
            // More than one after panes were moved between windows: one goes at a time, and the
            // change of layout brings us back here.
            if !more.is_empty() {
                return remove(w, b);
            }
            if b.others != count {
                tmux(&["set-option", "-p", "-t", &b.id, OTHERS, &count])?;
            }
            widen(w, b, wide)
        }
    }
}

fn number(pane: &str) -> u32 {
    pane.trim_start_matches('%').parse().unwrap_or(u32::MAX)
}

/// At the left of all, the active pane active.
fn add(w: &Win, others: &[&Placed], count: &str, wide: u16) -> Result<()> {
    let width = wide.to_string();
    let id = tmux(&["split-window", "-hbf", "-d", "-l", &width, "-t", &others[0].id, "-P", "-F", "#{pane_id}", &command("run")])?;
    let set = |option: &str, value: &str| tmux(&["set-option", "-p", "-t", &id, option, value]).map(|_| ());
    set(PANE, "1")?;
    set("remain-on-exit", "off")?;
    set(OTHERS, count)?;
    if let Some(to) = layout::with_sidebar(&w.layout, number(&id), wide) {
        tmux(&["select-layout", "-t", &w.id, &to])?;
    }
    set(BEFORE, &w.layout)?;
    set(AFTER, &layout::old(&tmux(&["display-message", "-p", "-t", &id, "#{window_layout}"])?))
}

/// The others get back what they had when nothing has changed since, and otherwise share the
/// room in their proportions.
fn remove(w: &Win, b: &Placed) -> Result<()> {
    if b.floats() {
        return tmux(&["kill-pane", "-t", &b.id]).map(|_| ());
    }
    let to = if !b.before.is_empty() && b.after == w.layout { Some(b.before.clone()) } else { layout::without_sidebar(&w.layout, number(&b.id)) };
    match to {
        Some(to) => tmux(&["kill-pane", "-t", &b.id, ";", "select-layout", "-t", &w.id, &to])?,
        None => tmux(&["kill-pane", "-t", &b.id])?,
    };
    Ok(())
}

/// Gives the sidebar its width and its place again; a layout is tried once, so a window that
/// does not take it is let be.
fn widen(w: &Win, b: &Placed, wide: u16) -> Result<()> {
    let Some(to) = layout::with_sidebar(&w.layout, number(&b.id), wide) else { return Ok(()) };
    if to == w.layout || b.tried == w.layout {
        return Ok(());
    }
    tmux(&["set-option", "-p", "-t", &b.id, TRIED, &w.layout])?;
    if tmux(&["select-layout", "-t", &w.id, &to]).is_ok() {
        tmux(&["set-option", "-pu", "-t", &b.id, TRIED])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icons_go_before_the_name_and_leave_no_trace() {
        for (format, with) in [
            ("#I:#W#{?window_flags,#{window_flags}, }", "#I:@#W#{?window_flags,#{window_flags}, }"),
            ("#[fg=red] #I #{=20:window_name} ", "#[fg=red] #I @#{=20:window_name} "),
            ("#[bold]#{b:pane_current_path}", "#[bold]@#{b:pane_current_path}"),
            // Inside a condition they would change what it says.
            ("#{?#{==:#{window_name},x},A,#{window_name}}", "@#{?#{==:#{window_name},x},A,#{window_name}}"),
            ("", "@"),
            ("##W #W", "##W @#W"),
        ] {
            let with = with.replace('@', TOKEN);
            assert_eq!(with_token(format), with);
            assert_eq!(with_token(&with), with, "once");
            assert_eq!(without_token(&with), format);
        }
    }

    #[test]
    fn the_binding_of_our_key() {
        let mine = "bind-key    -T prefix a       display-message mine";
        let listed = format!("bind-key    -T prefix A       a\nbind-key -r -T prefix Up  select-pane -U\n{mine}");
        assert_eq!(binding(&listed), mine);
        assert!(!is_ours(mine) && is_ours(&format!("bind-key -T prefix a if-shell -F \"{HERE}\"")));
        assert_eq!(binding("bind-key -T prefix b send-prefix"), "");
    }

    #[test]
    fn rule_close_what_runs_in_a_terminal() {
        let jobs = Jobs::parse(
            "ttys1  10 Ss   -zsh\nttys1  11 S+   /x/dwa run-agent 5b22\nttys1  12 S+   python3 /x/mock-claude --resume a\n\
             pts/2  20 Ss   -bash\npts/2  21 T    /usr/bin/vim claude.md\npts/2  22 S    claude\n\
             pts/6  70 S+   claude\npts/6  71 S+   npm test\npts/6  72 T    vim a\npts/7  80 T    node /x/claude\npts/7  81 S+   make\n\
             pts/3  30 Ss+  /bin/bash --rcfile /x/rc -i\npts/4  40 S+   /bin/sh -e ./build.sh all\npts/5 50 S+ sh -c sleep 9; true\npts/5 51 S+ sleep 9\n??  60 Ss   /sbin/launchd\n",
        );
        assert_eq!(jobs.agent("ttys1", "claude"), Some("12"));
        assert_eq!(jobs.agent("pts/2", "claude"), None, "one in the background, and a file about it");
        let of = |tty: &str| jobs.programs(tty, jobs.agent(tty, "claude")).map(|(pid, name)| format!("{pid} {name}")).collect::<Vec<_>>();
        assert_eq!(of("ttys1"), [""; 0], "dwa itself only waits for it");
        assert_eq!(of("pts/6"), ["72 vim"], "what an agent runs is its own, but not what was suspended beside it");
        assert_eq!((jobs.agent("pts/7", "claude"), of("pts/7")), (Some("80"), vec!["81 make".to_string()]), "a suspended agent");
        assert_eq!(of("pts/2"), ["21 vim"], "suspended");
        assert_eq!(of("pts/3"), [""; 0], "an idle shell");
        assert_eq!((of("pts/4"), of("pts/5")), (vec!["40 build.sh".to_string()], vec!["51 sleep".to_string()]));
    }

    #[test]
    fn a_command_reaches_the_shell_as_it_was() {
        assert_eq!(shell_word("/it's here/dwa"), r"'/it'\''s here/dwa'");
        assert_eq!(run_shell(r#"'/a $b"c#\d' x"#), r#"run-shell -b "'/a \$b\"c##\\d' x""#);
    }

    #[test]
    fn a_snapshot_joins_a_window_shown_in_two_sessions() {
        let row = |id: &str, window: &str, number: &str, current: u8, clients: u8, sidebar: &str| {
            format!("{id}\t{window}\t{number}\t{current}\tactive\t{clients}\t{sidebar}\t0\tm-{id}\t\tn-{id}\t/x\t/dev/ttys1\ta\ttitle")
        };
        let s = parse_snapshot(&["shown".into(), "prefix C-b".into(), row("%1", "@1", "a:4", 1, 0, ""), row("%1", "@1", "b:7", 0, 1, ""), row("%2", "@2", "b:2", 1, 1, "1"), row("%3", "@3", "c:0", 1, 0, ""), "client 0 @1 17 1 0 /dev/ttys1 a b".into(), "client 1 @2 18 0 0 /dev/ttys2 b".into()].join("\n"));
        assert_eq!(s.prefix, "C-b");
        assert!(s.shown && s.alone("%2") && !s.alone("%1"));
        let p = s.pane("%1").unwrap();
        assert!(!p.seen && p.attached && !p.sidebar);
        assert_eq!((p.mark.as_str(), p.title.as_str()), ("m-%1", "a\ttitle"));
        assert!(s.pane("%2").unwrap().seen);
        let of = |id| -> Vec<(u32, String)> {
            let place = |f: &str| Home::Folder(f.into());
            s.windows(id, place).into_iter().map(|w| (w.number, w.name)).collect()
        };
        assert_eq!((of("%2"), of("%1")), (vec![(7, "n-%1".into())], vec![(4, "n-%1".into())]), "as its own tmux session numbers them");
        assert_eq!(s.clients.iter().map(|c| (c.window.as_str(), c.active, c.focused, c.name.as_str())).collect::<Vec<_>>(), [("@1", 17, true, "/dev/ttys1")]);
        assert_eq!(s.elsewhere("%2"), HashMap::from([("m-%3".into(), "c:0".into())]));
        assert!(!parse_snapshot("hidden").shown);
    }
}
