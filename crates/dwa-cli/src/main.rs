//! `dwa`: the command line and terminal interface of Don't Work Alone (spec/*.medl).

mod cmd;
mod mux;
mod notify;
mod paths;
mod place;
mod status;
mod style;
mod sync;
mod tui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dwa_core::model::Id;
use dwa_core::service::Service;
use dwa_core::time::{Clock, FixedClock, SystemClock};
use dwa_store::SqliteStore;

pub type Svc = Service<SqliteStore>;

/// Holds the folder of all of dwa's state; nothing is read from anywhere else (@dwa/test-home).
pub const HOME_ENV: &str = "DWA_HOME";
/// Holds the present, in RFC 3339 (@dwa/test-now).
pub const NOW_ENV: &str = "DWA_NOW";

/// With `DWA_HOME` set, dwa stays inside that folder: no config file, no sync.
pub fn isolated() -> bool {
    std::env::var_os(HOME_ENV).is_some_and(|v| !v.is_empty())
}

#[derive(Parser)]
#[command(name = "dwa", version, about = "Don't Work Alone: sessions for meaningful work", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Open the terminal interface (default)
    Tui,
    /// Start a focus session and its first focus unit
    Start {
        /// What you expect to have when this session ends
        #[arg(long, short)]
        goal: Option<String>,
        /// The session to start from; if it is an active background session, it ends
        #[arg(long)]
        parent: Option<Id>,
        /// Result for the active background session `--parent` ends
        #[arg(long, short)]
        result: Option<String>,
        /// Cancel the active background session `--parent` ends instead: no result, none asked for
        #[arg(long, conflicts_with = "result")]
        cancel: bool,
        /// The project (default: the folder project of `--folder` or the working directory)
        #[arg(long, short)]
        project: Option<String>,
        /// What in the project it works on, such as an issue (`dwa#1`)
        #[arg(long, short)]
        task: Option<String>,
        /// The folder the session works in (default: the working directory, or `--parent`'s)
        #[arg(long, short)]
        folder: Option<String>,
        /// The agent session this session refers to
        #[arg(long)]
        agent_session: Option<String>,
        /// The agent kind (default: `config get agent`)
        #[arg(long)]
        agent: Option<String>,
    },
    /// End the active focus session and start the next one, carrying the unit or break over
    Move {
        /// What you expect to have when this session ends
        #[arg(long, short)]
        goal: Option<String>,
        /// The session to move on from instead of the active focus session
        #[arg(long)]
        parent: Option<Id>,
        /// Result for the session this ends (the active focus session, or `--parent` when it is an active background session)
        #[arg(long, short)]
        result: Option<String>,
        /// Cancel the session this ends instead: no result, none asked for
        #[arg(long, conflicts_with = "result")]
        cancel: bool,
        /// The project (default: the folder project, or `--parent`'s)
        #[arg(long, short)]
        project: Option<String>,
        /// What in the project it works on, such as an issue (`dwa#1`)
        #[arg(long, short)]
        task: Option<String>,
        /// The folder the session works in (default: the working directory, or `--parent`'s)
        #[arg(long, short)]
        folder: Option<String>,
        /// The agent session this session refers to
        #[arg(long)]
        agent_session: Option<String>,
        /// The agent kind (default: `config get agent`)
        #[arg(long)]
        agent: Option<String>,
    },
    /// Start a background session, opening an agent window unless `--agent-session` or `--no-agent` is given
    Delegate {
        /// What you expect to have when this session ends
        #[arg(long, short)]
        goal: Option<String>,
        /// The first prompt for the agent opened for this session
        #[arg(long, short)]
        brief: Option<String>,
        /// The project (default: the folder project of `--folder` or the working directory)
        #[arg(long, short)]
        project: Option<String>,
        /// What in the project it works on, such as an issue (`dwa#1`)
        #[arg(long, short)]
        task: Option<String>,
        /// The folder the session works in (default: the working directory)
        #[arg(long, short)]
        folder: Option<String>,
        /// Attach to an existing agent session instead of opening one
        #[arg(long, conflicts_with = "no_agent")]
        agent_session: Option<String>,
        /// The agent kind (default: `config get agent`)
        #[arg(long)]
        agent: Option<String>,
        /// The model the agent runs on, such as `sonnet` (fills `{model}` in the open command)
        #[arg(long, short)]
        model: Option<String>,
        /// Start with no agent (work set aside for later)
        #[arg(long)]
        no_agent: bool,
    },
    /// End the running focus unit, paused or not (the focus session stays active: take a break)
    Stop,
    /// Start the next focus unit of the active focus session, ending the break
    Unit,
    /// Stop the clock of the running focus unit, or of the break, until `dwa resume`
    Pause,
    /// Go on with the paused focus unit or break where it stood
    Resume,
    /// Give the running focus unit, or the break, that many minutes more (fewer when negative)
    Extend {
        #[arg(allow_negative_numbers = true)]
        minutes: String,
    },
    /// End the active focus session, or `--session <id>`
    End {
        /// The session to end (default: the active focus session)
        #[arg(long, short)]
        session: Option<Id>,
        /// What it produced or found, and how that differs from its goal
        #[arg(long, short)]
        result: Option<String>,
        /// End it with no result, which nobody is asked for
        #[arg(long, conflicts_with = "result")]
        cancel: bool,
    },
    /// Record the result of the session awaiting one that ended most recently, or `--session <id>`
    Result {
        text: Vec<String>,
        /// The ended session to record the result for
        #[arg(long, short)]
        session: Option<Id>,
    },
    /// Change a session afterwards: its goal, task, result, start or end, or reopen it
    Edit {
        /// The session id
        id: Id,
        /// What you expect to have when this session ends
        #[arg(long, short)]
        goal: Option<String>,
        /// What in the project it works on; empty for none
        #[arg(long, short)]
        task: Option<String>,
        /// What it produced or found (an ended session only)
        #[arg(long, short)]
        result: Option<String>,
        /// When it started: HH:MM on the day it started, or a timestamp
        #[arg(long)]
        start: Option<String>,
        /// When it ended: HH:MM on the day it ended, or a timestamp
        #[arg(long)]
        end: Option<String>,
        /// Make the ended session active again, without its end and result
        #[arg(long)]
        reopen: bool,
    },
    /// Remove an ended session, its focus units with it (`dwa revert` brings it back)
    Delete {
        /// The session id
        id: Id,
    },
    /// Revert the latest action that ended a session or a focus unit, or changed or removed a session
    Revert,
    /// Report an agent session's state (`working`, `waiting`, `closed`)
    Agent {
        state: String,
        /// The agent session id
        #[arg(long)]
        agent_session: String,
    },
    /// Show the window of a session's agent (default: the active focus session), resuming it if closed
    Go {
        /// The session id (default: the active focus session)
        id: Option<Id>,
    },
    /// Set a domain's default target: focus units per day (`--today`: today's only)
    Target {
        domain: String,
        n: String,
        /// Only for the current day
        #[arg(long)]
        today: bool,
    },
    /// Set how a domain counts its day: `daily` (against a target) or `free` (no target)
    Strategy { domain: String, strategy: String },
    /// Show a project's domain, or put it in one (`--domain ""`: in none)
    Project {
        /// The project (default: the git repository of the working directory)
        project: Option<String>,
        /// The domain to put it in; empty for none
        #[arg(long)]
        domain: Option<String>,
        /// As JSON
        #[arg(long)]
        json: bool,
    },
    /// The projects dwa knows, with their domains
    Projects {
        #[arg(long)]
        json: bool,
    },
    /// No sounds or pop-ups for that many minutes (`off` ends it)
    Quiet { minutes: String },
    /// The current state
    Status {
        /// As JSON, for scripts and agents
        #[arg(long)]
        json: bool,
    },
    /// Sessions active in a range of days
    Sessions {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        json: bool,
    },
    /// Time spent and background units per project and task over a range of days
    Time {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        json: bool,
    },
    /// Read or change settings (`due-length`, `break-length`, `min-unit-length`, `day-start`, `agent`, `agent.<kind>.open|resume`; `data_dir` for this machine)
    #[command(subcommand)]
    Config(cmd::ConfigCmd),
    /// Print where the state is stored
    Where,
    /// Sync the state through a git repo (`dwa sync init <url>`); alone, syncs now
    Sync {
        #[command(subcommand)]
        action: Option<sync::SyncCmd>,
        /// Sync quietly (started by dwa after a command that wrote, or a pane that closed)
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Start an agent in its window (run by the window dwa opens; see mux::window_command)
    #[command(name = "run-agent", hide = true)]
    RunAgent { hex: String },
}

/// Commands that only read: nothing to push after them (@workspace/go-attention).
fn writes(cmd: &Cmd) -> bool {
    !matches!(
        cmd,
        Cmd::Status { .. }
            | Cmd::Sessions { .. }
            | Cmd::Time { .. }
            | Cmd::Projects { .. }
            | Cmd::Project { domain: None, .. }
            | Cmd::Where
            | Cmd::Go { .. }
            | Cmd::Config(cmd::ConfigCmd::Get { .. })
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
    // This machine's own records, which sync never carries (@session/revert).
    let local = loc.dir().join("local.db");
    let store = store.with_local(&local).with_context(|| format!("opening {}", local.display()))?;
    Ok(Service::new(store, clock).on_machine(sync::machine()))
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = main_result(cli) {
        eprintln!("dwa: {e:#}");
        std::process::exit(1);
    }
}

fn main_result(cli: Cli) -> Result<()> {
    // Starting an agent in its window touches no state.
    if let Some(Cmd::RunAgent { hex }) = &cli.command {
        return mux::run_agent(hex);
    }
    // Every command fails on an invalid DWA_NOW, before it touches anything (@dwa/test-now).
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
            let live = sync::start_tui(&loc);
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
            // `dwa agent` runs on every prompt of an agent, and changes only its own agent
            // session: its change goes out with the next sync (@sync/sync-before-write).
            let syncs = writes(&c) && !matches!(c, Cmd::Agent { .. });
            if syncs {
                sync::before_write(&loc);
            }
            let result = open().and_then(|svc| cmd::run(&svc, c));
            if syncs && result.is_ok() {
                sync::after_write(&loc);
            }
            result
        }
    }
}
