//! TUI state and key handling. All behaviour goes through the core `Service`.
//!
//! The home screen is a [`View`]. Each view has two menus:
//! - the main menu at the bottom: static options and modes, picked with letters;
//! - the floating menu at the top right: the view's variable options (domains, world controls,
//!   projects, tasks), picked with numbers or ↑↓ + Enter.

use super::input::Input;
use super::menu::{Menu, MenuItem, Nav};
use crate::{idle, notify, Svc};
use dwa_agent_claude::ClaudeCli;
use dwa_core::agent::{parse_answer, AgentBackend, AgentReply, AgentRequest, Answer, TicketKind};
use dwa_core::model::{Id, Project, Task, TaskStatus};
use dwa_core::service::{Candidate, Overview, SessionView};
use dwa_core::time::Ts;
use dwa_idle::sim::Outcome;
use dwa_idle::store::{Game, World};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime};

pub enum Purpose {
    Start { domain: String },
    Log,
    /// `label`: which session, e.g. `work · today 14:32`. `then_break`: the long break waits
    /// (paused) for this report and starts once it is done.
    Report { session_id: Id, label: String, then_break: bool },
    Suggest,
    /// A ticket about the app: first the title, then optional details. Tab cycles the kind.
    TicketTitle { kind: TicketKind },
    TicketBody { kind: TicketKind, title: String },
    /// Tab cycles the domain.
    NewProject { domain: String },
    RenameProject { slug: String },
    NewTask { project: String },
    RenameTask { id: Id },
}

impl Purpose {
    /// Editors whose text has no @mentions or #tags to complete.
    fn plain(&self) -> bool {
        !matches!(self, Purpose::Start { .. } | Purpose::Log | Purpose::Report { .. } | Purpose::Suggest)
    }
}

/// feature → bug → friction → feature.
pub fn next_kind(k: TicketKind) -> TicketKind {
    match k {
        TicketKind::Feature => TicketKind::Bug,
        TicketKind::Bug => TicketKind::Friction,
        TicketKind::Friction => TicketKind::Feature,
    }
}

pub struct Editor {
    pub purpose: Purpose,
    pub input: Input,
    pub candidates: Vec<Candidate>,
    pub sel: usize,
}

pub enum Item {
    User(String),
    Agent(AgentReply),
    Outcome { ok: bool, text: String },
    Info(String),
}

type AgentResult = dwa_core::Result<(String, AgentReply)>;

pub struct AgentView {
    pub report_id: Id,
    pub items: Vec<Item>,
    pub reply: Option<AgentReply>,
    pub input: Input,
    pub pending: Option<(mpsc::Receiver<AgentResult>, Instant)>,
    pub error: Option<String>,
    /// Lines scrolled up from the bottom of the transcript.
    pub scroll: u16,
    /// The long break starts when the conversation ends.
    pub then_break: bool,
}

/// What the home screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// `s`: pick a domain to start in, or the running session.
    Main,
    /// `g`: the idle world and its controls.
    World,
    /// `p`: projects.
    Projects,
    /// The tasks of a project.
    Tasks { project: Id },
}

/// Something that needs a `y` first.
pub enum Confirm {
    DeleteDomain(String),
    DeleteProject(String),
    DropTask(Id),
}

pub enum Mode {
    /// The home screen, showing `App::view`.
    Home,
    Help,
    Edit(Editor),
    Agent(AgentView),
    /// First run.
    Onboard(super::onboard::Onboard),
    Confirm { what: Confirm, message: String },
    /// A phase just ended: a full-screen card until any key is pressed.
    Splash,
    /// Sync says this machine must stop writing (another took over, or a conflict): a
    /// full-screen card until `q`.
    Stopped { title: String, text: String },
}

pub struct Flash {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct App {
    pub svc: Svc,
    backend: Arc<ClaudeCli>,
    pub ov: Option<Overview>,
    pub report_due: Option<SessionView>,
    /// The highlighted row of the start menu (a TODAY row: domain or project).
    pub selected: usize,
    pub view: View,
    /// The highlighted item of the other views' menus.
    pub list_sel: usize,
    pub mode: Mode,
    pub flash: Option<Flash>,
    /// Visual notification: highlight until this instant.
    pub alert_until: Option<Instant>,
    stop_armed: Option<Instant>,
    last_refresh: Option<Instant>,
    last_active: Option<Id>,
    pub quit: bool,
    /// The idle world (its own store).
    pub game: Option<Game>,
    pub world: Option<World>,
    /// The keeper at work in the background (its own process), shown on the status bar.
    pub keeper: Option<dwa_idle::store::KeeperStatus>,
    last_version: Option<i64>,
    /// Resource bar: the last value seen per indicator, and when each last changed (it blinks).
    gauge_values: HashMap<String, String>,
    pub gauge_changed: HashMap<String, Instant>,
    /// The world's entities as last seen (id → kind; None before the first look), and when
    /// each new or changed one appeared: it blinks like the boxes do.
    entity_kinds: Option<HashMap<u64, String>>,
    pub entity_lit: HashMap<u64, Instant>,
    /// The session whose report was already asked for, so it isn't asked again.
    report_asked: Option<Id>,
    /// The last overrun shown as a splash: (session, phase, planned secs). Extending a phase
    /// changes its planned time, so its next end gets a splash of its own.
    splashed: Option<(Id, usize, u32)>,
    /// Sync in the background (see `crate::sync`), when set up.
    pub sync: Option<crate::sync::Live>,
    /// The wall clock at the last tick: a jump means the computer slept.
    last_wall: SystemTime,
}

impl App {
    pub fn new(svc: Svc, game: Option<Game>) -> App {
        let backend = Arc::new(crate::cmd::backend(&svc));
        let mut app = App {
            svc,
            backend,
            ov: None,
            report_due: None,
            selected: 0,
            view: View::Main,
            list_sel: 0,
            mode: Mode::Home,
            flash: None,
            alert_until: None,
            stop_armed: None,
            last_refresh: None,
            last_active: None,
            quit: false,
            game,
            world: None,
            keeper: None,
            last_version: None,
            gauge_values: HashMap::new(),
            gauge_changed: HashMap::new(),
            entity_kinds: None,
            entity_lit: HashMap::new(),
            report_asked: None,
            splashed: None,
            sync: None,
            last_wall: SystemTime::now(),
        };
        app.refresh();
        if let Some(a) = app.ov.as_ref().and_then(|o| o.active.as_ref()) {
            app.select_domain(a.domain.id);
        }
        if app.ov.as_ref().is_some_and(|o| o.rows.is_empty()) {
            app.mode = Mode::Onboard(super::onboard::Onboard::new());
        }
        app
    }

    pub(super) fn info(&mut self, text: impl Into<String>) {
        self.flash = Some(Flash { text: text.into(), error: false, at: Instant::now() });
    }

    fn error(&mut self, text: impl std::fmt::Display) {
        self.flash = Some(Flash { text: text.to_string(), error: true, at: Instant::now() });
    }

    fn select_domain(&mut self, domain_id: Id) {
        if let Some(i) = self.ov.as_ref().and_then(|o| o.rows.iter().position(|r| r.domain.id == domain_id && r.project.is_none())) {
            self.selected = i;
        }
    }

    pub fn active(&self) -> Option<&SessionView> {
        self.ov.as_ref().and_then(|o| o.active.as_ref())
    }

    pub fn refresh(&mut self) {
        match self.svc.overview() {
            Ok(ov) => {
                let active = ov.active.as_ref().map(|v| v.session.id);
                self.selected = self.selected.min(ov.rows.len().saturating_sub(1));
                self.ov = Some(ov);
                self.report_due = self.svc.report_due().ok().flatten();
                // A session finished while we were watching: ask for the report (unless it was
                // asked for before the long break).
                if let (Some(prev), None) = (self.last_active, active) {
                    let due = self.report_due.as_ref().is_some_and(|v| v.session.id == prev);
                    if matches!(self.mode, Mode::Home) && due && self.report_asked != Some(prev) {
                        self.open_report(prev, false);
                    }
                }
                self.last_active = active;
                self.update_splash();
            }
            Err(e) => self.error(e),
        }
        self.refresh_world();
        self.last_refresh = Some(Instant::now());
    }

    /// Shows the splash when a phase reaches its end (only over the home screen, so it never
    /// interrupts typing; an editor open at that moment gets it when it closes), and drops it
    /// once the phase is no longer over, e.g. after `n` in another pane.
    fn update_splash(&mut self) {
        let overrun = self.active().and_then(|v| {
            let p = v.state.current()?;
            (v.state.status == dwa_core::timer::Status::Overrun).then_some((v.session.id, v.state.phase, p.planned))
        });
        match (&self.mode, overrun) {
            (Mode::Splash, None) => self.mode = Mode::Home,
            (Mode::Home, Some(key)) if self.splashed != Some(key) => {
                self.splashed = Some(key);
                self.mode = Mode::Splash;
            }
            _ => {}
        }
    }

    fn refresh_world(&mut self) {
        let Some(game) = &self.game else { return };
        self.world = idle::world(&self.svc, game).ok().flatten();
        let now = self.svc.now();
        let keeper = game.keeper_status(now).ok().flatten();
        let finished = self.keeper.is_some() && keeper.is_none();
        let died = finished && game.keeper_died(now).unwrap_or(false);
        let failed = if finished { game.setting("keeper_error").ok().flatten() } else { None };
        self.keeper = keeper;
        let v = self.world.as_ref().map(|w| (w.version.id, w.version.author.clone(), w.version.note.clone()));
        let mut installed = false;
        if let Some((id, author, note)) = v {
            // The keeper (a background process) installed a new version.
            if self.last_version.is_some_and(|last| last < id) && author == "keeper" {
                self.info(format!("world: {note}"));
                installed = true;
            }
            self.last_version = Some(id);
        }
        if finished && !installed {
            if died {
                self.error("the keeper stopped without finishing (g: try again; `dwa where` shows its log)");
            } else if let Some(err) = failed {
                self.error(format!("keeper: {err}"));
            }
        }
        let gauges = self.world.as_ref().map(|w| dwa_idle::render::indicators(w.spec(), &w.state)).unwrap_or_default();
        for g in gauges {
            // The first sighting is not a change.
            if self.gauge_values.insert(g.label.clone(), g.value.clone()).is_some_and(|old| old != g.value) {
                self.gauge_changed.insert(g.label, Instant::now());
            }
        }
        // New entities, and ones that changed kind (an egg hatching), blink for a moment.
        if let Some(w) = &self.world {
            let now: HashMap<u64, String> = w.state.entities.iter().map(|e| (e.id, e.kind.clone())).collect();
            if let Some(before) = &self.entity_kinds {
                for (id, kind) in &now {
                    if before.get(id) != Some(kind) {
                        self.entity_lit.insert(*id, Instant::now());
                    }
                }
            }
            self.entity_kinds = Some(now);
        }
        self.entity_lit.retain(|_, t| t.elapsed() < Duration::from_secs(3));
    }

    /// After the report loop: let the keeper tend the world in the background, and start the
    /// long break that waited for the report.
    fn after_report(&mut self, then_break: bool) {
        let msg = self.game.as_ref().and_then(|g| idle::tend_after_report_with(g, &self.svc));
        let mut text = match msg {
            Some(m) => format!("report saved · {m}"),
            None => "report saved".to_string(),
        };
        if then_break && self.start_break() {
            text.push_str(" · enjoy the long break");
        }
        self.info(text);
        self.refresh();
    }

    /// Resumes the long break paused for the report. True if it started.
    fn start_break(&mut self) -> bool {
        let waiting = self.active().is_some_and(|v| {
            v.state.status == dwa_core::timer::Status::Paused && v.state.current().is_some_and(|p| p.kind == dwa_core::model::PhaseKind::LongBreak)
        });
        waiting && self.svc.resume().is_ok()
    }

    /// Whether sync lets this tick write: not while it checks the remote after a wake-up, and
    /// never again once another machine took over (that shows the stop card).
    fn sync_allows(&mut self) -> bool {
        use crate::sync::State;
        let Some(live) = &self.sync else { return true };
        let wall = SystemTime::now();
        if wall.duration_since(self.last_wall).is_ok_and(|d| d > crate::sync::WAKE_JUMP) {
            live.woke();
        }
        self.last_wall = wall;
        let stop = match live.state() {
            State::Ok | State::Trouble(_) => return true,
            State::Checking => return false,
            State::TakenOver { machine, at } => (
                "TAKEN OVER".to_string(),
                format!(
                    "dwa is open on {machine} now (since {}). Nothing here syncs any more: \
                     quit, and carry on there.",
                    crate::sync::when(at)
                ),
            ),
            State::Conflict(text) => ("SYNC CONFLICT".to_string(), text),
        };
        self.mode = Mode::Stopped { title: stop.0, text: stop.1 };
        false
    }

    /// Called every loop iteration.
    pub fn tick(&mut self) {
        if matches!(self.mode, Mode::Stopped { .. }) || !self.sync_allows() {
            return;
        }
        match self.svc.tick() {
            Ok(Some(n)) => {
                notify::perform(&n);
                self.alert_until = Some(Instant::now() + Duration::from_secs(4));
                self.refresh();
            }
            Ok(None) => {}
            Err(e) => self.error(e),
        }
        if self.last_refresh.is_none_or(|t| t.elapsed() >= Duration::from_millis(1000)) {
            self.refresh();
        }
        if self.flash.as_ref().is_some_and(|f| f.at.elapsed() > Duration::from_secs(5)) {
            self.flash = None;
        }
        if self.stop_armed.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            self.stop_armed = None;
        }
        self.poll_agent();
    }

    fn poll_agent(&mut self) {
        let Mode::Agent(view) = &mut self.mode else { return };
        let Some((rx, _)) = &view.pending else { return };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(dwa_core::Error::Agent("the agent stopped unexpectedly".into())),
        };
        view.pending = None;
        match res.and_then(|(conv, reply)| self.svc.record_agent_reply(view.report_id, &conv, &reply).map(|t| (reply, t))) {
            Ok((reply, _new_tags)) => {
                view.items.push(Item::Agent(reply.clone()));
                view.reply = Some(reply);
                view.scroll = 0;
                view.error = None;
            }
            Err(e) => view.error = Some(e.to_string()),
        }
    }

    fn spawn_agent(view: &mut AgentView, backend: Arc<ClaudeCli>, req: AgentRequest) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend.turn(&req));
        });
        view.pending = Some((rx, Instant::now()));
        view.error = None;
    }

    /// `today 14:32`, `yesterday 09:10`, or `2026-11-02 18:00`.
    pub fn when(&self, ts: Ts) -> String {
        let now = self.svc.now();
        let day = self.svc.day_key(ts);
        let label = if day == self.svc.day_key(now) {
            "today".to_string()
        } else if day == self.svc.day_key(now - 86_400) {
            "yesterday".to_string()
        } else {
            day
        };
        format!("{label} {}", self.svc.fmt_time(ts))
    }

    /// Which session a report is about: `work · @dwa · today 14:32`.
    pub fn session_label(&self, v: &SessionView) -> String {
        let mut s = v.domain.name.clone();
        if let Some(p) = &v.project {
            s.push_str(&format!(" · @{}", p.slug));
        }
        let at = v.state.ended_at.or(v.state.started_at).unwrap_or(v.session.created_at);
        format!("{s} · {}", self.when(at))
    }

    fn open_report(&mut self, session_id: Id, then_break: bool) {
        let label = self.svc.session(session_id).map(|v| self.session_label(&v)).unwrap_or_default();
        self.report_asked = Some(session_id);
        self.open_editor(Purpose::Report { session_id, label, then_break });
    }

    fn open_agent(&mut self, report_id: Id, then_break: bool) {
        let mut view = AgentView {
            report_id,
            items: vec![],
            reply: None,
            input: Input::default(),
            pending: None,
            error: None,
            scroll: 0,
            then_break,
        };
        match self.svc.agent_request(report_id, None) {
            Ok(req) => Self::spawn_agent(&mut view, self.backend.clone(), req),
            Err(e) => view.error = Some(e.to_string()),
        }
        self.mode = Mode::Agent(view);
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT) {
            self.quit = true;
            return;
        }
        if matches!(self.mode, Mode::Stopped { .. }) {
            self.quit |= k.code == KeyCode::Char('q');
            return;
        }
        if self.sync.as_ref().is_some_and(|l| l.state() == crate::sync::State::Checking) {
            self.info("checking whether another machine took over…");
            return;
        }
        match std::mem::replace(&mut self.mode, Mode::Home) {
            Mode::Home => self.home_key(k),
            Mode::Help | Mode::Stopped { .. } => {}
            // `n` acknowledges the end and starts the next phase; any other key just goes back.
            Mode::Splash => {
                if k.code == KeyCode::Char('n') {
                    self.move_on(false);
                }
            }
            Mode::Edit(ed) => self.edit_key(ed, k),
            Mode::Agent(view) => self.agent_key(view, k),
            Mode::Onboard(ob) => self.onboard_key(ob, k),
            Mode::Confirm { what, .. } => {
                if k.code == KeyCode::Char('y') {
                    self.confirmed(what);
                    self.refresh();
                } else {
                    self.info("nothing changed");
                }
            }
        }
    }

    fn confirmed(&mut self, what: Confirm) {
        let r = match what {
            Confirm::DeleteDomain(name) => self.svc.delete_domain(&name).map(|d| format!("deleted {}", d.name)),
            Confirm::DeleteProject(slug) => self.svc.delete_project(&slug).map(|p| format!("deleted @{}", p.slug)),
            Confirm::DropTask(id) => self.svc.set_task_status(id, TaskStatus::Dropped).map(|t| format!("deleted {}", t.title)),
        };
        match r {
            Ok(m) => self.info(m),
            Err(e) => self.error(e),
        }
    }

    fn selected_domain(&self) -> Option<(String, bool)> {
        let row = self.ov.as_ref()?.rows.get(self.selected)?;
        Some((row.domain.name.clone(), row.project.is_none()))
    }

    fn act(&mut self, r: dwa_core::Result<SessionView>, ok: impl FnOnce(&SessionView) -> String) {
        match r {
            Ok(v) => {
                let m = ok(&v);
                self.info(m);
            }
            Err(e) => self.error(e),
        }
        self.refresh();
    }

    /// Ends the current phase (`early`: counting a focus unit with the time spent) and starts
    /// the next one. After the last focus unit the long break waits, paused, for the report.
    fn move_on(&mut self, early: bool) {
        let before = self.active().map(|v| (v.session.id, v.report_before_break()));
        let r = if early { self.svc.end_early() } else { self.svc.advance() };
        let report_first = match (&r, before) {
            (Ok(_), Some((id, true))) => self.svc.report_for_session(id).ok().flatten().is_none().then_some(id),
            _ => None,
        };
        if let Some(id) = report_first {
            let _ = self.svc.pause();
            self.refresh();
            self.open_report(id, true);
            return;
        }
        self.act(r, |v| match v.state.current() {
            Some(p) => format!("{} started", p.kind.label().to_lowercase()),
            None => "session complete".into(),
        });
    }

    fn go(&mut self, view: View) {
        if view != self.view {
            self.list_sel = 0;
        }
        self.view = view;
    }

    fn open_editor(&mut self, purpose: Purpose) {
        self.open_editor_with(purpose, String::new());
    }

    fn open_editor_with(&mut self, purpose: Purpose, text: String) {
        let input = Input { cursor: text.len(), text };
        self.mode = Mode::Edit(Editor { purpose, input, candidates: vec![], sel: 0 });
    }

    // ------------------------------------------------------------ floating menu

    fn projects(&self) -> Vec<Project> {
        self.svc.projects().unwrap_or_default()
    }

    fn project(&self, id: Id) -> Option<Project> {
        self.projects().into_iter().find(|p| p.id == id)
    }

    /// Open tasks first (doing, then todo), then done ones. Dropped and split tasks are hidden.
    fn tasks(&self, project: &Project) -> Vec<Task> {
        let mut ts: Vec<Task> = self
            .svc
            .tasks(Some(&project.slug))
            .unwrap_or_default()
            .into_iter()
            .filter(|t| matches!(t.status, TaskStatus::Todo | TaskStatus::Doing | TaskStatus::Done))
            .collect();
        let rank = |t: &Task| match t.status {
            TaskStatus::Doing => 0,
            TaskStatus::Todo => 1,
            _ => 2,
        };
        ts.sort_by_key(|t| (rank(t), t.created_at));
        ts
    }

    /// The current view's variable options; None when the view has none (a running session).
    pub fn menu(&self) -> Option<Menu> {
        match self.view {
            View::Main => {
                if let Some(v) = self.active() {
                    return Self::paused_menu(v);
                }
                let rows = self.ov.as_ref().map(|o| o.rows.as_slice()).unwrap_or_default();
                let items = rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let label = match &r.project {
                            Some(p) => format!("@{}", p.slug),
                            None => r.domain.name.clone(),
                        };
                        MenuItem { below: Some(super::ui::progress_line(&r.today)), ..MenuItem::new(i, label) }
                    })
                    .collect();
                let mut m = Menu::new("start in", items, self.selected);
                m.empty = "no domains: dwa domain add work".into();
                m.note = rows.get(m.sel).map(|r| r.today.nudge.clone()).unwrap_or_default();
                Some(m)
            }
            View::World => {
                self.game.as_ref()?;
                let Some(world) = &self.world else {
                    let mut items: Vec<MenuItem> = dwa_idle::seeds::SEEDS
                        .iter()
                        .enumerate()
                        .map(|(i, s)| MenuItem::new(i, s.name).detail("keeper"))
                        .collect();
                    items.push(MenuItem { key: Some('0'), ..MenuItem::new(9, "aquarium").detail("offline") });
                    return Some(Menu::new("grow a world", items, self.list_sel));
                };
                let mut items: Vec<MenuItem> = dwa_idle::render::legend(world.spec(), &world.state, self.svc.now())
                    .into_iter()
                    .enumerate()
                    .map(|(i, (_, label, ok))| MenuItem { dim: !ok, ..MenuItem::new(i, label) })
                    .collect();
                let n = items.len();
                items.push(MenuItem { dim: self.keeper.is_some(), ..MenuItem::new(n, "tend now").detail("keeper") });
                items.push(MenuItem::new(n + 1, "suggest something…").detail("keeper"));
                Some(Menu::new("controls", items, self.list_sel))
            }
            View::Projects => {
                let domains: std::collections::HashMap<Id, String> =
                    self.svc.domains().unwrap_or_default().into_iter().map(|d| (d.id, d.name)).collect();
                let items = self
                    .projects()
                    .iter()
                    .enumerate()
                    .map(|(i, p)| MenuItem::new(i, format!("@{}", p.slug)).detail(domains.get(&p.domain_id).cloned().unwrap_or_default()))
                    .collect();
                let mut m = Menu::new("projects", items, self.list_sel);
                m.empty = "no projects yet · n adds one".into();
                Some(m)
            }
            View::Tasks { project } => {
                let p = self.project(project)?;
                let items = self
                    .tasks(&p)
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let (detail, dim) = match t.status {
                            TaskStatus::Doing => ("doing", false),
                            TaskStatus::Done => ("done ✓", true),
                            _ => ("", false),
                        };
                        MenuItem { dim, ..MenuItem::new(i, t.title.clone()).detail(detail) }
                    })
                    .collect();
                let mut m = Menu::new(format!("@{} tasks", p.slug), items, self.list_sel);
                m.empty = "no tasks yet · n adds one".into();
                Some(m)
            }
        }
    }

    /// While a session is paused: resume it, end the phase early, or end the session.
    fn paused_menu(v: &SessionView) -> Option<Menu> {
        use dwa_core::model::PhaseKind;
        if v.state.status != dwa_core::timer::Status::Paused {
            return None;
        }
        let p = v.state.current()?;
        let end = match p.kind {
            PhaseKind::Focus => MenuItem::new(1, "end it now").detail(format!("keeps {}", dwa_core::time::fmt_clock(p.active))),
            _ => MenuItem::new(1, "end the break now"),
        };
        let items = vec![MenuItem::new(0, "resume"), end, MenuItem::new(2, "end the session").detail("stop")];
        let mut m = Menu::new("paused", items, 0);
        if p.kind == PhaseKind::Focus {
            m.note = "Ending early keeps the time spent; n skips without counting it.".into();
        }
        Some(m)
    }

    fn set_sel(&mut self, i: usize) {
        match self.view {
            View::Main => self.selected = i,
            _ => self.list_sel = i,
        }
    }

    /// The floating menu's item `i` was picked.
    fn pick(&mut self, menu: &Menu, i: usize) {
        match self.view {
            View::Main if self.active().is_some() => match i {
                0 => {
                    let r = self.svc.resume();
                    self.act(r, |_| "resumed".into());
                }
                1 => self.move_on(true),
                _ => {
                    let r = self.svc.stop();
                    self.act(r, |_| "session ended".into());
                }
            },
            View::Main => self.start_row(i),
            View::World => match &self.world {
                None => {
                    if let Some(c) = menu.items.get(i).and_then(|it| it.key) {
                        self.grow(c);
                    }
                }
                Some(_) if i + 1 == menu.items.len() => self.open_editor(Purpose::Suggest),
                Some(_) if i + 2 == menu.items.len() => {
                    let Some(game) = &self.game else { return };
                    match idle::tend_now(game, &self.svc, &dwa_idle::tend::TendReason::Manual) {
                        Ok(m) => {
                            self.keeper = game.keeper_status(self.svc.now()).ok().flatten();
                            self.info(m);
                        }
                        Err(e) => self.error(e),
                    }
                }
                Some(world) => {
                    let Some((key, ..)) = dwa_idle::render::legend(world.spec(), &world.state, self.svc.now()).into_iter().nth(i) else {
                        return;
                    };
                    let Some(game) = &self.game else { return };
                    match game.press(&key, &idle::world_activity(&self.svc, game), self.svc.now()) {
                        Ok(Outcome::Done(label)) => self.info(label),
                        Ok(Outcome::Denied(m)) => self.error(m),
                        Err(e) => self.error(e),
                    }
                    self.refresh_world();
                }
            },
            View::Projects => {
                if let Some(p) = self.projects().get(i) {
                    self.go(View::Tasks { project: p.id });
                }
            }
            View::Tasks { project } => {
                let Some(p) = self.project(project) else { return };
                let Some(t) = self.tasks(&p).into_iter().nth(i) else { return };
                if self.active().is_some() {
                    self.error("a session is running (s: back to it)");
                    return;
                }
                let domain = self.svc.domain_name(p.domain_id).unwrap_or_default();
                self.open_editor_with(Purpose::Start { domain }, format!("@{}/{} ", p.slug, t.slug));
            }
        }
    }

    /// The goal editor for a start-menu row; a project row starts with `@project `.
    fn start_row(&mut self, i: usize) {
        let Some(row) = self.ov.as_ref().and_then(|o| o.rows.get(i)) else { return };
        let domain = row.domain.name.clone();
        let text = row.project.as_ref().map(|p| format!("@{} ", p.slug)).unwrap_or_default();
        self.selected = i;
        self.open_editor_with(Purpose::Start { domain }, text);
    }

    /// `0`: the built-in aquarium; `1`-`5`: ask the keeper for a seed.
    fn grow(&mut self, c: char) {
        let now = self.svc.now();
        let Some(game) = &self.game else { return };
        if c == '0' {
            match game.genesis(dwa_idle::seeds::aquarium(), "app", "the built-in aquarium", now) {
                Ok(_) => self.info("the built-in aquarium is ready"),
                Err(e) => self.error(e),
            }
        } else if let Some(seed) = c.to_digit(10).and_then(|d| dwa_idle::seeds::SEEDS.get((d as usize).wrapping_sub(1))) {
            let task = format!("building {}", idle::article(seed.name));
            match idle::spawn_keeper(game, now, &["idle", "new", seed.name, "--quiet"], &task) {
                Ok(()) => {
                    self.keeper = game.keeper_status(now).ok().flatten();
                    self.info("it can take several minutes: the status bar shows how far it is");
                }
                Err(e) => self.error(e),
            }
        }
        self.list_sel = 0;
        self.refresh_world();
    }

    // ------------------------------------------------------------ main menu

    fn home_key(&mut self, k: KeyEvent) {
        if let Some(menu) = self.menu() {
            match menu.nav(k) {
                Nav::Select(i) => {
                    self.set_sel(i);
                    return;
                }
                Nav::Pick(i) => {
                    self.set_sel(i);
                    self.pick(&menu, i);
                    return;
                }
                Nav::Pass => {}
            }
        }
        let handled = match self.view {
            View::Main => self.main_key(k),
            View::Projects => self.projects_key(k),
            View::Tasks { project } => self.tasks_key(k, project),
            View::World => false,
        };
        if handled {
            return;
        }
        match k.code {
            KeyCode::Char('s') => self.go(View::Main),
            KeyCode::Char('g') if self.game.is_some() => self.go(View::World),
            KeyCode::Char('p') => self.go(View::Projects),
            KeyCode::Char('t') => {
                if self.svc.ticket_board().is_ok() {
                    self.open_editor(Purpose::TicketTitle { kind: TicketKind::Feature });
                } else {
                    self.error("no ticket board connected (see `dwa where`)");
                }
            }
            KeyCode::Char('z') => {
                let quiet = self.ov.as_ref().is_some_and(|o| o.quiet_until.is_some());
                match self.svc.set_quiet(if quiet { None } else { Some(3600) }) {
                    Ok(Some(t)) => self.info(format!("quiet until {}: no bells or popups", self.svc.fmt_time(t))),
                    Ok(None) => self.info("quiet mode off"),
                    Err(e) => self.error(e),
                }
                self.refresh();
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => match self.view {
                View::Tasks { .. } => self.go(View::Projects),
                _ => self.go(View::Main),
            },
            _ => {}
        }
    }

    /// Start: `r` report, `+` `-` target, `D` delete the domain. Session: `␣` `n` `x` `e` `l`.
    fn main_key(&mut self, k: KeyEvent) -> bool {
        if self.active().is_none() {
            match k.code {
                KeyCode::Char('r') => match self.report_due.as_ref().map(|v| v.session.id).map(Ok).or_else(|| {
                    self.svc.latest().transpose().map(|r| r.map(|v| v.session.id))
                }) {
                    Some(Ok(id)) => self.open_report(id, false),
                    Some(Err(e)) => self.error(e),
                    None => self.error("no session to report on yet"),
                },
                KeyCode::Char('l') if self.report_due.is_some() => self.open_editor(Purpose::Log),
                KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Char('-') => {
                    let delta = if k.code == KeyCode::Char('-') { -1 } else { 1 };
                    match self.selected_domain() {
                        Some((d, true)) => match self.svc.adjust_goal(&d, delta) {
                            Ok(t) => self.info(format!("{d}: today's target {} FS", dwa_core::model::fmt_fs(t.target_fu.unwrap_or(0)))),
                            Err(e) => self.error(e),
                        },
                        Some((_, false)) => self.error("project targets are set with `dwa project set`"),
                        None => {}
                    }
                    self.refresh();
                }
                KeyCode::Char('D') => match self.selected_domain() {
                    Some((name, true)) => match self.svc.domain_usage(&name) {
                        Ok((d, u)) => {
                            let message = format!(
                                "Delete {} with {} session(s), {} report(s), {} project(s), {} task(s)? This can't be undone. y deletes, any other key keeps it.",
                                d.name, u.sessions, u.reports, u.projects, u.tasks
                            );
                            self.mode = Mode::Confirm { what: Confirm::DeleteDomain(d.name), message };
                        }
                        Err(e) => self.error(e),
                    },
                    Some((_, false)) => self.error("select a domain to delete it"),
                    None => {}
                },
                _ => return false,
            }
            return true;
        }
        match k.code {
            KeyCode::Char(' ') => {
                let r = self.svc.toggle_pause();
                self.act(r, |v| if v.state.status == dwa_core::timer::Status::Paused { "paused".into() } else { "resumed".into() });
            }
            KeyCode::Char('n') => self.move_on(false),
            // The report is due (the focus units are done): write it now.
            KeyCode::Char('r') if self.report_due.as_ref().is_some_and(|d| d.state.is_active()) => {
                let id = self.report_due.as_ref().map(|d| d.session.id).unwrap_or_default();
                let waiting = self.active().is_some_and(|v| {
                    v.state.status == dwa_core::timer::Status::Paused && v.state.current().is_some_and(|p| p.kind == dwa_core::model::PhaseKind::LongBreak)
                });
                self.open_report(id, waiting);
            }
            KeyCode::Char('x') => {
                if self.stop_armed.take().is_some() {
                    let r = self.svc.stop();
                    self.act(r, |_| "stopped".into());
                } else {
                    self.stop_armed = Some(Instant::now());
                    self.info("press x again to stop the session");
                }
            }
            KeyCode::Char('e') => {
                let r = self.svc.extend(5 * 60);
                self.act(r, |_| "+5 minutes".into());
            }
            KeyCode::Char('l') => self.open_editor(Purpose::Log),
            _ => return false,
        }
        true
    }

    /// `n` new, `d` delete, `r` rename, `t` tasks.
    fn projects_key(&mut self, k: KeyEvent) -> bool {
        let selected = self.projects().into_iter().nth(self.list_sel);
        match (k.code, selected) {
            (KeyCode::Char('n'), _) => {
                let domain = self.selected_domain().map(|(d, _)| d).or_else(|| self.svc.domains().ok()?.into_iter().next().map(|d| d.name));
                match domain {
                    Some(domain) => self.open_editor(Purpose::NewProject { domain }),
                    None => self.error("add a domain first: dwa domain add work"),
                }
            }
            (KeyCode::Char('d'), Some(p)) => {
                let message = format!(
                    "Delete @{}? It leaves every list; its sessions and reports stay in your history. y deletes, any other key keeps it.",
                    p.slug
                );
                self.mode = Mode::Confirm { what: Confirm::DeleteProject(p.slug), message };
            }
            (KeyCode::Char('r'), Some(p)) => {
                let text = p.slug.clone();
                self.open_editor_with(Purpose::RenameProject { slug: p.slug }, text);
            }
            (KeyCode::Char('t'), Some(p)) => self.go(View::Tasks { project: p.id }),
            (KeyCode::Char('d' | 'r' | 't'), None) => self.error("no project selected (n adds one)"),
            _ => return false,
        }
        true
    }

    /// `n` new, `d` delete, `r` rename, `c` done / not done.
    fn tasks_key(&mut self, k: KeyEvent, project: Id) -> bool {
        let Some(p) = self.project(project) else {
            self.go(View::Projects);
            return false;
        };
        let selected = self.tasks(&p).into_iter().nth(self.list_sel);
        match (k.code, selected) {
            (KeyCode::Char('n'), _) => self.open_editor(Purpose::NewTask { project: p.slug }),
            (KeyCode::Char('d'), Some(t)) => {
                let message = format!("Delete \"{}\"? y deletes, any other key keeps it.", t.title);
                self.mode = Mode::Confirm { what: Confirm::DropTask(t.id), message };
            }
            (KeyCode::Char('r'), Some(t)) => self.open_editor_with(Purpose::RenameTask { id: t.id }, t.title),
            (KeyCode::Char('c'), Some(t)) => {
                let status = if t.status == TaskStatus::Done { TaskStatus::Todo } else { TaskStatus::Done };
                match self.svc.set_task_status(t.id, status) {
                    Ok(t) if t.status == TaskStatus::Done => self.info(format!("done: {}", t.title)),
                    Ok(t) => self.info(format!("open again: {}", t.title)),
                    Err(e) => self.error(e),
                }
            }
            (KeyCode::Char('d' | 'r' | 'c'), None) => self.error("no task selected (n adds one)"),
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------ editors

    fn update_candidates(&self, ed: &mut Editor) {
        if ed.purpose.plain() {
            return;
        }
        ed.candidates = self.svc.complete(&ed.input.text, ed.input.cursor).unwrap_or_default();
        ed.sel = ed.sel.min(ed.candidates.len().saturating_sub(1));
    }

    fn edit_key(&mut self, mut ed: Editor, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                if !ed.candidates.is_empty() {
                    ed.candidates.clear();
                    self.mode = Mode::Edit(ed);
                } else if matches!(ed.purpose, Purpose::Report { then_break: true, .. }) {
                    self.info("the long break waits for your report (r) · ␣ starts it anyway");
                }
                return;
            }
            KeyCode::Tab if !ed.candidates.is_empty() => {
                let c = ed.candidates[ed.sel].clone();
                if let Some(p) = dwa_core::focusmd::partial_at(&ed.input.text, ed.input.cursor) {
                    ed.input.replace_before_cursor(p.start, &c.replacement, c.continues);
                }
                ed.candidates.clear();
                ed.sel = 0;
            }
            KeyCode::Tab | KeyCode::BackTab if ed.candidates.is_empty() => match &mut ed.purpose {
                Purpose::TicketTitle { kind } | Purpose::TicketBody { kind, .. } => *kind = next_kind(*kind),
                Purpose::NewProject { domain } => {
                    let names: Vec<String> = self.svc.domains().unwrap_or_default().into_iter().map(|d| d.name).collect();
                    let i = names.iter().position(|n| n == domain).map_or(0, |i| (i + 1) % names.len().max(1));
                    if let Some(n) = names.get(i) {
                        *domain = n.clone();
                    }
                }
                _ => {}
            },
            KeyCode::Up if !ed.candidates.is_empty() => ed.sel = ed.sel.saturating_sub(1),
            KeyCode::Down if !ed.candidates.is_empty() => ed.sel = (ed.sel + 1).min(ed.candidates.len() - 1),
            KeyCode::Enter => {
                self.submit(ed);
                return;
            }
            _ => {
                if ed.input.handle(k) {
                    ed.sel = 0;
                    self.update_candidates(&mut ed);
                } else if matches!(k.code, KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End) {
                    self.update_candidates(&mut ed);
                }
            }
        }
        self.mode = Mode::Edit(ed);
    }

    fn submit(&mut self, mut ed: Editor) {
        let text = ed.input.take();
        match ed.purpose {
            Purpose::Start { domain } => {
                let r = self.svc.start(Some(&domain), &text);
                self.act(r, |v| format!("{} · {}", v.domain.name, v.session.plan.describe()));
                if let Some(id) = self.active().map(|a| a.domain.id) {
                    self.select_domain(id);
                    self.go(View::Main);
                }
            }
            Purpose::Log => {
                if text.trim().is_empty() {
                    return;
                }
                match self.svc.log(&text) {
                    Ok(_) => self.info("logged"),
                    Err(e) => self.error(e),
                }
            }
            Purpose::Report { session_id, then_break, .. } => {
                // Nothing to say: the long break starts all the same.
                if then_break && text.trim().is_empty() {
                    if self.start_break() {
                        self.info("long break started (no report)");
                    }
                    self.refresh();
                    return;
                }
                let (text, saved) = match &self.game {
                    Some(g) => idle::save_suggestions(g, &self.svc, &text),
                    None => (text, 0),
                };
                match self.svc.write_report(Some(session_id), &text) {
                    Ok(r) => {
                        self.refresh();
                        if self.svc.agent_enabled() {
                            self.open_agent(r.id, then_break);
                        } else {
                            self.after_report(then_break);
                        }
                        if saved > 0 {
                            self.info(format!("{saved} suggestion(s) saved for the keeper"));
                        }
                    }
                    Err(e) => self.error(e),
                }
            }
            Purpose::Suggest => {
                if text.trim().is_empty() {
                    return;
                }
                let r = self.game.as_ref().map(|g| g.suggest(&text, self.svc.now()));
                match r {
                    Some(Ok(_)) => self.info("saved: the keeper sees it next time"),
                    Some(Err(e)) => self.error(e),
                    None => {}
                }
            }
            Purpose::TicketTitle { kind } => {
                let title = text.trim().to_string();
                if title.is_empty() {
                    return;
                }
                self.open_editor(Purpose::TicketBody { kind, title });
            }
            Purpose::TicketBody { kind, title } => match self.svc.raise_ticket(kind, &title, &text, dwa_tickets::Source::User, None) {
                Ok((t, true)) => self.info(format!("ticket {} raised: {}", t.id, t.title)),
                Ok((t, false)) => self.info(format!("ticket {} already open: voted ({} votes)", t.id, t.votes)),
                Err(e) => self.error(e),
            },
            Purpose::NewProject { domain } => {
                if text.trim().is_empty() {
                    return;
                }
                match self.svc.add_project(&domain, &text, None, None) {
                    Ok(p) => {
                        self.info(format!("@{} added to {domain}", p.slug));
                        if let Some(i) = self.projects().iter().position(|x| x.id == p.id) {
                            self.list_sel = i;
                        }
                    }
                    Err(e) => self.error(e),
                }
            }
            Purpose::RenameProject { slug } => match self.svc.rename_project(&slug, &text) {
                Ok(p) => self.info(format!("@{slug} is now @{}", p.slug)),
                Err(e) => self.error(e),
            },
            Purpose::NewTask { project } => {
                if text.trim().is_empty() {
                    return;
                }
                match self.svc.add_task(&project, &text) {
                    Ok(t) => self.info(format!("added @{project}/{}", t.slug)),
                    Err(e) => self.error(e),
                }
            }
            Purpose::RenameTask { id } => match self.svc.rename_task(id, &text) {
                Ok(t) => self.info(format!("renamed: {}", t.title)),
                Err(e) => self.error(e),
            },
        }
        self.refresh();
    }

    fn agent_key(&mut self, mut view: AgentView, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                self.after_report(view.then_break);
                return;
            }
            KeyCode::PageUp => view.scroll = view.scroll.saturating_add(5),
            KeyCode::PageDown => view.scroll = view.scroll.saturating_sub(5),
            KeyCode::Enter => {
                if view.pending.is_some() {
                    self.mode = Mode::Agent(view);
                    return;
                }
                let n = view.reply.as_ref().map_or(0, |r| r.decisions.len());
                let text = view.input.take();
                match parse_answer(&text, n) {
                    Answer::Done => {
                        self.after_report(view.then_break);
                        return;
                    }
                    Answer::Invalid(e) => view.error = Some(e),
                    Answer::Select(sel) => {
                        let reply = view.reply.clone().unwrap_or_default();
                        match self.svc.apply_decisions(view.report_id, &reply, &sel) {
                            Ok(outcomes) => {
                                for o in outcomes {
                                    let (ok, text) = match o.result {
                                        Ok(m) if o.performed => (true, m),
                                        Ok(_) => (true, o.text),
                                        Err(e) => (false, e),
                                    };
                                    view.items.push(Item::Outcome { ok, text });
                                }
                                view.items.push(Item::Info("Enter to finish, or keep talking".into()));
                                view.error = None;
                            }
                            Err(e) => view.error = Some(e.to_string()),
                        }
                        view.scroll = 0;
                    }
                    Answer::Chat(msg) => match self.svc.agent_request(view.report_id, Some(&msg)) {
                        Ok(req) => {
                            view.items.push(Item::User(msg));
                            view.scroll = 0;
                            Self::spawn_agent(&mut view, self.backend.clone(), req);
                        }
                        Err(e) => view.error = Some(e.to_string()),
                    },
                }
            }
            _ => {
                view.input.handle(k);
            }
        }
        self.mode = Mode::Agent(view);
    }
}
