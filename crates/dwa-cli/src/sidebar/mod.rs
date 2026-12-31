//! The sidebar: a narrow pane at the left of the windows of tmux. Each pane reads the state
//! itself and draws it; what is done once, however many panes there are or none, `track` does.

mod app;
mod away;
mod bye;
mod float;
mod git;
mod layout;
pub mod notice;
mod splash;
mod stats;
mod tmux;
mod track;
mod view;
#[cfg(target_os = "linux")]
mod windows;

use crate::mux::env_nonempty;
use crate::place;
use dwa_sync::lock;
use crate::{cmd, programs, running, update, Svc};
use anyhow::{bail, Result};
use app::{App, Then};
use clap::Subcommand;
use dwa_core::model::{AgentState, Home};
use dwa_core::service::Report;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::DefaultTerminal;
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};
use tmux::Snapshot;

/// A pane that is seen reads the state this often, and one that is not, or tmux, less.
const TICK: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(4);
const TURN: Duration = Duration::from_millis(100);
/// How soon a pane notices that another window is looked at.
const NOTICE: Duration = Duration::from_millis(50);

#[derive(Subcommand)]
pub enum SidebarCmd {
    /// What a pane of it runs
    Run,
    /// Put it where it is missing, and take it away where it must not be
    Place,
    Quit,
    /// Make it a floating pane, or one beside the others again
    Float,
    /// Open the screen of `q`
    Goodbye {
        #[arg(long)]
        again: Option<String>,
    },
    /// The screen of `q`
    Bye {
        #[arg(long)]
        again: bool,
    },
    /// Show it, as thin as it was made
    Auto,
    /// The screen of a break
    Break,
    /// The time and the runs of the last days, weeks or months
    Stats,
    /// What counts, in the background
    Track,
    /// Hide or show the sidebar in this tmux session
    Session {
        /// `on` to show, `off` to hide; without, toggles
        #[arg(value_enum)]
        state: Option<SessionState>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum SessionState {
    On,
    Off,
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
        SidebarCmd::Quit => drop(tmux::quit()),
        SidebarCmd::Float => drop(tmux::float()),
        SidebarCmd::Goodbye { again } => drop(tmux::goodbye(again)),
        SidebarCmd::Bye { again } => return bye::run(again),
        SidebarCmd::Auto => drop(tmux::show(true)),
        SidebarCmd::Break => return splash::run(),
        SidebarCmd::Stats => return stats::run(),
        SidebarCmd::Track => track::run(),
        SidebarCmd::Session { state } => return tmux::session(state.map(|s| matches!(s, SessionState::Off))),
    }
    Ok(())
}

/// Whether the system tells when the person is away (::away), or why not.
pub fn away_known() -> Result<(), String> {
    away::check()
}

pub fn in_tmux() -> bool {
    env_nonempty("TMUX").is_some()
}

/// `dwa` alone, in tmux.
pub fn toggle() -> Result<()> {
    if tmux::started()? {
        tmux::toggle().map(|_| ())
    } else {
        tmux::show(false)
    }
}

/// Shows it when an agent opens, unless it was hidden: the agent does not wait for it. Without `TMUX`, tmux would pick a
/// server that is not that of the pane.
pub fn auto() {
    if in_tmux() && env_nonempty("TMUX_PANE").is_some() {
        let _ = tmux::have_run("auto");
    }
}

/// Whether something counts on this machine: it notices at once when an agent ends.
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

/// Has every pane of the sidebar make way for the program that is now in its place.
pub fn renew() -> Result<()> {
    std::fs::write(tmux::dir()?.join("renewed"), format!("{} {}", update::VERSION, std::process::id()))?;
    Ok(())
}

/// Runs the program that is now in the place of this one, in the same pane; returns when it
/// cannot.
fn replace_myself() {
    if let Ok(exe) = update::exe() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe).args(["sidebar", "run"]).exec();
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

/// Whether this pane has nothing left to be there for: no other pane,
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
    /// The last choice to float, or not, that this pane had `place` see to.
    seen_to: Option<bool>,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Home>,
    placed: Instant,
}

impl Pane {
    fn open() -> Result<Pane> {
        let mut app = App::new(crate::sync::machine());
        app.floats = env_nonempty(tmux::FLOATS_ENV).is_some();
        Ok(Pane { svc: programs::open()?, app, snapshot: Snapshot::default(), asked: None, nudge: None, seen_to: None, renewed: tmux::renewed(), places: HashMap::new(), placed: Instant::now() })
    }

    fn seen(&self) -> bool {
        self.snapshot.pane(&me()).is_none_or(|p| p.seen)
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<End> {
        let mut read: Option<Instant> = None;
        // The size of a floating pane, and the lines it asked for with it.
        let mut asked = None;
        loop {
            if self.ask_tmux() {
                asked = None;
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
                if self.app.shows_git {
                    self.app.git.look(self.snapshot.folders().into_values().collect());
                }
                if turns {
                    self.app.turn = self.app.turn.wrapping_add(1);
                }
                let shown = self.app.view(&self.snapshot);
                if shown.floats {
                    let size = terminal.size()?;
                    let ask = Some((size, view::height(&shown, size.width)));
                    // Now and then without need, to see whether the person moved it.
                    if asked != ask {
                        let _ = tmux::fit(&me(), view::height(&shown, size.width));
                        asked = ask;
                    }
                }
                terminal.draw(|f| view::draw(f, &shown))?;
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
        // Chosen in another tmux server of this machine. Once: this one may not be able to.
        let floats = tmux::floats();
        if floats != self.app.floats && self.seen_to != Some(floats) {
            let _ = tmux::have_run("place");
        }
        self.seen_to = Some(floats);
        match tmux::snapshot() {
            Ok(s) => {
                let me = me();
                self.app.at(s.pane(&me).is_some_and(|p| p.active), s.mark_beside(&me));
                if self.placed.elapsed() >= track::AGAIN {
                    (self.placed, self.places) = (Instant::now(), HashMap::new());
                }
                let places = &mut self.places;
                self.app.windows = s.windows(&me, |folder| places.entry(folder.to_string()).or_insert_with(|| place::home(folder)).clone());
                self.app.elsewhere = s.elsewhere(&me);
                self.app.window = s.pane(&me).map(|p| p.window.clone());
                self.snapshot = s;
            }
            Err(_) => return false,
        }
        true
    }

    /// Ends the agent `id`, and closes its window with all that runs there (::close). When one of the
    /// agents there cannot be ended, nothing is.
    fn close(&mut self, id: &str) -> Result<String> {
        let window = self.snapshot.panes.iter().find(|p| p.mark == id).map(|p| p.window.clone());
        let there = || window.iter().flat_map(|w| self.snapshot.of(w));
        let beside = there().map(|p| p.mark.as_str()).filter(|m| !m.is_empty() && *m != id);
        let jobs = tmux::Jobs::now();
        let mut ends = Vec::new();
        for id in [id].into_iter().chain(beside) {
            let Some(agent) = self.svc.agent(id)? else { bail!("it is gone") };
            let pid = there().filter(|p| p.mark == id).find_map(|p| jobs.agent(&p.tty, &agent.kind));
            // One that crashed did not say so.
            if pid.is_none() && running::find(id).is_some() {
                bail!("no pane here runs the agent of {}: close it where it runs", agent.home().name());
            }
            ends.push((agent, pid));
        }
        let kind = |mark: &str| ends.iter().find(|(a, _)| a.id == mark).map(|(a, _)| a.kind.as_str());
        let programs = there().flat_map(|p| jobs.programs(&p.tty, kind(&p.mark).and_then(|k| jobs.agent(&p.tty, k)))).map(|(pid, _)| pid);
        let pids: Vec<&str> = ends.iter().filter_map(|(_, pid)| *pid).chain(programs).collect();
        for (agent, _) in &ends {
            self.svc.report(Report { agent: &agent.id, kind: &agent.kind, state: AgentState::Closed, open: None })?;
            crate::mux::unmark(&agent.id);
        }
        if let Some(window) = &window {
            tmux::shut(&self.snapshot, window, &pids);
        }
        Ok(ends[0].0.home().name().to_string())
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
        let thin = || ratatui::crossterm::terminal::size().is_ok_and(|(w, _)| w <= tmux::THIN);
        // What needs room to be read or written.
        if thin() && matches!(code, event::KeyCode::Char('?' | 't')) {
            if !tmux::not_thin() {
                return tmux::message("that needs a window of 100 columns");
            }
        }
        if code == event::KeyCode::Char('x') {
            // As it is now: it says what would be lost.
            if let Ok(now) = tmux::snapshot() {
                self.snapshot = now;
            }
            self.app.loses = self.snapshot.loses(&tmux::Jobs::now(), |id| self.app.kind(id));
        }
        self.obey(code, mods);
        if thin() {
            if let Some(said) = self.app.take_said() {
                tmux::message(&said);
            }
        }
    }

    fn obey(&mut self, code: event::KeyCode, mods: event::KeyModifiers) {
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
                let closed = self.close(&id);
                match closed {
                    Ok(name) => self.app.say(format!("closed {name}"), false),
                    Err(e) => self.app.say(format!("{e:#}"), true),
                }
                tmux::nudge();
            }
            Then::Shut(id) => {
                let jobs = tmux::Jobs::now();
                let pids: Vec<&str> = self.snapshot.of(&id).flat_map(|p| jobs.programs(&p.tty, None)).map(|(pid, _)| pid).collect();
                tmux::shut(&self.snapshot, &id, &pids);
            }
            Then::Window(id) => match tmux::select(&id) {
                Ok(()) => tmux::leave(&me()),
                Err(e) => self.app.say(format!("{e:#}"), true),
            },
            Then::Go(id) if self.snapshot.panes.iter().any(|p| p.mark == id && !p.parked.is_empty()) => {
                let window = self.snapshot.panes.iter().find(|p| p.mark == id).map(|p| p.window.clone()).unwrap_or_default();
                match tmux::select(&window) {
                    Ok(()) => tmux::leave(&me()),
                    Err(e) => self.app.say(format!("{e:#}"), true),
                }
            }
            Then::Go(id) => {
                match cmd::go(&self.svc, &id) {
                    // The next time this window is looked at, its own pane is the active one.
                    Ok(_) => tmux::leave(&me()),
                    Err(e) => self.app.say(format!("{e:#}"), true),
                }
            }
            // Not by this process, which ends with its pane.
            Then::Float => {
                if let Err(e) = tmux::have_run("float") {
                    self.app.say(format!("{e:#}"), true);
                }
            }
            Then::Quit => {
                if let Err(e) = tmux::have_run("goodbye") {
                    self.app.say(format!("{e:#}"), true);
                }
            }
            // Thin, the person is back at work; wide, they came for something.
            Then::Thin => match tmux::toggle() {
                Ok(true) => tmux::leave(&me()),
                Ok(false) => {}
                Err(e) => self.app.say(format!("{e:#}"), true),
            },
        }
    }
}
