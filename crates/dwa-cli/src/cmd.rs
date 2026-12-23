//! The commands. They print one line for people, or JSON.

use crate::{mux, paths, place, route, running, status, update, Cmd, Svc};
use anyhow::{bail, Context, Result};
use clap::Subcommand;
use dwa_core::model::{AgentState, Id, Reverted, Session};
use dwa_core::service::{keys, DayView, Report, SessionEdit, Start};
use dwa_core::time::{fmt_clock, rfc3339};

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

/// `data_dir`, `machine`, `claude-status` and `auto-update` are kept in this machine's config file, not in the state, and are
/// handled before the state is opened.
pub fn is_machine_config(c: &ConfigCmd) -> bool {
    matches!(key_of(c), Some(k) if [paths::DATA_DIR_KEY, crate::sync::MACHINE_KEY, route::CLAUDE_STATUS_KEY, update::AUTO_KEY].contains(&k))
}

pub fn machine_config(c: ConfigCmd) -> Result<()> {
    if key_of(&c) == Some(crate::sync::MACHINE_KEY) {
        return machine_name(c);
    }
    if key_of(&c) == Some(route::CLAUDE_STATUS_KEY) {
        return route::status_config(c);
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

fn minutes(secs: i64) -> String {
    format!("{} min", secs.max(0) / 60)
}

fn ctx_suffix(s: &Session) -> String {
    // Without a goal, its title is its project already.
    let project = s.project.as_deref().filter(|_| s.goal.is_some());
    let ctx: Vec<&str> = [s.domain.as_deref(), project].into_iter().flatten().collect();
    if ctx.is_empty() {
        String::new()
    } else {
        format!(" ({})", ctx.join(" · "))
    }
}

/// The agent session of the agent that runs this command, as Claude Code names it, or when no
/// session refers to that one, as the mark of its pane does (@session/session-meant).
pub fn own_agent(svc: &Svc) -> Result<Option<String>> {
    let named = mux::env_nonempty("CLAUDE_CODE_SESSION_ID");
    if let Some(id) = &named {
        if svc.known(id)? {
            return Ok(named);
        }
    }
    match mux::current_mark() {
        Some(id) if svc.known(&id)? => Ok(Some(id)),
        _ => Ok(named),
    }
}

/// @domain/day-done-said
fn day_done(day: Option<DayView>) {
    if let Some(d) = day {
        println!("the day is done: {} focus units count towards its target of {}", d.count, d.target);
    }
}

/// Shows the multiplexer window of `id` (or of the session that has the focus), resuming its agent in a
/// new window when no marked window exists and it runs on this machine (@workspace/go,
/// @workspace/go-running, @workspace/go-resume, @workspace/go-elsewhere, @workspace/go-fail).
pub fn go(svc: &Svc, id: Option<Id>) -> Result<Session> {
    let (session, agent) = svc.go_target(id)?;
    let resume = svc.setting(&keys::resume_key(&agent.kind));
    svc.look_away(); // the agent in the window it opens reports to dwa meanwhile
    let win = match mux::find_window(&agent.id) {
        Some(w) => w,
        None => {
            if let Some(m) = agent.machine.as_deref().filter(|m| *m != crate::sync::machine()) {
                bail!(
                    "the agent of session {} runs on {m}: go there to look at it, or end it from here (`dwa end --session {} --cancel`, or with a result)",
                    session.id,
                    session.id
                );
            }
            match running::find(&agent.id) {
                Some(running::Place::Pane(win)) => {
                    mux::mark_pane(&win.pane_target(), &agent.id, false)?;
                    win
                }
                Some(running::Place::Background(pid)) => bail!(
                    "the agent of session {} still runs in the background (process {pid}): `claude agents` shows it",
                    session.id
                ),
                Some(running::Place::Elsewhere(pid)) => bail!(
                    "the agent of session {} still runs outside the terminal multiplexer (process {pid}): go to its terminal, or close it there first",
                    session.id
                ),
                None => {
                    let cmd = mux::fill(&resume?, &agent.id);
                    let folder = match agent.folder {
                        Some(f) => f,
                        None => place::cwd_string()?,
                    };
                    mux::open_window(&folder, &cmd, &agent.id)?
                }
            }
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
        Cmd::Sync { .. } | Cmd::RunAgent { .. } | Cmd::Sidebar { .. } | Cmd::Hook { .. } | Cmd::Models | Cmd::Setup(_) | Cmd::Update { .. } | Cmd::Updated => unreachable!("handled in main"),
        Cmd::Start { goal, project, task, folder } => {
            let at = place::resolve(folder, project)?;
            let s = svc.start(Start { goal, project: at.project, task, folder: at.folder, branch: at.branch })?;
            println!("session {}: {}{}", s.id, s.title(), ctx_suffix(&s));
        }
        Cmd::Goal { text, session } => {
            let s = svc.set_goal(session, own_agent(svc)?.as_deref(), &text.join(" "))?;
            println!("the goal of session {}: {}", s.id, s.title());
        }
        Cmd::Focus { id } => {
            let s = svc.focus_on(id)?;
            println!("session {} has the focus: {}{}", s.id, s.title(), ctx_suffix(&s));
        }
        Cmd::Stop => {
            let (_, length, day) = svc.stop_unit(own_agent(svc)?.is_some())?;
            println!("focus unit ended after {}; take a break", minutes(length));
            day_done(day);
        }
        Cmd::Pause => println!("{} paused; `dwa resume` goes on with it", if svc.pause()? { "focus unit" } else { "break" }),
        Cmd::Resume => {
            let p = svc.resume()?;
            println!("resumed after a pause of {}", minutes(p.length(svc.now())));
        }
        Cmd::Unit => {
            svc.start_unit()?;
            println!("focus unit started");
        }
        Cmd::Extend { minutes } => {
            let (unit, length) = svc.extend(&minutes)?;
            println!("{} extended: {length} min in all", if unit { "focus unit" } else { "break" });
        }
        Cmd::End { session, result, cancel } => {
            let agent = own_agent(svc)?;
            let (s, day) = svc.end(session, agent.as_deref(), result, cancel, agent.is_some())?;
            let hint = match (cancel, &s.goal, &s.result) {
                (false, Some(_), None) => format!(" (add the result with `dwa result <text> --session {}`)", s.id),
                _ => String::new(),
            };
            println!("{} session {}: {}{hint}", if cancel { "cancelled" } else { "ended" }, s.id, s.title());
            day_done(day);
        }
        Cmd::Result { text, session } => {
            let s = svc.add_result(session, &text.join(" "))?;
            println!("result recorded for session {}: {}", s.id, s.title());
        }
        Cmd::Edit { id, goal, task, result, start, end, reopen } => {
            let s = svc.edit(id, SessionEdit { goal, task, result, start, end, reopen })?;
            if reopen {
                println!("reopened session {}: {} (`dwa focus {}` gives it the focus)", s.id, s.title(), s.id);
            } else {
                println!("changed session {}: {}", s.id, s.title());
            }
        }
        Cmd::Delete { id } => {
            let s = svc.delete(id)?;
            println!("removed session {}: {} (`dwa revert` brings it back)", s.id, s.title());
        }
        Cmd::Revert => println!("{}", reverted(&svc.revert()?)),
        Cmd::Agent { state, agent_session, open, agent } => {
            let state = AgentState::parse(state.trim())
                .ok_or_else(|| anyhow::anyhow!("an agent state is working, waiting, done or closed, not '{state}'"))?;
            let id = agent_session.trim();
            let open = if open && svc.session_of(id)?.is_none() { Some(place::opening(None)?) } else { None };
            svc.report(Report { agent: id, kind: agent.trim(), state, open, prompt: false })?;
            mux::mark_current_pane(id, state == AgentState::Closed);
        }
        Cmd::Go { id } => {
            let s = go(svc, id)?;
            println!("session {}: {}", s.id, s.title());
        }
        Cmd::Target { n, today } => {
            let n = svc.set_target(&n, today)?;
            println!("target: {n} focus units {}", if today { "today" } else { "a day" });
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
        Cmd::Route { answer, kind, reading, run } => route::route(svc, route::Task { answer, kind, reading, run })?,
        Cmd::Outcome { run, outcome, tokens } => {
            let r = svc.set_outcome(&run, &outcome, tokens)?;
            println!("run {}: {}", r.id, r.outcome.as_deref().unwrap_or("-"));
        }
        Cmd::Runs { action: Some(route::RunsCmd::Import { file }), .. } => {
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            let (added, of) = svc.import_runs(&text).with_context(|| format!("in {}", file.display()))?;
            println!("added {added} of the {of} runs in {}", file.display());
        }
        Cmd::Runs { json: true, .. } => print_json(&svc.runs_json()?),
        Cmd::Runs { .. } => {
            for line in svc.runs_summary()? {
                println!("{line}");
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
                        "#{} {}  {}  {}  {} min  {}",
                        s["id"],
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
                for k in [keys::CLAUDE, keys::AGY].map(keys::resume_key) {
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
            if let Some(f) = svc.focus()? {
                if let Some(r) = f.running {
                    println!("now    #{} {} · {}", f.session.id, f.session.title(), fmt_clock(r.length));
                }
            }
        }
    }
    Ok(())
}
