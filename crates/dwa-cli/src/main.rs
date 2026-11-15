//! `dwa`: the CLI/TUI frontend of Don't Work Alone.

mod cmd;
mod idle;
mod notify;
mod paths;
mod status;
mod style;
mod sync;
mod tui;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use dwa_core::service::Service;
use dwa_core::time::SystemClock;
use dwa_store::SqliteStore;
use std::path::PathBuf;
use std::sync::OnceLock;

pub type Svc = Service<SqliteStore>;

/// Set by `--test`; inherited by the background keeper.
pub const TEST_ENV: &str = "DWA_TEST";
/// In test mode a minute of the plan lasts a second.
pub const TEST_SCALE: u32 = 60;
static TEST_MODE: OnceLock<bool> = OnceLock::new();

/// Test mode: separate data (`dwa-test.db`, `idle-test.db`) and phases 60x shorter.
/// The ticket board stays the real one, so feedback from testing isn't lost.
pub fn test_mode() -> bool {
    *TEST_MODE.get_or_init(|| std::env::var_os(TEST_ENV).is_some_and(|v| !v.is_empty() && v != "0"))
}

#[derive(Parser)]
#[command(name = "dwa", version, about = "Don't Work Alone: focus sessions for meaningful work", long_about = None)]
pub struct Cli {
    /// Test mode: separate test data, and every minute of a phase lasts a second (also: DWA_TEST=1)
    #[arg(long, global = true)]
    test: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Open the TUI (default)
    Tui,
    /// Start a focus session: `dwa start [domain] ["goal with @project/task #tag"]`
    Start {
        /// Domain name, then the goal (focus markdown)
        words: Vec<String>,
    },
    /// Pause the running session
    Pause,
    /// Resume a paused session
    Resume,
    /// End the current phase and start the next one (a focus unit skipped early doesn't count)
    #[command(visible_aliases = ["advance", "skip"])]
    Next,
    /// End the current phase now: a focus unit ended early counts, with the time spent on it
    #[command(visible_aliases = ["end"])]
    Done,
    /// Stop the session early
    Stop,
    /// Add minutes to the current phase
    Extend {
        #[arg(default_value_t = 5)]
        minutes: u32,
    },
    /// Add a log entry to the running (or last) session
    Log { text: Vec<String> },
    /// Write a report on the last session, then talk it through with the agent
    Report {
        text: Vec<String>,
        /// Report on this session id instead of the last one
        #[arg(long)]
        session: Option<i64>,
        /// Don't run the agent loop
        #[arg(long)]
        no_agent: bool,
    },
    /// Show or change today's target for a domain (in focus sessions; `reset` for default)
    Goal {
        domain: String,
        /// `3`, `3.5`, `+1`, `-0.5` or `reset`
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// One-line status, e.g. for the tmux status bar
    Status {
        #[arg(long, short, default_value = "plain")]
        format: status::Format,
    },
    /// Quiet mode: no bells or OS notifications for a while (`90m`, `1h`, `off`)
    Quiet { duration: Option<String> },
    /// Today's progress per domain
    Today,
    /// Manage domains
    #[command(subcommand)]
    Domain(cmd::DomainCmd),
    /// Manage projects
    #[command(subcommand)]
    Project(cmd::ProjectCmd),
    /// Manage tasks
    #[command(subcommand)]
    Task(cmd::TaskCmd),
    /// Tag trends (from you and the agent)
    Tags {
        #[arg(long, default_value_t = 30)]
        days: i64,
    },
    /// Trend notes logged by the coach (and you). `--json` hands them to other agents
    Trends {
        #[command(subcommand)]
        action: Option<cmd::TrendsCmd>,
        /// Only this domain (plus notes for all domains)
        #[arg(long)]
        domain: Option<String>,
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// The ASCII idle world that grows from your focus
    #[command(subcommand)]
    Idle(idle::IdleCmd),
    /// Tickets about the app (features, bugs, friction), raised by the coach or you
    #[command(subcommand)]
    Ticket(cmd::TicketCmd),
    /// Read or change settings (`dwa config get` lists them with defaults)
    #[command(subcommand)]
    Config(cmd::ConfigCmd),
    /// Print where your data and the ticket board are stored
    Where,
    /// Sync your data through a git repo (`dwa sync init <url>`); alone, syncs now
    Sync {
        #[command(subcommand)]
        action: Option<sync::SyncCmd>,
        /// Push quietly (started by dwa after a command that wrote)
        #[arg(long, hide = true)]
        background: bool,
    },
}

/// Commands that only read: nothing to push after them (`dwa status` runs every few seconds
/// in a tmux status bar).
fn writes(cmd: &Cmd) -> bool {
    use cmd::{ConfigCmd, DomainCmd, ProjectCmd, TaskCmd, TicketCmd};
    use idle::IdleCmd;
    !matches!(
        cmd,
        Cmd::Status { .. }
            | Cmd::Today
            | Cmd::Tags { .. }
            | Cmd::Where
            | Cmd::Trends { action: None, .. }
            | Cmd::Config(ConfigCmd::Get { .. })
            | Cmd::Domain(DomainCmd::List)
            | Cmd::Project(ProjectCmd::List)
            | Cmd::Task(TaskCmd::List { .. })
            | Cmd::Ticket(TicketCmd::List { .. } | TicketCmd::Show { .. } | TicketCmd::Schema)
            | Cmd::Idle(IdleCmd::Show | IdleCmd::History | IdleCmd::Seeds | IdleCmd::Keeper { mode: None })
    )
}

/// The user data; the idle world and the ticket board sit next to it (see `paths`).
pub fn db_path() -> Result<PathBuf> {
    Ok(paths::location()?.db)
}

/// The ticket board lives in its own file: app feedback is not user data.
/// `DWA_TICKETS` > `tickets.path` setting > `tickets.db` next to the user data.
fn tickets_path(svc: &Svc) -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("DWA_TICKETS") {
        return Ok(PathBuf::from(p));
    }
    if let Some(p) = svc.setting(dwa_core::service::keys::TICKETS_PATH)? {
        return Ok(PathBuf::from(p));
    }
    Ok(paths::location()?.tickets())
}

pub fn open() -> Result<Svc> {
    let loc = paths::location()?;
    loc.check()?;
    let path = loc.db;
    let store = SqliteStore::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let mut svc = Service::new(store, Box::new(SystemClock));
    if test_mode() {
        svc = svc.with_time_scale(TEST_SCALE);
    }
    let tickets = tickets_path(&svc)?;
    match dwa_tickets::sqlite::SqliteBoard::open(&tickets) {
        Ok(board) => Ok(svc.with_tickets(Box::new(board))),
        Err(e) => {
            eprintln!("dwa: ticket board unavailable ({e}); continuing without it");
            Ok(svc)
        }
    }
}

fn main() {
    let cli = Cli::parse();
    if cli.test {
        let _ = TEST_MODE.set(true);
    }
    // `data_dir` lives outside the data, so it can be changed even when the data folder is missing.
    if let Some(Cmd::Config(c)) = &cli.command {
        if let Some(result) = cmd::data_dir_config(c) {
            if let Err(e) = result {
                eprintln!("dwa: {e:#}");
                std::process::exit(1);
            }
            return;
        }
    }
    if let Some(Cmd::Sync { .. }) = &cli.command {
        let Some(Cmd::Sync { action, background }) = cli.command else { unreachable!() };
        if let Err(e) = sync::command(action, background) {
            eprintln!("dwa: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    // A background keeper (its output goes to a log nobody watches) also records a failure
    // where the TUI looks for it.
    let claim = match &cli.command {
        Some(Cmd::Idle(c)) if idle::claimed(c) => idle::current_claim(),
        _ => None,
    };
    if let Err(e) = run(cli.command) {
        idle::release_failed_claim(claim, &e);
        eprintln!("dwa: {e:#}");
        std::process::exit(1);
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
            let keeper = matches!(&c, Cmd::Idle(ic) if idle::claimed(ic));
            let wrote = writes(&c);
            let result = open().and_then(|svc| cmd::run(&svc, c));
            if keeper {
                // Already in the background: push the new world right away.
                sync::push_quietly(&loc);
            } else if wrote && result.is_ok() {
                sync::after_write(&loc);
            }
            result
        }
    }
}
