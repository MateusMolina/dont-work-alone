//! The commands other than the terminal interface. They print one line for people, or JSON.

use crate::{mux, paths, place, status, Cmd, Svc};
use anyhow::{bail, Result};
use clap::Subcommand;
use dwa_core::model::{AgentState, Id, Reverted, Session};
use dwa_core::service::{keys, Start};
use dwa_core::store::{Extended, Pausing};
use dwa_core::time::{fmt_clock, rfc3339};
use uuid::Uuid;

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

/// `data_dir` and `machine` are kept in this machine's config file, not in the state, and are
/// handled before the state is opened.
pub fn is_machine_config(c: &ConfigCmd) -> bool {
    matches!(key_of(c), Some(k) if k == paths::DATA_DIR_KEY || k == crate::sync::MACHINE_KEY)
}

pub fn machine_config(c: ConfigCmd) -> Result<()> {
    if key_of(&c) == Some(crate::sync::MACHINE_KEY) {
        return machine_name(c);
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

fn minutes(secs: i64) -> String {
    format!("{} min", secs.max(0) / 60)
}

fn ctx_suffix(s: &Session) -> String {
    let ctx: Vec<&str> = [s.domain.as_deref(), s.project.as_deref()].into_iter().flatten().collect();
    if ctx.is_empty() {
        String::new()
    } else {
        format!(" ({})", ctx.join(" · "))
    }
}

/// Starts a background session, opening an agent window unless `agent_session` or `no_agent` is
/// given (@session/delegate, @workspace/delegate-open, @workspace/delegate-open-fail).
pub fn delegate(
    svc: &Svc,
    goal: Option<String>,
    brief: Option<String>,
    project: Option<String>,
    task: Option<String>,
    folder: Option<String>,
    agent_session: Option<String>,
    agent_kind: Option<String>,
    model: Option<String>,
    no_agent: bool,
) -> Result<Session> {
    let resolved = place::resolve(svc, None, folder, project)?;
    let mut start = Start {
        goal,
        parent: None,
        result: None,
        cancel: false,
        project: resolved.project,
        task,
        folder: resolved.folder,
        branch: resolved.branch,
        agent_session,
        agent_kind,
    };
    svc.check_delegate(&start)?;
    let has_agent_session = start.agent_session.as_deref().is_some_and(|s| !s.trim().is_empty());
    if !no_agent && !has_agent_session {
        let kind = match start.agent_kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => k.to_string(),
            None => svc.default_agent_kind()?,
        };
        let template = svc.agent_template(&kind, true)?;
        let id = Uuid::new_v4().to_string();
        let brief = brief.as_deref().filter(|b| !b.trim().is_empty());
        let cmd = mux::fill(&template, &id, brief, model.as_deref().map(str::trim));
        let folder = start.folder.as_deref().unwrap_or(".");
        mux::open_window(folder, &cmd, &id)?;
        start.agent_session = Some(id);
        start.agent_kind = Some(kind);
    }
    Ok(svc.delegate(start)?)
}

/// Shows the multiplexer window of `id` (or the active focus session), resuming its agent in a
/// new window when no marked window exists and it runs on this machine (@workspace/go,
/// @workspace/go-resume, @workspace/go-elsewhere, @workspace/go-fail).
pub fn go(svc: &Svc, id: Option<Id>) -> Result<Session> {
    let (session, agent) = svc.go_target(id)?;
    let win = match mux::find_window(&agent.id) {
        Some(w) => w,
        None => {
            if let Some(m) = agent.machine.as_deref().filter(|m| Some(*m) != svc.machine()) {
                bail!(
                    "the agent of session {} runs on {m}: go there to look at it, or end it from here (`dwa end --session {} --cancel`, or with a result)",
                    session.id,
                    session.id
                );
            }
            let template = svc.agent_template(&agent.kind, false)?;
            let cmd = mux::fill(&template, &agent.id, None, None);
            let folder = match agent.folder {
                Some(f) => f,
                None => place::cwd_string()?,
            };
            mux::open_window(&folder, &cmd, &agent.id)?
        }
    };
    mux::show(&win)?;
    Ok(session)
}

/// What `dwa revert` says it reverted (@session/revert).
pub fn reverted(r: &Reverted) -> String {
    let sessions: Vec<String> = r.sessions.iter().map(|id| format!("session {id}")).collect();
    if sessions.is_empty() {
        format!("reverted `dwa {}`", r.action)
    } else {
        format!("reverted `dwa {}` ({})", r.action, sessions.join(", "))
    }
}

/// `dwa config get|set|unset machine` (@sync/machine-name-default).
fn machine_name(c: ConfigCmd) -> Result<()> {
    let file = paths::config_file()?;
    let key = crate::sync::MACHINE_KEY;
    match c {
        ConfigCmd::Get { .. } => println!("{}", crate::sync::machine()),
        ConfigCmd::Set { value, .. } => {
            let name = value.trim();
            if name.is_empty() || name.contains(['\n', '\r', ':']) {
                bail!("a machine name is one line, with no `:`");
            }
            paths::write_value(&file, key, Some(name))?;
            println!("this machine is {name}");
        }
        ConfigCmd::Unset { .. } => {
            paths::write_value(&file, key, None)?;
            println!("this machine is {} (its host name)", crate::sync::host_name());
        }
    }
    Ok(())
}

pub fn run(svc: &Svc, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Tui | Cmd::Sync { .. } | Cmd::RunAgent { .. } => unreachable!("handled in main"),
        Cmd::Start { goal, parent, result, cancel, project, task, folder, agent_session, agent } => {
            let resolved = place::resolve(svc, parent, folder, project)?;
            let s = svc.start(Start {
                goal,
                parent,
                result,
                cancel,
                project: resolved.project,
                task,
                folder: resolved.folder,
                branch: resolved.branch,
                agent_session,
                agent_kind: agent,
            })?;
            println!("session {}: {}{}; first focus unit running", s.id, s.goal, ctx_suffix(&s));
        }
        Cmd::Move { goal, parent, result, cancel, project, task, folder, agent_session, agent } => {
            let resolved = place::resolve(svc, parent, folder, project)?;
            let s = svc.move_on(Start {
                goal,
                parent,
                result,
                cancel,
                project: resolved.project,
                task,
                folder: resolved.folder,
                branch: resolved.branch,
                agent_session,
                agent_kind: agent,
            })?;
            println!("session {}: {}{}", s.id, s.goal, ctx_suffix(&s));
        }
        Cmd::Delegate { goal, brief, project, task, folder, agent_session, agent, model, no_agent } => {
            let s = delegate(svc, goal, brief, project, task, folder, agent_session, agent, model, no_agent)?;
            println!("session {}: {}{}", s.id, s.goal, ctx_suffix(&s));
        }
        Cmd::Stop => {
            let (_, length) = svc.stop_unit()?;
            println!("focus unit ended after {}; take a break, then `dwa unit` or `dwa end`", minutes(length));
        }
        Cmd::Pause => match svc.pause()? {
            Pausing::Unit(_) => println!("focus unit paused; `dwa resume` goes on with it"),
            Pausing::Break(_) => println!("break paused; `dwa resume` goes on with it"),
            Pausing::Lasting(_) | Pausing::Idle => unreachable!("the service fails these"),
        },
        Cmd::Resume => {
            let p = svc.resume()?;
            println!("resumed after a pause of {}", minutes(p.length(svc.now())));
        }
        Cmd::Unit => {
            svc.start_unit()?;
            println!("focus unit started");
        }
        Cmd::Extend { minutes } => match svc.extend(&minutes)? {
            Extended::Unit(e) => println!("focus unit extended: {} min in all", svc.setting(keys::DUE_LENGTH)?.parse::<i64>().unwrap_or(45) + e),
            Extended::Break(e) => println!("break extended: {} min in all", svc.setting(keys::BREAK_LENGTH)?.parse::<i64>().unwrap_or(10) + e),
            Extended::TooShort | Extended::Idle => unreachable!("the service fails these"),
        },
        Cmd::End { session, result, cancel } => {
            let s = if cancel { svc.cancel(session)? } else { svc.end(session, result)? };
            if cancel {
                println!("cancelled session {}: {}", s.id, s.goal);
            } else if s.result.is_some() {
                println!("ended session {}: {}", s.id, s.goal);
            } else {
                println!("ended session {}: {} (add the result with `dwa result <text> --session {}`)", s.id, s.goal, s.id);
            }
        }
        Cmd::Result { text, session } => {
            let s = svc.add_result(session, &text.join(" "))?;
            println!("result recorded for session {}: {}", s.id, s.goal);
        }
        Cmd::Edit { id, goal, task, result, start, end, reopen } => {
            let s = svc.edit(id, goal, task, result, start, end, reopen)?;
            if reopen {
                println!("reopened session {}: {}", s.id, s.goal);
            } else {
                println!("changed session {}: {}", s.id, s.goal);
            }
        }
        Cmd::Delete { id } => {
            let s = svc.delete(id)?;
            println!("removed session {}: {} (`dwa revert` brings it back)", s.id, s.goal);
        }
        Cmd::Revert => println!("{}", reverted(&svc.revert()?)),
        Cmd::Agent { state, agent_session } => {
            let (st, _known) = svc.agent_report(&state, &agent_session)?;
            mux::mark_current_pane(agent_session.trim(), st == AgentState::Closed);
        }
        Cmd::Go { id } => {
            let s = go(svc, id)?;
            println!("session {}: {}", s.id, s.goal);
        }
        Cmd::Target { domain, n, today } => {
            let n = svc.set_target(&domain, &n, today)?;
            if today {
                println!("{domain}: {n} focus units today");
            } else {
                println!("{domain}: {n} focus units a day");
            }
        }
        Cmd::Strategy { domain, strategy } => {
            let s = svc.set_strategy(&domain, &strategy)?;
            println!("{domain}: {}", s.name());
        }
        Cmd::Project { project, domain, json } => {
            let project = place::given_or_current_project(project);
            let project = match domain {
                Some(d) => Some(svc.set_project_domain(project, &d)?.0),
                None => project,
            };
            let v = svc.project_json(project)?;
            if json {
                print_json(&v);
            } else {
                println!("{}: {}", v["project"].as_str().unwrap_or("-"), v["domain"].as_str().unwrap_or("no domain"));
            }
        }
        Cmd::Projects { json } => {
            let v = svc.projects_json()?;
            if json {
                print_json(&v);
            } else {
                for p in v.as_array().into_iter().flatten() {
                    println!("{}  {}", p["project"].as_str().unwrap_or("-"), p["domain"].as_str().unwrap_or("-"));
                }
            }
        }
        Cmd::Quiet { minutes } => {
            if minutes.trim().eq_ignore_ascii_case("off") {
                svc.set_quiet(None)?;
                println!("quiet: off");
            } else {
                let m: i64 = minutes.trim().parse().map_err(|_| anyhow::anyhow!("quiet takes a number of minutes, or `off`"))?;
                let until = svc.set_quiet(Some(m))?.expect("quiet for some minutes");
                println!("quiet until {}", rfc3339(svc.clock(), until));
            }
        }
        Cmd::Status { json } => {
            if json {
                print_json(&svc.status_json()?);
            } else {
                println!("{}", status::line(svc)?);
            }
        }
        Cmd::Sessions { from, to, json } => {
            let v = svc.sessions_json(&from, &to)?;
            if json {
                print_json(&v);
            } else {
                for s in v.as_array().into_iter().flatten() {
                    let get = |k: &str| s[k].as_str().unwrap_or("-").to_string();
                    println!(
                        "#{} {}  {}  {}  {}  {} min  {}",
                        s["id"],
                        get("kind"),
                        get("start"),
                        get("domain"),
                        get("project"),
                        s["minutes"],
                        get("goal")
                    );
                    println!("    result: {}", get("result"));
                }
            }
        }
        Cmd::Time { from, to, json } => {
            let v = svc.time_json(&from, &to)?;
            if json {
                print_json(&v);
            } else {
                for p in v.as_array().into_iter().flatten() {
                    let bu = p["background"].as_u64().unwrap_or(0);
                    let bu_s = if bu > 0 { format!("  {bu} BU") } else { String::new() };
                    println!("{:>6} min{bu_s}  {}", p["minutes"], p["project"].as_str().unwrap_or("(no project)"));
                    for t in p["tasks"].as_array().into_iter().flatten() {
                        let tbu = t["background"].as_u64().unwrap_or(0);
                        let tbu_s = if tbu > 0 { format!("  {tbu} BU") } else { String::new() };
                        println!("{:>6} min{tbu_s}      {}", t["minutes"], t["task"].as_str().unwrap_or("(no task)"));
                    }
                }
            }
        }
        Cmd::Config(c) => match c {
            ConfigCmd::Get { key: Some(k) } => println!("{}", svc.setting(&k)?),
            ConfigCmd::Get { key: None } => {
                for k in keys::USER {
                    println!("{k} = {} (default {})", svc.setting(k)?, keys::default_of(k).unwrap_or("-"));
                }
                let agent = svc.default_agent_kind()?;
                println!("{} = {} (default {})", keys::AGENT, agent, keys::CLAUDE);
                let mut kinds = vec![keys::CLAUDE.to_string()];
                if agent != keys::CLAUDE {
                    kinds.push(agent);
                }
                for kind in kinds {
                    for open in [true, false] {
                        let k = keys::template_key(&kind, open);
                        let val = svc.setting(&k).unwrap_or_else(|_| "(unset)".into());
                        match keys::default_of(&k) {
                            Some(d) => println!("{k} = {val} (default {d})"),
                            None => println!("{k} = {val}"),
                        }
                    }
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
            if let Some(f) = svc.focus()? {
                if let Some(r) = f.running {
                    println!("now    #{} {} · {}", f.session.id, f.session.goal, fmt_clock(r.length));
                }
            }
        }
    }
    Ok(())
}
