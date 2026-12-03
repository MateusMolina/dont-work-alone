//! The pane (spec/tui.medl): a narrow terminal interface beside the editor and the agents.
//!
//! It keeps no state of its own: every second it reads the state again, so a change made
//! by another pane or an agent's command shows within a second (@dwa/state-live).

use crate::sync::{Live, State};
use crate::{notify, project, status, Svc};
use anyhow::Result;
use chrono::NaiveDate;
use dwa_core::model::Strategy;
use dwa_core::service::{ActiveView, DomainDay, StartArgs, StatusView};
use dwa_core::time::{fmt_clock, rfc3339};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use ratatui::Frame;
use std::time::{Duration, Instant};

/// What the text field at the bottom is asking for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Goal,
    Expect { goal: String },
    Task { goal: String, expect: String },
    /// `folder`: the pane's folder project, looked up once.
    Project { goal: String, expect: String, task: String, folder: Option<String> },
    /// The domain to put `project` in (@tui/pane-domain-key).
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

struct App {
    svc: Svc,
    sync: Option<Live>,
    status: Option<StatusView>,
    /// The selected line of today (@tui/pane-select).
    sel: usize,
    ask: Option<(Ask, String)>,
    flash: String,
    quit: bool,
    last_read: Instant,
}

impl App {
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
        let sync = self.sync.as_ref().map(|l| l.state());
        if let (Some(State::Ask { .. }), Some(live)) = (&sync, &self.sync) {
            match code {
                KeyCode::Char('y' | 'Y') => live.answer(true),
                KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => live.answer(false),
                _ => {}
            }
            return;
        }
        if code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if sync.is_some_and(|s| s.blocks_writes()) {
            // Just opened or woke up: another machine may have written meanwhile.
            self.flash = "waiting for sync to check the remote…".into();
            return;
        }
        let active = self.status.as_ref().and_then(|s| s.active.as_ref());
        match code {
            KeyCode::Char('s') if active.is_none() => self.ask = Some((Ask::Goal, String::new())),
            KeyCode::Char('x') => {
                let r = self.svc.stop_unit();
                self.done(r, |u| format!("work unit ended after {} min: take a pause", u.length(0) / 60));
            }
            KeyCode::Char('u') => {
                let r = self.svc.start_unit();
                self.done(r, |_| "work unit started".into());
            }
            KeyCode::Char('e') if active.is_some() => self.ask = Some((Ask::EndResult, String::new())),
            KeyCode::Char('r') if self.status.as_ref().is_some_and(|s| s.awaiting_result.is_some()) => {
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
            KeyCode::Up => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down => {
                let n = self.status.as_ref().map_or(0, |s| s.today.len());
                self.sel = (self.sel + 1).min(n.saturating_sub(1));
            }
            KeyCode::Char(c @ ('+' | '=' | '-')) => self.change_target(c != '-'),
            KeyCode::Char('d') => self.ask_domain(),
            _ => {}
        }
    }

    /// @tui/pane-target-keys: today's target of the selected daily domain, one up or down.
    fn change_target(&mut self, up: bool) {
        let Some(d) = self.status.as_ref().and_then(|s| s.today.get(self.sel)) else { return };
        let (Some(domain), Some(Strategy::Daily)) = (d.domain.clone(), d.strategy) else { return };
        let n = match (up, d.target) {
            (true, t) => t.unwrap_or(0) + 1,
            (false, Some(t)) if t > 0 => t - 1,
            (false, _) => return,
        };
        let r = self.svc.set_target(&domain, &n.to_string(), true);
        self.done(r, |n| format!("{domain}: {n} work units today"));
    }

    /// @tui/pane-domain-key: the active session's project, or the pane's folder's.
    fn ask_domain(&mut self) {
        let project = match self.status.as_ref().and_then(|s| s.active.as_ref()) {
            Some(a) => a.session.project.clone(),
            None => project::current(),
        };
        match project {
            Some(project) => self.ask = Some((Ask::Domain { project }, String::new())),
            // @tui/pane-fail: as `dwa project --domain` would fail
            None => self.flash = "✗ no project: name one, or run this in a git repository".into(),
        }
    }
}

/// How long ago `last` was, from `today`, in days (@tui/pane-free).
fn ago(today: NaiveDate, last: Option<NaiveDate>) -> String {
    match last.map(|l| (today - l).num_days()) {
        None => "never".into(),
        Some(0) => "today".into(),
        Some(1) => "1 day ago".into(),
        Some(n) => format!("{n} days ago"),
    }
}

/// A line of today, after the domain's name padded to `width` (@tui/pane-today,
/// @tui/pane-circles, @tui/pane-running, @tui/pane-to-go, @tui/pane-free).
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

fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let [main, flash, input, keys] = Layout::vertical([Constraint::Min(4), Constraint::Length(1), Constraint::Length(1), Constraint::Length(2)]).areas(area);
    let mut lines: Vec<Line> = Vec::new();
    let dim = Style::default().fg(Color::DarkGray);
    if let Some(st) = &app.status {
        match &st.active {
            Some(a) => {
                let (head, style) = match a.running {
                    Some(r) if r.due => (format!("! PAUSE DUE +{}", fmt_clock(r.due_for)), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Some(r) => (format!("● FOCUS {}", fmt_clock(r.length)), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    None => ("‖ PAUSE".to_string(), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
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
        lines.push(Line::raw(""));
        let day = app.svc.today().map(|d| d.date).unwrap_or_default();
        let width = st.today.iter().map(|d| d.domain.as_deref().unwrap_or("(none)").chars().count()).max().unwrap_or(0);
        if st.today.is_empty() {
            lines.push(Line::from(vec![Span::styled("today   ", dim), Span::raw("-")]));
        }
        for (i, d) in st.today.iter().enumerate() {
            let text = day_line(d, st.active.as_ref(), day, width);
            let style = if i == app.sel { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
            lines.push(Line::from(Span::styled(text, style)));
        }
        if let Some(s) = &st.awaiting_result {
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
    f.render_widget(Paragraph::new(app.flash.clone()), flash);
    if let Some((ask, text)) = &app.ask {
        f.render_widget(Paragraph::new(format!("{}: {text}▏", ask.prompt())).style(Style::default().fg(Color::Cyan)), input);
    }
    let asking = app.sync.as_ref().is_some_and(|l| matches!(l.state(), State::Ask { .. }));
    let help = if app.ask.is_some() {
        "Enter accept · Esc cancel"
    } else if asking {
        "y take over · n leave it open there"
    } else {
        "s start · x stop unit · u next unit · e end · r result · z quiet · ↑↓ +- today's target · d domain · q quit"
    };
    f.render_widget(Paragraph::new(help).style(dim).wrap(Wrap { trim: true }), keys);
}

pub fn run(svc: Svc, sync: Option<Live>) -> (Result<()>, Option<Live>) {
    let mut app = App { svc, sync, status: None, sel: 0, ask: None, flash: String::new(), quit: false, last_read: Instant::now() };
    app.read();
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
    use dwa_core::service::UnitView;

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
        let unit = Unit { id: 1, session_id: 1, started_at: 0, ended_at: None };
        ActiveView { session, units: 1, running: running.then_some(UnitView { unit, length: 60, due: false, due_for: 0 }) }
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
}
