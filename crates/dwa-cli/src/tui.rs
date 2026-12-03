//! The pane (spec/tui.medl): a narrow terminal interface beside the editor and the agents.
//!
//! It keeps none of the state: every second it reads it again, so a change made by another
//! pane or an agent's command shows within a second (@dwa/state-live). What it keeps is how it
//! shows it: whether the domains menu is open, the selected line, and a splash closed in it.

use crate::sync::{Live, State};
use crate::{notify, project, status, Svc};
use anyhow::Result;
use chrono::NaiveDate;
use dwa_core::model::{Id, Strategy};
use dwa_core::service::{ActiveView, DomainDay, StartArgs, StatusView};
use dwa_core::store::Extended;
use dwa_core::time::{fmt_clock, rfc3339};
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

/// What the text field at the bottom is asking for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Goal,
    Expect { goal: String },
    Task { goal: String, expect: String },
    /// `folder`: the pane's folder project, looked up once.
    Project { goal: String, expect: String, task: String, folder: Option<String> },
    /// The domain to put `project` in (@tui/menu-project).
    Domain { project: String },
    EndResult,
    Result,
}

impl Ask {
    fn prompt(&self) -> String {
        match self {
            Ask::Goal => "goal".into(),
            Ask::Expect { .. } => "you expect".into(),
            Ask::Task { .. } => "task (optional)".into(),
            Ask::Project { folder, .. } => format!("project (empty: {})", folder.as_deref().unwrap_or("none")),
            Ask::Domain { project } => format!("domain of {project} (empty: none)"),
            Ask::EndResult => "result (empty: later)".into(),
            Ask::Result => "result".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SplashKind {
    /// The running unit is due (@tui/splash-due).
    Due,
    /// The pause is over (@tui/splash-over).
    Over,
}

/// A splash and what it is about: the running unit, or the unit the pause follows, and how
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
        let a = st.active.as_ref()?;
        match (a.running, a.pause) {
            (Some(r), _) if r.due => Some(Splash { kind: SplashKind::Due, unit: r.unit.id, extended: r.unit.extended }),
            (None, Some(p)) if p.over => Some(Splash { kind: SplashKind::Over, unit: p.after.id, extended: p.after.extended }),
            _ => None,
        }
    }
}

struct App {
    svc: Svc,
    sync: Option<Live>,
    status: Option<StatusView>,
    /// The domains menu is open (@tui/menu-default, @tui/menu-toggle).
    menu: bool,
    /// The active session at the last read, once read: one starting or ending moves the menu.
    seen: Option<Option<Id>>,
    /// The selected line of the menu (@tui/menu-select).
    sel: usize,
    /// The splash the person closed in this pane (@tui/splash-hold).
    closed: Option<Splash>,
    ask: Option<(Ask, String)>,
    flash: String,
    quit: bool,
    last_read: Instant,
}

impl App {
    fn new(svc: Svc, sync: Option<Live>) -> App {
        let mut app = App {
            svc,
            sync,
            status: None,
            menu: false,
            seen: None,
            sel: 0,
            closed: None,
            ask: None,
            flash: String::new(),
            quit: false,
            last_read: Instant::now(),
        };
        app.read();
        app
    }

    fn read(&mut self) {
        self.last_read = Instant::now();
        match self.svc.take_due_alert() {
            Ok(Some((s, _))) => notify::alert("Pause due", &format!("{}: time for a pause", s.goal)),
            Ok(None) => {}
            Err(e) => self.flash = format!("{e}"),
        }
        match self.svc.status() {
            Ok(st) => {
                self.sel = self.sel.min(st.today.len().saturating_sub(1));
                // @tui/menu-default: open with no session, closed with one, at either change.
                let active = st.active.as_ref().map(|a| a.session.id);
                if self.seen != Some(active) {
                    self.menu = active.is_none();
                }
                self.seen = Some(active);
                self.status = Some(st);
            }
            Err(e) => self.flash = format!("{e}"),
        }
    }

    fn done<T>(&mut self, r: dwa_core::Result<T>, ok: impl FnOnce(T) -> String) {
        self.flash = match r {
            Ok(v) => ok(v),
            Err(e) => format!("✗ {e}"),
        };
        self.read();
    }

    fn active(&self) -> Option<&ActiveView> {
        self.status.as_ref().and_then(|s| s.active.as_ref())
    }

    /// Sync asks whether to take over from another machine.
    fn sync_asks(&self) -> bool {
        self.sync.as_ref().is_some_and(|l| matches!(l.state(), State::Ask { .. }))
    }

    /// The splash to show now (@tui/splash-due, @tui/splash-over): never while the pane asks
    /// something, nor one closed in it (@tui/splash-hold).
    fn splash(&self) -> Option<Splash> {
        if self.ask.is_some() || self.sync_asks() {
            return None;
        }
        Splash::of(self.status.as_ref()?).filter(|s| self.closed != Some(*s))
    }

    /// @tui/pane-fail: until sync has checked the remote, the pane can't write the state yet.
    fn can_write(&mut self) -> bool {
        if self.sync.as_ref().is_some_and(|l| l.state().blocks_writes()) {
            self.flash = "✗ waiting for sync to check the remote…".into();
            return false;
        }
        true
    }

    fn submit(&mut self, ask: Ask, text: String) {
        let text = text.trim().to_string();
        match ask {
            Ask::Goal if text.is_empty() => self.flash = "✗ a work session needs a goal".into(),
            Ask::Goal => self.ask = Some((Ask::Expect { goal: text }, String::new())),
            Ask::Expect { .. } if text.is_empty() => {
                self.flash = "✗ a work session needs an expectation".into();
                self.ask = Some((ask, String::new()));
            }
            Ask::Expect { goal } => self.ask = Some((Ask::Task { goal, expect: text }, String::new())),
            Ask::Task { goal, expect } => self.ask = Some((Ask::Project { goal, expect, task: text, folder: project::current() }, String::new())),
            // @tui/pane-start
            Ask::Project { goal, expect, task, folder } => {
                let project = Some(text).filter(|p| !p.is_empty()).or(folder);
                let a = StartArgs { goal: Some(goal), expectation: Some(expect), project, task: Some(task) };
                let r = self.svc.start(a);
                self.done(r, |s| format!("started: {}", s.goal));
            }
            Ask::Domain { project } => {
                let r = self.svc.set_project_domain(Some(project), &text);
                self.done(r, |(p, d)| format!("{p}: {}", d.as_deref().unwrap_or("no domain")));
            }
            // @tui/pane-keys: `e`, with or without a result
            Ask::EndResult => {
                let r = self.svc.end(Some(text));
                self.done(r, |s| format!("ended: {}", s.goal));
            }
            Ask::Result => {
                let r = self.svc.add_result(&text);
                self.done(r, |s| format!("result recorded for: {}", s.goal));
            }
        }
    }

    /// @tui/pane-key-order: an answer, then the take-over question, then a splash, then the
    /// menu's keys while it is open, then the pane's.
    fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if let Some((ask, mut text)) = self.ask.take() {
            match code {
                KeyCode::Esc => self.flash.clear(),
                KeyCode::Enter => self.submit(ask, text),
                KeyCode::Backspace => {
                    text.pop();
                    self.ask = Some((ask, text));
                }
                KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) => {
                    text.push(c);
                    self.ask = Some((ask, text));
                }
                _ => self.ask = Some((ask, text)),
            }
            return;
        }
        if let (true, Some(live)) = (self.sync_asks(), &self.sync) {
            match code {
                KeyCode::Char('y' | 'Y') => live.answer(true),
                KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => live.answer(false),
                _ => {}
            }
            return;
        }
        if let Some(s) = self.splash() {
            match (s.kind, code) {
                (SplashKind::Due, KeyCode::Char(' ')) => self.stop_unit(),
                (SplashKind::Over, KeyCode::Char(' ')) => self.start_unit(),
                (SplashKind::Over, KeyCode::Char('e')) => self.ask_result(),
                (_, KeyCode::Char('+' | '=')) => self.extend(STEP),
                // @tui/splash-close
                _ => self.closed = Some(s),
            }
            return;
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
        let active = self.active().is_some();
        match code {
            KeyCode::Char('q') => self.quit = true,
            // @tui/menu-toggle
            KeyCode::Char('d') => self.menu = !self.menu,
            KeyCode::Char('s') if !active && self.can_write() => self.ask = Some((Ask::Goal, String::new())),
            // @tui/pane-keys: by what the pane shows; if that changed meanwhile, the command fails.
            KeyCode::Char(' ') if self.active().is_some_and(|a| a.running.is_some()) => self.stop_unit(),
            KeyCode::Char(' ') if active => self.start_unit(),
            KeyCode::Char('e') if active => self.ask_result(),
            KeyCode::Char('+' | '=') => self.extend(STEP),
            KeyCode::Char('-') => self.extend(-STEP),
            KeyCode::Char('r') if self.status.as_ref().is_some_and(|s| s.awaiting_result.is_some()) && self.can_write() => {
                self.ask = Some((Ask::Result, String::new()))
            }
            KeyCode::Char('z') if self.can_write() => {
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

    /// @tui/pane-keys: `Space` while a unit runs
    fn stop_unit(&mut self) {
        if self.can_write() {
            let r = self.svc.stop_unit();
            self.done(r, |u| format!("work unit ended after {} min: take a pause", u.length(0) / 60));
        }
    }

    /// @tui/pane-keys: `Space` while none runs
    fn start_unit(&mut self) {
        if self.can_write() {
            let r = self.svc.start_unit();
            self.done(r, |_| "work unit started".into());
        }
    }

    /// @tui/pane-keys: `e` asks for the result (@session/end-result), empty for none.
    fn ask_result(&mut self) {
        if self.can_write() {
            self.ask = Some((Ask::EndResult, String::new()));
        }
    }

    /// @tui/pane-extend: the running unit, or the pause, `minutes` more or fewer.
    fn extend(&mut self, minutes: i64) {
        if self.can_write() {
            let r = self.svc.extend(&minutes.to_string());
            let more = if minutes > 0 { "more" } else { "less" };
            self.done(r, |e| match e {
                Extended::Pause(_) => format!("pause: {} min {more}", minutes.abs()),
                _ => format!("work unit: {} min {more}", minutes.abs()),
            });
        }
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
        if self.can_write() {
            let r = self.svc.set_target(&domain, &n.to_string(), true);
            self.done(r, |n| format!("{domain}: {n} work units today"));
        }
    }

    /// @tui/menu-project: the active session's project, or the pane's folder's, into the
    /// domain given, the selected one offered.
    fn ask_domain(&mut self) {
        if !self.can_write() {
            return;
        }
        let project = match self.active() {
            Some(a) => a.session.project.clone(),
            None => project::current(),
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
/// @tui/menu-circles, @tui/menu-running, @tui/menu-to-go, @tui/menu-free).
pub fn day_line(d: &DomainDay, active: Option<&ActiveView>, today: NaiveDate, width: usize) -> String {
    let name = d.domain.as_deref().unwrap_or("(none)");
    // The active session is the last of `sessions` when it is in this domain.
    let running = active.is_some_and(|a| a.running.is_some() && a.session.domain == d.domain);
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
    if let Some(t) = d.target {
        let to_go = t.saturating_sub(d.done + u32::from(running));
        if to_go > 0 {
            parts.push("○".repeat(to_go as usize));
        }
        parts.push(format!("{}/{t}", d.done));
    } else if d.strategy == Some(Strategy::Free) && d.done == 0 {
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
    if let Some(st) = &app.status {
        match &st.active {
            Some(a) => {
                let warn = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
                let (head, style) = match (a.running, a.pause) {
                    (Some(r), _) if r.due => (format!("! PAUSE DUE +{}", fmt_clock(r.due_for)), warn),
                    (Some(r), _) => (format!("● FOCUS {} / {}", fmt_clock(r.length), mins(r.meant)), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    (None, Some(p)) if p.over => (format!("! PAUSE OVER +{}", fmt_clock(p.over_for)), warn),
                    (None, Some(p)) => (format!("‖ PAUSE {} / {}", fmt_clock(p.length), mins(p.meant)), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
                    (None, None) => ("‖ PAUSE".to_string(), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
                };
                lines.push(Line::from(Span::styled(head, style)));
                lines.push(Line::from(vec![Span::styled("goal    ", dim), Span::raw(a.session.goal.clone())]));
                lines.push(Line::from(vec![Span::styled("expect  ", dim), Span::raw(a.session.expectation.clone())]));
                let mut ctx: Vec<String> = a.session.domain.iter().cloned().collect();
                ctx.extend(a.session.project.clone());
                ctx.extend(a.session.task.clone());
                ctx.push(format!("unit {}", a.units));
                lines.push(Line::from(Span::styled(ctx.join(" · "), dim)));
            }
            None => lines.push(Line::from(Span::styled("no work session", dim))),
        }
        if let Some(s) = &st.awaiting_result {
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![Span::styled("result? ", dim), Span::raw(s.goal.clone())]));
        }
        if let Some(q) = st.quiet_until {
            lines.push(Line::from(Span::styled(format!("quiet until {}", &rfc3339(app.svc.clock(), q)[11..16]), dim)));
        }
    }
    if let Some(s) = app.sync.as_ref().map(|l| l.state()) {
        match s {
            State::Trouble(e) => lines.push(Line::from(Span::styled(format!("sync: {e}"), dim))),
            State::Checking => lines.push(Line::from(Span::styled("sync: checking…", dim))),
            State::Ask { machine, since, last } => {
                let last = last.map(|t| format!(", last sync {}", crate::sync::when(t))).unwrap_or_default();
                lines.push(Line::raw(""));
                lines.push(Line::from(Span::styled(
                    format!("{machine} has dwa open (since {}{last}). Take over? y/n", crate::sync::when(since)),
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                )));
            }
            _ => {}
        }
    }
    let title = app.status.as_ref().map(status::render).unwrap_or_default();
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(" dwa ").title_bottom(Line::from(Span::styled(title, dim)))),
        main,
    );
    if app.menu && !app.sync_asks() {
        draw_menu(f, app, main);
    }
    f.render_widget(Paragraph::new(app.flash.clone()), flash);
    if let Some((ask, text)) = &app.ask {
        f.render_widget(Paragraph::new(format!("{}: {text}▏", ask.prompt())).style(Style::default().fg(ACCENT)), input);
    }
    f.render_widget(Paragraph::new(help(app)).style(dim).wrap(Wrap { trim: true }), keys);
}

/// The keys that do something now.
fn help(app: &App) -> String {
    if app.ask.is_some() {
        return "Enter accept · Esc cancel".into();
    }
    if app.sync_asks() {
        return "y take over · n leave it open there".into();
    }
    let mut keys: Vec<&str> = Vec::new();
    if app.menu {
        keys.extend(["↑↓ +- target", "Enter domain", "d close"]);
    }
    match app.active() {
        Some(a) => {
            keys.push(if a.running.is_some() { "space pause" } else { "space next unit" });
            if !app.menu {
                keys.push("+- 5 min");
            }
            keys.push("e end");
        }
        None => keys.push("s start"),
    }
    if !app.menu {
        keys.push("d domains");
    }
    if app.status.as_ref().is_some_and(|s| s.awaiting_result.is_some()) {
        keys.push("r result");
    }
    keys.extend(["z quiet", "q quit"]);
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
    let texts: Vec<String> = st.today.iter().map(|d| day_line(d, st.active.as_ref(), day, width)).collect();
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
    let Some(a) = app.active() else { return };
    let (what, over, length, bg, keys) = match (s.kind, a.running, a.pause) {
        (SplashKind::Due, Some(r), _) => ("PAUSE DUE", r.due_for, format!("work unit {}", mins(r.length)), Color::Yellow, "space pause · + 5 min more · other keys: back"),
        (SplashKind::Over, _, Some(p)) => ("PAUSE OVER", p.over_for, format!("pause {}", mins(p.length)), ACCENT, "space next unit · e end · + 5 min more · other keys: back"),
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
    lines.push(Line::styled(a.session.goal.clone(), base));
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
            if let Some(s) = app.sync.as_ref().map(|l| l.state()) {
                if s.last() {
                    break;
                }
            }
            if app.last_read.elapsed() >= Duration::from_secs(1) {
                let now = app.svc.now();
                if now - last_tick > 120 {
                    // The computer slept: check the remote before writing.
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
    use dwa_core::model::{Unit, WorkSession};
    use dwa_core::service::{Service, UnitView};
    use dwa_core::time::{Clock, FixedClock, Ts};
    use dwa_store::SqliteStore;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    fn day(domain: Option<&str>, strategy: Option<Strategy>, sessions: &[u32], target: Option<u32>, last: Option<&str>) -> DomainDay {
        DomainDay {
            domain: domain.map(str::to_string),
            strategy,
            done: sessions.iter().sum(),
            sessions: sessions.to_vec(),
            target,
            last_day: last.map(|l| NaiveDate::parse_from_str(l, "%Y-%m-%d").unwrap()),
        }
    }

    fn active(domain: Option<&str>, running: bool) -> ActiveView {
        let session = WorkSession {
            id: 1,
            domain: domain.map(str::to_string),
            project: None,
            task: None,
            goal: "g".into(),
            expectation: "e".into(),
            result: None,
            started_at: 0,
            ended_at: None,
        };
        let unit = Unit { id: 1, session_id: 1, ..Default::default() };
        let running = running.then_some(UnitView { unit, length: 60, meant: 2700, due: false, due_for: 0 });
        ActiveView { session, units: 1, running, pause: None }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
    }

    #[test]
    fn circles_grouped_by_session_with_the_running_unit_and_what_is_to_go() {
        let d = day(Some("work"), Some(Strategy::Daily), &[3, 1, 0], Some(6), None);
        assert_eq!(day_line(&d, Some(&active(Some("work"), true)), today(), 4), "work ●●● ● ◐ ○ 4/6");
        // Between units, the active session's empty group isn't shown.
        assert_eq!(day_line(&d, Some(&active(Some("work"), false)), today(), 4), "work ●●● ● ○○ 4/6");
        // A running unit in another domain doesn't show here.
        assert_eq!(day_line(&d, Some(&active(Some("music"), true)), today(), 6), "work   ●●● ● ○○ 4/6");
        let none = day(None, None, &[1], None, Some("2026-12-03"));
        assert_eq!(day_line(&none, Some(&active(None, true)), today(), 6), "(none) ●◐");
        let met = day(Some("work"), Some(Strategy::Daily), &[2, 3], Some(4), None);
        assert_eq!(day_line(&met, None, today(), 4), "work ●● ●●● 5/4");
    }

    #[test]
    fn a_free_domain_shows_how_long_ago() {
        let free = |last| day(Some("guitar"), Some(Strategy::Free), &[], None, last);
        assert_eq!(day_line(&free(Some("2026-11-21")), None, today(), 6), "guitar 12 days ago");
        assert_eq!(day_line(&free(Some("2026-12-02")), None, today(), 6), "guitar 1 day ago");
        assert_eq!(day_line(&free(None), None, today(), 6), "guitar never");
        let practised = day(Some("guitar"), Some(Strategy::Free), &[2], None, Some("2026-12-03"));
        assert_eq!(day_line(&practised, None, today(), 6), "guitar ●●");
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
        let a = StartArgs { goal: Some("g".into()), expectation: Some("e".into()), ..Default::default() };
        app.svc.start(a).unwrap();
        app.read();
    }

    fn key(app: &mut App, c: char) {
        app.on_key(KeyCode::Char(c), KeyModifiers::NONE);
    }

    fn later(app: &mut App, clock: &FixedClock, minutes: i64) {
        clock.advance(minutes * 60);
        app.read();
    }

    fn unit_extension(app: &App) -> i64 {
        app.active().and_then(|a| a.running).map(|r| r.unit.extension).unwrap()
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
        key(&mut app, 'd');
        assert!(!app.menu);
        app.svc.end(None).unwrap();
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
        assert!(app.active().unwrap().running.is_none(), "space ends the unit");
        later(&mut app, &clock, 10);
        assert_eq!(app.splash().map(|s| s.kind), Some(SplashKind::Over));
        key(&mut app, 'e');
        assert!(matches!(app.ask, Some((Ask::EndResult, _))));
        assert_eq!(app.splash(), None, "never while the pane asks something");
        app.on_key(KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, ' ');
        assert!(app.active().unwrap().running.is_some(), "space starts the next unit");
    }

    #[test]
    fn space_pauses_and_resumes_by_what_the_pane_shows() {
        let (mut app, clock) = pane();
        key(&mut app, ' ');
        assert!(app.active().is_none() && app.ask.is_none(), "no session: space does nothing");
        start(&mut app);
        later(&mut app, &clock, 10);
        key(&mut app, ' ');
        assert!(app.active().unwrap().running.is_none(), "a pause");
        key(&mut app, ' ');
        assert_eq!(app.active().unwrap().units, 2, "the next unit");
        // Another frontend ends the unit before this pane reads it: space fails, starts nothing.
        app.svc.stop_unit().unwrap();
        key(&mut app, ' ');
        assert!(app.flash.starts_with('✗'), "{}", app.flash);
        assert_eq!(app.active().unwrap().units, 2);
        assert!(app.active().unwrap().running.is_none());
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
        assert!(s.contains("PAUSE DUE") && s.contains("1 min over") && s.contains("work unit 46 min"), "{s}");
        assert!(!s.contains("today"), "{s}");
    }
}
