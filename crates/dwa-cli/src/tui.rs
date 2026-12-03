//! The terminal interface: a narrow pane beside the editor and the agents.
//!
//! It keeps no state of its own: every second it reads the state again, so a change made
//! by another pane or an agent's command shows within a second (@session/state-live).

use crate::sync::{Live, State};
use crate::{notify, project, status, Svc};
use anyhow::Result;
use dwa_core::service::{StartArgs, StatusView};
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
    Domain { goal: String, expect: String, task: String },
    EndResult,
    Result,
}

impl Ask {
    fn prompt(&self) -> &'static str {
        match self {
            Ask::Goal => "goal",
            Ask::Expect { .. } => "you expect",
            Ask::Task { .. } => "task (optional)",
            Ask::Domain { .. } => "domain (empty: work)",
            Ask::EndResult => "result (empty: later)",
            Ask::Result => "result",
        }
    }
}

struct App {
    svc: Svc,
    sync: Option<Live>,
    status: Option<StatusView>,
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
            Ok(st) => self.status = Some(st),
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
            Ask::Task { goal, expect } => self.ask = Some((Ask::Domain { goal, expect, task: text }, String::new())),
            Ask::Domain { goal, expect, task } => {
                let a = StartArgs { goal: Some(goal), expectation: Some(expect), domain: Some(text), project: project::current(), task: Some(task) };
                let r = self.svc.start(a);
                self.done(r, |s| format!("started: {}", s.goal));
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
            _ => {}
        }
    }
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
                let mut ctx = vec![a.session.domain.clone()];
                ctx.extend(a.session.project.clone());
                ctx.extend(a.session.task.clone());
                ctx.push(format!("unit {}", a.units));
                lines.push(Line::from(Span::styled(ctx.join(" · "), dim)));
            }
            None => lines.push(Line::from(Span::styled("no work session", dim))),
        }
        lines.push(Line::raw(""));
        let today: Vec<String> = st
            .today
            .iter()
            .map(|d| match d.target {
                Some(t) => format!("{} {}/{t}", d.domain, d.done),
                None => format!("{} {}", d.domain, d.done),
            })
            .collect();
        lines.push(Line::from(vec![Span::styled("today   ", dim), Span::raw(if today.is_empty() { "-".into() } else { today.join(" · ") })]));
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
        "s start · x stop unit · u next unit · e end · r result · z quiet · q quit"
    };
    f.render_widget(Paragraph::new(help).style(dim).wrap(Wrap { trim: true }), keys);
}

pub fn run(svc: Svc, sync: Option<Live>) -> (Result<()>, Option<Live>) {
    let mut app = App { svc, sync, status: None, ask: None, flash: String::new(), quit: false, last_read: Instant::now() };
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
