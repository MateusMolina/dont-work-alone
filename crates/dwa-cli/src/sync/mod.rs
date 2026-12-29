//! Sync through a git repo you bring (`dwa sync init <url>`, with your credentials already set
//! up for it): ::sync. `engine` syncs, `merge` merges. Here: where the mirror lives, which
//! machine this is, the syncs around a command that writes, and the `dwa sync` commands.
//!
//! No machine holds the data: each works on its own copy and merges the others' edits in, so
//! nothing waits on dwa being closed, or reachable, on another machine.

use crate::paths::{self, Location, Source};
use crate::style::*;
use crate::update;
use anyhow::{bail, Result};
use clap::Subcommand;
pub use dwa_sync::Keep;
use dwa_sync::{db, git, lock, seen, Newer, Outcome, Report, State, Syncer, HELD};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// This machine's name, kept in the config file (`dwa.conf`).
pub const MACHINE_KEY: &str = "machine";

#[derive(Subcommand)]
pub enum SyncCmd {
    /// Start syncing through a git repo you can already push to (make it private: your time and runs go there)
    Init {
        url: String,
        /// When both this machine and the repo have records: `local` or `remote`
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

/// Why the remote did not answer, in short when it is the network.
fn in_short(why: &str) -> String {
    git::in_short(why)
}

/// How the last sync went; nothing without a sync repository, or before the first.
pub fn seen() -> Option<seen::Seen> {
    seen::read(&mirror(&paths::location().ok()?))
}

const STATE: State = State {
    version: dwa_store::VERSION,
    first: dwa_store::FIRST,
    own_table: Some("agent"),
    moments: &[("stretch", "seen_at")],
    record_tables: &["stretch", "run"],
    open: |path| {
        crate::open_store(path)?;
        Ok(())
    },
};

fn files(loc: &Location) -> Vec<(&'static str, PathBuf)> {
    vec![("dwa.db", loc.db.clone())]
}

fn syncer(loc: &Location) -> Syncer {
    Syncer::new(mirror(loc), files(loc), machine(), STATE).new_format(update::released())
}

/// Passes on what a sync gave; when the repo holds the state of a newer dwa, looks for that dwa
///.
fn newer<T>(done: Result<T>) -> Result<T> {
    if done.as_ref().is_err_and(|e| e.downcast_ref::<Newer>().is_some()) {
        update::look(update::Why::Newer);
    }
    done
}

/// `machine` in the config file, else the host name up to its first dot.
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

/// What a merge did that the person should know: values of the other machine's that lost.
fn notes(r: &Report) -> Vec<String> {
    let mut out = Vec::new();
    if r.clashes > 0 {
        out.push(format!(
            "{} value{} changed here and on another machine: kept this machine's (the other's is in the repo's history)",
            r.clashes,
            if r.clashes == 1 { "" } else { "s" }
        ));
    }
    out
}

// ------------------------------------------------------------------ beside the sidebar

/// A change here is looked for this often, and goes out at once: within 15 s with the sync
/// itself.
const LOCAL_EVERY: Duration = Duration::from_secs(8);
/// ...and the repo's this often: at least once a minute, the sync itself included.
const REMOTE_EVERY: Duration = Duration::from_secs(50);
/// The screen of `q` holds a sync back no longer than this: it may be left open.
const HOLD: Duration = Duration::from_secs(60);

fn hold_file(loc: &Location) -> PathBuf {
    mirror(loc).join(".git").join("dwa-hold.lock")
}

/// Until it is dropped `Live` begins no sync but the last one, which sends all there is: the
/// screen of `q` would show two in a row. None without a sync repository.
pub fn hold() -> Option<lock::Lock> {
    let loc = paths::location().ok().filter(enabled)?;
    // `Live` has it for a moment when it looks whether it is free.
    (0..10).find_map(|_| lock::try_exclusive(&hold_file(&loc)).or_else(|| { std::thread::sleep(Duration::from_millis(5)); None }))
}

/// Whether a screen of `q` is open, which holds syncs back and waits for the last one.
pub fn awaited() -> bool {
    paths::location().ok().filter(enabled).is_some_and(|loc| lock::try_exclusive(&hold_file(&loc)).is_none())
}

/// The last sync, where no `Live` is there to make it.
pub fn last(loc: &Location) {
    if enabled(loc) {
        let _ = newer(syncer(loc).last_sync());
    }
}

/// Syncs in a thread of its own until it is dropped, so that nothing waits for it.
/// What counts (`sidebar::track`) has it.
pub struct Live {
    stop: Arc<AtomicBool>,
    /// What the last merges did that the person should know, or why syncing fails.
    said: Arc<Mutex<Option<String>>>,
    works: Option<std::thread::JoinHandle<()>>,
}

impl Live {
    /// `None` when this machine has no sync repository.
    pub fn start(loc: &Location) -> Option<Live> {
        if !enabled(loc) {
            return None;
        }
        let mut live = Live { stop: Arc::default(), said: Arc::default(), works: None };
        let (loc, stop, said) = (loc.clone(), live.stop.clone(), live.said.clone());
        live.works = Some(std::thread::spawn(move || work(&loc, &stop, &said)));
        Some(live)
    }

    /// Stops it, and waits until what is left was sent.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.works.take() {
            let _ = t.join();
        }
    }

    /// What there is to say since it was last asked.
    pub fn said(&self) -> Option<String> {
        self.said.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn work(loc: &Location, stop: &AtomicBool, said: &Mutex<Option<String>>) {
    let s = syncer(loc);
    // When the database was last written: whether it is worth reading.
    let wal = loc.db.with_extension("db-wal");
    let written = || [&loc.db, &wal].map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    // What it held then but for what changes too often to be sent each time.
    let holds = || db::hash_but_moments(&loc.db, &STATE).ok().flatten();
    let (mut seen, mut held, mut trouble) = (None, None, None);
    let (mut looked, mut synced) = (Instant::now(), None::<SystemTime>);
    let (mut due, mut held_back) = (false, None::<Instant>);
    while !stop.load(Ordering::Relaxed) {
        // The wall clock, which goes on while the machine sleeps.
        due |= synced.is_none_or(|t| t.elapsed().map_or(true, |e| e >= REMOTE_EVERY));
        if due || looked.elapsed() >= LOCAL_EVERY {
            looked = Instant::now();
            let now = written();
            if seen.as_ref() != Some(&now) {
                seen = Some(now);
                let holds = holds();
                due |= holds != held;
                held = holds;
            }
        }
        if !due || lock::try_exclusive(&hold_file(loc)).is_some() {
            held_back = None;
        } else if held_back.get_or_insert_with(Instant::now).elapsed() < HOLD {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        if due {
            due = false;
            let said_of = |merged: Option<Report>| merged.map(|r| notes(&r)).filter(|n| !n.is_empty()).map(|n| n.join("; "));
            let (say, failed) = match newer(s.sync()) {
                Ok(Outcome::Synced { merged, .. }) => (said_of(merged), None),
                Ok(Outcome::Held { merged }) => (said_of(merged), Some(format!("sync: {HELD}"))),
                Ok(Outcome::Offline(why)) => (None, Some(format!("sync: {}", in_short(&why)))),
                Err(e) => (None, Some(format!("sync: {e:#}"))),
            };
            // The same trouble is said once.
            let say = match (say, failed.clone().filter(|_| failed != trouble)) {
                (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                (a, b) => a.or(b),
            };
            trouble = failed;
            if say.is_some() {
                *said.lock().unwrap_or_else(|e| e.into_inner()) = say;
            }
            synced = Some(SystemTime::now());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // ::leave: what changed last, such as that the clock stopped, goes out too.
    let _ = newer(s.last_sync());
}

// ------------------------------------------------------------------ around a command

/// Before a command that may write: bring in the remote's edits, when it answers
/// quickly; offline, the command goes on with this machine's data.
pub fn before_write(loc: &Location) {
    if !enabled(loc) {
        return;
    }
    match newer(syncer(loc).quick().sync()) {
        Ok(Outcome::Synced { merged: Some(r), .. } | Outcome::Held { merged: Some(r) }) => {
            for n in notes(&r) {
                eprintln!("{}", dim(&format!("sync: {n}")));
            }
        }
        Ok(_) => {}
        Err(e) => eprintln!("{}", yellow(&format!("sync: {e:#}"))),
    }
}

/// After a command that wrote: sync in the background, so the command doesn't wait on the
/// network. With `DWA_HOME` set, as in a test, in line.
pub fn after_write(loc: &Location) {
    if !enabled(loc) {
        return;
    }
    if crate::isolated() {
        let _ = newer(syncer(loc).sync());
    } else {
        let _ = spawn_detached(&["sync", "--background"]);
    }
}

pub fn spawn_detached(args: &[&str]) -> Result<()> {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(update::exe()?);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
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

pub fn command(action: Option<SyncCmd>, new_format: bool, background: bool) -> Result<()> {
    let loc = paths::location()?;
    if background {
        if enabled(&loc) {
            let _ = newer(syncer(&loc).sync());
        }
        return Ok(());
    }
    match action {
        Some(SyncCmd::Init { url, keep }) => newer(init(&loc, &url, keep, new_format)),
        Some(SyncCmd::Status) => status(&loc),
        Some(SyncCmd::Off) => off(&loc),
        None => sync_now(&loc, new_format),
    }
}

fn need(loc: &Location) -> Result<Syncer> {
    loc.check()?;
    if !enabled(loc) {
        bail!("sync isn't set up on this machine: `dwa sync init <url>`, with a git repo you can push to");
    }
    Ok(syncer(loc))
}

/// It leaves the state and any sync repository as they were when it fails.
fn init(loc: &Location, url: &str, keep: Option<Keep>, new_format: bool) -> Result<()> {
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
        let s = syncer(loc).new_format(new_format || update::released());
        let local = db::has_records(&loc.db, &STATE)?;
        let (remote_state, remote_records) = s.remote_data()?;
        match (local, remote_state, remote_records, keep) {
            (true, _, true, None) => bail!(
                "both this machine and {url} have records. Pick one:\n  \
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
                Outcome::Held { .. } => bail!("{HELD}"),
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
             before it writes and sends its own after; keep the repo private: your time and runs are in it",
            machine()
        ))
    );
    Ok(())
}

fn sync_now(loc: &Location, new_format: bool) -> Result<()> {
    let s = need(loc)?.new_format(new_format || update::released());
    match newer(s.sync())? {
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
        Outcome::Held { merged } => {
            for n in merged.as_ref().map(notes).unwrap_or_default() {
                println!("{}", dim(&n));
            }
            println!("{}", yellow(HELD));
        }
    }
    Ok(())
}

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
    println!("this side   {}", if st.held { HELD } else if st.local_changed { "changes not sent yet" } else { "all sent" });
    let remote = match (&st.offline, &st.remote) {
        (Some(e), _) => yellow(&format!("unreachable: {e}")),
        (None, Some(r)) if st.remote_changed => format!("newer changes from {} ({}): `dwa sync` brings them in", r.machine, when(r.at)),
        _ => "in step".to_string(),
    };
    println!("the repo    {remote}");
    Ok(())
}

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

    #[test]
    fn notes_say_what_a_merge_did() {
        assert!(notes(&Report { applied: 3, clashes: 2 })[0].starts_with("2 values"));
        assert!(notes(&Report { applied: 5, clashes: 0 }).is_empty());
    }
}
