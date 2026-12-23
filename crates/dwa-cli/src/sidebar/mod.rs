//! The sidebar (spec/sidebar.medl): a narrow pane at the left of the windows of tmux.
//!
//! No daemon: each pane reads the state itself, and what must be done once however many panes
//! there are, the alert, the sync and the icons, is done by the one that holds a lock.

mod app;
mod away;
mod layout;
pub mod notice;
mod outer;
mod splash;
mod tmux;
mod view;

use crate::mux::env_nonempty;
use crate::place::{self, Place};
use crate::sync::lock::{self, Lock};
use crate::sync::Live;
use crate::{cmd, notify, paths, programs, update, Svc};
use anyhow::{bail, Result};
use app::{App, Then};
use away::Watch;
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

/// What the one pane that holds the lock does for all.
struct Lead {
    _lock: Lock,
    sync: Option<Live>,
    /// The break whose screen was opened, and the clients it was opened on.
    splash: (Option<Id>, Vec<String>),
    away: Watch,
}

struct Pane {
    svc: Svc,
    app: App,
    snapshot: Snapshot,
    lead: Option<Lead>,
    /// When tmux was last asked, and the nudge it was asked after.
    asked: Option<Instant>,
    nudge: Option<SystemTime>,
    renewed: String,
    /// When a release was last looked for, or found not to be due.
    looked: Option<Instant>,
    /// This window while it is looked at, and the session its time belongs to.
    here: Option<(String, Id)>,
    /// What was told to the dwa around this one, and to which terminals.
    told: Option<(Vec<String>, outer::Told)>,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Place>,
}

/// Whether the clock is on the machine this one is reached from.
pub fn clock_is_outside() -> bool {
    tmux::over_ssh_inside()
}

/// Where a folder belongs: to its repository, or to itself.
fn belongs(folder: &str) -> Place {
    let itself = || Place { folder: Some(folder.to_string()), project: None, branch: None };
    place::resolve(Some(folder.to_string()), None).unwrap_or_else(|_| itself())
}

impl Pane {
    fn open() -> Result<Pane> {
        let app = App::new(crate::sync::machine());
        Ok(Pane { svc: programs::open()?, app, snapshot: Snapshot::default(), lead: None, asked: None, nudge: None, renewed: tmux::renewed(), looked: None, here: None, told: None, places: HashMap::new() })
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
            self.take_lead();
            let every = if self.seen() || self.lead.is_some() { TICK } else { SLOW };
            if read.is_none_or(|t| t.elapsed() >= every) {
                read = Some(Instant::now());
                if tmux::renewed() != self.renewed {
                    return Ok(End::Renewed);
                }
                self.app.notice = notice::read();
                self.app.read(&self.svc)?;
                self.lead()?;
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
                self.app.inner = !self.snapshot.outer(&me).is_empty();
                if let Err(e) = self.follow() {
                    self.app.say(format!("{e:#}"), true);
                }
            }
            Err(_) => return false,
        }
        true
    }

    /// The session of the window that is looked at has the focus: that of its agent, or without
    /// one that of the place. While none has it, as before
    /// the first prompt of the day, looking gives it to none: a prompt does, and starts the clock.
    fn follow(&mut self) -> Result<()> {
        let me = me();
        let window = self.app.windows.iter().find(|w| Some(&w.id) == self.app.window.as_ref());
        let Some(window) = window.filter(|_| self.snapshot.pane(&me).is_some_and(|p| p.seen)) else {
            (self.here, self.told) = (None, None);
            return Ok(());
        };
        let agent = match self.snapshot.mark_beside(&me) {
            Some(mark) => self.svc.session_of(mark)?.filter(|s| s.is_active()),
            None => None,
        };
        // That of the place is there before it is needed: the clock goes on when the agent closes.
        let Place { project, folder, branch } = window.place.clone();
        if self.app.inner {
            self.here = None;
            let (place, working) = match (&agent, self.snapshot.mark_beside(&me)) {
                (Some(s), Some(mark)) => {
                    let working = self.svc.agent(mark)?.is_some_and(|a| a.state == AgentState::Working);
                    (Place { project: s.project.clone(), folder: s.folder.clone(), branch: None }, working)
                }
                _ => (Place { project, folder, branch: None }, false),
            };
            let told = Some((self.snapshot.outer(&me), outer::Told { machine: self.app.machine.clone(), place, working }));
            if told != self.told {
                self.told = told;
                self.told.iter().for_each(|(ttys, t)| outer::tell(ttys, t));
            }
            self.svc.look_away();
            return Ok(());
        }
        self.told = None;
        // An agent that works there was prompted there: as here, that starts the clock.
        let starts = window.told.as_ref().is_some_and(|t| t.working);
        let plain = self.svc.place_session(project, folder, branch)?;
        let here = Some((window.id.clone(), agent.unwrap_or(plain).id));
        if here != self.here || (starts && self.svc.focus()?.is_none()) {
            self.here = here;
            let had = self.svc.focus()?.map(|f| f.session.id);
            if let Some((_, id)) = &self.here {
                if had.map_or(starts, |had| had != *id) {
                    self.svc.focus_on(*id)?;
                }
            }
            self.app.read(&self.svc)?;
        }
        self.svc.look_away();
        Ok(())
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

    /// Takes the lock when no other pane of this server has it.
    fn take_lead(&mut self) {
        if self.lead.is_none() {
            let lock = tmux::dir().ok().and_then(|d| lock::try_exclusive(&d.join(tmux::lead_file())));
            self.lead = lock.map(|l| Lead { _lock: l, sync: None, splash: (None, Vec::new()), away: Watch::default() });
        }
    }

    fn lead(&mut self) -> Result<()> {
        let Some(lead) = &mut self.lead else { return Ok(()) };
        programs::close_ended(&self.svc, true)?;
        // @setup/update-auto
        if self.snapshot.shown && self.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.looked = Some(Instant::now());
            update::look(update::Why::Day);
        }
        // The dwa around this one has the clock. One that runs here, over ssh, stands still.
        if self.app.inner && tmux::over_ssh_inside() && lead.sync.is_none() {
            self.svc.away(self.svc.now())?;
            self.svc.look_away();
        }
        if self.snapshot.shown && !self.app.inner {
            let running = self.app.status().and_then(|st| st.focus.as_ref()?.running.as_ref());
            let paused = running.map(|r| r.paused.is_some());
            let now = self.svc.now();
            self.svc.look_away();
            // Only time that counts can stop; the breaks go on whether the person is there or not.
            let changed = match (lead.away.look(now, paused == Some(true)), paused) {
                (Some(away::Told::Away(since)), Some(false)) => self.svc.away(since)?,
                (Some(away::Told::Slept(since)), Some(false)) => self.svc.away(since)? && self.svc.resume().is_ok(),
                (Some(away::Told::Here | away::Told::Slept(_)), Some(true)) => self.svc.resume().is_ok(),
                _ => false,
            };
            if changed {
                self.app.read(&self.svc)?;
            }
            // A full circle starts a break, which has a screen.
            if self.app.status().is_some_and(|st| st.break_due && st.focus.as_ref().is_some_and(|f| f.running.is_some())) {
                self.svc.stop_unit(false)?;
                self.app.read(&self.svc)?;
                notify::alert("Time for a break", "A circle is full");
            }
            let brk = self.app.status().filter(|st| !view::sessions(st).is_empty()).and_then(|st| st.brk).map(|b| b.after.id);
            if brk != lead.splash.0 {
                lead.splash = (brk, Vec::new());
            }
            if brk.is_some() {
                for client in tmux::clients()? {
                    if !lead.splash.1.contains(&client) {
                        tmux::splash(&client)?;
                        lead.splash.1.push(client);
                    }
                }
            }
        }
        // @sidebar/sidebar-syncs
        if !self.snapshot.attached() {
            lead.sync = None;
        } else if lead.sync.is_none() {
            lead.sync = Live::start(&paths::location()?);
        }
        if let Some(said) = lead.sync.as_ref().and_then(Live::said) {
            self.app.say(said, false);
        }
        self.icons()
    }

    /// @sidebar/window-icon
    fn icons(&mut self) -> Result<()> {
        if self.app.status().is_none() {
            return Ok(());
        }
        for p in self.snapshot.panes.iter_mut().filter(|p| !p.sidebar) {
            let hidden = !self.snapshot.shown || p.mark.is_empty();
            let state: Option<AgentState> = if hidden { None } else { self.svc.agent(&p.mark)?.map(|a| a.state) };
            let icon = state.map(|s| format!("{} ", view::state_icon(Some(s)))).unwrap_or_default();
            if icon != p.icon {
                tmux::set_icon(&p.id, &icon);
                p.icon = icon;
            }
        }
        self.svc.look_away();
        Ok(())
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
