//! `dwa`: the command line of Don't Work Alone (spec/cli.medl).

mod cmd;
mod guard;
mod hook;
mod mux;
mod notify;
mod paths;
mod place;
mod programs;
mod route;
mod running;
mod setup;
mod sidebar;
mod status;
mod subagent;
mod style;
mod sync;
mod update;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dwa_core::service::Service;
use dwa_core::time::{Clock, FixedClock, SystemClock};
use dwa_store::SqliteStore;
use std::path::{Path, PathBuf};

pub type Svc = Service<SqliteStore>;

/// Holds the folder of all of dwa's state; nothing is read from anywhere else.
pub const HOME_ENV: &str = "DWA_HOME";
/// Holds the present, in RFC 3339.
pub const NOW_ENV: &str = "DWA_NOW";

/// With `DWA_HOME` set, dwa stays inside that folder: no config file, no sync.
pub fn isolated() -> bool {
    std::env::var_os(HOME_ENV).is_some_and(|v| !v.is_empty())
}

#[derive(Parser)]
#[command(name = "dwa", version, about = "Don't Work Alone: where your attention goes, when to rest, and which agent needs you. In tmux, `dwa` alone makes the sidebar thin, or wide", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Report what an agent does (`working`, `waiting`, `done`, `closed`), for one that `dwa setup` does not connect
    Agent {
        state: String,
        /// What the agent goes by
        #[arg(long)]
        id: String,
        /// It is new, or was closed before
        #[arg(long)]
        open: bool,
        /// The kind of agent, for one dwa does not know yet
        #[arg(long, default_value = dwa_provider::unnamed().name())]
        agent: String,
    },
    /// Take the JSON of an agent's hook on standard input (run by what `dwa setup` writes)
    Hook {
        /// The kind of agent: `claude` or `agy`
        #[arg(long, default_value = dwa_provider::unnamed().name())]
        agent: String,
        /// The name of the hook event, such as `UserPromptSubmit`
        event: String,
    },
    /// Show the window of an agent, resuming it if closed
    Go {
        /// What the agent goes by (`dwa status --json` lists them)
        id: String,
    },
    /// Set how many full circles a day should have (`--today`: today only)
    Target {
        n: String,
        /// Only for the current day
        #[arg(long)]
        today: bool,
    },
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
        /// With `warm`: the run whose subagent goes on
        #[arg(long)]
        run: Option<String>,
    },
    /// Start a subagent, and wait until it ends: its time and tokens are recorded, and what it was not allowed to do is said
    Run {
        /// The run id that `dwa route` gave; with `--no-route`, `claude:<model>` or `agy:<model>`
        run: String,
        /// The file with what it has to do
        brief: PathBuf,
        /// Why no route fits: the person is asked whether to let it through
        #[arg(long, value_name = "WHY")]
        no_route: Option<String>,
    },
    /// Send a message to a running subagent without stopping it
    Tell {
        /// The run id
        run: String,
        /// What to tell it
        message: String,
    },
    /// Record what came of a run: `ok` (taken as it was), `fixed` (after small fixes) or `redone`
    Outcome {
        /// The run id
        run: String,
        outcome: String,
    },
    /// The tasks given to subagents, and what came of them
    ///
    /// Tokens are those of all subagents of a run: input, output and what was written to the cache.
    /// What was read from the cache, the same context again at each step, is left out.
    Runs {
        /// One object for each run
        #[arg(long)]
        json: bool,
    },
    /// The current state
    Status {
        /// As JSON, for scripts and agents
        #[arg(long)]
        json: bool,
    },
    /// Read or change settings (`circle-length`, `break-length`, `day-start`, `show-git`, `route`, `agent.<kind>.resume`; `data_dir`, `machine` and `auto-update` for this machine)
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
    /// The sidebar in tmux (run by dwa and its tmux hooks; `dwa` alone makes it thin, or wide)
    #[command(hide = true)]
    Sidebar {
        #[command(subcommand)]
        what: sidebar::SidebarCmd,
    },
}

/// Commands that only read: nothing to send after them.
fn writes(cmd: &Cmd) -> bool {
    !matches!(cmd, Cmd::Status { .. } | Cmd::Where | Cmd::Go { .. } | Cmd::Runs { .. } | Cmd::Tell { .. } | Cmd::Config(cmd::ConfigCmd::Get { .. }))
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
/// beside it, and the sidebar says where.
pub fn open_store(db: &Path) -> Result<SqliteStore> {
    let copy = |version: i64| {
        let at = chrono::Local::now().format("%Y%m%d-%H%M%S");
        PathBuf::from(format!("{}.format-{version}-{at}", db.display()))
    };
    let (store, kept) = SqliteStore::open_keeping(db, Some(&copy)).with_context(|| format!("opening {}", db.display()))?;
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
    // This machine's own records, which sync never carries.
    let local = loc.dir().join("local.db");
    let store = store.with_local(&local).with_context(|| format!("opening {}", local.display()))?;
    Ok(Service::new(store, clock))
}

fn main() {
    let _ = update::exe();
    // An agent waits for its hooks and shows what they say: they fail in silence, whatever
    // they are given.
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
    // Every command fails on an invalid DWA_NOW, before it touches anything.
    clock()?;
    // An agent that ended since the last command is recorded first.
    if paths::location().is_ok_and(|l| l.dir().join("local.db").exists()) {
        let _ = programs::open();
    }
    match cli.command {
        // `data_dir` lives outside the data, so it can be changed even when the data folder is missing.
        Some(Cmd::Config(c)) if cmd::is_machine_config(&c) => cmd::machine_config(c),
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
        return cmd::run(&open()?, command);
    }
    // An agent waits for these, which change only what concerns it: their change goes out with
    // the next sync.
    let syncs = !matches!(command, Cmd::Agent { .. } | Cmd::Route { .. } | Cmd::Run { .. });
    if syncs {
        sync::before_write(&loc);
    }
    cmd::run(&open()?, command)?;
    if syncs {
        sync::after_write(&loc);
    }
    Ok(())
}
