//! TUI state and key handling. All behaviour goes through the core `Service`.

use super::input::Input;
use crate::{idle, notify, Svc};
use dwa_idle::sim::Outcome;
use dwa_idle::store::{Game, World};
use dwa_agent_claude::ClaudeCli;
use dwa_core::agent::{parse_answer, AgentBackend, AgentReply, AgentRequest, Answer};
use dwa_core::model::Id;
use dwa_core::service::{Candidate, Overview, SessionView};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub enum Purpose {
    Start { domain: String },
    Log,
    Report { session_id: Id },
    Suggest,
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
}

pub enum Mode {
    Home,
    Help,
    Edit(Editor),
    Agent(AgentView),
    /// First run.
    Onboard(super::onboard::Onboard),
    /// Asks before deleting a domain.
    ConfirmDelete { domain: String, message: String },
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
    pub selected: usize,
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
    /// `g`: keys go to the world's controls.
    pub world_mode: bool,
    pub keeper_busy: bool,
    last_version: Option<i64>,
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
            mode: Mode::Home,
            flash: None,
            alert_until: None,
            stop_armed: None,
            last_refresh: None,
            last_active: None,
            quit: false,
            game,
            world: None,
            world_mode: false,
            keeper_busy: false,
            last_version: None,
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
        if let Some(i) = self.ov.as_ref().and_then(|o| o.rows.iter().position(|r| r.domain.id == domain_id)) {
            self.selected = i;
        }
    }

    pub fn refresh(&mut self) {
        match self.svc.overview() {
            Ok(ov) => {
                let active = ov.active.as_ref().map(|v| v.session.id);
                self.selected = self.selected.min(ov.rows.len().saturating_sub(1));
                self.ov = Some(ov);
                self.report_due = self.svc.report_due().ok().flatten();
                // A session finished while we were watching: ask for the report.
                if let (Some(prev), None) = (self.last_active, active) {
                    if matches!(self.mode, Mode::Home) && self.report_due.as_ref().is_some_and(|v| v.session.id == prev) {
                        self.open_report(prev);
                    }
                }
                self.last_active = active;
            }
            Err(e) => self.error(e),
        }
        self.refresh_world();
        self.last_refresh = Some(Instant::now());
    }

    fn refresh_world(&mut self) {
        let Some(game) = &self.game else { return };
        self.world = idle::world(&self.svc, game).ok().flatten();
        self.keeper_busy = game.keeper_busy(self.svc.now());
        let v = self.world.as_ref().map(|w| (w.version.id, w.version.author.clone(), w.version.note.clone()));
        if let Some((id, author, note)) = v {
            // The keeper (a background process) installed a new version.
            if self.last_version.is_some_and(|last| last < id) && author == "keeper" {
                self.info(format!("world: {note}"));
            }
            self.last_version = Some(id);
        }
    }

    /// After the report loop: let the keeper tend the world in the background.
    fn after_report(&mut self) {
        let msg = self.game.as_ref().and_then(|g| idle::tend_after_report_with(g, &self.svc));
        match msg {
            Some(m) => self.info(format!("report saved · {m}")),
            None => self.info("report saved"),
        }
        self.refresh_world();
    }

    /// Called every loop iteration.
    pub fn tick(&mut self) {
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

    fn open_report(&mut self, session_id: Id) {
        self.mode = Mode::Edit(Editor { purpose: Purpose::Report { session_id }, input: Input::default(), candidates: vec![], sel: 0 });
    }

    fn open_agent(&mut self, report_id: Id) {
        let mut view = AgentView {
            report_id,
            items: vec![],
            reply: None,
            input: Input::default(),
            pending: None,
            error: None,
            scroll: 0,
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
        match std::mem::replace(&mut self.mode, Mode::Home) {
            Mode::Home => self.home_key(k),
            Mode::Help => {}
            Mode::Edit(ed) => self.edit_key(ed, k),
            Mode::Agent(view) => self.agent_key(view, k),
            Mode::Onboard(ob) => self.onboard_key(ob, k),
            Mode::ConfirmDelete { domain, .. } => {
                if k.code == KeyCode::Char('y') {
                    match self.svc.delete_domain(&domain) {
                        Ok(d) => self.info(format!("deleted {}", d.name)),
                        Err(e) => self.error(e),
                    }
                    self.refresh();
                } else {
                    self.info("not deleted");
                }
            }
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

    fn world_key(&mut self, k: KeyEvent) {
        let now = self.svc.now();
        match k.code {
            KeyCode::Esc | KeyCode::Char('g') => self.world_mode = false,
            KeyCode::Char('~') => {
                self.mode = Mode::Edit(Editor { purpose: Purpose::Suggest, input: Input::default(), candidates: vec![], sel: 0 });
            }
            KeyCode::Char(c) if self.world.is_none() => {
                let Some(game) = &self.game else { return };
                if c == '0' {
                    match game.genesis(dwa_idle::seeds::aquarium(), "app", "the built-in aquarium", now) {
                        Ok(_) => self.info("the built-in aquarium is ready"),
                        Err(e) => self.error(e),
                    }
                } else if let Some(seed) = c.to_digit(10).and_then(|d| dwa_idle::seeds::SEEDS.get((d as usize).wrapping_sub(1))) {
                    if game.keeper_busy(now) {
                        self.error("the keeper is already at work");
                    } else {
                        match idle::spawn_detached(&["idle", "new", seed.name, "--quiet"]) {
                            Ok(()) => self.info(format!("the keeper is building a {}… (a minute or two)", seed.name)),
                            Err(e) => self.error(e),
                        }
                    }
                }
                self.refresh_world();
            }
            KeyCode::Char(c) => {
                let Some(game) = &self.game else { return };
                let activity = idle::world_activity(&self.svc, game);
                match game.press(&c.to_string(), &activity, now) {
                    Ok(Outcome::Done(label)) => self.info(label),
                    Ok(Outcome::Denied(m)) => self.error(m),
                    Err(e) => self.error(e),
                }
                self.refresh_world();
            }
            _ => {}
        }
    }

    fn home_key(&mut self, k: KeyEvent) {
        if self.world_mode {
            self.world_key(k);
            return;
        }
        let rows = self.ov.as_ref().map_or(0, |o| o.rows.len());
        match k.code {
            KeyCode::Char('g') if self.game.is_some() => self.world_mode = true,
            KeyCode::Char('D') => match self.selected_domain() {
                Some((name, true)) => match self.svc.domain_usage(&name) {
                    Ok((d, u)) => {
                        let message = format!(
                            "Delete {} with {} session(s), {} report(s), {} project(s), {} task(s)? This can't be undone. y deletes, any other key keeps it.",
                            d.name, u.sessions, u.reports, u.projects, u.tasks
                        );
                        self.mode = Mode::ConfirmDelete { domain: d.name, message };
                    }
                    Err(e) => self.error(e),
                },
                Some((_, false)) => self.error("select a domain row to delete it"),
                None => {}
            },
            KeyCode::Char('~') if self.game.is_some() => {
                self.mode = Mode::Edit(Editor { purpose: Purpose::Suggest, input: Input::default(), candidates: vec![], sel: 0 });
            }
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(rows.saturating_sub(1)),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('s') => {
                if self.ov.as_ref().is_some_and(|o| o.active.is_some()) {
                    self.error("a session is running (n: next, x: stop)");
                } else if let Some((domain, _)) = self.selected_domain() {
                    self.mode = Mode::Edit(Editor { purpose: Purpose::Start { domain }, input: Input::default(), candidates: vec![], sel: 0 });
                } else {
                    self.error("no domains yet: run `dwa domain add work`");
                }
            }
            KeyCode::Char(' ') | KeyCode::Char('p') => {
                let r = self.svc.toggle_pause();
                self.act(r, |v| if v.state.status == dwa_core::timer::Status::Paused { "paused".into() } else { "resumed".into() });
            }
            KeyCode::Char('n') => {
                let r = self.svc.advance();
                self.act(r, |v| match v.state.current() {
                    Some(p) => format!("{} started", p.kind.label().to_lowercase()),
                    None => "session complete".into(),
                });
            }
            KeyCode::Char('x') => {
                if self.ov.as_ref().is_some_and(|o| o.active.is_none()) {
                    self.error("no session running");
                } else if self.stop_armed.take().is_some() {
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
            KeyCode::Char('l') => {
                if self.ov.as_ref().is_some_and(|o| o.active.is_none()) && self.report_due.is_none() {
                    self.error("start a session to log to");
                } else {
                    self.mode = Mode::Edit(Editor { purpose: Purpose::Log, input: Input::default(), candidates: vec![], sel: 0 });
                }
            }
            KeyCode::Char('r') => {
                if self.ov.as_ref().is_some_and(|o| o.active.is_some()) {
                    self.error("finish the session first (n: next, x: stop)");
                } else {
                    match self.svc.latest() {
                        Ok(Some(v)) => self.open_report(v.session.id),
                        Ok(None) => self.error("no session to report on yet"),
                        Err(e) => self.error(e),
                    }
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Char('-') => {
                let delta = if k.code == KeyCode::Char('-') { -1 } else { 1 };
                match self.selected_domain() {
                    Some((d, true)) => match self.svc.adjust_goal(&d, delta) {
                        Ok(t) => self.info(format!(
                            "{d}: today's target {} FS",
                            dwa_core::model::fmt_fs(t.target_fu.unwrap_or(0))
                        )),
                        Err(e) => self.error(e),
                    },
                    Some((_, false)) => self.error("project targets are set with `dwa project set`"),
                    None => {}
                }
                self.refresh();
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
            _ => {}
        }
    }

    fn update_candidates(&self, ed: &mut Editor) {
        ed.candidates = self.svc.complete(&ed.input.text, ed.input.cursor).unwrap_or_default();
        ed.sel = ed.sel.min(ed.candidates.len().saturating_sub(1));
    }

    fn edit_key(&mut self, mut ed: Editor, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                if !ed.candidates.is_empty() {
                    ed.candidates.clear();
                    self.mode = Mode::Edit(ed);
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
                if let Some(id) = self.ov.as_ref().and_then(|o| o.active.as_ref()).map(|a| a.domain.id) {
                    self.select_domain(id);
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
            Purpose::Report { session_id } => {
                let (text, saved) = match &self.game {
                    Some(g) => idle::save_suggestions(g, &self.svc, &text),
                    None => (text, 0),
                };
                match self.svc.write_report(Some(session_id), &text) {
                    Ok(r) => {
                        self.refresh();
                        if self.svc.agent_enabled() {
                            self.open_agent(r.id);
                        } else {
                            self.after_report();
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
        }
    }

    fn agent_key(&mut self, mut view: AgentView, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                self.after_report();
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
                        self.after_report();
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
