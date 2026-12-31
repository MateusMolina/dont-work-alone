//! `dwa setup`: what makes the agents of this machine run `dwa hook`, and tmux start dwa. What it writes comes out of this program, so the two agree.

use crate::{mux, paths, programs, sidebar, sync, update};
use dwa_core::service::keys;
use anyhow::{anyhow, bail, Result};
use dwa_provider::connect::{home, read, write, Connection, Now};
use dwa_provider::ALL;
use std::io::Write;
use std::path::PathBuf;

const TMUX: &str = "tmux";
const TMUX_LINES: [&str; 2] = ["# dwa starts with tmux, where it is installed.", "run-shell -b 'command -v dwa >/dev/null && dwa sidebar auto || true'"];

#[derive(clap::Args)]
pub struct Setup {
    /// Go on without asking
    #[arg(long, short)]
    yes: bool,
    /// Take the hooks and the line for tmux away again; what dwa recorded stays
    #[arg(long, conflicts_with = "check")]
    remove: bool,
    /// Say whether the hooks are there and as this dwa writes them, and change nothing
    #[arg(long)]
    check: bool,
}

fn program() -> Result<String> {
    let exe = update::exe()?;
    exe.to_str().map(str::to_string).ok_or_else(|| anyhow!("the path of this program, {}, is not text", exe.display()))
}

// ------------------------------------------------------------------ tmux

/// The configuration files that tmux reads of the person, whether they are there or not.
fn tmux_files() -> Vec<PathBuf> {
    let Some(home) = home() else { return Vec::new() };
    let config = mux::env_nonempty("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    let mut files = vec![home.join(".tmux.conf"), config.join("tmux").join("tmux.conf"), home.join(".config").join("tmux").join("tmux.conf")];
    files.dedup();
    files
}

/// Whether `text` has a line that starts dwa, ours or one the person wrote.
fn starts_dwa(text: &str) -> bool {
    text.lines().any(|l| !l.trim_start().starts_with('#') && l.contains("dwa") && l.contains("sidebar auto"))
}

/// The line that starts dwa with tmux (::start).
fn tmux() -> Result<Connection> {
    let mut held = Vec::new();
    for f in tmux_files() {
        if let Some(text) = read(&f)? {
            held.push((f, text));
        }
    }
    let there = !held.is_empty() || std::process::Command::new(TMUX).arg("-V").output().is_ok_and(|o| o.status.success());
    let of = |now, files| Ok(Connection::new(now, files));
    if !there {
        return of(Now::Absent, Vec::new());
    }
    if held.iter().any(|(_, text)| starts_dwa(text)) {
        return of(Now::Same, Vec::new());
    }
    let Some((file, mut text)) = held.into_iter().next().or_else(|| Some((tmux_files().pop()?, String::new()))) else { return of(Now::Absent, Vec::new()) };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for line in TMUX_LINES {
        text.push_str(line);
        text.push('\n');
    }
    of(Now::Missing, vec![(file, text)])
}

fn remove_tmux() -> Result<Vec<PathBuf>> {
    let mut from = Vec::new();
    for f in tmux_files() {
        let Some(text) = read(&f)?.filter(|t| t.lines().any(|l| l == TMUX_LINES[1])) else { continue };
        let kept: String = text.split_inclusive('\n').filter(|l| !TMUX_LINES.contains(&l.trim_end_matches(['\r', '\n']))).collect();
        write(&f, kept.as_bytes())?;
        from.push(f);
    }
    Ok(from)
}

// ------------------------------------------------------------------ the command

fn connections() -> Result<Vec<(&'static str, Result<Connection>)>> {
    let program = program()?;
    Ok(ALL.iter().map(|p| (p.name(), p.connection(&program))).chain([(TMUX, tmux())]).collect())
}

fn put(c: &Connection) -> Result<()> {
    c.files.iter().try_for_each(|(f, text)| write(f, text.as_bytes()))
}

/// Writes again each connection that is there; what fails is left for
/// `dwa setup --check` to say.
pub fn refresh() -> Result<()> {
    for (_, c) in connections()? {
        if let Ok(c) = c {
            if c.now == Now::Other {
                put(&c)?;
            }
        }
    }
    Ok(())
}

/// What the person answers to `question`: none without a line to read, and no unless they say yes.
fn ask(question: &str) -> Result<Option<bool>> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    let read = std::io::stdin().read_line(&mut answer)?;
    Ok((read > 0).then(|| matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")))
}

/// Asks once whether dwa routes subagents (::switch); it is off until the person says yes.
fn routing(silent: bool) -> Result<()> {
    let svc = programs::open()?;
    if svc.routing_chosen()?.is_none() && !silent {
        println!("dwa can also choose the program and the model of each subagent, by what is left of your quotas. Agents are then to start them by `dwa run`, and any other way is refused.");
        if let Some(yes) = ask("Turn routing on?")? {
            svc.set_setting(keys::ROUTE, Some(if yes { "on" } else { "off" }))?;
        }
    }
    println!("{}", said_of_routing(&svc)?);
    Ok(())
}

fn said_of_routing(svc: &crate::Svc) -> Result<String> {
    let (now, other) = if svc.routes()? { ("on", "off") } else { ("off", "on") };
    Ok(format!("routing: {now} (`dwa config set {} {other}`)", keys::ROUTE))
}

pub fn command(s: Setup) -> Result<()> {
    if s.check {
        return check();
    }
    if s.remove {
        return remove();
    }
    let mut failed = 0;
    let mut todo = Vec::new();
    let mut agents = false;
    for (kind, c) in connections()? {
        match c {
            Err(e) => {
                failed += 1;
                eprintln!("{kind}: {e:#}");
            }
            Ok(c) => {
                agents |= kind != TMUX && c.now != Now::Absent;
                if let Some(note) = c.note {
                    println!("{kind}: {note}");
                }
                match &c.now {
                    Now::Absent => println!("{kind}: not on this machine"),
                    Now::Same => println!("{kind}: connected already"),
                    Now::OldPlugin(remove) => println!("{kind}: not connected, since the plugin from the marketplace does the same: `{remove}`, then `dwa setup`"),
                    Now::Missing | Now::Other => todo.push((kind, c)),
                }
            }
        }
    }
    if !todo.is_empty() {
        if !s.yes {
            println!("dwa will write, so that agents report to it and tmux starts it:");
            todo.iter().flat_map(|(_, c)| &c.files).for_each(|(f, _)| println!("  {}", f.display()));
            if ask("Go on?")? != Some(true) {
                bail!("nothing was written (`dwa setup --yes` does not ask)");
            }
        }
        for (kind, c) in &todo {
            match put(c) {
                Ok(()) => c.files.iter().for_each(|(f, _)| println!("{kind}: wrote {}", f.display())),
                Err(e) => {
                    failed += 1;
                    eprintln!("{kind}: {e:#}");
                }
            }
        }
        println!("agents and tmux servers that you start from now on have dwa; in a tmux that runs, `dwa` brings it");
    }
    if agents {
        routing(s.yes)?;
    }
    if !sync::enabled(&paths::location()?) {
        println!("to share all of it between machines: `dwa sync init <url>`, with a private git repository");
    }
    if failed > 0 {
        bail!("not everything is connected");
    }
    Ok(())
}

/// `dwa setup --check`
fn check() -> Result<()> {
    let mut wrong = false;
    for (kind, c) in connections()? {
        let mut note = None;
        let says = match c {
            Ok(c) => {
                note = c.note;
                match c.now {
                    Now::Absent => "not on this machine".to_string(),
                    Now::Missing => "not connected (`dwa setup`)".to_string(),
                    Now::Same => "connected".to_string(),
                    Now::OldPlugin(remove) => format!("connected by the plugin from the marketplace (`{remove}`, then `dwa setup`)"),
                    Now::Other => {
                        wrong = true;
                        "connected, but not as this dwa does it (`dwa setup`)".to_string()
                    }
                }
            }
            Err(e) => {
                wrong = true;
                format!("{e:#}")
            }
        };
        println!("{kind}: {says}");
        if let Some(note) = note {
            println!("{kind}: {note}");
        }
    }
    if let Ok(said) = programs::open().and_then(|svc| said_of_routing(&svc)) {
        println!("{said}");
    }
    match sidebar::away_known() {
        Ok(()) => println!("away: a break starts when you leave the machine"),
        Err(why) => println!("away: only sleep is noticed ({why})"),
    }
    if wrong {
        bail!("a connection is not the one this dwa writes");
    }
    Ok(())
}

/// `dwa setup --remove`
fn remove() -> Result<()> {
    let mut failed = false;
    let mut of = |kind: &str, done: Result<Vec<PathBuf>>| match done {
        Ok(from) if from.is_empty() => println!("{kind}: not connected"),
        Ok(from) => from.iter().for_each(|at| println!("{kind}: removed from {}", at.display())),
        Err(e) => {
            failed = true;
            eprintln!("{kind}: {e:#}");
        }
    };
    ALL.iter().for_each(|p| of(p.name(), p.disconnect()));
    of(TMUX, remove_tmux());
    if failed {
        bail!("not every connection is removed");
    }
    Ok(())
}
