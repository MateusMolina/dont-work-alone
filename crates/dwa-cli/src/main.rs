//! `dwa`: the command line of Don't Work Alone (spec/*.medl).

mod cmd;
mod hook;
mod mux;
mod notify;
mod paths;
mod place;
mod programs;
mod route;
mod running;
mod setup;
mod shell;
mod sidebar;
mod status;
mod style;
mod sync;
mod update;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dwa_core::model::Id;
use dwa_core::service::{keys, Service};
use dwa_core::time::{Clock, FixedClock, SystemClock};
use dwa_store::SqliteStore;
use std::path::{Path, PathBuf};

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
    /// Start a session and give it the focus: for work without an agent, whose sessions start by themselves
    Start {
        /// What you expect to have when this session ends
        #[arg(long, short)]
        goal: Option<String>,
        /// The project (default: the git repository of `--folder` or the working directory)
        #[arg(long, short)]
        project: Option<String>,
        /// What in the project it works on, such as an issue (`dwa#1`)
        #[arg(long, short)]
        task: Option<String>,
        /// The folder the session works in (default: the working directory)
        #[arg(long, short)]
        folder: Option<String>,
    },
    /// Set the goal of this agent's session, or of the one that has the focus
    Goal {
        /// What you expect to have when the session ends, in your own words
        #[arg(required = true)]
        text: Vec<String>,
        /// The session instead
        #[arg(long, short)]
        session: Option<Id>,
    },
    /// Give a session the focus; the running focus unit or the break goes along
    Focus {
        /// The session id
        id: Id,
    },
    /// End the running focus unit, paused or not (the session keeps the focus: take a break)
    Stop,
    /// Start the next focus unit, ending the break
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
    /// End this agent's session, or the one that has the focus
    End {
        /// The session to end instead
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
    /// Remove an ended session, with its share of the focus units (`dwa revert` brings it back)
    Delete {
        /// The session id
        id: Id,
    },
    /// Revert the latest stop, end, edit, delete or change of a goal (this machine, within 10 minutes)
    Revert,
    /// Report an agent session's state (`working`, `waiting`, `done`, `closed`)
    Agent {
        state: String,
        /// The agent session id
        #[arg(long)]
        agent_session: String,
        /// Start a session for it when no active one refers to it
        #[arg(long)]
        open: bool,
        /// The kind of agent, for one dwa does not know yet
        #[arg(long, default_value = keys::CLAUDE)]
        agent: String,
    },
    /// Take the JSON of an agent's hook on standard input (run by what `dwa setup` writes)
    Hook {
        /// The kind of agent: `claude` or `agy`
        #[arg(long, default_value = keys::CLAUDE)]
        agent: String,
        /// The name of the hook event, such as `UserPromptSubmit`
        event: String,
    },
    /// Show the window of a session's agent, resuming it if closed
    Go {
    /// The session id (default: the one that has the focus)
        id: Option<Id>,
    },
    /// Set how many focus units a day you mean to complete (`--today`: today only)
    Target {
        n: String,
        /// Only for the current day
        #[arg(long)]
        today: bool,
    },
    /// Set whether a domain's focus units count towards the target: `daily` or `free` (they do not)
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
    /// Say who does a task you would give away, and on which model; without an answer, lists them
    Route {
        /// The first that is true of the task: meaning, small, warm, judgment, mechanical, settled
        answer: Option<String>,
        /// What sort of work it is: build, fix, refactor, review, write, research, run
        #[arg(long, short)]
        kind: Option<String>,
        /// Thousands of tokens it has to read
        #[arg(long)]
        reading: Option<u64>,
        /// With `warm`: the run whose agent goes on
        #[arg(long)]
        run: Option<String>,
    },
    /// Record what came of a run: `ok` (taken as it was), `fixed` (after small fixes) or `redone`
    Outcome {
        /// The run id
        run: String,
        outcome: String,
        /// The tokens a run of agy used (`usage.total_tokens` in what it prints)
        #[arg(long)]
        tokens: Option<i64>,
    },
    /// The tasks given to other agents, and what came of them
    ///
    /// Tokens are those of all agents of a run: input, output and what was written to the cache.
    /// What was read from the cache, the same context again at each step, is left out. For agy
    /// they are those given with `dwa outcome --tokens`.
    Runs {
        /// One object for each run
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<route::RunsCmd>,
    },
    /// Compare the models file with what agy offers
    Models,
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
    /// Read or change settings (`due-length`, `break-length`, `min-unit-length`, `day-start`, `agent.<kind>.resume`; `data_dir`, `machine`, `claude-status` and `auto-update` for this machine)
    #[command(subcommand)]
    Config(cmd::ConfigCmd),
    /// Connect dwa to the agents of this machine: Claude Code and agy run it at each step
    Setup(setup::Setup),
    /// Replace dwa by its latest release, when that is newer (dwa does so by itself, unless
    /// `dwa config set auto-update off`)
    Update {
        /// Say nothing (started by dwa itself)
        #[arg(long, hide = true)]
        background: bool,
    },
    /// What a new dwa does first (run by the one it replaced)
    #[command(hide = true)]
    Updated,
    /// Print where the state is stored
    Where,
    /// Sync the state through a git repo (`dwa sync init <url>`); alone, syncs now
    Sync {
        #[command(subcommand)]
        action: Option<sync::SyncCmd>,
        /// Send the state although an older dwa on another machine cannot read it: for a dwa
        /// built from source, which otherwise keeps it here
        #[arg(long, global = true)]
        new_format: bool,
        /// Sync quietly (started by dwa after a command that wrote)
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Start an agent in its window (run by the window dwa opens; see mux::window_command)
    #[command(name = "run-agent", hide = true)]
    RunAgent { hex: String },
    /// The sidebar in tmux (run by dwa and its tmux hooks; `dwa` alone shows and hides it)
    #[command(hide = true)]
    Sidebar {
        #[command(subcommand)]
        what: sidebar::SidebarCmd,
    },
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
            | Cmd::Runs { action: None, .. }
            | Cmd::Config(cmd::ConfigCmd::Get { .. })
    )
}

/// The clock: `DWA_NOW` when set (and valid), the machine's otherwise.
pub fn clock() -> Result<Box<dyn Clock>> {
    match std::env::var(NOW_ENV) {
        Ok(v) => match FixedClock::parse(&v) {
            Some(c) => Ok(Box::new(c)),
            None => bail!("{NOW_ENV} holds '{v}', not a time in RFC 3339 (such as 2026-12-03T09:00:00+01:00)"),
        },
        Err(std::env::VarError::NotPresent) => Ok(Box::new(SystemClock)),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{NOW_ENV} is not a time in RFC 3339"),
    }
}

/// Opens the state at `db`. When this dwa changes its format, a copy of it as it was stays
/// beside it, and the sidebar says where (@setup/state-backup).
pub fn open_store(db: &Path) -> Result<SqliteStore> {
    let copy = |version: i64| {
        let at = chrono::Local::now().format("%Y%m%d-%H%M%S");
        PathBuf::from(format!("{}.format-{version}-{at}", db.display()))
    };
    let (store, kept) = SqliteStore::open_keeping(db, &copy).with_context(|| format!("opening {}", db.display()))?;
    if let Some(copy) = kept {
        sidebar::notice::add(&format!("the state has a new format; as it was, it is in {}", copy.display()));
    }
    Ok(store)
}

pub fn open() -> Result<Svc> {
    let clock = clock()?;
    let loc = paths::location()?;
    loc.check()?;
    let store = open_store(&loc.db)?;
    // This machine's own records, which sync never carries (@session/revert).
    let local = loc.dir().join("local.db");
    let store = store.with_local(&local).with_context(|| format!("opening {}", local.display()))?;
    Ok(Service::new(store, clock))
}

fn main() {
    let _ = update::exe();
    // An agent waits for its hooks and shows what they say: they fail in silence, whatever
    // they are given (@agent/agent-hook-quiet).
    if let Some((agent, event)) = hook::event() {
        return hook::run(&agent, &event);
    }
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
    if let Some(Cmd::Sidebar { what }) = cli.command {
        return sidebar::command(what);
    }
    // Every command fails on an invalid DWA_NOW, before it touches anything (@dwa/test-now).
    clock()?;
    // An agent that ended since the last command is recorded first (@agent/agy-closed).
    if paths::location().is_ok_and(|l| l.dir().join("local.db").exists()) {
        let _ = programs::open();
    }
    match cli.command {
        // `data_dir` lives outside the data, so it can be changed even when the data folder is missing.
        Some(Cmd::Config(c)) if cmd::is_machine_config(&c) => cmd::machine_config(c),
        Some(Cmd::Models) => route::list_models(),
        Some(Cmd::Setup(s)) => setup::command(s),
        Some(Cmd::Update { background }) => update::command(background),
        Some(Cmd::Updated) => update::updated(),
        Some(Cmd::Sync { action, new_format, background }) => sync::command(action, new_format, background),
        None if sidebar::in_tmux() => sidebar::toggle(),
        command => run(command.unwrap_or(Cmd::Status { json: false })),
    }
}

fn run(command: Cmd) -> Result<()> {
    let loc = paths::location()?;
    loc.check()?;
    if !writes(&command) {
        let svc = open()?;
        svc.look()?;
        return cmd::run(&svc, command);
    }
    // An agent waits for these, which change only what concerns it: their change goes out with
    // the next sync (@sync/sync-before-write).
    let syncs = !matches!(command, Cmd::Agent { .. } | Cmd::Route { .. });
    if syncs {
        sync::before_write(&loc);
    }
    cmd::run(&open()?, command)?;
    if syncs {
        sync::after_write(&loc);
    }
    Ok(())
}
