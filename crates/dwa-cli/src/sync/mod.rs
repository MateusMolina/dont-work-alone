//! Sync through a git repo you bring (`dwa sync init <url>`, with your credentials already set
//! up for it): spec/sync.medl. `engine` syncs, `merge` merges. Here: where the mirror lives,
//! which machine this is, the pane's background worker, the syncs around a command that writes,
//! and the `dwa sync` commands.
//!
//! No machine holds the data: each works on its own copy and merges the others' edits in, so
//! nothing waits on dwa being closed, or reachable, on another machine.

mod db;
mod engine;
mod git;
mod lock;
mod merge;

use crate::paths::{self, Location, Source};
use crate::style::*;
use anyhow::{bail, Result};
use clap::Subcommand;
pub use engine::Keep;
use engine::{Outcome, Syncer};
use merge::Report;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// This machine's name (@sync/machine-name), kept in the config file (`dwa.conf`).
pub const MACHINE_KEY: &str = "machine";

#[derive(Subcommand)]
pub enum SyncCmd {
    /// Start syncing through a git repo you can already push to (make it private: your reports go there)
    Init {
        url: String,
        /// When both this machine and the repo have sessions: `local` or `remote`
        #[arg(long, value_parser = parse_keep)]
        keep: Option<Keep>,
    },
    /// Where sync stands: the remote, this machine, the last sync, changes not sent yet
    Status,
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

/// The git mirror: next to the data, so it goes wherever `data_dir` (or `DWA_HOME`) points.
fn mirror(loc: &Location) -> PathBuf {
    loc.dir().join(".sync")
}

pub fn enabled(loc: &Location) -> bool {
    mirror(loc).join(".git").is_dir()
}

fn files(loc: &Location) -> Vec<(&'static str, PathBuf)> {
    vec![("dwa.db", loc.db.clone())]
}

fn syncer(loc: &Location) -> Syncer {
    Syncer::new(mirror(loc), files(loc), machine())
}

/// `machine` in the config file, else the host name up to its first dot (@sync/machine-name-default).
pub fn machine() -> String {
    paths::config_file()
        .and_then(|f| paths::read_value(&f, MACHINE_KEY))
        .ok()
        .flatten()
        .unwrap_or_else(host_name)
}

pub fn host_name() -> String {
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

/// What a merge did that the person should know: sessions that got another id, values of the
/// other machine's that lost, sessions or units ended because two were open.
fn notes(r: &Report) -> Vec<String> {
    let mut out: Vec<String> =
        r.moved.iter().map(|(old, new)| format!("session {old} is session {new} now: another machine gave {old} to a session first")).collect();
    if r.clashes > 0 {
        out.push(format!(
            "{} value{} changed here and on another machine: kept this machine's (the other's is in the repo's history)",
            r.clashes,
            if r.clashes == 1 { "" } else { "s" }
        ));
    }
    if r.ended > 0 {
        out.push("a focus session, unit or pause was open on two machines: the earlier one ended when the later one started".into());
    }
    out
}

/// A failure that retrying won't fix.
fn fatal(e: &anyhow::Error) -> bool {
    e.downcast_ref::<merge::Newer>().is_some() || e.to_string().contains("is gone from the remote")
}

// ------------------------------------------------------------------ the pane

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ok,
    /// Couldn't sync (offline, or git said no): retried; changes go out once it works.
    Trouble(String),
    /// Syncing stopped in a way retrying won't fix (such as a newer dwa's state in the repo).
    Failed(String),
}

/// Sync while the pane is open (@sync/sync-pane): a worker thread that syncs when the pane
/// opens, then when the state changed, once a minute, and on wake-up. Nothing waits on it: the
/// pane writes whenever it likes (@sync/sync-pane-keys), and a merge goes into the database it
/// has open through SQLite.
pub struct Live {
    state: Arc<Mutex<State>>,
    notes: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    wake: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Live {
    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// What the last merges did that the person should know, once.
    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.notes.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The pane saw the clock jump (the machine slept): sync now.
    pub fn woke(&self) {
        self.wake.store(true, Ordering::SeqCst);
    }

    fn spawn(s: Syncer) -> Live {
        let state = Arc::new(Mutex::new(State::Ok));
        let notes = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(AtomicBool::new(true));
        let (st, nt, sp, wk) = (state.clone(), notes.clone(), stop.clone(), wake.clone());
        let worker = std::thread::spawn(move || work(&s, &st, &nt, &sp, &wk));
        Live { state, notes, stop, wake, worker: Some(worker) }
    }
}

/// Local changes are looked for this often (no network: a content hash of the database)...
const LOCAL_EVERY: Duration = Duration::from_secs(15);
/// ...and the remote this often, or right after a wake-up.
const REMOTE_EVERY: Duration = Duration::from_secs(60);
/// A wall-clock jump this big between two looks means the machine slept.
pub const WAKE_JUMP: Duration = Duration::from_secs(30);

fn set(state: &Mutex<State>, v: State) {
    *state.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

fn work(s: &Syncer, state: &Mutex<State>, notes: &Mutex<Vec<String>>, stop: &AtomicBool, wake: &AtomicBool) {
    let (mut last_local, mut last_remote, mut last_wall) = (Instant::now(), Instant::now(), SystemTime::now());
    while !stop.load(Ordering::SeqCst) {
        let wall = SystemTime::now();
        // A monotonic clock may not count sleep: the wall clock does.
        let jumped = wall.duration_since(last_wall).is_ok_and(|d| d > WAKE_JUMP);
        last_wall = wall;
        let remote_due = wake.swap(false, Ordering::SeqCst) || jumped || last_remote.elapsed() >= REMOTE_EVERY;
        let local_due = !remote_due && last_local.elapsed() >= LOCAL_EVERY && {
            last_local = Instant::now();
            s.local_changed().unwrap_or(true)
        };
        if remote_due || local_due {
            last_remote = Instant::now();
            match s.sync() {
                Ok(Outcome::Synced { merged, .. }) => {
                    set(state, State::Ok);
                    if let Some(r) = merged {
                        notes.lock().unwrap_or_else(|e| e.into_inner()).extend(self::notes(&r));
                    }
                }
                Ok(Outcome::Offline(e)) => set(state, State::Trouble(format!("offline ({e}): changes stay here until it works"))),
                Err(e) if fatal(&e) => return set(state, State::Failed(format!("{e:#}"))),
                Err(e) => set(state, State::Trouble(format!("{e:#}"))),
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Before the pane opens: start syncing in the background. Returns at once.
pub fn start_tui(loc: &Location) -> Option<Live> {
    enabled(loc).then(|| Live::spawn(syncer(loc)))
}

/// After the pane: the last sync goes to a detached `dwa sync --background`, so closing doesn't
/// wait on the network (@sync/sync-pane).
pub fn finish(live: Option<Live>) {
    let Some(mut live) = live else { return };
    live.stop.store(true, Ordering::SeqCst);
    if let Some(w) = live.worker.take() {
        let _ = w.join();
    }
    match live.state() {
        State::Failed(text) => eprintln!("{}", yellow(&format!("sync: {text}"))),
        State::Ok | State::Trouble(_) => {
            let _ = spawn_detached(&["sync", "--background"]);
        }
    }
}

// ------------------------------------------------------------------ around a command

/// Before a command that may write: bring in the remote's edits, when it answers quickly
/// (@sync/sync-before-write); offline, the command goes on with this machine's data
/// (@sync/sync-offline).
pub fn before_write(loc: &Location) {
    if !enabled(loc) {
        return;
    }
    match syncer(loc).quick().sync() {
        Ok(Outcome::Synced { merged: Some(r), .. }) => {
            for n in notes(&r) {
                eprintln!("{}", dim(&format!("sync: {n}")));
            }
        }
        Ok(_) => {}
        Err(e) => eprintln!("{}", yellow(&format!("sync: {e:#}"))),
    }
}

/// After a command that wrote: sync in the background, so the command doesn't wait on the
/// network (@sync/sync-after-write). With `DWA_HOME` set (the conformance corpus), in line.
pub fn after_write(loc: &Location) {
    if !enabled(loc) {
        return;
    }
    if crate::isolated() {
        let _ = syncer(loc).sync();
    } else {
        let _ = spawn_detached(&["sync", "--background"]);
    }
}

fn spawn_detached(args: &[&str]) -> Result<()> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A hidden console of its own: with none at all (DETACHED_PROCESS), every `git` it runs
        // would open a console window. Its own process group: Ctrl+C in the terminal spares it.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()?;
    Ok(())
}

/// For `dwa where`.
pub fn describe(loc: &Location) -> String {
    if !enabled(loc) {
        return "off (`dwa sync init <url>`)".into();
    }
    let url = git::Git::new(mirror(loc)).run(&["remote", "get-url", "origin"]).unwrap_or_else(|_| "?".into());
    format!("{url} {}", dim(&format!("(this machine: {})", machine())))
}

// ------------------------------------------------------------------ `dwa sync`

pub fn command(action: Option<SyncCmd>, background: bool) -> Result<()> {
    let loc = paths::location()?;
    if background {
        if enabled(&loc) {
            let _ = syncer(&loc).sync();
        }
        return Ok(());
    }
    match action {
        Some(SyncCmd::Init { url, keep }) => init(&loc, &url, keep),
        Some(SyncCmd::Status) => status(&loc),
        Some(SyncCmd::Off) => off(&loc),
        None => sync_now(&loc),
    }
}

fn need(loc: &Location) -> Result<Syncer> {
    loc.check()?;
    if !enabled(loc) {
        bail!("sync isn't set up on this machine: `dwa sync init <url>`, with a git repo you can push to");
    }
    Ok(syncer(loc))
}

/// @sync/sync-init, @sync/sync-init-both, @sync/sync-init-fail
fn init(loc: &Location, url: &str, keep: Option<Keep>) -> Result<()> {
    loc.check()?;
    if matches!(loc.source, Source::Default | Source::Home) {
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
    git::clone(url, &m)?;
    let done = (|| -> Result<()> {
        let s = syncer(loc);
        let local = db::has_rows(&loc.db, "session")?;
        let (remote_state, remote_sessions) = s.remote_data()?;
        match (local, remote_state, remote_sessions, keep) {
            (true, _, true, None) => bail!(
                "both this machine and {url} have sessions. Pick one:\n  \
                 dwa sync init {url} --keep remote   replaces this machine's data (backed up first)\n  \
                 dwa sync init {url} --keep local    makes this machine's data the latest (the repo's stays in its history)"
            ),
            (true, _, true, Some(Keep::Local)) | (true, true, false, _) => {
                s.take_local()?;
                println!("this machine's data is the latest in {url} now");
            }
            (false, true, _, _) | (true, _, true, Some(Keep::Remote)) => {
                for b in s.take_remote(&stamp())? {
                    println!("{}", dim(&format!("this machine's data was backed up as {}", b.display())));
                }
                println!("brought in your data from {url}");
            }
            (_, false, _, _) => match s.sync()? {
                Outcome::Synced { pushed: true, .. } => println!("pushed this machine's data to {url}"),
                Outcome::Synced { .. } => println!("nothing to push yet: your data goes to {url} as you use dwa"),
                Outcome::Offline(e) => bail!("push failed: {e}"),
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
            "syncing as {} (`dwa config set machine <name>` to change it). dwa brings the repo's changes in \
             before it writes and sends its own after; keep the repo private: your reports and logs are in it",
            machine()
        ))
    );
    Ok(())
}

/// @sync/sync-now
fn sync_now(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    match s.sync()? {
        Outcome::Synced { pushed, merged } => {
            let brought = merged.as_ref().is_some_and(|r| r.applied > 0);
            println!(
                "{}",
                match (pushed, brought) {
                    (false, false) => "already in sync",
                    (true, false) => "sent this machine's changes",
                    (false, true) => "brought in the repo's changes",
                    (true, true) => "brought in the repo's changes and sent this machine's",
                }
            );
            for n in merged.as_ref().map(notes).unwrap_or_default() {
                println!("{}", dim(&n));
            }
        }
        Outcome::Offline(e) => bail!("can't reach the remote: {e}"),
    }
    Ok(())
}

/// @sync/sync-status
fn status(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    let st = s.status()?;
    let short = |sha: &str| sha[..7.min(sha.len())].to_string();
    println!("remote      {}", st.url.as_deref().unwrap_or("?"));
    println!("machine     {}", s.machine);
    let last = st
        .base
        .as_ref()
        .map(|b| format!("{}, with {}'s change ({})", when(b.at), if b.machine.is_empty() { "?" } else { &b.machine }, short(&b.sha)))
        .unwrap_or_else(|| "never".into());
    println!("last sync   {last}");
    println!("this side   {}", if st.local_changed { "changes not sent yet" } else { "all sent" });
    let remote = match (&st.offline, &st.remote) {
        (Some(e), _) => yellow(&format!("unreachable: {e}")),
        (None, Some(r)) if st.remote_changed => format!("newer changes from {} ({}): `dwa sync` brings them in", r.machine, when(r.at)),
        _ => "in step".to_string(),
    };
    println!("the repo    {remote}");
    Ok(())
}

/// @sync/sync-off
fn off(loc: &Location) -> Result<()> {
    let s = need(loc)?;
    match s.sync() {
        Ok(Outcome::Synced { pushed: true, .. }) => println!("{}", dim("sent what was left")),
        Ok(Outcome::Synced { .. }) => {}
        _ if s.local_changed().unwrap_or(false) => println!("{}", yellow("this machine has changes the repo doesn't: they stay here")),
        _ => {}
    }
    drop(s);
    std::fs::remove_dir_all(mirror(loc))?;
    println!("sync is off on this machine; your data stays in {}", loc.dir().display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::process::Command;

    /// A remote, and machines with a database and a mirror each.
    struct World(PathBuf);

    impl World {
        fn new(name: &str) -> World {
            let root = std::env::temp_dir().join(format!("dwa-live-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let ok = Command::new("git").args(["init", "-q", "--bare", "-b", "main"]).arg(root.join("remote.git")).output().unwrap().status.success();
            assert!(ok);
            World(root)
        }

        fn syncer(&self, machine: &str) -> Syncer {
            let dir = self.0.join(machine);
            if !dir.join(".sync").exists() {
                std::fs::create_dir_all(&dir).unwrap();
                assert!(Command::new("git").args(["clone", "-q"]).arg(self.0.join("remote.git")).arg(dir.join(".sync")).output().unwrap().status.success());
            }
            Syncer::new(dir.join(".sync"), vec![("dwa.db", dir.join("dwa.db"))], machine.into())
        }

        fn db(&self, machine: &str) -> Connection {
            let _ = self.syncer(machine);
            let path = self.0.join(machine).join("dwa.db");
            drop(dwa_store::SqliteStore::open(&path).unwrap());
            Connection::open(path).unwrap()
        }
    }

    fn goals(c: &Connection) -> Vec<String> {
        let mut st = c.prepare("SELECT goal FROM session ORDER BY id").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    }

    fn until(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(30), "waited 30s");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut live: Live) -> State {
        live.stop.store(true, Ordering::SeqCst);
        live.worker.take().unwrap().join().unwrap();
        live.state()
    }

    const S: &str = "INSERT INTO session (kind, goal, started_at) VALUES";

    #[test]
    fn panes_open_on_two_machines_bring_each_others_work_in_with_no_question() {
        let w = World::new("open");
        let laptop = w.db("laptop");
        laptop.execute_batch(&format!("{S} ('focus', 'one', 100);")).unwrap();
        assert!(matches!(w.syncer("laptop").sync().unwrap(), Outcome::Synced { pushed: true, .. }));
        w.syncer("desktop").take_remote("x").unwrap();

        // Panes open on both, the database open in each.
        let desktop = w.db("desktop");
        let (a, b) = (Live::spawn(w.syncer("laptop")), Live::spawn(w.syncer("desktop")));
        laptop.execute_batch(&format!("UPDATE session SET ended_at = 150; {S} ('focus', 'laptop', 200);")).unwrap();
        a.woke();
        until(|| !w.syncer("laptop").local_changed().unwrap());
        b.woke();
        until(|| goals(&desktop) == ["one", "laptop"]);
        // And back, while the laptop's pane is still open.
        desktop.execute_batch("UPDATE session SET result = 'from the desktop' WHERE id = 2;").unwrap();
        b.woke();
        until(|| !w.syncer("desktop").local_changed().unwrap());
        a.woke();
        until(|| laptop.query_row("SELECT result FROM session WHERE id = 2", [], |r| r.get::<_, Option<String>>(0)).unwrap().is_some());
        assert_eq!((stop(a), stop(b)), (State::Ok, State::Ok));
    }

    #[test]
    fn a_pane_offline_keeps_going_and_a_newer_dwa_stops_its_syncing() {
        let w = World::new("trouble");
        w.db("laptop").execute_batch(&format!("{S} ('focus', 'one', 100);")).unwrap();
        w.syncer("laptop").sync().unwrap();
        let remote = w.0.join("remote.git");
        let gone = w.0.join("gone.git");
        std::fs::rename(&remote, &gone).unwrap();
        let live = Live::spawn(w.syncer("laptop"));
        until(|| matches!(live.state(), State::Trouble(_)));
        std::fs::rename(&gone, &remote).unwrap();
        live.woke();
        until(|| live.state() == State::Ok);
        stop(live);

        // Another machine, on a newer dwa, pushes.
        let path = w.0.join("desktop").join("dwa.db");
        w.syncer("desktop").take_remote("x").unwrap();
        Connection::open(&path).unwrap().pragma_update(None, "user_version", dwa_store::VERSION + 1).unwrap();
        w.syncer("desktop").sync().unwrap();
        let live = Live::spawn(w.syncer("laptop"));
        until(|| matches!(live.state(), State::Failed(_)));
        assert!(matches!(stop(live), State::Failed(t) if t.contains("update dwa")));
    }

    #[test]
    fn notes_say_what_a_merge_did() {
        let r = Report { applied: 3, clashes: 2, moved: vec![(4, 6)], ended: 1 };
        let n = notes(&r);
        assert_eq!(n.len(), 3);
        assert!(n[0].contains("session 4 is session 6 now"));
        assert!(n[1].starts_with("2 values"));
        assert!(notes(&Report { applied: 5, ..Report::default() }).is_empty());
    }
}
