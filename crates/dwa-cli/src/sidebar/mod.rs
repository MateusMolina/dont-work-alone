//! The sidebar (spec/sidebar.medl): a narrow pane at the left of the windows of tmux.
//!
//! No daemon: each pane reads the state itself, and what must be done once however many panes
//! there are, the alert, the sync and the icons, is done by the one that holds a lock.

mod app;
mod away;
mod layout;
pub mod notice;
mod splash;
mod stats;
mod tmux;
mod track;
mod view;

use crate::mux::env_nonempty;
use crate::place::{self, Place};
use crate::sync::lock;
use crate::{cmd, programs, update, Svc};
use anyhow::{bail, Result};
use app::{App, Then};
use clap::Subcommand;
use dwa_core::model::{AgentState, Id};
use dwa_core::service::Report;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::DefaultTerminal;
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};
use tmux::Snapshot;

/// A pane that is seen reads the state this often, and one that is not, or tmux, less: within
/// the 5 seconds of @dwa/state-live and @sidebar/sidebar-alone.
const TICK: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(4);
const TURN: Duration = Duration::from_millis(120);
/// How soon a pane notices that another window is looked at.
const NOTICE: Duration = Duration::from_millis(50);

#[derive(Subcommand)]
pub enum SidebarCmd {
    /// What a pane of it runs
    Run,
    /// Put it where it is missing, and take it away where it must not be
    Place,
    /// Show it, unless it was hidden
    Auto,
    Hide,
    /// The screen of a break
    Break,
    /// The time and the runs of the last days, weeks or months
    Stats,
    /// What counts, in the background
    Track,
}

/// But for the pane itself, tmux runs these in the background and would show what they say in
/// the middle of the person's work: they fail in silence, and the next one sets things right.
pub fn command(what: SidebarCmd) -> Result<()> {
    if !in_tmux() {
        bail!("not in tmux");
    }
    match what {
        SidebarCmd::Run => run(),
        SidebarCmd::Place => drop(tmux::place()),
        SidebarCmd::Auto => drop(tmux::show(true)),
        SidebarCmd::Hide => drop(tmux::hide()),
        SidebarCmd::Break => return splash::run(),
        SidebarCmd::Stats => return stats::run(),
        SidebarCmd::Track => track::run(),
    }
    Ok(())
}

pub fn in_tmux() -> bool {
    env_nonempty("TMUX").is_some()
}

/// @sidebar/sidebar-toggle
pub fn toggle() -> Result<()> {
    if tmux::shown()? {
        tmux::hide()
    } else {
        tmux::show(false)
    }
}

/// @sidebar/sidebar-auto: the agent does not wait for it. Without `TMUX`, tmux would pick a
/// server that is not that of the pane.
pub fn auto() {
    if in_tmux() && env_nonempty("TMUX_PANE").is_some() {
        let _ = tmux::have_run("auto");
    }
}

/// Whether a sidebar is shown on this machine: a pane of it does what one does for all.
pub fn watched() -> bool {
    let Ok(files) = tmux::dir().and_then(|d| Ok(std::fs::read_dir(d)?)) else { return false };
    files.flatten().any(|f| f.file_name().to_string_lossy().starts_with("lead-") && lock::try_exclusive(&f.path()).is_none())
}

/// Runs until the sidebar is hidden or nothing else is left in the window. Whatever fails, the
/// pane stays: closed, it would only be put back.
fn run() {
    let mut terminal = ratatui::init();
    std::panic::set_hook(Box::new(|_| {}));
    let mut renewed = tmux::renewed();
    loop {
        if tmux::renewed() != renewed {
            ratatui::restore();
            replace_myself();
            // It could not: this one goes on.
            renewed = tmux::renewed();
            terminal = ratatui::init();
        }
        let turn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Pane::open()?.run(&mut terminal)));
        let why = match turn {
            Ok(Ok(End::Over)) => break,
            Ok(Ok(End::Renewed)) => continue,
            Ok(Err(e)) => format!("dwa: {e:#}"),
            Err(_) => "dwa: the sidebar failed".into(),
        };
        let shown = view::View { said: Some((&why, true)), ..view::View::default() };
        let _ = terminal.draw(|f| view::draw(f, &shown));
        std::thread::sleep(SLOW);
        if tmux::snapshot().is_ok_and(|s| over(&s)) {
            break;
        }
    }
    ratatui::restore();
}

/// Has every pane of the sidebar make way for the program that is now in its place
/// (@setup/update-after).
pub fn renew() -> Result<()> {
    std::fs::write(tmux::dir()?.join("renewed"), format!("{} {}", update::VERSION, std::process::id()))?;
    Ok(())
}

/// Runs the program that is now in the place of this one, in the same pane; returns when it
/// cannot.
fn replace_myself() {
    #[cfg(unix)]
    if let Ok(exe) = update::exe() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe).args(["sidebar", "run"]).exec();
    }
    #[cfg(not(unix))]
    if tmux::respawn(&me()).is_ok() {
        std::thread::sleep(SLOW);
    }
}

/// Why a pane stops showing the state.
enum End {
    /// Nothing is left to be there for.
    Over,
    /// Another program is in the place of this one.
    Renewed,
}

/// When `place` last ran.
fn nudged() -> Option<SystemTime> {
    std::fs::metadata(tmux::dir().ok()?.join("nudge")).ok()?.modified().ok()
}

fn me() -> String {
    env_nonempty("TMUX_PANE").unwrap_or_default()
}

/// Whether this pane has nothing left to be there for: no other pane (@sidebar/sidebar-alone),
/// or a sidebar hidden while its window was zoomed.
fn over(s: &Snapshot) -> bool {
    if s.alone(&me()) {
        return true;
    }
    if !s.shown && s.pane(&me()).is_some_and(|p| p.sidebar && !p.zoomed) {
        // The others get their room back with it.
        let _ = tmux::place();
        return true;
    }
    false
}

struct Pane {
    svc: Svc,
    app: App,
    snapshot: Snapshot,
    /// When tmux was last asked, and the nudge it was asked after.
    asked: Option<Instant>,
    nudge: Option<SystemTime>,
    renewed: String,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Place>,
}

/// Where a folder belongs: to its repository, or to itself.
fn belongs(folder: &str) -> Place {
    let itself = || Place { folder: Some(folder.to_string()), project: None, branch: None };
    place::resolve(Some(folder.to_string()), None).unwrap_or_else(|_| itself())
}

impl Pane {
    fn open() -> Result<Pane> {
        let app = App::new(crate::sync::machine());
        Ok(Pane { svc: programs::open()?, app, snapshot: Snapshot::default(), asked: None, nudge: None, renewed: tmux::renewed(), places: HashMap::new() })
    }

    fn seen(&self) -> bool {
        self.snapshot.pane(&me()).is_none_or(|p| p.seen)
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<End> {
        let mut read: Option<Instant> = None;
        loop {
            if self.ask_tmux() {
                if over(&self.snapshot) {
                    return Ok(End::Over);
                }
                read = None;
            }
            let every = if self.seen() { TICK } else { SLOW };
            if read.is_none_or(|t| t.elapsed() >= every) {
                read = Some(Instant::now());
                if tmux::renewed() != self.renewed {
                    return Ok(End::Renewed);
                }
                self.app.notice = notice::read();
                self.app.read(&self.svc)?;
                track::tend();
            }
            let turns = self.seen() && self.app.turns();
            if self.seen() {
                if turns {
                    self.app.turn = self.app.turn.wrapping_add(1);
                }
                terminal.draw(|f| view::draw(f, &self.app.view(&self.snapshot)))?;
            }
            if self.wait(if turns { TURN } else { TICK })? {
                // Every key that waits is taken before the next drawing.
                while event::poll(Duration::ZERO)? {
                    if let Event::Key(k) = event::read()? {
                        if k.kind != KeyEventKind::Release {
                            self.key(k.code, k.modifiers);
                            read = None;
                            // Who types here looks at it: what the key did is drawn at once.
                            self.asked = None;
                        }
                    }
                }
            }
        }
    }

    /// Waits for a key, or until `place` ran. Whether there is a key.
    fn wait(&self, long: Duration) -> Result<bool> {
        let start = Instant::now();
        loop {
            let left = long.saturating_sub(start.elapsed());
            if event::poll(left.min(NOTICE))? {
                return Ok(true);
            }
            if left.is_zero() || nudged() != self.nudge {
                return Ok(false);
            }
        }
    }

    /// Looks at tmux when `place` ran, and now and then. Whether it did.
    fn ask_tmux(&mut self) -> bool {
        let nudge = nudged();
        if nudge == self.nudge && self.asked.is_some_and(|t| t.elapsed() < SLOW) {
            return false;
        }
        (self.nudge, self.asked) = (nudge, Some(Instant::now()));
        match tmux::snapshot() {
            Ok(s) => {
                let me = me();
                self.app.at(s.pane(&me).is_some_and(|p| p.active), s.mark_beside(&me));
                let places = &mut self.places;
                self.app.windows = s.windows(&me, |folder| places.entry(folder.to_string()).or_insert_with(|| belongs(folder)).clone());
                self.app.elsewhere = s.elsewhere(&me);
                self.app.window = s.pane(&me).map(|p| p.window.clone());
                self.snapshot = s;
            }
            Err(_) => return false,
        }
        true
    }

    /// Ends session `id` and the program of its agent, which leaves the shell it was started from.
    fn close(&mut self, id: Id) -> Result<String> {
        let session = self.svc.session(id)?;
        let name = view::name(&session);
        let agent = match &session.agent_session {
            Some(a) => self.svc.agent(a)?,
            None => None,
        };
        let Some(agent) = agent else {
            let other = self.app.status().iter().flat_map(|st| view::sessions(st)).map(|(s, _)| s.id).find(|o| *o != id);
            if let (Some(other), true) = (other, self.svc.focus()?.is_some_and(|f| f.session.id == id)) {
                self.svc.focus_on(other)?;
            }
            self.svc.end(Some(id), None, Some(String::new()), false, false)?;
            return Ok(name);
        };
        if let Some(m) = agent.machine.as_deref().filter(|m| *m != crate::sync::machine()) {
            bail!("its agent runs on {m}: close it there");
        }
        let ended = tmux::end_agent(&agent.id, &agent.kind)?;
        if !ended && agent.state != AgentState::Closed {
            bail!("no pane here runs the agent of {name}: close it where it runs");
        }
        let closed = Report { agent: &agent.id, kind: &agent.kind, state: AgentState::Closed, open: None, prompt: false };
        self.svc.report(closed)?;
        crate::mux::unmark(&agent.id);
        Ok(name)
    }

    fn key(&mut self, code: event::KeyCode, mods: event::KeyModifiers) {
        if self.app.notice.take().is_some() {
            notice::clear();
        }
        // The first key may come before the news that this pane is the active one.
        if !self.app.active {
            self.asked = None;
            self.ask_tmux();
        }
        match self.app.key(&self.svc, code, mods) {
            Then::Nothing => {}
            Then::Leave => tmux::leave(&me()),
            Then::Tell => tmux::nudge(),
            Then::Stats => {
                if let Err(e) = tmux::stats() {
                    self.app.say(format!("{e:#}"), true);
                }
            }
            Then::Close(id) => {
                let closed = self.close(id);
                self.svc.look_away();
                match closed {
                    Ok(name) => self.app.say(format!("closed {name}"), false),
                    Err(e) => self.app.say(format!("{e:#}"), true),
                }
                tmux::nudge();
            }
            Then::Window(id) => match tmux::select(&id) {
                Ok(()) => tmux::leave(&me()),
                Err(e) => self.app.say(format!("{e:#}"), true),
            },
            Then::Go(id) => {
                match cmd::go(&self.svc, Some(id)) {
                    // The next time this window is looked at, its own pane is the active one.
                    Ok(_) => tmux::leave(&me()),
                    Err(e) => self.app.say(format!("{e:#}"), true),
                }
                self.svc.look_away();
            }
            // Not by this process, which ends with its pane.
            Then::Hide => {
                if let Err(e) = tmux::have_run("hide") {
                    self.app.say(format!("{e:#}"), true);
                }
            }
        }
    }
}
