//! The pane (spec/tui.medl): a narrow terminal interface beside the editor and the agents.
//!
//! It keeps none of the state: every second it reads it again, so a change made by another
//! pane or an agent's command shows within a second (@dwa/state-live). What it keeps is how it
//! shows it: whether the domains menu is open, the selected line, and a splash closed in it.

use crate::sync::{Live, State};
use crate::{cmd, notify, place, status, Svc};
use anyhow::Result;
use chrono::NaiveDate;
use dwa_core::model::{AgentSession, AgentState, Id, Kind, Session, Strategy};
use dwa_core::service::{DomainDay, FocusView, Start, StatusView};
use dwa_core::store::{Extended, Pausing, Store};
use dwa_core::time::{fmt_clock, rfc3339, Ts};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use std::time::{Duration, Instant};

/// Minutes that `+` and `-` give or take (@tui/pane-extend).
const STEP: i64 = 5;
const ACCENT: Color = Color::Cyan;
/// Prompt whenever the pane asks for a goal (@tui/pane-ask-goal).
const GOAL_PROMPT: &str = "what do you expect to have when this ends?";

/// What the text field at the bottom is asking for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    // `s`: start a focus session (@tui/pane-start)
    StartGoal,
    StartTask { goal: String },
    StartProject { goal: String, task: String, folder: Option<String> },
    // `b`: delegate a background session (@tui/pane-delegate)
    DelegateGoal,
    DelegateTask { goal: String },
    DelegateFolder { goal: String, task: String },
    DelegateBrief { goal: String, task: String, folder: String },
    // `m`: move on from / start from the selected session (@tui/pane-move)
    MoveGoal { parent: Id, parent_project: Option<String> },
    MoveResult { parent: Id, parent_project: Option<String>, goal: String },
    MoveTask { parent: Id, parent_project: Option<String>, goal: String, result: String },
    MoveProject { parent: Id, parent_project: Option<String>, goal: String, result: String, task: String },
    // `Enter` in the domains menu (@tui/menu-project)
    Domain { project: String },
    // `e`: end the active focus session (@tui/pane-keys)
    EndFocus,
    // `x`: end the selected background session (@tui/pane-end-session)
    EndSession { id: Id },
    // `r`: record a result later
    Result,
    // in the past list (@tui/past-keys): `g`, `r`, and `t` for a start then an end
    PastGoal { id: Id },
    PastResult { id: Id },
    PastStart { id: Id, offered: String, end: Option<String> },
    PastEnd { id: Id, start: Option<String>, offered: String },
}

impl Ask {
    fn prompt(&self) -> String {
        match self {
            Ask::StartGoal | Ask::DelegateGoal | Ask::MoveGoal { .. } => GOAL_PROMPT.into(),
            Ask::StartTask { .. } | Ask::DelegateTask { .. } | Ask::MoveTask { .. } => "task (optional)".into(),
            Ask::StartProject { folder, .. } => format!("project (empty: {})", folder.as_deref().unwrap_or("none")),
            Ask::DelegateFolder { .. } => "folder (empty: current)".into(),
            Ask::DelegateBrief { .. } => "brief (optional)".into(),
            Ask::MoveResult { parent, .. } => format!("result for session {parent} (empty: later)"),
            Ask::MoveProject { parent_project, .. } => {
                format!("project (empty: {})", parent_project.as_deref().unwrap_or("none"))
            }
            Ask::Domain { project } => format!("domain of {project} (empty: none)"),
            Ask::EndFocus => "result (empty: later)".into(),
            Ask::EndSession { id } => format!("result for session {id} (empty: later)"),
            Ask::Result => "result".into(),
            Ask::PastGoal { id } => format!("goal of session {id}"),
            Ask::PastResult { id } => format!("result of session {id}"),
            Ask::PastStart { id, .. } => format!("start of session {id} (HH:MM)"),
            Ask::PastEnd { id, .. } => format!("end of session {id} (HH:MM)"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SplashKind {
    /// The running unit is due (@tui/splash-due).
    Due,
    /// The break is over (@tui/splash-over).
    Over,
}

/// A splash and what it is about: the running unit, or the unit the break follows, and how
/// many times its extensions had changed, so a closed one shows again once they change
/// (@tui/splash-hold).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Splash {
    kind: SplashKind,
    unit: Id,
    extended: i64,
}

impl Splash {
    /// The splash `st` calls for, closed or not.
    fn of(st: &StatusView) -> Option<Splash> {
        let f = st.focus.as_ref()?;
        match (f.running, f.brk) {
            (Some(r), _) if r.due => Some(Splash { kind: SplashKind::Due, unit: r.unit.id, extended: r.unit.extended }),
            (None, Some(b)) if b.over => Some(Splash { kind: SplashKind::Over, unit: b.after.id, extended: b.after.extended }),
            _ => None,
        }
    }
}

/// One row of the open-sessions list (@tui/pane-sessions).
struct SessionRow<'a> {
    session: &'a Session,
    agent: Option<&'a AgentSession>,
    /// For the active focus session: the length of its running unit or break, and whether it
    /// is paused.
    timer: Option<String>,
}

/// Whether the pane shows the running unit or the break paused (@tui/pane-pause).
fn shows_paused(f: &FocusView) -> bool {
    f.running.is_some_and(|r| r.paused.is_some()) || f.brk.is_some_and(|b| b.paused.is_some())
}

/// The active sessions shown by the pane in order: focus first, then background sessions
/// except during a break (@tui/pane-sessions).
fn visible_sessions(st: &StatusView) -> Vec<SessionRow<'_>> {
    let mut rows = Vec::new();
    let in_break = st.focus.as_ref().is_some_and(|f| f.running.is_none());
    if let Some(f) = &st.focus {
        let timer = match (f.running, f.brk) {
            (Some(r), _) if r.paused.is_some() => Some(format!("⏸ {} paused", fmt_clock(r.length))),
            (Some(r), _) if r.due => Some(format!("! {}", fmt_clock(r.length))),
            (Some(r), _) => Some(format!("● {}", fmt_clock(r.length))),
            (None, Some(b)) if b.paused.is_some() => Some(format!("⏸ break {} paused", fmt_clock(b.length))),
            (None, Some(b)) if b.over => Some(format!("! break {}", fmt_clock(b.length))),
            (None, Some(b)) => Some(format!("‖ break {}", fmt_clock(b.length))),
            (None, None) => Some("‖ break".into()),
        };
        rows.push(SessionRow { session: &f.session, agent: f.agent.as_ref(), timer });
    }
    if !in_break {
        for b in &st.background {
            rows.push(SessionRow { session: &b.session, agent: b.agent.as_ref(), timer: None });
        }
    }
    rows
}

/// Formats an agent's state for a session line, with the machine it runs on when that is
/// another than `here` (@tui/pane-sessions).
pub fn agent_label(agent: Option<&AgentSession>, now: Ts, here: Option<&str>) -> String {
    match agent {
        None => "no agent".into(),
        Some(a) => {
            let state = match a.state {
                AgentState::Working => "working".into(),
                AgentState::Waiting => format!("waiting {}m", (now - a.since).max(0) / 60),
                AgentState::Closed => "closed".into(),
            };
            match a.machine.as_deref().filter(|m| Some(*m) != here) {
                Some(m) => format!("{state} on {m}"),
                None => state,
            }
        }
    }
}

/// Renders one line of @tui/pane-sessions.
pub fn session_line(session: &Session, agent: Option<&AgentSession>, timer: Option<&str>, now: Ts, here: Option<&str>) -> String {
    let mut parts = vec![format!("#{}", session.id)];
    if let Some(t) = timer {
        parts.push(t.to_string());
    }
    parts.push(session.goal.clone());
    if let Some(p) = &session.project {
        parts.push(p.clone());
    }
    parts.push(agent_label(agent, now, here));
    parts.join(" · ")
}

struct App {
    svc: Svc,
    sync: Option<Live>,
    status: Option<StatusView>,
    /// The domains menu is open (@tui/menu-default, @tui/menu-toggle).
    menu: bool,
    /// Whether a focus session was active at the last read, once read: a focus session
    /// starting while none is active closes the menu, and one ending with none replacing it
    /// opens it (@tui/menu-default).
    seen_focus: Option<bool>,
    /// The selected line of the domains menu (@tui/menu-select).
    sel: usize,
    /// The selected session id in the open-sessions list (@tui/pane-select).
    sel_session: Option<Id>,
    /// The splash the person closed in this pane (@tui/splash-hold).
    closed: Option<Splash>,
    ask: Option<(Ask, String)>,
    flash: String,
    quit: bool,
    last_read: Instant,
    /// The past list is open (@tui/past-list, @tui/past-toggle), with its lines as last read.
    past: bool,
    past_rows: Vec<Session>,
    /// The selected session of the past list (@tui/pane-select).
    past_sel: Option<Id>,
    /// The state as this pane's latest revertible action left it: `U` reverts only that
    /// (@tui/pane-revert).
    own: Option<i64>,
    /// Until when the hint that `U` reverts it shows (@tui/pane-revert-hint).
    hint_until: Option<Instant>,
}

/// How long the hint that `U` reverts an action shows (@tui/pane-revert-hint).
const HINT: Duration = Duration::from_secs(10);
/// The days the past list holds besides the current one (@tui/past-lines).
const PAST_DAYS: u64 = 6;

impl App {
    fn new(svc: Svc, sync: Option<Live>) -> App {
        let mut app = App {
            svc,
            sync,
            status: None,
            menu: false,
            seen_focus: None,
            sel: 0,
            sel_session: None,
            closed: None,
            ask: None,
            flash: String::new(),
            quit: false,
            last_read: Instant::now(),
            past: false,
            past_rows: Vec::new(),
            past_sel: None,
            own: None,
            hint_until: None,
        };
        app.read();
        app
    }

    fn read(&mut self) {
        self.last_read = Instant::now();
        match self.svc.take_due_alert() {
            Ok(Some((s, _))) => notify::alert("Break due", &format!("{}: time for a break", s.goal)),
            Ok(None) => {}
            Err(e) => self.flash = format!("{e}"),
        }
        match self.svc.status() {
            Ok(st) => {
                self.sel = self.sel.min(st.today.len().saturating_sub(1));
                // @tui/menu-default: open on start without focus, open when focus ends without
                // another starting, close when focus starts while none is active.
                let has_focus = st.focus.is_some();
                if self.seen_focus != Some(has_focus) {
                    self.menu = !has_focus;
                }
                self.seen_focus = Some(has_focus);
                // @tui/pane-select: keep selection if still visible, else first visible line.
                let ids: Vec<Id> = visible_sessions(&st).iter().map(|r| r.session.id).collect();
                if ids.is_empty() {
                    self.sel_session = None;
                } else if !self.sel_session.is_some_and(|id| ids.contains(&id)) {
                    self.sel_session = Some(ids[0]);
                }
                self.status = Some(st);
            }
            Err(e) => self.flash = format!("{e}"),
        }
        if self.past {
            match self.read_past() {
                Ok(rows) => {
                    // @tui/pane-select: keep the selection while its line is shown, else the first.
                    if !self.past_sel.is_some_and(|id| rows.iter().any(|s| s.id == id)) {
                        self.past_sel = rows.first().map(|s| s.id);
                    }
                    self.past_rows = rows;
                }
                Err(e) => self.flash = format!("{e}"),
            }
        }
    }

    /// @tui/past-lines: the sessions that ended on the current day or the 6 before it, the most
    /// recently ended first.
    fn read_past(&self) -> dwa_core::Result<Vec<Session>> {
        let today = self.svc.today()?.date;
        let from = today - chrono::Days::new(PAST_DAYS);
        let (lo, hi) = self.svc.day_range(&from.to_string(), &today.to_string())?;
        let mut rows: Vec<Session> = self
            .svc
            .store()
            .sessions_between(lo, hi)?
            .into_iter()
            .filter(|s| s.ended_at.is_some_and(|e| lo <= e && e < hi))
            .collect();
        rows.sort_by_key(|s| std::cmp::Reverse((s.ended_at, s.id)));
        Ok(rows)
    }

    fn selected_past(&self) -> Option<&Session> {
        let id = self.past_sel?;
        self.past_rows.iter().find(|s| s.id == id)
    }

    /// After a key made a revertible action (@session/revertible-action), unless it failed:
    /// `U` may revert it, and the hint says so (@tui/pane-revert, @tui/pane-revert-hint).
    fn revertible(&mut self) {
        if self.flash.starts_with('✗') {
            return;
        }
        self.own = self.svc.store().fingerprint().ok();
        self.hint_until = Some(Instant::now() + HINT);
    }

    /// `U` (@tui/pane-revert): the latest revertible action, when this pane made it and nothing
    /// changed since; otherwise it fails as @tui/pane-fail says.
    fn revert(&mut self) {
        let here = match (self.own, self.svc.store().fingerprint()) {
            (Some(own), Ok(now)) => own == now,
            _ => false,
        };
        if !here {
            self.flash = "✗ nothing this pane did can be reverted: the state has changed since, or it did nothing to revert".into();
            return;
        }
        let r = self.svc.revert();
        self.done(r, |r| cmd::reverted(&r));
        if !self.flash.starts_with('✗') {
            self.own = None;
        }
    }

    /// The hint that `U` reverts what a key did, while it shows (@tui/pane-revert-hint).
    fn hint(&self) -> bool {
        self.hint_until.is_some_and(|t| Instant::now() < t)
    }

    fn done<T>(&mut self, r: dwa_core::Result<T>, ok: impl FnOnce(T) -> String) {
        self.flash = match r {
            Ok(v) => ok(v),
            Err(e) => format!("✗ {e}"),
        };
        self.read();
    }

    fn done_anyhow<T>(&mut self, r: Result<T>, ok: impl FnOnce(T) -> String) {
        self.flash = match r {
            Ok(v) => ok(v),
            Err(e) => format!("✗ {e:#}"),
        };
        self.read();
    }

    fn focus(&self) -> Option<&FocusView> {
        self.status.as_ref().and_then(|s| s.focus.as_ref())
    }

    fn selected_session(&self) -> Option<&Session> {
        let id = self.sel_session?;
        let st = self.status.as_ref()?;
        visible_sessions(st).into_iter().find(|r| r.session.id == id).map(|r| r.session)
    }

    fn move_session_sel(&mut self, down: bool) {
        let Some(st) = &self.status else { return };
        let ids: Vec<Id> = visible_sessions(st).iter().map(|r| r.session.id).collect();
        if ids.is_empty() {
            self.sel_session = None;
            return;
        }
        let pos = self.sel_session.and_then(|id| ids.iter().position(|&x| x == id)).unwrap_or(0);
        let next = if down { (pos + 1).min(ids.len() - 1) } else { pos.saturating_sub(1) };
        self.sel_session = Some(ids[next]);
    }

    /// The splash to show now (@tui/splash-due, @tui/splash-over): never while the pane asks
    /// something, nor one closed in it (@tui/splash-hold).
    fn splash(&self) -> Option<Splash> {
        if self.ask.is_some() {
            return None;
        }
        Splash::of(self.status.as_ref()?).filter(|s| self.closed != Some(*s))
    }

    fn submit(&mut self, ask: Ask, text: String) {
        let text = text.trim().to_string();
        match ask {
            Ask::StartGoal if text.is_empty() => self.flash = "✗ a session needs a goal".into(),
            Ask::StartGoal => self.ask = Some((Ask::StartTask { goal: text }, String::new())),
            Ask::StartTask { goal } => {
                self.ask = Some((Ask::StartProject { goal, task: text, folder: place::current_project() }, String::new()))
            }
            // @tui/pane-start
            Ask::StartProject { goal, task, folder } => {
                let project = Some(text).filter(|p| !p.is_empty()).or(folder);
                let r = place::resolve(&self.svc, None, None, project).and_then(|p| {
                    Ok(self.svc.start(Start {
                        goal: Some(goal),
                        project: p.project,
                        task: Some(task),
                        folder: p.folder,
                        branch: p.branch,
                        ..Default::default()
                    })?)
                });
                self.done_anyhow(r, |s| format!("session {}: {}", s.id, s.goal));
            }
            Ask::DelegateGoal if text.is_empty() => self.flash = "✗ a session needs a goal".into(),
            Ask::DelegateGoal => self.ask = Some((Ask::DelegateTask { goal: text }, String::new())),
            Ask::DelegateTask { goal } => self.ask = Some((Ask::DelegateFolder { goal, task: text }, String::new())),
            Ask::DelegateFolder { goal, task } => self.ask = Some((Ask::DelegateBrief { goal, task, folder: text }, String::new())),
            // @tui/pane-delegate
            Ask::DelegateBrief { goal, task, folder } => {
                let folder = (!folder.is_empty()).then_some(folder);
                let brief = (!text.is_empty()).then_some(text);
                let r = cmd::delegate(&self.svc, Some(goal), brief, None, Some(task), folder, None, None, None, false);
                self.done_anyhow(r, |s| format!("session {}: {}", s.id, s.goal));
            }
            Ask::MoveGoal { .. } if text.is_empty() => self.flash = "✗ a session needs a goal".into(),
            Ask::MoveGoal { parent, parent_project } => {
                self.ask = Some((Ask::MoveResult { parent, parent_project, goal: text }, String::new()))
            }
            Ask::MoveResult { parent, parent_project, goal } => {
                self.ask = Some((Ask::MoveTask { parent, parent_project, goal, result: text }, String::new()))
            }
            Ask::MoveTask { parent, parent_project, goal, result } => {
                self.ask = Some((Ask::MoveProject { parent, parent_project, goal, result, task: text }, String::new()))
            }
            // @tui/pane-move
            Ask::MoveProject { parent, goal, result, task, .. } => {
                let project = (!text.is_empty()).then_some(text);
                let has_focus = self.focus().is_some();
                // It ends a session, and so is revertible, when it moves on or takes one up.
                let ends = has_focus || self.status.as_ref().is_some_and(|s| s.background.iter().any(|b| b.session.id == parent));
                let r = place::resolve(&self.svc, Some(parent), None, project).and_then(|p| {
                    let a = Start {
                        goal: Some(goal),
                        parent: Some(parent),
                        result: (!result.is_empty()).then_some(result),
                        project: p.project,
                        task: Some(task),
                        folder: p.folder,
                        branch: p.branch,
                        ..Default::default()
                    };
                    if has_focus {
                        Ok(self.svc.move_on(a)?)
                    } else {
                        Ok(self.svc.start(a)?)
                    }
                });
                self.done_anyhow(r, |s| format!("session {}: {}", s.id, s.goal));
                if ends {
                    self.revertible();
                }
            }
            Ask::Domain { project } => {
                let r = self.svc.set_project_domain(Some(project), &text);
                self.done(r, |(p, d)| format!("{p}: {}", d.as_deref().unwrap_or("no domain")));
            }
            // @tui/pane-keys: `e`, with or without a result
            Ask::EndFocus => {
                let r = self.svc.end(None, Some(text));
                self.done(r, |s| format!("ended session {}: {}", s.id, s.goal));
                self.revertible();
            }
            // @tui/pane-end-session: `x`, with or without a result
            Ask::EndSession { id } => {
                let r = self.svc.end(Some(id), Some(text));
                self.done(r, |s| format!("ended session {}: {}", s.id, s.goal));
                self.revertible();
            }
            Ask::Result => {
                let r = self.svc.add_result(None, &text);
                self.done(r, |s| format!("result recorded for session {}: {}", s.id, s.goal));
            }
            // @tui/past-keys: as `dwa edit` (@session/edit-session)
            Ask::PastGoal { id } => {
                let r = self.svc.edit(id, Some(text), None, None, None, None, false);
                self.done(r, |s| format!("changed session {}: {}", s.id, s.goal));
                self.revertible();
            }
            Ask::PastResult { id } => {
                let r = self.svc.edit(id, None, None, Some(text), None, None, false);
                self.done(r, |s| format!("changed session {}: {}", s.id, s.goal));
                self.revertible();
            }
            // A time left as offered is not changed: `HH:MM` drops the seconds.
            Ask::PastStart { id, offered, end } => {
                let start = (text != offered).then_some(text);
                match end {
                    Some(end) => self.ask = Some((Ask::PastEnd { id, start, offered: end.clone() }, end)),
                    None => self.edit_times(id, start, None),
                }
            }
            Ask::PastEnd { id, start, offered } => {
                let end = (text != offered).then_some(text);
                self.edit_times(id, start, end);
            }
        }
    }

    fn edit_times(&mut self, id: Id, start: Option<String>, end: Option<String>) {
        if start.is_none() && end.is_none() {
            return;
        }
        let r = self.svc.edit(id, None, None, None, start, end, false);
        self.done(r, |s| format!("changed session {}: {}", s.id, s.goal));
        self.revertible();
    }

    /// `HH:MM` of `ts` in local time, as `t` offers it (@tui/past-keys).
    fn hhmm(&self, ts: Ts) -> String {
        rfc3339(self.svc.clock(), ts)[11..16].to_string()
    }

    /// @tui/pane-key-order: the past list's keys while it is open (@tui/past-toggle,
    /// @tui/pane-select, @tui/past-keys, @tui/pane-no-line).
    fn on_past_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('U') => self.revert(),
            KeyCode::Char('h') | KeyCode::Esc => self.past = false,
            KeyCode::Up | KeyCode::Down => {
                let ids: Vec<Id> = self.past_rows.iter().map(|s| s.id).collect();
                if ids.is_empty() {
                    return;
                }
                let pos = self.past_sel.and_then(|id| ids.iter().position(|&x| x == id)).unwrap_or(0);
                let next = if code == KeyCode::Down { (pos + 1).min(ids.len() - 1) } else { pos.saturating_sub(1) };
                self.past_sel = Some(ids[next]);
            }
            KeyCode::Char('g' | 'r' | 't' | 'o') | KeyCode::Delete if self.selected_past().is_some() => {
                let s = self.selected_past().cloned().expect("a selected line");
                let c = match code {
                    KeyCode::Char(c) => c,
                    _ => 'D',
                };
                match c {
                    'g' => self.ask = Some((Ask::PastGoal { id: s.id }, s.goal.clone())),
                    'r' => self.ask = Some((Ask::PastResult { id: s.id }, s.result.clone().unwrap_or_default())),
                    't' => {
                        let offered = self.hhmm(s.started_at);
                        let end = s.ended_at.map(|e| self.hhmm(e));
                        self.ask = Some((Ask::PastStart { id: s.id, offered: offered.clone(), end }, offered));
                    }
                    'o' => {
                        let r = self.svc.edit(s.id, None, None, None, None, None, true);
                        self.done(r, |s| format!("reopened session {}: {}", s.id, s.goal));
                        self.revertible();
                    }
                    _ => {
                        let r = self.svc.delete(s.id);
                        self.done(r, |s| format!("removed session {}: {}", s.id, s.goal));
                        self.revertible();
                    }
                }
            }
            _ => {}
        }
    }

    /// @tui/pane-key-order: Ctrl+C, then an answer, then a key held with Ctrl or Alt (nothing),
    /// then a splash, then the menu's keys while it is open, then the pane's.
    fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        // @tui/pane-quit: in raw mode Ctrl+C is a key like any other, not a signal.
        if code == KeyCode::Char('c') && mods.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        // AltGr comes as Ctrl+Alt on Windows: it types characters such as `@` on many layouts.
        let alt_gr = mods.contains(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let Some((ask, mut text)) = self.ask.take() {
            match code {
                KeyCode::Esc => self.flash.clear(),
                KeyCode::Enter => self.submit(ask, text),
                KeyCode::Backspace => {
                    text.pop();
                    self.ask = Some((ask, text));
                }
                KeyCode::Char(c) if alt_gr || !mods.contains(KeyModifiers::CONTROL) => {
                    text.push(c);
                    self.ask = Some((ask, text));
                }
                _ => self.ask = Some((ask, text)),
            }
            return;
        }
        if mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return;
        }
        // @tui/pane-revert-hint: until the next key.
        self.hint_until = None;
        if let Some(s) = self.splash() {
            match (s.kind, code) {
                (SplashKind::Due, KeyCode::Char(' ')) => self.stop_unit(),
                (SplashKind::Over, KeyCode::Char(' ')) => self.start_unit(),
                (SplashKind::Over, KeyCode::Char('e')) => self.ask_end_focus(),
                (_, KeyCode::Char('+' | '=')) => self.extend(STEP),
                // @tui/splash-close
                _ => self.closed = Some(s),
            }
            return;
        }
        if self.past {
            return self.on_past_key(code);
        }
        if self.menu {
            match code {
                KeyCode::Up => return self.sel = self.sel.saturating_sub(1),
                KeyCode::Down => {
                    let n = self.status.as_ref().map_or(0, |s| s.today.len());
                    return self.sel = (self.sel + 1).min(n.saturating_sub(1));
                }
                KeyCode::Char(c @ ('+' | '=' | '-')) => return self.change_target(c != '-'),
                KeyCode::Enter => return self.ask_domain(),
                _ => {}
            }
        }
        let has_focus = self.focus().is_some();
        match code {
            KeyCode::Char('q') => self.quit = true,
            // @tui/pane-revert
            KeyCode::Char('U') => self.revert(),
            // @tui/past-toggle
            KeyCode::Char('h') => {
                self.past = true;
                self.past_sel = None;
                self.read();
            }
            // @tui/menu-toggle
            KeyCode::Char('d') => self.menu = !self.menu,
            // @tui/pane-select
            KeyCode::Up => self.move_session_sel(false),
            KeyCode::Down => self.move_session_sel(true),
            // @tui/pane-go, @tui/pane-no-line
            KeyCode::Enter => self.go_selected(),
            // @tui/pane-start
            KeyCode::Char('s') if !has_focus => self.ask = Some((Ask::StartGoal, String::new())),
            // @tui/pane-delegate
            KeyCode::Char('b') => self.ask = Some((Ask::DelegateGoal, String::new())),
            // @tui/pane-move, @tui/pane-no-line
            KeyCode::Char('m') => self.ask_move(),
            // @tui/pane-end-session, @tui/pane-no-line
            KeyCode::Char('x') => self.ask_end_background(),
            // @tui/pane-cancel, @tui/pane-no-line
            KeyCode::Char('c') => self.cancel_selected(),
            // @tui/pane-keys: by what the pane shows; if that changed meanwhile, the command fails.
            KeyCode::Char('u') if self.focus().is_some_and(|f| f.running.is_some()) => self.stop_unit(),
            KeyCode::Char('u') if has_focus => self.start_unit(),
            KeyCode::Char('e') if has_focus => self.ask_end_focus(),
            // @tui/pane-pause: by what the pane shows; if that changed meanwhile, the command fails.
            KeyCode::Char(' ') if self.focus().is_some_and(shows_paused) => self.resume(),
            KeyCode::Char(' ') if has_focus => self.pause(),
            // @tui/pane-extend
            KeyCode::Char('+' | '=') => self.extend(STEP),
            KeyCode::Char('-') => self.extend(-STEP),
            KeyCode::Char('r') if self.status.as_ref().is_some_and(|s| !s.awaiting_result.is_empty()) => {
                self.ask = Some((Ask::Result, String::new()))
            }
            KeyCode::Char('z') => {
                let quiet = self.status.as_ref().is_some_and(|s| s.quiet_until.is_some());
                let r = self.svc.set_quiet(if quiet { None } else { Some(60) });
                self.done(r, |u| match u {
                    Some(_) => "quiet for an hour".into(),
                    None => "quiet: off".into(),
                });
            }
            _ => {}
        }
    }

    /// @tui/pane-go, @tui/pane-no-line
    fn go_selected(&mut self) {
        let Some(id) = self.sel_session else { return };
        let r = cmd::go(&self.svc, Some(id));
        self.done_anyhow(r, |s| format!("went to session {}: {}", s.id, s.goal));
    }

    /// @tui/pane-move, @tui/pane-no-line
    fn ask_move(&mut self) {
        let Some((parent, parent_project)) = self.selected_session().map(|s| (s.id, s.project.clone())) else {
            return;
        };
        self.ask = Some((Ask::MoveGoal { parent, parent_project }, String::new()));
    }

    /// @tui/pane-end-session, @tui/pane-no-line: only for a background session.
    fn ask_end_background(&mut self) {
        let Some(id) = self.selected_session().filter(|s| s.kind == Kind::Background).map(|s| s.id) else {
            return;
        };
        self.ask = Some((Ask::EndSession { id }, String::new()));
    }

    /// @tui/pane-cancel, @tui/pane-no-line: the session of the selected line, of either kind.
    fn cancel_selected(&mut self) {
        let Some(id) = self.selected_session().map(|s| s.id) else { return };
        let r = self.svc.cancel(Some(id));
        self.done(r, |s| format!("cancelled session {}: {}", s.id, s.goal));
        self.revertible();
    }

    /// @tui/pane-keys: `Space` while a unit runs
    fn stop_unit(&mut self) {
        let r = self.svc.stop_unit();
        self.done(r, |(_, length)| format!("focus unit ended after {} min: take a break", length / 60));
        self.revertible();
    }

    /// @tui/pane-pause: `p` while the pane shows nothing paused
    fn pause(&mut self) {
        let r = self.svc.pause();
        self.done(r, |p| match p {
            Pausing::Break(_) => "break paused: p goes on".into(),
            _ => "focus unit paused: p goes on".into(),
        });
    }

    /// @tui/pane-pause: `p` while the pane shows the unit or the break paused
    fn resume(&mut self) {
        let (r, now) = (self.svc.resume(), self.svc.now());
        self.done(r, |p| format!("resumed after a pause of {} min", p.length(now) / 60));
    }

    /// @tui/pane-keys: `Space` while none runs
    fn start_unit(&mut self) {
        let r = self.svc.start_unit();
        self.done(r, |_| "focus unit started".into());
    }

    /// @tui/pane-keys: `e` asks for the result (@session/end-result), empty for none.
    fn ask_end_focus(&mut self) {
        self.ask = Some((Ask::EndFocus, String::new()));
    }

    /// @tui/pane-extend: the running unit, or the break, `minutes` more or fewer.
    fn extend(&mut self, minutes: i64) {
        let r = self.svc.extend(&minutes.to_string());
        let more = if minutes > 0 { "more" } else { "less" };
        self.done(r, |e| match e {
            Extended::Break(_) => format!("break: {} min {more}", minutes.abs()),
            _ => format!("focus unit: {} min {more}", minutes.abs()),
        });
    }

    /// @tui/menu-target-keys: today's target of the selected daily domain, one up or down.
    fn change_target(&mut self, up: bool) {
        let Some(d) = self.status.as_ref().and_then(|s| s.today.get(self.sel)) else { return };
        let (Some(domain), Some(Strategy::Daily)) = (d.domain.clone(), d.strategy) else { return };
        let n = match (up, d.target) {
            (true, t) => t.unwrap_or(0) + 1,
            (false, Some(t)) if t > 0 => t - 1,
            (false, _) => return,
        };
        let r = self.svc.set_target(&domain, &n.to_string(), true);
        self.done(r, |n| format!("{domain}: {n} focus units today"));
    }

    /// @tui/menu-project: the active focus session's project, or the pane's folder's, into the
    /// domain given, the selected one offered.
    fn ask_domain(&mut self) {
        let project = match self.focus() {
            Some(f) => f.session.project.clone(),
            None => place::current_project(),
        };
        let offered = self.status.as_ref().and_then(|s| s.today.get(self.sel)).and_then(|d| d.domain.clone()).unwrap_or_default();
        match project {
            Some(project) => self.ask = Some((Ask::Domain { project }, offered)),
            // @tui/pane-fail: as `dwa project --domain` would fail
            None => self.flash = "✗ no project: name one, or run this in a git repository".into(),
        }
    }
}

/// How long ago `last` was, from `today`, in days (@tui/menu-free).
fn ago(today: NaiveDate, last: Option<NaiveDate>) -> String {
    match last.map(|l| (today - l).num_days()) {
        None => "never".into(),
        Some(0) => "today".into(),
        Some(1) => "1 day ago".into(),
        Some(n) => format!("{n} days ago"),
    }
}

/// A line of today, after the domain's name padded to `width` (@tui/menu-lines,
/// @tui/menu-circles, @tui/menu-running, @tui/menu-background, @tui/menu-to-go, @tui/menu-free).
pub fn day_line(d: &DomainDay, focus: Option<&FocusView>, today: NaiveDate, width: usize) -> String {
    let name = d.domain.as_deref().unwrap_or("(none)");
    // The active focus session is the last of `sessions` when it is in this domain.
    let running = focus.is_some_and(|f| f.running.is_some() && f.session.domain == d.domain);
    let last = d.sessions.len().saturating_sub(1);
    let groups: Vec<String> = d
        .sessions
        .iter()
        .enumerate()
        .map(|(i, n)| "●".repeat(*n as usize) + if running && i == last { "◐" } else { "" })
        .filter(|g| !g.is_empty())
        .collect();
    let mut parts = vec![format!("{name:<width$}")];
    if !groups.is_empty() {
        parts.push(groups.join(" "));
    }
    if d.background > 0 {
        parts.push("◆".repeat(d.background as usize));
    }
    if let Some(t) = d.target {
        let to_go = t.saturating_sub(d.done + u32::from(running));
        if to_go > 0 {
            parts.push("○".repeat(to_go as usize));
        }
        parts.push(format!("{}/{t}", d.done));
    } else if d.strategy == Some(Strategy::Free) && d.done == 0 && d.background == 0 {
        parts.push(ago(today, d.last_day));
    }
    parts.join(" ")
}

/// Whole minutes, for people.
fn mins(secs: i64) -> String {
    format!("{} min", secs.max(0) / 60)
}

fn draw(f: &mut Frame, app: &App) {
    if let Some(s) = app.splash() {
        return draw_splash(f, app, s);
    }
    let area = f.area();
    let [main, flash, input, keys] = Layout::vertical([Constraint::Min(4), Constraint::Length(1), Constraint::Length(1), Constraint::Length(2)]).areas(area);
    let mut lines: Vec<Line> = Vec::new();
    let dim = Style::default().fg(Color::DarkGray);
    let now = app.svc.now();
    if let Some(st) = &app.status {
        if let Some(fc) = &st.focus {
            let warn = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
            let paused = Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD);
            let (head, style) = match (fc.running, fc.brk) {
                (Some(r), _) if r.paused.is_some() => {
                    (format!("⏸ FOCUS PAUSED {} / {} · paused {}", fmt_clock(r.length), mins(r.meant), fmt_clock(r.paused_for)), paused)
                }
                (Some(r), _) if r.due => (format!("! BREAK DUE +{}", fmt_clock(r.due_for)), warn),
                (Some(r), _) => (format!("● FOCUS {} / {}", fmt_clock(r.length), mins(r.meant)), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                (None, Some(b)) if b.paused.is_some() => {
                    (format!("⏸ BREAK PAUSED {} / {} · paused {}", fmt_clock(b.length), mins(b.meant), fmt_clock(b.paused_for)), paused)
                }
                (None, Some(b)) if b.over => (format!("! BREAK OVER +{}", fmt_clock(b.over_for)), warn),
                (None, Some(b)) => (format!("‖ BREAK {} / {}", fmt_clock(b.length), mins(b.meant)), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
                (None, None) => ("‖ BREAK".to_string(), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            };
            lines.push(Line::from(Span::styled(head, style)));
            let mut ctx: Vec<String> = fc.session.domain.iter().cloned().collect();
            ctx.extend(fc.session.task.clone());
            ctx.extend(fc.session.branch.clone());
            ctx.push(format!("unit {}", fc.units));
            lines.push(Line::from(Span::styled(ctx.join(" · "), dim)));
        }
        let rows = visible_sessions(st);
        if rows.is_empty() {
            lines.push(Line::from(Span::styled("no active session", dim)));
        } else {
            if st.focus.is_some() {
                lines.push(Line::raw(""));
            }
            for row in rows {
                let text = session_line(row.session, row.agent, row.timer.as_deref(), now, app.svc.machine());
                let selected = !app.menu && app.sel_session == Some(row.session.id);
                let style = if selected {
                    Style::default().fg(Color::Black).bg(ACCENT)
                } else if row.agent.is_some_and(|a| a.state == AgentState::Waiting) {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default()
                };
                lines.push(Line::styled(format!(" {text} "), style));
            }
        }
        if let Some(s) = st.awaiting_result.first() {
            lines.push(Line::raw(""));
            let more = if st.awaiting_result.len() > 1 {
                format!(" (+{})", st.awaiting_result.len() - 1)
            } else {
                String::new()
            };
            lines.push(Line::from(vec![Span::styled("result? ", dim), Span::raw(format!("#{} {}{more}", s.id, s.goal))]));
        }
        if let Some(q) = st.quiet_until {
            lines.push(Line::from(Span::styled(format!("quiet until {}", &rfc3339(app.svc.clock(), q)[11..16]), dim)));
        }
    }
    if let Some(s) = app.sync.as_ref().map(|l| l.state()) {
        match s {
            State::Trouble(e) => lines.push(Line::from(Span::styled(format!("sync: {e}"), dim))),
            State::Failed(e) => lines.push(Line::from(Span::styled(format!("sync stopped: {e}"), Style::default().fg(Color::Yellow)))),
            State::Ok => {}
        }
    }
    if app.past {
        lines = past_lines(app);
    }
    let title = app.status.as_ref().map(status::render).unwrap_or_default();
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(" dwa ").title_bottom(Line::from(Span::styled(title, dim)))),
        main,
    );
    if app.menu && !app.past {
        draw_menu(f, app, main);
    }
    let mut said = vec![Span::raw(app.flash.clone())];
    if app.hint() {
        said.push(Span::styled(if app.flash.is_empty() { "U reverts" } else { " · U reverts" }, dim));
    }
    f.render_widget(Paragraph::new(Line::from(said)), flash);
    if let Some((ask, text)) = &app.ask {
        f.render_widget(Paragraph::new(format!("{}: {text}▏", ask.prompt())).style(Style::default().fg(ACCENT)), input);
    }
    f.render_widget(Paragraph::new(help(app)).style(dim).wrap(Wrap { trim: true }), keys);
}

/// @tui/past-lines: one line per session of the past list, the selected one marked.
fn past_lines(app: &App) -> Vec<Line<'static>> {
    let dim = Style::default().fg(Color::DarkGray);
    let mut lines = vec![Line::from(Span::styled("past sessions, last 7 days", dim))];
    if app.past_rows.is_empty() {
        lines.push(Line::from(Span::styled("none ended", dim)));
    }
    let clock = app.svc.clock();
    for s in &app.past_rows {
        let start = rfc3339(clock, s.started_at);
        let end = s.ended_at.map(|e| rfc3339(clock, e)).unwrap_or_default();
        let outcome = match (&s.result, s.cancelled) {
            (Some(r), _) => format!("→ {r}"),
            (None, true) => "(cancelled)".into(),
            (None, false) => "(result?)".into(),
        };
        let text = format!(" #{} {} {}–{}  {}  {} ", s.id, &start[5..10], &start[11..16], end.get(11..16).unwrap_or(""), s.goal, outcome);
        let style = if app.past_sel == Some(s.id) { Style::default().fg(Color::Black).bg(ACCENT) } else { Style::default() };
        lines.push(Line::styled(text, style));
    }
    lines
}

/// The keys that do something now.
fn help(app: &App) -> String {
    if app.ask.is_some() {
        return "Enter accept · Esc cancel".into();
    }
    if app.past {
        return "↑↓ select · g goal · r result · t times · o reopen · Del remove · U revert · h close · q quit".into();
    }
    let mut keys: Vec<&str> = Vec::new();
    if app.menu {
        keys.extend(["↑↓ +- target", "Enter domain", "d close"]);
    }
    match app.focus() {
        Some(f) => {
            keys.push(if f.running.is_some() { "u break" } else { "u next unit" });
            keys.push(if shows_paused(f) { "space resume" } else { "space pause" });
            if !app.menu {
                keys.push("+- 5 min");
            }
            keys.push("e end");
        }
        None => keys.push("s start"),
    }
    keys.push("b delegate");
    if app.sel_session.is_some() {
        if !app.menu {
            keys.push("Enter go");
        }
        keys.push("m move");
        keys.push("c cancel");
        if app.selected_session().is_some_and(|s| s.kind == Kind::Background) {
            keys.push("x end bg");
        }
    }
    if !app.menu {
        keys.push("d domains");
    }
    if app.status.as_ref().is_some_and(|s| !s.awaiting_result.is_empty()) {
        keys.push("r result");
    }
    keys.extend(["h past", "z quiet", "q quit"]);
    keys.join(" · ")
}

/// @tui/menu-lines: today's lines in a box floating over the top right of `area`.
fn draw_menu(f: &mut Frame, app: &App, area: Rect) {
    let Some(st) = &app.status else { return };
    if area.width < 10 || area.height < 3 {
        return;
    }
    let day = app.svc.today().map(|d| d.date).unwrap_or_default();
    let width = st.today.iter().map(|d| d.domain.as_deref().unwrap_or("(none)").chars().count()).max().unwrap_or(0);
    let texts: Vec<String> = st.today.iter().map(|d| day_line(d, st.focus.as_ref(), day, width)).collect();
    let empty = "no domain yet";
    let content = texts.iter().map(|t| t.chars().count()).chain([empty.len(), " today ".len()]).max().unwrap_or(0);
    let w = (content as u16 + 4).min(area.width);
    let inner = w.saturating_sub(4) as usize;
    let room = area.height.saturating_sub(2) as usize;
    let lines: Vec<Line> = if texts.is_empty() {
        vec![Line::styled(format!(" {empty}"), Style::default().fg(Color::DarkGray))]
    } else {
        // Scroll so the selected line is in view.
        let start = (app.sel + 1).saturating_sub(room);
        texts
            .iter()
            .enumerate()
            .skip(start)
            .take(room)
            .map(|(i, t)| {
                let t: String = t.chars().take(inner).collect();
                let pad = inner.saturating_sub(t.chars().count());
                let style = if i == app.sel { Style::default().fg(Color::Black).bg(ACCENT) } else { Style::default() };
                Line::styled(format!(" {t}{} ", " ".repeat(pad)), style)
            })
            .collect()
    };
    let h = (lines.len() as u16 + 2).min(area.height);
    let rect = Rect { x: area.x + area.width - w, y: area.y, width: w, height: h };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(" today ", Style::default().fg(ACCENT).bold()));
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

/// 3x5 block glyphs for the splash's clock.
fn glyph(c: char) -> [&'static str; 5] {
    match c {
        '0' => ["███", "█ █", "█ █", "█ █", "███"],
        '1' => ["  █", "  █", "  █", "  █", "  █"],
        '2' => ["███", "  █", "███", "█  ", "███"],
        '3' => ["███", "  █", "███", "  █", "███"],
        '4' => ["█ █", "█ █", "███", "  █", "  █"],
        '5' => ["███", "█  ", "███", "  █", "███"],
        '6' => ["███", "█  ", "███", "█ █", "███"],
        '7' => ["███", "  █", "  █", "  █", "  █"],
        '8' => ["███", "█ █", "███", "█ █", "███"],
        '9' => ["███", "█ █", "███", "  █", "███"],
        ':' => [" ", "█", " ", "█", " "],
        '+' => ["   ", " █ ", "███", " █ ", "   "],
        _ => ["   "; 5],
    }
}

/// `text` in block glyphs, or `None` when it doesn't fit in `width`.
fn big(text: &str, width: usize) -> Option<Vec<String>> {
    let rows: Vec<String> = (0..5).map(|r| text.chars().map(|c| glyph(c)[r]).collect::<Vec<_>>().join(" ")).collect();
    (rows[0].chars().count() <= width).then_some(rows)
}

/// @tui/splash-due, @tui/splash-over: alone on a colored screen, but for why a key failed.
fn draw_splash(f: &mut Frame, app: &App, s: Splash) {
    let area = f.area();
    let Some(fc) = app.focus() else { return };
    let (what, over, length, bg, keys) = match (s.kind, fc.running, fc.brk) {
        (SplashKind::Due, Some(r), _) => ("BREAK DUE", r.due_for, format!("focus unit {}", mins(r.length)), Color::Yellow, "space take the break · + 5 min more · other keys: back"),
        (SplashKind::Over, _, Some(b)) => ("BREAK OVER", b.over_for, format!("break {}", mins(b.length)), ACCENT, "space next unit · e end · + 5 min more · other keys: back"),
        _ => return,
    };
    let base = Style::default().fg(Color::Black).bg(bg);
    f.render_widget(Block::default().style(base), area);
    let w = area.width.saturating_sub(2) as usize;
    let clock = format!("+{}", fmt_clock(over));
    let mut lines = vec![Line::styled(what, base.bold()), Line::raw("")];
    match big(&clock, w) {
        Some(rows) => lines.extend(rows.into_iter().map(|r| Line::styled(r, base.bold()))),
        None => lines.push(Line::styled(clock, base.bold())),
    }
    lines.push(Line::styled(format!("{} over", mins(over)), base));
    lines.push(Line::raw(""));
    lines.push(Line::styled(length, base));
    lines.push(Line::styled(fc.session.goal.clone(), base));
    let h = lines.len() as u16;
    let body = Rect { y: area.y + area.height.saturating_sub(h + 4) / 2, height: h.min(area.height), ..area };
    // Untrimmed, so the clock's rows keep their leading spaces and stay aligned.
    f.render_widget(Paragraph::new(lines).centered().wrap(Wrap { trim: false }), body);
    let bottom = |n: u16, h: u16| Rect { y: area.y + area.height.saturating_sub(n), height: h.min(area.height), ..area };
    // @tui/pane-fail: why a key failed shows on the splash too.
    if app.flash.starts_with('✗') {
        f.render_widget(Paragraph::new(Line::styled(app.flash.clone(), base.bold())).centered(), bottom(3, 1));
    }
    f.render_widget(Paragraph::new(Line::styled(keys, base)).centered().wrap(Wrap { trim: true }), bottom(2, 2));
}

pub fn run(svc: Svc, sync: Option<Live>) -> (Result<()>, Option<Live>) {
    let mut app = App::new(svc, sync);
    let mut terminal = ratatui::init();
    let mut last_tick = app.svc.now();
    let result = (|| -> Result<()> {
        while !app.quit {
            // What a merge did that the person should know (@sync/merge-ids-move, @sync/merge-clash).
            if let Some(n) = app.sync.as_ref().map(|l| l.take_notes()).and_then(|n| n.into_iter().last()) {
                app.flash = format!("sync: {n}");
            }
            if app.last_read.elapsed() >= Duration::from_secs(1) {
                let now = app.svc.now();
                if now - last_tick > 120 {
                    // The machine slept: sync now (@sync/sync-pane).
                    if let Some(l) = &app.sync {
                        l.woke();
                    }
                }
                last_tick = now;
                app.read();
            }
            terminal.draw(|f| draw(f, &app))?;
            if event::poll(Duration::from_millis(200))? {
                if let Event::Key(k) = event::read()? {
                    // Windows reports key releases too.
                    if k.kind == KeyEventKind::Press {
                        app.on_key(k.code, k.modifiers);
                    }
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    (result, app.sync.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::model::Unit;
    use dwa_core::service::{Service, UnitView};
    use dwa_core::store::Store;
    use dwa_core::time::{Clock, FixedClock};
    use dwa_store::SqliteStore;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    fn day(domain: Option<&str>, strategy: Option<Strategy>, sessions: &[u32], background: u32, target: Option<u32>, last: Option<&str>) -> DomainDay {
        DomainDay {
            domain: domain.map(str::to_string),
            strategy,
            done: sessions.iter().sum(),
            sessions: sessions.to_vec(),
            background,
            target,
            last_day: last.map(|l| NaiveDate::parse_from_str(l, "%Y-%m-%d").unwrap()),
        }
    }

    fn focus_view(domain: Option<&str>, running: bool) -> FocusView {
        let session = Session {
            id: 1,
            kind: Kind::Focus,
            parent: None,
            domain: domain.map(str::to_string),
            project: None,
            task: None,
            folder: None,
            branch: None,
            agent_session: None,
            goal: "g".into(),
            result: None,
            result_at: None,
            cancelled: false,
            started_at: 0,
            ended_at: None,
        };
        let unit = Unit { id: 1, ..Default::default() };
        let running = running.then_some(UnitView { unit, length: 60, meant: 2700, due: false, due_for: 0, paused: None, paused_for: 0 });
        FocusView { session, agent: None, units: 1, running, brk: None }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
    }

    #[test]
    fn circles_grouped_by_session_with_running_unit_background_and_to_go() {
        let d = day(Some("work"), Some(Strategy::Daily), &[3, 1, 0], 2, Some(6), None);
        assert_eq!(day_line(&d, Some(&focus_view(Some("work"), true)), today(), 4), "work ●●● ● ◐ ◆◆ ○ 4/6");
        // Between units, the active session's empty group isn't shown.
        assert_eq!(day_line(&d, Some(&focus_view(Some("work"), false)), today(), 4), "work ●●● ● ◆◆ ○○ 4/6");
        // A running unit in another domain doesn't show here.
        assert_eq!(day_line(&d, Some(&focus_view(Some("music"), true)), today(), 6), "work   ●●● ● ◆◆ ○○ 4/6");
        let none = day(None, None, &[1], 0, None, Some("2026-12-03"));
        assert_eq!(day_line(&none, Some(&focus_view(None, true)), today(), 6), "(none) ●◐");
        let met = day(Some("work"), Some(Strategy::Daily), &[2, 3], 0, Some(4), None);
        assert_eq!(day_line(&met, None, today(), 4), "work ●● ●●● 5/4");
    }

    #[test]
    fn a_free_domain_shows_how_long_ago_unless_units_or_background_count_today() {
        let free = |last| day(Some("guitar"), Some(Strategy::Free), &[], 0, None, last);
        assert_eq!(day_line(&free(Some("2026-11-21")), None, today(), 6), "guitar 12 days ago");
        assert_eq!(day_line(&free(Some("2026-12-02")), None, today(), 6), "guitar 1 day ago");
        assert_eq!(day_line(&free(None), None, today(), 6), "guitar never");
        let practised = day(Some("guitar"), Some(Strategy::Free), &[2], 0, None, Some("2026-12-03"));
        assert_eq!(day_line(&practised, None, today(), 6), "guitar ●●");
        let bg_only = day(Some("guitar"), Some(Strategy::Free), &[], 1, None, Some("2026-12-03"));
        assert_eq!(day_line(&bg_only, None, today(), 6), "guitar ◆");
    }

    /// A clock the test moves while the pane holds the service.
    struct Shared(Arc<FixedClock>);

    impl Clock for Shared {
        fn now(&self) -> Ts {
            self.0.now()
        }
        fn utc_offset(&self, ts: Ts) -> i32 {
            self.0.utc_offset(ts)
        }
    }

    /// A pane on a fresh state at 2026-12-03 09:00 UTC, quiet so no test rings, and its clock.
    fn pane() -> (App, Arc<FixedClock>) {
        let clock = Arc::new(FixedClock::parse("2026-12-03T09:00:00+00:00").unwrap());
        let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(Shared(clock.clone())));
        svc.set_quiet(Some(24 * 60)).unwrap();
        (App::new(svc, None), clock)
    }

    fn start(app: &mut App) {
        let a = Start { goal: Some("g".into()), ..Default::default() };
        app.svc.start(a).unwrap();
        app.read();
    }

    fn key(app: &mut App, c: char) {
        app.on_key(KeyCode::Char(c), KeyModifiers::NONE);
    }

    fn enter_text(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_key(KeyCode::Char(c), KeyModifiers::NONE);
        }
        app.on_key(KeyCode::Enter, KeyModifiers::NONE);
    }

    fn later(app: &mut App, clock: &FixedClock, minutes: i64) {
        clock.advance(minutes * 60);
        app.read();
    }

    fn unit_extension(app: &App) -> i64 {
        app.focus().and_then(|f| f.running).map(|r| r.unit.extension).unwrap()
    }

    /// @tui/pane-quit, @tui/pane-key-order: in raw mode Ctrl+C reaches the pane as `c` with
    /// Ctrl held; it closes the pane, where it used to cancel the selected session.
    #[test]
    fn ctrl_c_closes_the_pane_and_other_held_keys_do_nothing() {
        let (mut app, _clock) = pane();
        start(&mut app);
        for c in ['u', 'e', 'x', 'm', 'd', ' '] {
            app.on_key(KeyCode::Char(c), KeyModifiers::CONTROL);
        }
        for c in ['u', 'e', 'x', 'c', 'm', 'd', ' '] {
            app.on_key(KeyCode::Char(c), KeyModifiers::ALT);
        }
        app.read();
        assert!(!app.quit && app.ask.is_none() && !app.menu);
        assert!(app.focus().is_some_and(|f| f.running.is_some()), "the focus session and its unit are as they were");

        // While the pane asks something, Ctrl+C still closes it, and AltGr (Ctrl+Alt) types.
        key(&mut app, 'e');
        app.on_key(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT);
        assert_eq!(app.ask.as_ref().map(|(_, t)| t.as_str()), Some("@"));
        app.on_key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(app.quit);
        app.read();
        assert!(app.focus().is_some(), "closing changed nothing");

        let (mut app, _clock) = pane();
        key(&mut app, 'q');
        assert!(app.quit);
    }

    /// @tui/pane-sessions: an agent recorded on another machine shows that machine.
    #[test]
    fn an_agent_on_another_machine_shows_where() {
        let a = |machine: Option<&str>| AgentSession {
            id: "a".into(),
            kind: "claude".into(),
            folder: None,
            state: AgentState::Waiting,
            since: 0,
            machine: machine.map(str::to_string),
        };
        assert_eq!(agent_label(Some(&a(Some("laptop"))), 120, Some("desktop")), "waiting 2m on laptop");
        assert_eq!(agent_label(Some(&a(Some("desktop"))), 120, Some("desktop")), "waiting 2m");
        assert_eq!(agent_label(Some(&a(None)), 120, Some("desktop")), "waiting 2m");
    }

    #[test]
    fn the_menu_is_open_without_a_session_and_d_toggles_it() {
        let (mut app, _) = pane();
        assert!(app.menu, "open when the pane opens with no session");
        start(&mut app);
        assert!(!app.menu, "closed when a session starts");
        key(&mut app, 'd');
        assert!(app.menu);
        app.read();
        assert!(app.menu, "stays as it is between those moments");
        // Moving on to a new focus session leaves the menu as it is (@tui/menu-default).
        app.svc.move_on(Start { goal: Some("next".into()), ..Default::default() }).unwrap();
        app.read();
        assert!(app.menu, "move keeps menu state");
        key(&mut app, 'd');
        assert!(!app.menu);
        app.svc.end(None, None).unwrap();
        app.read();
        assert!(app.menu, "open when the session ends");
    }

    #[test]
    fn plus_extends_outside_the_menu_and_sets_the_target_in_it() {
        let (mut app, _) = pane();
        app.svc.set_target("work", "2", false).unwrap();
        start(&mut app);
        key(&mut app, '+');
        assert_eq!(unit_extension(&app), 5);
        key(&mut app, '-');
        key(&mut app, '-');
        assert_eq!(unit_extension(&app), -5);
        key(&mut app, 'd');
        key(&mut app, '+');
        assert_eq!(unit_extension(&app), -5, "in the menu, + is the target's");
        assert_eq!(app.status.as_ref().unwrap().today[0].target, Some(3));
    }

    #[test]
    fn the_due_splash_closes_on_another_key_and_returns_when_the_extension_changes() {
        let (mut app, clock) = pane();
        start(&mut app);
        later(&mut app, &clock, 44);
        assert_eq!(app.splash(), None);
        later(&mut app, &clock, 1);
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Due));
        key(&mut app, 'k');
        assert_eq!(app.splash(), None, "closed");
        later(&mut app, &clock, 1);
        assert_eq!(app.splash(), None, "not again for the same unit and extension");
        app.svc.extend("0").unwrap();
        app.read();
        assert_eq!(app.splash(), None, "0 minutes change no extension");
        app.svc.extend("1").unwrap();
        app.svc.extend("-1").unwrap();
        app.read();
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Due), "its extension changed since, even if back to what it was");
    }

    #[test]
    fn the_splash_keys() {
        let (mut app, clock) = pane();
        start(&mut app);
        later(&mut app, &clock, 48);
        key(&mut app, '+');
        assert_eq!(unit_extension(&app), 5);
        assert_eq!(app.splash(), None, "48 minutes of 50");
        later(&mut app, &clock, 2);
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Due), "due again at 50");
        key(&mut app, '-');
        assert_eq!(app.splash(), None, "- isn't offered: it closes the splash");
        assert_eq!(unit_extension(&app), 5);
        app.closed = None;
        key(&mut app, ' ');
        assert!(app.focus().unwrap().running.is_none(), "space ends the unit");
        later(&mut app, &clock, 10);
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Over));
        key(&mut app, 'e');
        assert!(matches!(app.ask, Some((Ask::EndFocus, _))));
        assert_eq!(app.splash(), None, "never while the pane asks something");
        app.on_key(KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, ' ');
        assert!(app.focus().unwrap().running.is_some(), "space starts the next unit");
    }

    #[test]
    fn u_takes_the_break_and_starts_the_next_unit_by_what_the_pane_shows() {
        let (mut app, clock) = pane();
        key(&mut app, 'u');
        assert!(app.focus().is_none() && app.ask.is_none(), "no session: u does nothing");
        start(&mut app);
        later(&mut app, &clock, 30);
        key(&mut app, 'u');
        assert!(app.focus().unwrap().running.is_none(), "a break");
        key(&mut app, 'u');
        assert!(app.focus().unwrap().running.is_some(), "the next unit");
        later(&mut app, &clock, 30);
        assert_eq!(app.focus().unwrap().units, 2, "two units of 30 minutes");
        // Another frontend ends the unit before this pane reads it: u fails, starts nothing.
        app.svc.stop_unit().unwrap();
        key(&mut app, 'u');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert_eq!(app.focus().unwrap().units, 2);
        assert!(app.focus().unwrap().running.is_none());
    }

    #[test]
    fn u_reverts_what_this_pane_did_with_a_hint_and_nothing_else() {
        let (mut app, clock) = pane();
        start(&mut app);
        later(&mut app, &clock, 30);
        key(&mut app, 'u'); // ends the unit: revertible, no question
        assert!(app.ask.is_none());
        assert!(app.hint(), "the hint shows");
        key(&mut app, 'd'); // any next key takes the hint away
        assert!(!app.hint());
        later(&mut app, &clock, 2);
        key(&mut app, 'U');
        assert!(app.flash.contains("dwa stop"), "{}", app.flash);
        assert!(app.focus().unwrap().running.is_some(), "the unit runs again");
        // Nothing left to revert.
        key(&mut app, 'U');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);

        // What another frontend did is not this pane's to revert (@tui/pane-revert).
        app.svc.stop_unit().unwrap();
        app.read();
        key(&mut app, 'U');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert!(app.focus().unwrap().running.is_none());

        // Nor is this pane's, once another frontend changed the state since.
        key(&mut app, 'u'); // starts the next unit: not revertible
        key(&mut app, 'u'); // ends it
        app.svc.set_quiet(None).unwrap();
        key(&mut app, 'U');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert!(app.focus().unwrap().running.is_none());
    }

    #[test]
    fn the_past_list_changes_reopens_and_removes_sessions() {
        let (mut app, clock) = pane();
        app.svc.set_setting("min-unit-length", Some("0")).unwrap();
        start(&mut app);
        later(&mut app, &clock, 30);
        app.svc.end(None, Some("r1".into())).unwrap();
        later(&mut app, &clock, 5);
        app.svc.start(Start { goal: Some("second".into()), ..Default::default() }).unwrap();
        later(&mut app, &clock, 20);
        app.svc.end(None, None).unwrap();
        app.read();
        key(&mut app, 'h');
        assert!(app.past);
        assert_eq!(app.past_rows.iter().map(|s| s.id).collect::<Vec<_>>(), vec![2, 1], "most recently ended first");
        assert_eq!(app.past_sel, Some(2));
        // Keys outside the list's do nothing while it is open (@tui/pane-key-order).
        key(&mut app, 's');
        assert!(app.ask.is_none());
        // `g` offers the goal; the answer changes it.
        key(&mut app, 'g');
        assert_eq!(app.ask.as_ref().map(|(_, t)| t.as_str()), Some("second"));
        enter_text(&mut app, "!");
        assert_eq!(app.svc.session(2).unwrap().goal, "second!");
        assert!(app.hint());
        // `r` gives it a result.
        key(&mut app, 'r');
        enter_text(&mut app, "r2");
        assert_eq!(app.svc.session(2).unwrap().result.as_deref(), Some("r2"));
        // `t`: the start as offered stays, the end changes.
        key(&mut app, 't');
        assert_eq!(app.ask.as_ref().map(|(_, t)| t.as_str()), Some("09:35"));
        app.on_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.ask.as_ref().map(|(_, t)| t.as_str()), Some("09:55"));
        for _ in 0..5 {
            app.on_key(KeyCode::Backspace, KeyModifiers::NONE);
        }
        enter_text(&mut app, "09:50");
        let s = app.svc.session(2).unwrap();
        assert_eq!(s.ended_at.unwrap() - s.started_at, 15 * 60);
        // Delete removes it at once; `U` brings it back.
        app.on_key(KeyCode::Delete, KeyModifiers::NONE);
        assert!(app.ask.is_none());
        assert!(app.svc.session(2).is_err());
        assert_eq!(app.past_sel, Some(1), "the first line once the selected one is gone");
        key(&mut app, 'U');
        assert_eq!(app.svc.session(2).unwrap().goal, "second!");
        // `o` reopens the selected one: here it fails, a later focus session started.
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        app.on_key(KeyCode::Up, KeyModifiers::NONE);
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.past_sel, Some(1));
        key(&mut app, 'o');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        app.on_key(KeyCode::Up, KeyModifiers::NONE);
        key(&mut app, 'o');
        assert!(app.svc.session(2).unwrap().is_active());
        assert_eq!(app.past_rows.iter().map(|s| s.id).collect::<Vec<_>>(), vec![1]);
        app.on_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.past);
    }

    #[test]
    fn c_cancels_the_selected_session_of_either_kind() {
        let (mut app, _clock) = pane();
        key(&mut app, 'd'); // close menu
        key(&mut app, 'c'); // no line selected: nothing (@tui/pane-no-line)
        assert!(app.flash.is_empty());
        start(&mut app);
        app.svc.delegate(Start { goal: Some("bg".into()), project: Some("p".into()), ..Default::default() }).unwrap();
        app.read();
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.sel_session, Some(2));
        key(&mut app, 'c');
        assert!(app.ask.is_none(), "cancelling asks for no result");
        assert!(app.svc.session(2).unwrap().cancelled);
        assert!(app.status.as_ref().unwrap().awaiting_result.is_empty());
        assert_eq!(app.sel_session, Some(1));
        key(&mut app, 'c');
        let s = app.svc.session(1).unwrap();
        assert!(s.cancelled && !s.is_active(), "the focus session too");
        assert!(app.status.as_ref().unwrap().awaiting_result.is_empty());
    }

    #[test]
    fn session_lines_selection_x_and_m_and_a_break_hides_background() {
        let (mut app, clock) = pane();
        // No line selected: Enter, x, m do nothing (@tui/pane-no-line).
        key(&mut app, 'd'); // close menu
        key(&mut app, 'x');
        key(&mut app, 'm');
        app.on_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.ask.is_none() && app.flash.is_empty());

        start(&mut app);
        app.svc
            .delegate(Start {
                goal: Some("bg1".into()),
                project: Some("p".into()),
                agent_session: Some("ag-1".into()),
                ..Default::default()
            })
            .unwrap();
        app.svc.agent_report("waiting", "ag-1").unwrap();
        later(&mut app, &clock, 7);
        assert_eq!(app.sel_session, Some(1));
        // `x` on the focus session does nothing (@tui/pane-no-line).
        key(&mut app, 'x');
        assert!(app.ask.is_none());

        // Move down to the background session; render shows waiting minutes.
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.sel_session, Some(2));
        let st = app.status.as_ref().unwrap();
        let rows = visible_sessions(st);
        assert_eq!(rows.len(), 2);
        assert!(session_line(rows[0].session, rows[0].agent, rows[0].timer.as_deref(), app.svc.now(), None).contains("no agent"));
        assert!(session_line(rows[1].session, rows[1].agent, rows[1].timer.as_deref(), app.svc.now(), None).contains("waiting 7m"));

        // A break hides background lines and resets selection to focus (@tui/pane-sessions, @tui/pane-select).
        key(&mut app, 'u');
        assert_eq!(visible_sessions(app.status.as_ref().unwrap()).len(), 1);
        assert_eq!(app.sel_session, Some(1));
        key(&mut app, 'u'); // the next unit
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.sel_session, Some(2));

        // `m` moves on from the selected background session (@tui/pane-move).
        key(&mut app, 'm');
        assert_eq!(app.ask.as_ref().unwrap().0.prompt(), GOAL_PROMPT);
        enter_text(&mut app, "take up bg1");
        enter_text(&mut app, "bg1 done");
        enter_text(&mut app, ""); // task
        enter_text(&mut app, ""); // project -> inherits "p"
        assert_eq!(app.focus().unwrap().session.goal, "take up bg1");
        assert_eq!(app.focus().unwrap().session.parent, Some(2));
        assert_eq!(app.focus().unwrap().session.project.as_deref(), Some("p"));
        assert!(app.status.as_ref().unwrap().background.is_empty());

        // Another background session ended with `x` (@tui/pane-end-session).
        app.svc.delegate(Start { goal: Some("bg2".into()), ..Default::default() }).unwrap();
        app.read();
        app.on_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.sel_session, Some(4));
        key(&mut app, 'x');
        enter_text(&mut app, "bg2 done");
        assert!(app.status.as_ref().unwrap().background.is_empty());
        assert_eq!(app.sel_session, Some(3), "selection returns to first visible line");
    }

    #[test]
    fn space_pauses_and_resumes_by_what_the_pane_shows() {
        let (mut app, clock) = pane();
        key(&mut app, ' ');
        assert!(app.flash.is_empty(), "no session: space does nothing");
        start(&mut app);
        later(&mut app, &clock, 20);
        key(&mut app, ' ');
        let r = app.focus().unwrap().running.unwrap();
        assert!(r.paused.is_some(), "{}", app.flash);
        let line = |app: &App| {
            let rows = visible_sessions(app.status.as_ref().unwrap());
            session_line(rows[0].session, rows[0].agent, rows[0].timer.as_deref(), app.svc.now(), None)
        };
        later(&mut app, &clock, 30);
        assert!(line(&app).contains("⏸ 20:00 paused"), "{}", line(&app));
        assert_eq!(app.splash(), None, "paused at 20 minutes for 30: not due");
        key(&mut app, ' ');
        assert!(app.focus().unwrap().running.unwrap().paused.is_none(), "{}", app.flash);
        later(&mut app, &clock, 25);
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Due), "45 minutes of focus");
        app.closed = app.splash();
        // In the break, space pauses the break.
        app.svc.stop_unit().unwrap();
        app.read();
        key(&mut app, ' ');
        assert!(app.focus().unwrap().brk.unwrap().paused.is_some());
        assert!(line(&app).contains("⏸ break 00:00 paused"), "{}", line(&app));
        // Another frontend resumes before this pane reads it: space fails, pauses nothing.
        app.svc.resume().unwrap();
        key(&mut app, ' ');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert!(app.svc.store().lasting_pause().unwrap().is_none());
        // And one that pauses before this pane reads it: space fails, resumes nothing.
        app.svc.pause().unwrap();
        key(&mut app, ' ');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert!(app.svc.store().lasting_pause().unwrap().is_some());
    }

    #[test]
    fn start_asks_for_goal_with_expected_prompt_and_no_expect_step() {
        let (mut app, _) = pane();
        key(&mut app, 's');
        assert_eq!(app.ask.as_ref().unwrap().0.prompt(), GOAL_PROMPT);
        enter_text(&mut app, "ship it");
        assert!(matches!(app.ask, Some((Ask::StartTask { .. }, _))));
        enter_text(&mut app, "t#1");
        assert!(matches!(app.ask, Some((Ask::StartProject { .. }, _))));
        enter_text(&mut app, "proj");
        assert_eq!(app.focus().unwrap().session.goal, "ship it");
        assert_eq!(app.focus().unwrap().session.task.as_deref(), Some("t#1"));
        assert_eq!(app.focus().unwrap().session.project.as_deref(), Some("proj"));
    }

    #[test]
    fn the_menu_floats_over_the_pane_and_the_splash_covers_it() {
        let (mut app, clock) = pane();
        app.svc.set_target("work", "2", false).unwrap();
        app.read();
        let mut t = Terminal::new(TestBackend::new(36, 14)).unwrap();
        let screen = |t: &mut Terminal<TestBackend>, app: &App| {
            t.draw(|f| draw(f, app)).unwrap();
            let b = t.backend().buffer().clone();
            (0..b.area.height).map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
        };
        let s = screen(&mut t, &app);
        assert!(s.contains("╭ today ") && s.contains("work ○○ 0/2"), "{s}");
        start(&mut app);
        later(&mut app, &clock, 46);
        let s = screen(&mut t, &app);
        assert!(s.contains("BREAK DUE") && s.contains("1 min over") && s.contains("focus unit 46 min"), "{s}");
        assert!(!s.contains("today"), "{s}");
    }
}
