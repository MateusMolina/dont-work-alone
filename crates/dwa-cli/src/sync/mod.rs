//! Sync through a git repo you bring (`dwa sync init <url>`, with your credentials already set
//! up for it); `engine` has how. Here: where the mirror lives, which machine this is, the TUI's
//! background worker, pushes after CLI commands, and the `dwa sync` commands.
//!
//! One machine at a time: the TUI claims a lease in the repo when it opens and gives it up on
//! quit. Opening dwa while another machine holds it (most likely a pane left open there) asks
//! to take over; the machine that lost it notices within minutes, or as soon as it wakes up,
//! and stops writing.

mod db;
mod engine;
mod git;
mod lock;

use crate::paths::{self, Location, Source};
use crate::style::*;
use anyhow::{bail, Result};
use clap::Subcommand;
pub use engine::Keep;
use engine::{Conflict, LeaseMode, Outcome, Syncer};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// This machine's name in the lease, kept in the config file (`dwa.conf`).
const MACHINE_KEY: &str = "machine";

#[derive(Subcommand)]
pub enum SyncCmd {
    /// Start syncing through a git repo you can already push to (make it private: your reports go there)
    Init {
        url: String,
        /// When both this machine and the repo have data: `local` or `remote`
        #[arg(long, value_parser = parse_keep)]
        keep: Option<Keep>,
    },
    /// Where sync stands: who has dwa open, unsynced changes, the remote
    Status,
    /// After a conflict: keep this machine's data (`local`) or the remote's (`remote`)
    Resolve {
        #[arg(long, value_parser = parse_keep)]
        keep: Keep,
    },
    /// Stop syncing on this machine (the data stays here, and in the repo)
    Off,
}

fn parse_keep(s: &str) -> std::result::Result<Keep, String> {
    match s {
        "local" => Ok(Keep::Local),
        "remote" => Ok(Keep::Remote),
        _ => Err("`local` or `remote`".into()),
    }
}

/// The git mirror: next to the data, so it goes wherever `data_dir` points.
fn mirror(loc: &Location) -> PathBuf {
    loc.dir().join(".sync")
}

/// Test data stays on this machine.
pub fn enabled(loc: &Location) -> bool {
    !crate::test_mode() && mirror(loc).join(".git").is_dir()
}

fn files(loc: &Location) -> Vec<(&'static str, PathBuf)> {
    vec![("dwa.db", loc.db.clone()), ("idle.db", loc.idle()), ("tickets.db", loc.tickets())]
}

fn syncer(loc: &Location) -> Result<Syncer> {
    Ok(Syncer::new(mirror(loc), files(loc), machine()?))
}

/// `machine` in the config file; set from the host name the first time, and kept: a host name
/// that changes with the network must not make this machine a stranger to its own lease.
pub fn machine() -> Result<String> {
    let file = paths::config_file()?;
    if let Some(m) = paths::read_value(&file, MACHINE_KEY)? {
        return Ok(m);
    }
    let m = detect_machine();
    paths::write_value(&file, MACHINE_KEY, Some(&m))?;
    Ok(m)
}

fn detect_machine() -> String {
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let name = if cfg!(target_os = "macos") { run("scutil", &["--get", "LocalHostName"]) } else { None }
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()))
        .or_else(|| run("hostname", &[]))
        .unwrap_or_else(|| "this-machine".into());
    let name = name.split('.').next().unwrap_or(&name).trim();
    name.replace([':', '\n', '\r'], "-")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// `today 14:02`, `yesterday 09:10`, `2026-11-02 18:00`.
pub fn when(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = Local.timestamp_opt(ts, 0).single() else { return "?".into() };
    let today = Local::now().date_naive();
    match t.date_naive() {
        d if d == today => format!("today {}", t.format("%H:%M")),
        d if Some(d) == today.pred_opt() => format!("yesterday {}", t.format("%H:%M")),
        _ => t.format("%Y-%m-%d %H:%M").to_string(),
    }
}

fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

fn conflict_text(c: &Conflict) -> String {
    let who = if c.remote.machine.is_empty() { "another machine" } else { c.remote.machine.as_str() };
    let mut s = format!("Sync conflict: this machine and {who} both changed the data (theirs from {}).", when(c.remote.at));
    if !c.saved.is_empty() {
        let saved: Vec<String> = c.saved.iter().map(|p| p.display().to_string()).collect();
        s.push_str(&format!(" Their version is saved as {}.", saved.join(", ")));
    }
    s.push_str(
        " Keep one: `dwa sync resolve --keep local` makes yours the latest, \
         `dwa sync resolve --keep remote` takes theirs (yours is backed up first).",
    );
    s
}

// ------------------------------------------------------------------ the data lock

/// This process's hold on the data (see `lock`).
static DATA: Mutex<Option<lock::Lock>> = Mutex::new(None);

/// Every dwa process with the databases open holds the data lock shared, so they're never
/// replaced under it. Waits while another process is replacing them.
pub fn hold(loc: &Location) -> Result<()> {
    if enabled(loc) {
        let l = lock::shared(&mirror(loc).join(".git").join("dwa-data.lock"))?;
        *DATA.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
    }
    Ok(())
}

fn let_go() {
    DATA.lock().unwrap_or_else(|e| e.into_inner()).take();
}

// ------------------------------------------------------------------ the TUI

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ok,
    /// The computer just woke up: writes wait until the remote has been checked.
    Checking,
    /// Couldn't sync (offline, or git said no): retried; changes go out once it works.
    Trouble(String),
    /// Another machine has dwa open, or wrote since: this one must stop writing.
    TakenOver { machine: String, at: i64 },
    Conflict(String),
}

impl State {
    fn last(&self) -> bool {
        matches!(self, State::TakenOver { .. } | State::Conflict(_))
    }
}

/// Sync while the TUI is open: a worker thread that pushes changes and watches the lease.
pub struct Live {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    wake: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Syncer>>,
}

impl Live {
    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The TUI saw the clock jump (the computer slept): check the remote before writing.
    pub fn woke(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.last() {
            *st = State::Checking;
        }
        self.wake.store(true, Ordering::SeqCst);
    }

    fn spawn(s: Syncer, state: State) -> Live {
        let state = Arc::new(Mutex::new(state));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(AtomicBool::new(false));
        let (st, sp, wk) = (state.clone(), stop.clone(), wake.clone());
        let worker = std::thread::spawn(move || {
            work(&s, &st, &sp, &wk);
            s
        });
        Live { state, stop, wake, worker: Some(worker) }
    }
}

/// Local changes are looked for this often (no network: a content hash of each database)...
const LOCAL_EVERY: Duration = Duration::from_secs(15);
/// ...and the remote this often, or right after a wake-up.
const REMOTE_EVERY: Duration = Duration::from_secs(300);
fn remote_every() -> Duration {
    // Debug builds only: `DWA_SYNC_REMOTE_SECS` shortens it, to watch a takeover happen.
    #[cfg(debug_assertions)]
    if let Some(s) = std::env::var("DWA_SYNC_REMOTE_SECS").ok().and_then(|v| v.parse().ok()) {
        return Duration::from_secs(s);
    }
    REMOTE_EVERY
}

/// A wall-clock jump this big between two looks means the computer slept.
pub const WAKE_JUMP: Duration = Duration::from_secs(30);

fn work(s: &Syncer, state: &Mutex<State>, stop: &AtomicBool, wake: &AtomicBool) {
    let set = |v: State| *state.lock().unwrap_or_else(|e| e.into_inner()) = v;
    let (mut last_local, mut last_remote, mut last_wall) = (Instant::now(), Instant::now(), SystemTime::now());
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(250));
        let wall = SystemTime::now();
        // A monotonic clock may not count sleep: the wall clock does.
        let jumped = wall.duration_since(last_wall).is_ok_and(|d| d > WAKE_JUMP);
        last_wall = wall;
        let remote_due = wake.swap(false, Ordering::SeqCst) || jumped || last_remote.elapsed() >= remote_every();
        if !remote_due && last_local.elapsed() < LOCAL_EVERY {
            continue;
        }
        last_local = Instant::now();
        if !remote_due {
            match s.local_changed() {
                Ok(false) => continue,
                Ok(true) => {}
                Err(e) => {
                    set(State::Trouble(format!("{e:#}")));
                    continue;
                }
            }
        }
        last_remote = Instant::now();
        let next = match s.reconcile(LeaseMode::Hold, false, now()) {
            Ok(Outcome::Synced { .. }) => State::Ok,
            Ok(Outcome::Offline(e)) => State::Trouble(e),
            Ok(Outcome::Held { lease, .. }) => State::TakenOver { machine: lease.machine, at: lease.since },
            Ok(Outcome::RemoteAhead { last }) => State::TakenOver { machine: last.machine, at: last.at },
            Ok(Outcome::Conflict(c)) => State::Conflict(conflict_text(&c)),
            Err(e) => State::Trouble(format!("{e:#}")),
        };
        let last = next.last();
        set(next);
        if last {
            return;
        }
    }
}

pub enum Start {
    Go(Option<Live>),
    /// Another machine has dwa open and the user left it there.
    Declined,
}

/// Before the TUI opens: take over from another machine if needed (asking first), bring in
/// newer data, claim the lease, then keep syncing in the background.
pub fn start_tui(loc: &Location) -> Result<Start> {
    if !enabled(loc) {
        return Ok(Start::Go(None));
    }
    let s = syncer(loc)?;
    eprint!("{}", dim("syncing…\r"));
    let _ = std::io::stderr().flush();
    let mut mode = LeaseMode::Hold;
    let mut warned = false;
    match s.peek()? {
        Err(e) => {
            eprintln!("{}", yellow(&format!("sync: offline ({e}): couldn't check whether another machine has dwa open")));
            warned = true;
        }
        Ok((Some(l), last)) if l.machine != s.machine => {
            let last = last.map(|c| format!(", last sync {}", when(c.at))).unwrap_or_default();
            eprint!("{} has dwa open (since {}{last}). Take over? [y/N] ", bold(&l.machine), when(l.since));
            let _ = std::io::stderr().flush();
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("Left it open on {}.", l.machine);
                return Ok(Start::Declined);
            }
            mode = LeaseMode::Claim;
        }
        Ok(_) => {}
    }
    let state = match s.reconcile(mode, true, now())? {
        Outcome::Synced { .. } => State::Ok,
        Outcome::Offline(e) => {
            if !warned {
                eprintln!("{}", yellow(&format!("sync: couldn't sync ({e}); retrying in the background")));
            }
            State::Trouble(e)
        }
        Outcome::Held { lease, .. } => bail!("{} opened dwa just now: run dwa again to take over", lease.machine),
        Outcome::RemoteAhead { .. } => bail!("the repo changed while syncing: run dwa again"),
        Outcome::Conflict(c) => bail!("{}", conflict_text(&c)),
    };
    hold(loc)?;
    Ok(Start::Go(Some(Live::spawn(s, state))))
}

/// After the TUI: push what's left and give the lease up (unless another dwa of this machine
/// is still open, which keeps it).
pub fn finish(live: Option<Live>) {
    let Some(mut live) = live else { return };
    live.stop.store(true, Ordering::SeqCst);
    let Some(s) = live.worker.take().and_then(|w| w.join().ok()) else { return };
    match live.state() {
        State::TakenOver { machine, .. } => {
            println!("{}", dim(&format!("dwa is open on {machine} now: nothing synced from here")));
            return;
        }
        State::Conflict(text) => {
            println!("{}", yellow(&text));
            return;
        }
        _ => {}
    }
    let_go();
    let last = lock::try_exclusive(&s.data_lock(), Duration::from_millis(1500)).ok().flatten();
    let mode = if last.is_some() { LeaseMode::Release } else { LeaseMode::Hold };
    eprint!("{}", dim("syncing…\r"));
    let _ = std::io::stderr().flush();
    let msg = match s.reconcile(mode, false, now()) {
        Ok(Outcome::Synced { .. }) => None,
        Ok(Outcome::Offline(e)) => Some(format!("sync: couldn't reach the remote ({e}): your changes go out the next time dwa syncs")),
        Ok(Outcome::Held { lease, local_changed }) => Some(format!(
            "dwa is open on {} now{}",
            lease.machine,
            if local_changed { ": your last changes stay on this machine" } else { "" }
        )),
        Ok(Outcome::RemoteAhead { last }) => Some(format!("{} changed the data since: it comes in when you next open dwa", last.machine)),
        Ok(Outcome::Conflict(c)) => Some(conflict_text(&c)),
        Err(e) => Some(format!("sync: {e:#}")),
    };
    eprint!("          \r");
    if let Some(m) = msg {
        eprintln!("{}", yellow(&m));
    }
    drop(last);
}

// ------------------------------------------------------------------ outside the TUI

/// Pushes the data now, quietly (a background keeper that just changed the world).
pub fn push_quietly(loc: &Location) {
    if enabled(loc) {
        if let Ok(s) = syncer(loc) {
            let _ = s.reconcile(LeaseMode::Ignore, false, now());
        }
    }
}

/// After a CLI command that wrote: push in the background (a command shouldn't wait on the
/// network), and say so when another machine has dwa open, as of the last sync.
pub fn after_write(loc: &Location) {
    if !enabled(loc) {
        return;
    }
    if let Ok(s) = syncer(loc) {
        if let Ok(Some(l)) = s.cached_lease() {
            if l.machine != s.machine {
                eprintln!(
                    "{}",
                    dim(&format!("note: dwa is open on {} (as of the last sync): this change stays here until you take over", l.machine))
                );
            }
        }
    }
    let _ = spawn_detached(&["sync", "--background"]);
}

fn spawn_detached(args: &[&str]) -> Result<()> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()?;
    Ok(())
}

/// For `dwa where`.
pub fn describe(loc: &Location) -> String {
    if crate::test_mode() {
        return "off in test mode".into();
    }
    if !enabled(loc) {
        return "off (`dwa sync init <url>`)".into();
    }
    let url = git::Git::new(mirror(loc)).run(&["remote", "get-url", "origin"]).unwrap_or_else(|_| "?".into());
    format!("{url} {}", dim(&format!("(this machine: {})", machine().unwrap_or_else(|_| "?".into()))))
}

// ------------------------------------------------------------------ `dwa sync`

pub fn command(action: Option<SyncCmd>, background: bool) -> Result<()> {
    if crate::test_mode() {
        bail!("sync is off in test mode: test data stays on this machine");
    }
    let loc = paths::location()?;
    if background {
        if enabled(&loc) {
            hold(&loc)?;
            push_quietly(&loc);
        }
        return Ok(());
    }
    match action {
        Some(SyncCmd::Init { url, keep }) => init(&loc, &url, keep),
        Some(SyncCmd::Status) => status(&loc),
        Some(SyncCmd::Resolve { keep }) => resolve(&loc, keep),
        Some(SyncCmd::Off) => off(&loc),
        None => sync_now(&loc),
    }
}

fn need(loc: &Location) -> Result<Syncer> {
    loc.check()?;
    if !enabled(loc) {
        bail!("sync isn't set up on this machine: `dwa sync init <url>`, with a git repo you can push to");
    }
    syncer(loc)
}

fn init(loc: &Location, url: &str, keep: Option<Keep>) -> Result<()> {
    loc.check()?;
    if loc.source == Source::Default {
        std::fs::create_dir_all(loc.dir())?;
    }
    let m = mirror(loc);
    if m.join(".git").is_dir() {
        let current = git::Git::new(&m).run(&["remote", "get-url", "origin"]).unwrap_or_default();
        bail!("sync is already set up here (with {current}): `dwa sync off` first");
    }
    if m.exists() {
        bail!("{} is in the way: move it elsewhere first", m.display());
    }
    let name = machine()?;
    git::clone(url, &m)?;
    let done = (|| -> Result<()> {
        let s = syncer(loc)?;
        let local = db::has_rows(&loc.db, "domain")?;
        let remote = s.remote_has_data()?;
        match (local, remote, keep) {
            (true, true, None) => bail!(
                "both this machine and {url} have data. Pick one:\n  \
                 dwa sync init {url} --keep remote   replaces this machine's data (backed up first)\n  \
                 dwa sync init {url} --keep local    makes this machine's data the latest (the repo's stays in its history)"
            ),
            (true, true, Some(Keep::Local)) => {
                s.take_local()?;
                println!("this machine's data is the latest in {url} now");
            }
            (false, true, _) | (true, true, Some(Keep::Remote)) => {
                for b in s.take_remote(&stamp())? {
                    println!("{}", dim(&format!("this machine's data was backed up as {}", b.display())));
                }
                println!("brought in your data from {url}");
            }
            (_, false, _) => match s.reconcile(LeaseMode::Ignore, false, now())? {
                Outcome::Synced { pushed: true, .. } => println!("pushed this machine's data to {url}"),
                Outcome::Synced { .. } => println!("nothing to push yet: your data goes to {url} as you use dwa"),
                Outcome::Offline(e) => bail!("push failed: {e}"),
                o => bail!("unexpected first sync: {o:?}"),
            },
        }
        Ok(())
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_dir_all(&m);
        return Err(e);
    }
    println!(
        "{}",
        dim(&format!(
            "syncing as {name} (`machine` in {}). dwa pushes as you go and pulls when it opens; \
             keep the repo private: your reports and logs are in it",
            paths::config_file()?.display()
        ))
    );
    Ok(())
}

fn sync_now(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    match s.reconcile(LeaseMode::Ignore, true, now())? {
        Outcome::Synced { pushed, restored } => println!(
            "{}",
            match (pushed, restored) {
                (false, false) => "already in sync",
                (true, false) => "pushed this machine's changes",
                (false, true) => "brought in the latest data",
                (true, true) => "brought in the latest data and pushed",
            }
        ),
        Outcome::Held { lease, local_changed } => println!(
            "dwa is open on {} (since {}). {}",
            lease.machine,
            when(lease.since),
            if local_changed {
                "This machine's changes stay here until you take over: open dwa here and answer y."
            } else {
                "Nothing to send from here."
            }
        ),
        Outcome::RemoteAhead { last } => println!("{} has newer data: open dwa to bring it in", last.machine),
        Outcome::Conflict(c) => bail!("{}", conflict_text(&c)),
        Outcome::Offline(e) => bail!("can't reach the remote: {e}"),
    }
    Ok(())
}

fn status(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    let st = s.status()?;
    let short = |sha: &str| sha[..7.min(sha.len())].to_string();
    println!("remote      {}", st.url.as_deref().unwrap_or("?"));
    println!("machine     {}", s.machine);
    let lease = match &st.lease {
        None => "free: no dwa open".to_string(),
        Some(l) if l.machine == s.machine => format!("open here since {}", when(l.since)),
        Some(l) => format!("open on {} since {}", l.machine, when(l.since)),
    };
    println!("dwa         {lease}");
    let last = st.base.as_ref().map(|b| format!("{} ({})", when(b.at), short(&b.sha))).unwrap_or_else(|| "never".into());
    println!("last sync   {last}");
    println!("this side   {}", if st.local_changed { "changes not pushed yet" } else { "in step" });
    let remote = match (&st.offline, &st.remote) {
        (Some(e), _) => yellow(&format!("unreachable: {e}")),
        (None, Some(r)) if st.remote_changed => format!("newer data from {} ({})", r.machine, when(r.at)),
        _ => "in step".to_string(),
    };
    println!("the repo    {remote}");
    if let Some(c) = &st.conflict {
        println!("\n{}", yellow(&conflict_text(c)));
    }
    Ok(())
}

fn resolve(loc: &Location, keep: Keep) -> Result<()> {
    let s = need(loc)?;
    let Some(c) = s.conflict()? else {
        println!("no conflict to resolve");
        return Ok(());
    };
    match keep {
        Keep::Local => {
            s.take_local()?;
            println!("kept this machine's data: it's the latest in the repo now");
        }
        Keep::Remote => {
            for b in s.take_remote(&stamp())? {
                println!("{}", dim(&format!("this machine's data was backed up as {}", b.display())));
            }
            println!("took the data from {}", if c.remote.machine.is_empty() { "the repo" } else { &c.remote.machine });
        }
    }
    let saved: Vec<&Path> = c.saved.iter().map(PathBuf::as_path).filter(|p| p.exists()).collect();
    if !saved.is_empty() {
        let list: Vec<String> = saved.iter().map(|p| p.display().to_string()).collect();
        println!("{}", dim(&format!("the other side's copy is still there to look at, or delete: {}", list.join(", "))));
    }
    Ok(())
}

fn off(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    match s.reconcile(LeaseMode::Release, false, now()) {
        Ok(Outcome::Synced { pushed: true, .. }) => println!("{}", dim("pushed what was left")),
        Ok(Outcome::Synced { .. }) => {}
        _ if s.local_changed().unwrap_or(false) => {
            println!("{}", yellow("this machine has changes the repo doesn't: they stay here"))
        }
        _ => {}
    }
    drop(s);
    std::fs::remove_dir_all(mirror(loc))?;
    println!("sync is off on this machine; your data stays in {}", loc.dir().display());
    Ok(())
}
