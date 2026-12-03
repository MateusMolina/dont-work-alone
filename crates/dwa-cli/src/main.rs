//! `dwa`: the command line and terminal interface of Don't Work Alone (spec/session.medl).

mod cmd;
mod notify;
mod paths;
mod project;
mod status;
mod style;
mod sync;
mod tui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dwa_core::service::Service;
use dwa_core::time::{Clock, FixedClock, SystemClock};
use dwa_store::SqliteStore;

pub type Svc = Service<SqliteStore>;

/// Holds the folder of all of dwa's state; nothing is read from anywhere else (@session/test-home).
pub const HOME_ENV: &str = "DWA_HOME";
/// Holds the present, in RFC 3339 (@session/test-now).
pub const NOW_ENV: &str = "DWA_NOW";

/// With `DWA_HOME` set, dwa stays inside that folder: no config file, no sync.
pub fn isolated() -> bool {
    std::env::var_os(HOME_ENV).is_some_and(|v| !v.is_empty())
}

#[derive(Parser)]
#[command(name = "dwa", version, about = "Don't Work Alone: work sessions for meaningful work", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Open the terminal interface (default)
    Tui,
    /// Start a work session and its first work unit
    Start {
        /// What you set out to reach
        #[arg(long, short)]
        goal: Option<String>,
        /// What you expect the session to produce or find
        #[arg(long, short)]
        expect: Option<String>,
        /// The domain (default: work)
        #[arg(long, short)]
        domain: Option<String>,
        /// The project (default: the git repository of the working directory)
        #[arg(long, short)]
        project: Option<String>,
        /// What in the project it works on, such as an issue (`dwa#1`)
        #[arg(long, short)]
        task: Option<String>,
    },
    /// End the running work unit (the session stays active: take a pause)
    Stop,
    /// Start the next work unit of the active session
    Unit,
    /// End the active work session
    End {
        /// What it produced or found, and how that differs from the expectation
        #[arg(long, short)]
        result: Option<String>,
    },
    /// Record the result of the session that ended most recently without one
    Result { text: Vec<String> },
    /// Set a domain's target: work units per day
    Target { domain: String, n: String },
    /// No sounds or pop-ups for that many minutes (`off` ends it)
    Quiet { minutes: String },
    /// The current state
    Status {
        /// As JSON, for scripts and agents
        #[arg(long)]
        json: bool,
        /// `plain` or `tmux` (one line, for status bars)
        #[arg(long, short, default_value = "plain")]
        format: status::Format,
    },
    /// Work sessions started in a range of days
    Sessions {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        json: bool,
    },
    /// Time spent per project and task over a range of days
    Time {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        json: bool,
    },
    /// Read or change settings (`due-length`, `day-start`; `data_dir` for this machine)
    #[command(subcommand)]
    Config(cmd::ConfigCmd),
    /// Print where the state is stored
    Where,
    /// Sync the state through a git repo (`dwa sync init <url>`); alone, syncs now
    Sync {
        #[command(subcommand)]
        action: Option<sync::SyncCmd>,
        /// Push quietly (started by dwa after a command that wrote)
        #[arg(long, hide = true)]
        background: bool,
    },
}

/// Commands that only read: nothing to push after them.
fn writes(cmd: &Cmd) -> bool {
    !matches!(
        cmd,
        Cmd::Status { .. } | Cmd::Sessions { .. } | Cmd::Time { .. } | Cmd::Where | Cmd::Config(cmd::ConfigCmd::Get { .. })
    )
}

/// The clock: `DWA_NOW` when set (and valid), the machine's otherwise.
fn clock() -> Result<Box<dyn Clock>> {
    match std::env::var(NOW_ENV) {
        Ok(v) => match FixedClock::parse(&v) {
            Some(c) => Ok(Box::new(c)),
            None => bail!("{NOW_ENV} holds '{v}', not a time in RFC 3339 (such as 2026-12-03T09:00:00+01:00)"),
        },
        Err(std::env::VarError::NotPresent) => Ok(Box::new(SystemClock)),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{NOW_ENV} is not a time in RFC 3339"),
    }
}

pub fn open() -> Result<Svc> {
    let clock = clock()?;
    let loc = paths::location()?;
    loc.check()?;
    let store = SqliteStore::open(&loc.db).with_context(|| format!("opening {}", loc.db.display()))?;
    Ok(Service::new(store, clock))
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = main_result(cli) {
        eprintln!("dwa: {e:#}");
        std::process::exit(1);
    }
}

fn main_result(cli: Cli) -> Result<()> {
    // Every command fails on an invalid DWA_NOW, before it touches anything (@session/test-now).
    clock()?;
    match cli.command {
        // `data_dir` lives outside the data, so it can be changed even when the data folder is missing.
        Some(Cmd::Config(c)) if cmd::is_machine_config(&c) => cmd::machine_config(c),
        Some(Cmd::Sync { action, background }) => sync::command(action, background),
        command => run(command),
    }
}

fn run(command: Option<Cmd>) -> Result<()> {
    let loc = paths::location()?;
    loc.check()?;
    match command {
        None | Some(Cmd::Tui) => {
            let live = match sync::start_tui(&loc)? {
                sync::Start::Go(live) => live,
                sync::Start::Declined => return Ok(()),
            };
            let svc = match open() {
                Ok(svc) => svc,
                Err(e) => {
                    sync::finish(live);
                    return Err(e);
                }
            };
            let (result, live) = tui::run(svc, live);
            sync::finish(live);
            result
        }
        Some(c) => {
            sync::hold(&loc)?;
            let wrote = writes(&c);
            let result = open().and_then(|svc| cmd::run(&svc, c));
            if wrote && result.is_ok() {
                sync::after_write(&loc);
            }
            result
        }
    }
}
