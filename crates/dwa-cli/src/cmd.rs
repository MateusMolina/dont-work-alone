//! Non-interactive subcommands.

use crate::style::*;
use crate::{status, Cmd, Svc};
use anyhow::{bail, Result};
use clap::Subcommand;
use dwa_agent_claude::ClaudeCli;
use dwa_core::agent::{parse_answer, AgentBackend, AgentReply, Answer};
use dwa_core::model::{fmt_fs, parse_fs, Id, NotifyPolicy, TagSource, TaskStatus};
use dwa_tickets::{Source as TicketSource, Status as TicketStatus, Ticket};
use dwa_core::service::{keys, SessionView};
use dwa_core::strategy::StrategyKind;
use dwa_core::time::{fmt_clock, parse_duration};
use dwa_core::timer::Status;
use std::io::{BufRead, Write};

#[derive(Subcommand)]
pub enum DomainCmd {
    /// Add a domain, e.g. `dwa domain add work --strategy daily --target 4`
    Add {
        name: String,
        /// daily | comeback | free
        #[arg(long, default_value = "comeback")]
        strategy: String,
        /// Daily target in focus sessions (for `daily`)
        #[arg(long)]
        target: Option<String>,
    },
    List,
    /// Delete a domain and everything recorded in it (asks for confirmation)
    Delete {
        name: String,
        /// Don't ask
        #[arg(long)]
        yes: bool,
    },
    /// Change a domain
    Set {
        name: String,
        #[arg(long)]
        strategy: Option<String>,
        #[arg(long)]
        target: Option<String>,
        /// visual | bell | os
        #[arg(long)]
        notify: Option<String>,
        /// Focus unit minutes
        #[arg(long)]
        focus: Option<u32>,
        /// Short break minutes
        #[arg(long)]
        short: Option<u32>,
        /// Long break minutes
        #[arg(long)]
        long: Option<u32>,
        #[arg(long)]
        archive: bool,
    },
}

#[derive(Subcommand)]
pub enum ProjectCmd {
    /// Add a project, e.g. `dwa project add dwa --domain work --end 2026-12-31`
    Add {
        slug: String,
        #[arg(long)]
        domain: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        end: Option<String>,
    },
    List,
    /// Change a project. `--strategy inherit` removes the override.
    Set {
        slug: String,
        #[arg(long)]
        strategy: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        end: Option<String>,
        #[arg(long)]
        archive: bool,
    },
}

#[derive(Subcommand)]
pub enum TaskCmd {
    /// Add a task: `dwa task add dwa Fix the timer`
    Add { project: String, title: Vec<String> },
    /// List open tasks (of one project)
    List {
        project: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Mark a task done (`project/slug`, `slug` or id)
    Done { task: String },
    /// Set a task's status: todo | doing | done | dropped
    Status { task: String, status: String },
}

#[derive(Subcommand)]
pub enum TicketCmd {
    /// Open tickets, most voted first
    List {
        /// Include closed tickets
        #[arg(long)]
        all: bool,
        /// Full details (body and votes) as JSON, e.g. to hand to a coding agent
        #[arg(long)]
        json: bool,
    },
    /// A ticket with its votes and the report that raised it
    Show { id: Id },
    /// Raise a ticket yourself (votes on an open one with the same title instead)
    Add {
        title: Vec<String>,
        /// feature | bug | friction
        #[arg(long, default_value = "feature")]
        kind: String,
        #[arg(long, default_value = "")]
        body: String,
    },
    /// +1 on a ticket
    Vote { id: Id, reason: Vec<String> },
    Close { id: Id },
    Reopen { id: Id },
    /// JSON Schema of the ticket wire format (for a central board)
    Schema,
}

#[derive(Subcommand)]
pub enum TrendsCmd {
    /// Log a trend note yourself (or from another agent)
    Add {
        text: Vec<String>,
        /// Domain it belongs to (omit for all domains)
        #[arg(long)]
        domain: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum ConfigCmd {
    Get { key: Option<String> },
    Set { key: String, value: String },
    Unset { key: String },
}

/// `dwa config get|set|unset data_dir`: kept in this machine's config file, not in the data,
/// and handled before the data is opened. `None` for any other key.
pub fn data_dir_config(c: &ConfigCmd) -> Option<Result<()>> {
    use crate::paths::{self, DATA_DIR_KEY};
    let is_key = |k: &str| k == DATA_DIR_KEY;
    let run = || -> Result<()> {
        let file = paths::config_file()?;
        let env_note = || {
            if std::env::var_os("DWA_DB").is_some_and(|v| !v.is_empty()) {
                println!("{}", yellow("note: DWA_DB is set, and takes precedence over data_dir"));
            }
        };
        match c {
            ConfigCmd::Get { .. } => {
                match paths::read_value(&file, DATA_DIR_KEY)? {
                    Some(v) => println!("{v}"),
                    None => println!("- {}", dim(&format!("(default: {})", paths::default_dir()?.display()))),
                }
                env_note();
            }
            ConfigCmd::Set { value, .. } => {
                let dir = std::path::PathBuf::from(value);
                if !dir.is_absolute() {
                    bail!("data_dir must be an absolute path, e.g. D:\\dwa or /Volumes/DWA/dwa");
                }
                if !dir.is_dir() {
                    bail!(
                        "{} doesn't exist: create it first (dwa never creates a data folder you chose, \
                         so an unplugged drive can't leave you on a fresh empty database)",
                        dir.display()
                    );
                }
                let before = paths::location()?;
                paths::write_value(&file, DATA_DIR_KEY, Some(value))?;
                println!("data folder {} {}", dir.display(), dim(&format!("(in {})", file.display())));
                let old_db = before.dir().join("dwa.db");
                if before.dir() != dir.as_path() && old_db.exists() && !dir.join("dwa.db").exists() {
                    println!(
                        "your data is still in {}: quit every dwa pane, then copy dwa.db, idle.db and tickets.db over",
                        before.dir().display()
                    );
                }
                env_note();
            }
            ConfigCmd::Unset { .. } => {
                paths::write_value(&file, DATA_DIR_KEY, None)?;
                println!("data folder {} {}", paths::default_dir()?.display(), dim("(default)"));
                env_note();
            }
        }
        Ok(())
    };
    let key = match c {
        ConfigCmd::Get { key } => key.as_deref()?,
        ConfigCmd::Set { key, .. } | ConfigCmd::Unset { key } => key.as_str(),
    };
    is_key(key).then(run)
}

fn parse_strategy(name: &str, target: Option<&str>) -> Result<StrategyKind> {
    let t = target.map(parse_fs).transpose()?;
    Ok(StrategyKind::parse(name, t)?)
}

pub fn print_session(v: &SessionView) {
    let mut head = format!("{} · {}", v.domain.name, v.session.plan.describe());
    if let Some(p) = &v.project {
        head.push_str(&format!(" · @{}", p.slug));
    }
    match v.state.current() {
        Some(p) => {
            let state = match v.state.status {
                Status::Overrun if v.report_before_break() => yellow(&format!(
                    "{} done, +{} over. The report comes before the long break: `dwa report \"how it went\"`, then `dwa next`",
                    p.kind.label(),
                    fmt_clock(-p.remaining())
                )),
                Status::Overrun => yellow(&format!("{} done, +{} over. `dwa next` to continue", p.kind.label(), fmt_clock(-p.remaining()))),
                Status::Paused => dim(&format!("{} paused, {} left", p.kind.label(), fmt_clock(p.remaining()))),
                _ => green(&format!("{} {} left", p.kind.label(), fmt_clock(p.remaining()))),
            };
            println!("{state}");
        }
        None => println!("{}", dim("session finished")),
    }
    println!("{}", dim(&head));
    if !v.session.goal.is_empty() {
        println!("{}", focus_md(&v.session.goal));
    }
}

pub fn run(svc: &Svc, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Tui | Cmd::Sync { .. } => unreachable!(),
        Cmd::Start { words } => {
            let (domain, goal) = match words.first() {
                Some(first) if svc.domains()?.iter().any(|d| d.name.eq_ignore_ascii_case(first)) => {
                    (Some(first.clone()), words[1..].join(" "))
                }
                _ => (None, words.join(" ")),
            };
            let v = svc.start(domain.as_deref(), &goal)?;
            // Resolve again after start, which creates mentioned tasks of known projects.
            for u in svc.resolve(&goal, false)?.unresolved {
                println!("{}", yellow(&format!("note: {u} matches no project or task")));
            }
            print_session(&v);
        }
        Cmd::Pause => print_session(&svc.pause()?),
        Cmd::Resume => print_session(&svc.resume()?),
        Cmd::Next | Cmd::Done => {
            let v = if matches!(cmd, Cmd::Done) { svc.end_early()? } else { svc.advance()? };
            print_session(&v);
            // Moved on to the long break without a report: it's due.
            if v.state.is_active() && svc.report_due()?.is_some_and(|d| d.session.id == v.session.id) {
                println!("{}", yellow("Your report is due: `dwa report \"how it went\"`"));
            }
        }
        Cmd::Stop => {
            svc.stop()?;
            println!("Stopped. `dwa report \"how it went\"` when you're ready.");
        }
        Cmd::Extend { minutes } => print_session(&svc.extend(minutes * 60)?),
        Cmd::Log { text } => {
            let l = svc.log(&text.join(" "))?;
            println!("{} {}", dim(&svc.fmt_time(l.at)), focus_md(&l.body));
        }
        Cmd::Report { text, session, no_agent } => report(svc, session, &text.join(" "), no_agent)?,
        Cmd::Goal { domain, value } => {
            let t = match value.as_deref() {
                None => svc.today_for(&svc.domain(&domain)?, None)?,
                Some("reset") => svc.set_goal(&domain, None)?,
                Some(v) if v.starts_with('+') || v.starts_with('-') => {
                    let fu = parse_fs(&v[1..])? as i32;
                    svc.adjust_goal(&domain, if v.starts_with('-') { -fu } else { fu })?
                }
                Some(v) => svc.set_goal(&domain, Some(parse_fs(v)?))?,
            };
            match t.target_fu {
                Some(target) => println!("{domain}: {} of {} FS today", fmt_fs(t.done_fu), fmt_fs(target)),
                None => println!("{domain}: {} FS today (no target)", fmt_fs(t.done_fu)),
            }
        }
        Cmd::Status { format } => println!("{}", status::line(svc, format)?),
        Cmd::Quiet { duration } => match duration.as_deref() {
            None => match svc.quiet_until()? {
                Some(t) => println!("quiet until {}", svc.fmt_time(t)),
                None => println!("not quiet"),
            },
            Some("off") => {
                svc.set_quiet(None)?;
                println!("quiet mode off");
            }
            Some(d) => {
                let Some(secs) = parse_duration(d) else { bail!("can't read duration '{d}' (try 90m, 1h, off)") };
                let until = svc.set_quiet(Some(secs))?.unwrap();
                println!("quiet until {}: no bells or popups", svc.fmt_time(until));
            }
        },
        Cmd::Today => today(svc)?,
        Cmd::Domain(c) => domain(svc, c)?,
        Cmd::Project(c) => project(svc, c)?,
        Cmd::Task(c) => task(svc, c)?,
        Cmd::Tags { days } => {
            let trends = svc.tag_trends(days)?;
            if trends.is_empty() {
                println!("no tags in the last {days} days");
            }
            for (tag, source, n) in trends {
                println!("{n:>4}  #{tag} {}", dim(source.as_str()));
            }
        }
        Cmd::Config(c) => match c {
            ConfigCmd::Get { key } => {
                if let Some(k) = &key {
                    if !keys::USER.contains(&k.as_str()) {
                        bail!("unknown setting '{k}' (known: {})", keys::USER.join(", "));
                    }
                }
                for k in keys::USER.iter().filter(|k| key.as_deref().is_none_or(|q| q == **k)) {
                    let default = keys::default_of(k);
                    // A default that is a description (not a value) is shown as "-".
                    let literal = !keys::DESCRIBED_DEFAULT.contains(k);
                    let (value, note) = match svc.setting(k)? {
                        Some(v) => (v, format!("(default: {default})")),
                        None if literal => (default.to_string(), "(default)".to_string()),
                        None => ("-".to_string(), format!("(default: {default})")),
                    };
                    println!("{k:<15} {value:<10} {}", dim(&format!("{note} · {}", keys::describe(k))));
                }
                if key.is_none() {
                    let file = crate::paths::config_file()?;
                    let value = crate::paths::read_value(&file, crate::paths::DATA_DIR_KEY)?.unwrap_or_else(|| "-".into());
                    let what = format!("(default: the per-OS data folder) · folder for dwa.db, idle.db, tickets.db; kept in {}", file.display());
                    println!("{:<15} {value:<10} {}", crate::paths::DATA_DIR_KEY, dim(&what));
                }
            }
            ConfigCmd::Set { key, value } => svc.set_setting(&key, Some(&value))?,
            ConfigCmd::Unset { key } => svc.set_setting(&key, None)?,
        },
        Cmd::Trends { action, domain, limit, json } => match action {
            Some(TrendsCmd::Add { text, domain }) => {
                let t = svc.add_trend(domain.as_deref(), &text.join(" "), TagSource::User)?;
                println!("logged trend #{}", t.id);
            }
            None => {
                let trends = svc.trends(domain.as_deref(), limit)?;
                if json {
                    let list: Vec<_> = trends
                        .iter()
                        .map(|t| {
                            serde_json::json!({
                                "id": t.id,
                                "at": t.at,
                                "domain": t.domain_id.and_then(|d| svc.domain_name(d)),
                                "project_id": t.project_id,
                                "report_id": t.report_id,
                                "source": t.source.as_str(),
                                "body": t.body,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::Value::Array(list));
                } else if trends.is_empty() {
                    println!("no trend notes yet: the coach logs them as patterns appear");
                } else {
                    for t in trends {
                        let domain = t.domain_id.and_then(|d| svc.domain_name(d)).unwrap_or_else(|| "all".into());
                        let day = svc.day_key(t.at);
                        println!("{} {}", dim(&format!("{day} {domain:<8} {:<5}", t.source.as_str())), t.body);
                    }
                }
            }
        },
        Cmd::Ticket(c) => ticket(svc, c)?,
        Cmd::Idle(c) => crate::idle::run(svc, c)?,
        Cmd::Where => {
            if crate::test_mode() {
                println!("{}", dim(&format!("test mode: separate data, phases {}x shorter", crate::TEST_SCALE)));
            }
            let loc = crate::paths::location()?;
            println!("your data   {} {}", loc.db.display(), dim(&format!("({})", loc.source.describe())));
            match svc.ticket_board() {
                Ok(b) => println!("tickets     {}", b.location()),
                Err(_) => println!("tickets     (not connected)"),
            }
            println!("idle world  {}", crate::idle::game_path()?.display());
            println!("keeper log  {}", loc.keeper_log().display());
            println!("sync        {}", crate::sync::describe(&loc));
        }
    }
    Ok(())
}

fn today(svc: &Svc) -> Result<()> {
    let ov = svc.overview()?;
    if let Some(v) = &ov.active {
        print_session(v);
        println!();
    }
    if ov.rows.is_empty() {
        println!("No domains yet. Try `dwa domain add work --strategy daily --target 4`");
    }
    for r in &ov.rows {
        let name = match &r.project {
            Some(p) => format!("  @{}", p.slug),
            None => r.domain.name.clone(),
        };
        let progress = match r.today.target_fu {
            Some(t) => format!("{}/{} FS", fmt_fs(r.today.done_fu), fmt_fs(t)),
            None => format!("{} FS", fmt_fs(r.today.done_fu)),
        };
        let progress = if r.today.target_reached() { green(&progress) } else { progress };
        println!("{:<12} {progress}  {}", bold(&name), dim(&r.today.nudge));
    }
    if let Some(t) = ov.quiet_until {
        println!("{}", dim(&format!("quiet until {}", svc.fmt_time(t))));
    }
    Ok(())
}

fn domain(svc: &Svc, c: DomainCmd) -> Result<()> {
    match c {
        DomainCmd::Add { name, strategy, target } => {
            let d = svc.add_domain(&name, parse_strategy(&strategy, target.as_deref())?)?;
            println!("added {} ({})", bold(&d.name), d.strategy.describe());
        }
        DomainCmd::Delete { name, yes } => {
            let (d, u) = svc.domain_usage(&name)?;
            println!(
                "Deleting {} removes {} session(s), {} report(s), {} project(s) and {} task(s). This can't be undone.",
                bold(&d.name),
                u.sessions,
                u.reports,
                u.projects,
                u.tasks
            );
            if !yes {
                print!("Type '{}' to delete it: ", d.name);
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if line.trim() != d.name {
                    println!("cancelled");
                    return Ok(());
                }
            }
            svc.delete_domain(&d.name)?;
            println!("deleted {}", d.name);
        }
        DomainCmd::List => {
            for d in svc.domains()? {
                println!(
                    "{:<12} {}  notify={}  {}m/{}m/{}m",
                    bold(&d.name),
                    d.strategy.describe(),
                    d.notify,
                    d.durations.fu_secs / 60,
                    d.durations.sb_secs / 60,
                    d.durations.lb_secs / 60
                );
            }
        }
        DomainCmd::Set { name, strategy, target, notify, focus, short, long, archive } => {
            let mut d = svc.domain(&name)?;
            match (strategy, target) {
                (Some(s), t) => d.strategy = parse_strategy(&s, t.as_deref())?,
                (None, Some(t)) => match &mut d.strategy {
                    StrategyKind::DailyTarget { target_fu } => *target_fu = parse_fs(&t)?,
                    _ => bail!("--target needs the daily strategy (add --strategy daily)"),
                },
                (None, None) => {}
            }
            if let Some(n) = notify {
                d.notify = n.parse::<NotifyPolicy>()?;
            }
            if let Some(m) = focus {
                d.durations.fu_secs = m * 60;
            }
            if let Some(m) = short {
                d.durations.sb_secs = m * 60;
            }
            if let Some(m) = long {
                d.durations.lb_secs = m * 60;
            }
            d.archived |= archive;
            svc.update_domain(&d)?;
            println!("{} · {} · notify={}", bold(&d.name), d.strategy.describe(), d.notify);
        }
    }
    Ok(())
}

fn project(svc: &Svc, c: ProjectCmd) -> Result<()> {
    match c {
        ProjectCmd::Add { slug, domain, name, end } => {
            let p = svc.add_project(&domain, &slug, name.as_deref(), end.as_deref())?;
            println!("added @{} ({})", bold(&p.slug), p.name);
        }
        ProjectCmd::List => {
            let domains = svc.domains()?;
            for p in svc.projects()? {
                let d = domains.iter().find(|d| d.id == p.domain_id).map(|d| d.name.as_str()).unwrap_or("?");
                let mut extra = String::new();
                if let Some(e) = &p.end_date {
                    extra.push_str(&format!("  ends {e}"));
                }
                if let Some(s) = &p.strategy {
                    extra.push_str(&format!("  {}", s.describe()));
                }
                println!("{:<14} {:<10} {}{}", bold(&format!("@{}", p.slug)), d, p.name, dim(&extra));
            }
        }
        ProjectCmd::Set { slug, strategy, target, name, end, archive } => {
            let mut p = svc.project(&slug)?;
            match strategy.as_deref() {
                Some("inherit") => p.strategy = None,
                Some(s) => p.strategy = Some(parse_strategy(s, target.as_deref())?),
                None => {
                    if let Some(t) = target {
                        p.strategy = Some(StrategyKind::DailyTarget { target_fu: parse_fs(&t)? });
                    }
                }
            }
            if let Some(n) = name {
                p.name = n;
            }
            if let Some(e) = end {
                p.end_date = if e == "none" { None } else { Some(e) };
            }
            p.archived |= archive;
            svc.update_project(&p)?;
            println!("@{} updated", p.slug);
        }
    }
    Ok(())
}

fn task(svc: &Svc, c: TaskCmd) -> Result<()> {
    match c {
        TaskCmd::Add { project, title } => {
            let t = svc.add_task(&project, &title.join(" "))?;
            println!("added @{}/{} (id {})", svc.project(&project)?.slug, t.slug, t.id);
        }
        TaskCmd::List { project, all } => {
            let projects = svc.projects()?;
            for t in svc.tasks(project.as_deref())?.into_iter().filter(|t| all || t.status.is_open()) {
                let p = projects.iter().find(|p| p.id == t.project_id).map(|p| p.slug.as_str()).unwrap_or("?");
                println!("{:>4}  {:<7} {}  {}", t.id, t.status.as_str(), t.title, dim(&format!("@{p}/{}", t.slug)));
            }
        }
        TaskCmd::Done { task } => {
            let t = svc.find_task(&task)?;
            svc.set_task_status(t.id, TaskStatus::Done)?;
            println!("done: {}", t.title);
        }
        TaskCmd::Status { task, status } => {
            let t = svc.find_task(&task)?;
            let t = svc.set_task_status(t.id, status.parse()?)?;
            println!("{}: {}", t.title, t.status);
        }
    }
    Ok(())
}

fn ticket(svc: &Svc, c: TicketCmd) -> Result<()> {
    let line = |t: &Ticket| {
        let status = if t.status == TicketStatus::Closed { dim(" closed") } else { String::new() };
        println!("{:>4}  {:>3}▲  {:<8} {}{status}", t.id, t.votes, t.kind.as_str(), t.title);
    };
    match c {
        TicketCmd::List { all, json } => {
            let tickets = svc.tickets(all)?;
            if json {
                let mut list = Vec::new();
                for t in &tickets {
                    let (_, votes) = svc.ticket(t.id)?;
                    list.push(serde_json::json!({
                        "id": t.id,
                        "kind": t.kind.as_str(),
                        "title": t.title,
                        "body": t.body,
                        "status": t.status.as_str(),
                        "votes": t.votes,
                        "source": t.source.as_str(),
                        "app_version": t.app_version,
                        "raised_at": t.created_at,
                        "vote_reasons": votes.iter().map(|v| v.reason.clone()).filter(|r| !r.is_empty()).collect::<Vec<_>>(),
                    }));
                }
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if tickets.is_empty() {
                println!("no tickets yet: the coach offers them when something about the app comes up");
            } else {
                tickets.iter().for_each(line);
            }
        }
        TicketCmd::Show { id } => {
            let (t, votes) = svc.ticket(id)?;
            println!(
                "{} {}",
                bold(&format!("#{} [{}] {}", t.id, t.kind, t.title)),
                dim(&format!("· {} · {} votes · by {} · v{}", t.status, t.votes, t.source, t.app_version))
            );
            if !t.body.is_empty() {
                println!("\n{}", t.body);
            }
            println!();
            for v in votes {
                let reason = if v.reason.is_empty() { "+1".to_string() } else { v.reason.clone() };
                println!("{} {reason}", dim(&format!("{} {:<5}", svc.day_key(v.at), v.source.as_str())));
            }
        }
        TicketCmd::Add { title, kind, body } => {
            let (t, new) = svc.raise_ticket(kind.parse()?, &title.join(" "), &body, TicketSource::User, None)?;
            if new {
                println!("raised ticket {}", t.id);
            } else {
                println!("ticket {} already exists: voted ({} votes)", t.id, t.votes);
            }
        }
        TicketCmd::Vote { id, reason } => {
            let t = svc.vote_ticket(id, &reason.join(" "), TicketSource::User, None)?;
            println!("ticket {}: {} votes", t.id, t.votes);
        }
        TicketCmd::Close { id } => line(&svc.set_ticket_status(id, TicketStatus::Closed)?),
        TicketCmd::Reopen { id } => line(&svc.set_ticket_status(id, TicketStatus::Open)?),
        TicketCmd::Schema => println!("{}", serde_json::to_string_pretty(&dwa_tickets::schema())?),
    }
    Ok(())
}

pub fn backend(svc: &Svc) -> ClaudeCli {
    ClaudeCli::new(
        svc.setting(keys::AGENT_COMMAND).ok().flatten(),
        svc.setting(keys::AGENT_MODEL).ok().flatten(),
    )
}

pub fn print_reply(reply: &AgentReply) {
    println!();
    if !reply.message.is_empty() {
        println!("{}", reply.message);
    }
    for (i, d) in reply.decisions.iter().enumerate() {
        let line = format!("{}. {}", i + 1, d.text);
        println!("  {}", if d.action.is_some() { action(&line) } else { line });
    }
    if !reply.tags.is_empty() {
        println!("  {}", dim(&reply.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ")));
    }
    for t in &reply.trends {
        println!("  {}", dim(&format!("↗ trend logged: {t}")));
    }
}

pub fn answer_hint(n: usize) -> String {
    match n {
        0 => "type to chat · Enter to finish".into(),
        1 => "1 to accept · type to chat · Enter to finish".into(),
        n => format!("e.g. 12, 1-{n}, all · type to chat · Enter to finish"),
    }
}

/// `dwa report`: write the report, then the agent loop on stdin.
fn report(svc: &Svc, session: Option<Id>, text: &str, no_agent: bool) -> Result<()> {
    let stdin = std::io::stdin();
    let mut body = text.to_string();
    if body.trim().is_empty() {
        let v = match session {
            Some(id) => svc.session(id)?,
            None => svc.latest()?.ok_or_else(|| anyhow::anyhow!("no session to report on yet"))?,
        };
        println!("{}", dim(&format!("Report on {} · {}", v.domain.name, v.session.goal)));
        print!("How did it go? ");
        std::io::stdout().flush()?;
        stdin.lock().read_line(&mut body)?;
    }
    let (body, suggestions) = crate::idle::take_suggestions(svc, &body);
    let r = svc.write_report(session, &body)?;
    println!("{}", dim("report saved"));
    if suggestions > 0 {
        println!("{}", dim(&format!("{suggestions} suggestion(s) saved for the keeper")));
    }
    if !no_agent && svc.agent_enabled() {
        coach_loop(svc, r.id)?;
    }
    if let Some(m) = crate::idle::tend_after_report(svc) {
        println!("{}", dim(&m));
    }
    Ok(())
}

/// The coach: decisions or chat until the user finishes.
fn coach_loop(svc: &Svc, report_id: Id) -> Result<()> {
    let stdin = std::io::stdin();
    let r = svc.report(report_id)?;
    let backend = backend(svc);
    let mut req = svc.agent_request(r.id, None)?;
    loop {
        eprint!("{}", dim("thinking…\r"));
        let (conv, reply) = backend.turn(&req)?;
        eprint!("          \r");
        svc.record_agent_reply(r.id, &conv, &reply)?;
        print_reply(&reply);
        loop {
            print!("{} ", dim(&format!("[{}] ›", answer_hint(reply.decisions.len()))));
            std::io::stdout().flush()?;
            let mut line = String::new();
            if stdin.lock().read_line(&mut line)? == 0 {
                return Ok(());
            }
            match parse_answer(&line, reply.decisions.len()) {
                Answer::Done => return Ok(()),
                Answer::Invalid(e) => println!("{}", red(&e)),
                Answer::Select(sel) => {
                    for o in svc.apply_decisions(r.id, &reply, &sel)? {
                        match o.result {
                            Ok(m) if o.performed => println!("  {} {}", green("✓"), m),
                            Ok(_) => println!("  {} {}", green("✓"), o.text),
                            Err(e) => println!("  {} {}", red("✗"), e),
                        }
                    }
                }
                Answer::Chat(msg) => {
                    req = svc.agent_request(r.id, Some(&msg))?;
                    break;
                }
            }
        }
    }
}
