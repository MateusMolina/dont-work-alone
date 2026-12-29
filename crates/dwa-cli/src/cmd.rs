//! The commands. They print one line for people, or JSON.

use crate::{mux, paths, place, programs, route, running, status, subagent, update, Cmd, Svc};
use anyhow::{anyhow, bail, Result};
use clap::Subcommand;
use dwa_core::model::{Agent, AgentState};
use dwa_core::service::{keys, Report};
use dwa_provider::ALL;

#[derive(Subcommand)]
pub enum ConfigCmd {
    /// Show a setting, or all of them
    Get { key: Option<String> },
    Set { key: String, value: String },
    /// Go back to the default
    Unset { key: String },
}

fn key_of(c: &ConfigCmd) -> Option<&str> {
    match c {
        ConfigCmd::Get { key } => key.as_deref(),
        ConfigCmd::Set { key, .. } | ConfigCmd::Unset { key } => Some(key),
    }
}

/// `data_dir`, `machine` and `auto-update` are kept in this machine's config file, not in
/// the state, and are handled before the state is opened.
pub fn is_machine_config(c: &ConfigCmd) -> bool {
    matches!(key_of(c), Some(k) if [paths::DATA_DIR_KEY, crate::sync::MACHINE_KEY, update::AUTO_KEY].contains(&k))
}

pub fn machine_config(c: ConfigCmd) -> Result<()> {
    if key_of(&c) == Some(crate::sync::MACHINE_KEY) {
        return machine_name(c);
    }
    if key_of(&c) == Some(update::AUTO_KEY) {
        return update::auto_config(c);
    }
    if crate::isolated() {
        bail!("{} is set: the state is in that folder, and data_dir doesn't apply", crate::HOME_ENV);
    }
    let file = paths::config_file()?;
    match c {
        ConfigCmd::Get { .. } => match paths::read_value(&file, paths::DATA_DIR_KEY)? {
            Some(v) => println!("{v}"),
            None => println!("(default: {})", paths::default_dir()?.display()),
        },
        ConfigCmd::Set { value, .. } => {
            let dir = std::path::PathBuf::from(&value);
            if !dir.is_absolute() {
                bail!("data_dir must be an absolute path, e.g. D:\\dwa or /Volumes/DWA/dwa");
            }
            if !dir.is_dir() {
                bail!("{} doesn't exist: create it first (dwa never creates a data folder you chose)", dir.display());
            }
            paths::write_value(&file, paths::DATA_DIR_KEY, Some(&value))?;
            println!("data folder {} (in {})", dir.display(), file.display());
        }
        ConfigCmd::Unset { .. } => {
            paths::write_value(&file, paths::DATA_DIR_KEY, None)?;
            println!("data folder back to the default: {}", paths::default_dir()?.display());
        }
    }
    Ok(())
}

fn print_json(v: &serde_json::Value) {
    println!("{v}");
}

/// The agent that runs this command, as its program names it, or when dwa does not know that one,
/// as the mark of its pane does; within a run, the one that gave that away.
pub fn own_agent(svc: &Svc) -> Result<Option<String>> {
    if let Some(top) = subagent::top(svc) {
        return Ok(Some(top));
    }
    let named = ALL.iter().find_map(|p| p.own_session());
    if let Some(id) = &named {
        if svc.agent(id)?.is_some() {
            return Ok(named);
        }
    }
    match mux::current_mark() {
        Some(id) if svc.agent(&id)?.is_some() => Ok(Some(id)),
        _ if named.is_some() => Ok(named),
        // Outside tmux one may have neither: its process is recorded where it does not say that it ends.
        _ => match ALL.iter().filter(|p| p.ends_unsaid()).find_map(|p| programs::above(p.name())) {
            Some(own) => Ok(svc.programs()?.into_iter().rfind(|p| p.pid == own.pid).map(|p| p.agent)),
            None => Ok(None),
        },
    }
}

/// Shows the window of the agent `id`, resuming it in a new one when none has it.
pub fn go(svc: &Svc, id: &str) -> Result<Agent> {
    let agent = svc.agent(id)?.ok_or_else(|| anyhow!("there is no agent '{id}' (`dwa status --json` lists them)"))?;
    let win = match mux::find_window(&agent.id) {
        Some(w) => w,
        None => match running::find(&agent.id) {
            Some(running::Place::Pane(win)) => {
                mux::mark_pane(&win.pane_target(), &agent.id, false)?;
                win
            }
            Some(running::Place::Background(pid, by)) => {
                let shown = by.shows_background().map_or(String::new(), |c| format!(": `{c}` shows it"));
                bail!("this agent still runs in the background (process {pid}){shown}")
            }
            Some(running::Place::Elsewhere(pid)) => {
                bail!("this agent still runs outside tmux (process {pid}): go to its terminal, or close it there first")
            }
            None => {
                let cmd = mux::fill(&svc.setting(&keys::resume_key(&agent.kind))?, &agent.id);
                let folder = agent.folder.clone().map_or_else(place::cwd_string, Ok)?;
                mux::open_window(&folder, &cmd, &agent.id)?
            }
        },
    };
    mux::show(&win)?;
    Ok(agent)
}

/// The agents of this machine, `old` until now, go with its name: sync removes those of any other.
fn rename_agents(old: &str) -> Result<()> {
    let db = paths::location()?.db;
    if db.exists() {
        crate::open_store(&db)?.connection().execute("UPDATE agent SET machine = ?1 WHERE machine = ?2", [crate::sync::machine().as_str(), old])?;
    }
    Ok(())
}

/// `dwa config get|set|unset machine`
fn machine_name(c: ConfigCmd) -> Result<()> {
    let file = paths::config_file()?;
    let (key, old) = (crate::sync::MACHINE_KEY, crate::sync::machine());
    match c {
        ConfigCmd::Get { .. } => println!("{}", crate::sync::machine()),
        ConfigCmd::Set { value, .. } => {
            let name = value.trim();
            if name.is_empty() || name.contains(['\n', '\r', ':']) {
                bail!("a machine name is one line, with no `:`");
            }
            paths::write_value(&file, key, Some(name))?;
            rename_agents(&old)?;
            println!("this machine is {name}");
        }
        ConfigCmd::Unset { .. } => {
            paths::write_value(&file, key, None)?;
            rename_agents(&old)?;
            println!("this machine is {} (its host name)", crate::sync::host_name());
        }
    }
    Ok(())
}

pub fn run(svc: &Svc, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Sync { .. } | Cmd::RunAgent { .. } | Cmd::Sidebar { .. } | Cmd::Hook { .. } | Cmd::Setup(_) | Cmd::Update { .. } | Cmd::Updated => unreachable!("handled in main"),
        Cmd::Run { run, brief, no_route } => std::process::exit(subagent::run(svc, &run, &brief, no_route.as_deref())?),
        Cmd::Tell { run, message } => subagent::tell(svc, &run, &message)?,
        Cmd::Agent { state, id, open, agent } => {
            let state = AgentState::parse(state.trim()).ok_or_else(|| anyhow!("an agent is working, waiting, done or closed, not '{state}'"))?;
            let id = id.trim();
            let open = if open { place::opening_of(svc, id, None)? } else { None };
            svc.report(Report { agent: id, kind: agent.trim(), state, open })?;
            mux::mark_current_pane(id, state == AgentState::Closed);
        }
        Cmd::Go { id } => println!("{}", go(svc, id.trim())?.home().name()),
        Cmd::Target { n, today } => {
            let n = svc.set_target(&n, today)?;
            println!("target: {n} circles {}", if today { "today" } else { "a day" });
        }
        Cmd::Route { answer, kind, reading, run } => route::route(svc, route::Task { answer, kind, reading, run })?,
        Cmd::Outcome { run, outcome } => {
            let r = svc.set_outcome(&run, &outcome)?;
            println!("run {}: {}", r.id, r.outcome.as_deref().unwrap_or("-"));
        }
        Cmd::Runs { json: true } => print_json(&svc.runs_json()?),
        Cmd::Runs { json: false } => {
            for line in svc.runs_summary()? {
                println!("{line}");
            }
        }
        Cmd::Status { json } => {
            if json {
                print_json(&svc.status_json(&running::status(svc)?)?);
            } else {
                println!("{}", status::render(&running::status(svc)?));
            }
        }
        Cmd::Config(c) => match c {
            ConfigCmd::Get { key: Some(k) } => println!("{}", svc.setting(&k)?),
            ConfigCmd::Get { key: None } => {
                for k in keys::USER {
                    println!("{k} = {} (default {})", svc.setting(k)?, keys::default_of(k).unwrap_or("-"));
                }
                for k in ALL.map(|p| keys::resume_key(p.name())) {
                    println!("{k} = {} (default {})", svc.setting(&k)?, keys::default_of(&k).unwrap_or("-"));
                }
            }
            ConfigCmd::Set { key, value } => {
                svc.set_setting(&key, Some(&value))?;
                println!("{key} = {}", svc.setting(&key)?);
            }
            ConfigCmd::Unset { key } => {
                svc.set_setting(&key, None)?;
                match svc.setting(&key) {
                    Ok(v) => println!("{key} = {v} (default)"),
                    Err(_) => println!("{key} unset"),
                }
            }
        },
        Cmd::Where => {
            let loc = paths::location()?;
            println!("state  {} ({})", loc.db.display(), loc.source.describe());
            println!("sync   {}", crate::sync::describe(&loc));
        }
    }
    Ok(())
}
