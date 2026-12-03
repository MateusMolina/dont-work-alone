//! The commands other than the terminal interface. They print one line for people, or JSON.

use crate::{paths, project, status, Cmd, Svc};
use anyhow::{bail, Result};
use clap::Subcommand;
use dwa_core::service::{keys, StartArgs};
use dwa_core::store::Extended;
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

/// `data_dir` is kept in this machine's config file, not in the state, and is handled
/// before the state is opened.
pub fn is_machine_config(c: &ConfigCmd) -> bool {
    key_of(c) == Some(paths::DATA_DIR_KEY)
}

pub fn machine_config(c: ConfigCmd) -> Result<()> {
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

pub fn run(svc: &Svc, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Tui | Cmd::Sync { .. } => unreachable!("handled in main"),
        Cmd::Start { goal, expect, project, task } => {
            let project = project::given_or_current(project);
            let s = svc.start(StartArgs { goal, expectation: expect, project, task })?;
            let ctx: Vec<&str> = [s.domain.as_deref(), s.project.as_deref()].into_iter().flatten().collect();
            let ctx = if ctx.is_empty() { String::new() } else { format!(" ({})", ctx.join(" · ")) };
            println!("started: {}{ctx}; first work unit running", s.goal);
        }
        Cmd::Stop => {
            let u = svc.stop_unit()?;
            println!("work unit ended after {}; take a pause, then `dwa unit` or `dwa end`", minutes(u.length(0)));
        }
        Cmd::Unit => {
            svc.start_unit()?;
            println!("work unit started");
        }
        Cmd::Extend { minutes } => match svc.extend(&minutes)? {
            Extended::Unit(e) => println!("work unit extended: {} min in all", svc.setting(keys::DUE_LENGTH)?.parse::<i64>().unwrap_or(45) + e),
            Extended::Pause(e) => println!("pause extended: {} min in all", svc.setting(keys::PAUSE_LENGTH)?.parse::<i64>().unwrap_or(10) + e),
            Extended::TooShort | Extended::Idle => unreachable!("the service fails these"),
        },
        Cmd::End { result } => {
            let s = svc.end(result)?;
            if s.result.is_some() {
                println!("ended: {}", s.goal);
            } else {
                println!("ended: {} (add the result with `dwa result <text>`)", s.goal);
            }
        }
        Cmd::Result { text } => {
            let s = svc.add_result(&text.join(" "))?;
            println!("result recorded for: {}", s.goal);
        }
        Cmd::Target { domain, n, today } => {
            let n = svc.set_target(&domain, &n, today)?;
            if today {
                println!("{domain}: {n} work units today");
            } else {
                println!("{domain}: {n} work units a day");
            }
        }
        Cmd::Strategy { domain, strategy } => {
            let s = svc.set_strategy(&domain, &strategy)?;
            println!("{domain}: {}", s.name());
        }
        Cmd::Project { project, domain, json } => {
            let project = project::given_or_current(project);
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
                    println!("{}  {}  {}  {} min  {}", get("start"), get("domain"), get("project"), s["minutes"], get("goal"));
                    println!("    expected: {}", get("expectation"));
                    println!("    result:   {}", get("result"));
                }
            }
        }
        Cmd::Time { from, to, json } => {
            let v = svc.time_json(&from, &to)?;
            if json {
                print_json(&v);
            } else {
                for p in v.as_array().into_iter().flatten() {
                    println!("{:>6} min  {}", p["minutes"], p["project"].as_str().unwrap_or("(no project)"));
                    for t in p["tasks"].as_array().into_iter().flatten() {
                        println!("{:>6} min      {}", t["minutes"], t["task"].as_str().unwrap_or("(no task)"));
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
            }
            ConfigCmd::Set { key, value } => {
                svc.set_setting(&key, Some(&value))?;
                println!("{key} = {}", svc.setting(&key)?);
            }
            ConfigCmd::Unset { key } => {
                svc.set_setting(&key, None)?;
                println!("{key} = {} (default)", svc.setting(&key)?);
            }
        },
        Cmd::Where => {
            let loc = paths::location()?;
            println!("state  {} ({})", loc.db.display(), loc.source.describe());
            println!("sync   {}", crate::sync::describe(&loc));
            if let Some(a) = svc.active()? {
                if let Some(r) = a.running {
                    println!("now    {} · {}", a.session.goal, fmt_clock(r.length));
                }
            }
        }
    }
    Ok(())
}
