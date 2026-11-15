//! Rendering. Designed for a narrow vertical tmux pane (30-40 columns): one column,
//! everything stacked.

use super::app::{AgentView, App, Editor, Item, Mode, Purpose, View};
use dwa_core::focusmd::{self, SpanKind};
use dwa_core::model::{fmt_fs, PhaseKind};
use dwa_core::service::SessionView;
use dwa_core::strategy::Today;
use dwa_core::time::fmt_clock;
use dwa_core::timer::Status;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{LineGauge, Paragraph, Wrap};
use ratatui::Frame;
use dwa_idle::render::{goal_line, hud_text, indicators, message, render_wide, Gauge};
use std::time::Instant;

const ACCENT: Color = Color::Green;
const BREAK: Color = Color::Cyan;
const WARN: Color = Color::Yellow;
const MENTION: Color = Color::Cyan;
const TAG: Color = Color::Blue;
const ACTION: Color = Color::Magenta;

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

/// Word-wraps `text` to `width` columns, keeping one style per line.
fn wrap(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    let width = width.max(4);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let mut word = word.to_string();
            while word.chars().count() > width {
                if !line.is_empty() {
                    out.push(Line::styled(std::mem::take(&mut line), style));
                }
                let head: String = word.chars().take(width).collect();
                word = word.chars().skip(width).collect();
                out.push(Line::styled(head, style));
            }
            let needed = line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
            if needed > width && !line.is_empty() {
                out.push(Line::styled(std::mem::take(&mut line), style));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&word);
        }
        out.push(Line::styled(line, style));
    }
    out
}

/// Focus markdown with colored mentions and tags.
fn focus_md(text: &str) -> Line<'static> {
    Line::from(
        focusmd::parse(text)
            .into_iter()
            .map(|s| {
                let t = text[s.range].to_string();
                match s.kind {
                    SpanKind::Text => Span::raw(t),
                    SpanKind::Mention { .. } => Span::styled(t, Style::default().fg(MENTION)),
                    SpanKind::Tag(_) => Span::styled(t, Style::default().fg(TAG)),
                }
            })
            .collect::<Vec<_>>(),
    )
}

pub fn draw(f: &mut Frame, app: &App) {
    if matches!(app.mode, Mode::Splash) {
        draw_splash(f, app);
        return;
    }
    if let Mode::Stopped { title, text } = &app.mode {
        draw_stopped(f, title, text);
        return;
    }
    let area = f.area().inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
    let footer_lines = footer_lines(app, area.width as usize);
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(4), Constraint::Length(footer_lines.len() as u16)]).areas(area);
    draw_header(f, app, header);
    // The floating menu goes over the body, under what must stay readable above the scene.
    let mut menu_area = body;
    match &app.mode {
        Mode::Home => {
            // The session (if any) on top, the world under it; the view's options float over both.
            let sh = session_height(app);
            let [s, wa] = Layout::vertical([Constraint::Length(sh), Constraint::Min(0)]).areas(body);
            if sh > 0 {
                draw_session(f, app, s);
            }
            let top = draw_world(f, app, wa);
            let below = Rect { y: body.y + top, height: body.height.saturating_sub(top), ..body };
            // The world is at the top: its title and resources line stay visible, unless the menu
            // would no longer fit under them (its options matter more).
            // With a session, the menu goes under it: its clock stays in sight.
            let below = if sh > 0 { Rect { y: body.y + sh, height: body.height.saturating_sub(sh), ..body } } else { below };
            if app.menu().is_some_and(|m| super::menu::natural_height(&m, body) <= below.height) {
                menu_area = below;
            }
        }
        Mode::Help => draw_help(f, body),
        Mode::Edit(ed) => {
            let sh = session_height(app);
            let [s, e] = Layout::vertical([Constraint::Length(if sh > 0 { sh + 1 } else { 0 }), Constraint::Min(3)]).areas(body);
            draw_session(f, app, s);
            draw_editor(f, ed, e);
        }
        Mode::Agent(view) => draw_agent(f, view, body),
        Mode::Onboard(ob) => super::onboard::draw(f, app, ob, body),
        Mode::Splash | Mode::Stopped { .. } => {}
        Mode::Confirm { message, .. } => {
            let sh = session_height(app);
            let [s, c] = Layout::vertical([Constraint::Length(if sh > 0 { sh + 1 } else { 0 }), Constraint::Min(3)]).areas(body);
            draw_session(f, app, s);
            let lines = wrap(message, c.width as usize, Style::default().fg(Color::Red).bold());
            f.render_widget(Paragraph::new(lines), c);
        }
    }
    f.render_widget(Paragraph::new(footer_lines), footer);
    if matches!(app.mode, Mode::Home) {
        if let Some(menu) = app.menu() {
            super::menu::draw(f, &menu, menu_area, ACCENT);
        }
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let alert = app.alert_until.is_some_and(|t| Instant::now() < t);
    let mut right = String::new();
    if let Some(ov) = &app.ov {
        if let Some(q) = ov.quiet_until {
            right.push_str(&format!("z {}  ", app.svc.fmt_time(q)));
        }
        right.push_str(&ov.day.date.format("%a %d %b").to_string());
    }
    let test = app.svc.time_scale() > 1;
    let badge = if test { " TEST " } else { "" };
    let room = (area.width as usize).saturating_sub(right.chars().count() + badge.len() + 1);
    let name = if room >= 18 { "DON'T WORK ALONE" } else { "DWA" };
    let title = if alert {
        Span::styled(format!(" {name} "), Style::default().fg(Color::Black).bg(WARN).bold())
    } else {
        Span::styled(name, Style::default().bold())
    };
    let mut spans = vec![title];
    if test {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(badge, Style::default().fg(Color::Black).bg(Color::Magenta).bold()));
    }
    let row = Rect { height: 1, ..area };
    f.render_widget(Paragraph::new(Line::from(spans)), row);
    f.render_widget(Paragraph::new(Line::styled(right, dim())).right_aligned(), row);
    f.render_widget(Paragraph::new(Line::styled("─".repeat(area.width as usize), dim())), Rect { y: area.y + 1, height: 1, ..area });
}

fn session_lines(v: &SessionView, today: Option<&Today>) -> (Vec<Line<'static>>, Option<(f64, Color)>) {
    let Some(p) = v.state.current() else { return (vec![], None) };
    let color = match (v.state.status, p.kind) {
        (Status::Overrun, _) => WARN,
        (Status::Paused, _) => Color::DarkGray,
        (_, PhaseKind::Focus) => ACCENT,
        _ => BREAK,
    };
    let label = match p.kind {
        PhaseKind::Focus => format!("● FOCUS {}/{}", v.state.focus_ordinal(), v.session.plan.focus_count()),
        PhaseKind::ShortBreak => "○ SHORT BREAK".into(),
        PhaseKind::LongBreak => "○ LONG BREAK".into(),
    };
    let mut where_ = v.domain.name.clone();
    if let Some(pr) = &v.project {
        where_.push_str(&format!(" · @{}", pr.slug));
    }
    let time = match v.state.status {
        Status::Overrun => Line::from(vec![
            Span::styled(format!("done +{}", fmt_clock(-p.remaining())), Style::default().fg(WARN).bold()),
            Span::styled("  n: next", dim()),
        ]),
        Status::Paused => Line::from(vec![
            Span::styled(format!("‖ {}", fmt_clock(p.remaining())), Style::default().fg(Color::DarkGray).bold()),
            Span::styled("  paused", dim()),
        ]),
        _ => Line::from(vec![
            Span::styled(fmt_clock(p.remaining()), Style::default().fg(color).bold()),
            Span::styled(" left", dim()),
        ]),
    };
    let lines = vec![
        Line::from(vec![Span::styled(label, Style::default().fg(color).bold()), Span::styled(format!("  {where_}"), dim())]),
        time,
        Line::raw(""),
        if v.session.goal.is_empty() { Line::styled("(no goal)", dim()) } else { focus_md(&v.session.goal) },
    ];
    let today = today.map(|t| {
        let mut spans = vec![Span::styled("today ", dim())];
        spans.extend(progress_line(t).spans);
        Line::from(spans)
    });
    let lines = lines.into_iter().chain(today).collect();
    let ratio = (p.active as f64 / f64::from(p.planned.max(1))).clamp(0.0, 1.0);
    (lines, Some((ratio, color)))
}

fn draw_session(f: &mut Frame, app: &App, area: Rect) {
    let Some(ov) = &app.ov else { return };
    let Some(v) = &ov.active else { return };
    let today = ov.rows.iter().find(|r| r.domain.id == v.domain.id && r.project.is_none()).map(|r| &r.today);
    let (lines, gauge) = session_lines(v, today);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
    if let Some((ratio, color)) = gauge {
        let g = LineGauge::default()
            .filled_style(Style::default().fg(color))
            .unfilled_style(dim())
            .label("")
            .ratio(ratio);
        f.render_widget(g, Rect { y: area.y + 2, height: 1, ..area });
    }
}

/// `1.5/4 FS`, or `1.5 FS` without a target.
pub fn progress_text(t: &Today) -> String {
    match t.target_fu {
        Some(target) => format!("{}/{} FS", fmt_fs(t.done_fu), fmt_fs(target)),
        None => format!("{} FS", fmt_fs(t.done_fu)),
    }
}

/// Focus units as circles grouped by focus session (2 FU): `●● ●○ ○○` is 1.5 of 3 FS.
/// Beyond the target: `+N`. Without a target only what was done shows. None when it gets
/// too long to read at a glance.
fn fs_dots(t: &Today) -> Option<Vec<Span<'static>>> {
    let n = t.target_fu.unwrap_or(t.done_fu);
    if n == 0 {
        return Some(vec![Span::styled("·", dim())]);
    }
    if n > 16 {
        return None;
    }
    let filled = if t.target_reached() { Style::default().fg(ACCENT).bold() } else { Style::default().fg(ACCENT) };
    let mut spans = Vec::new();
    for i in 0..n {
        if i > 0 && i % 2 == 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(if i < t.done_fu { Span::styled("●", filled) } else { Span::styled("○", dim()) });
    }
    if let Some(target) = t.target_fu.filter(|&target| t.done_fu > target) {
        spans.push(Span::styled(format!(" +{}", t.done_fu - target), filled));
    }
    Some(spans)
}

/// The day's progress as one line: the circles, or `1/3 FS` when they would be too long.
pub fn progress_line(t: &Today) -> Line<'static> {
    match fs_dots(t) {
        Some(spans) => Line::from(spans),
        None => {
            let style = if t.target_reached() { Style::default().fg(ACCENT).bold() } else { Style::default() };
            Line::styled(progress_text(t), style)
        }
    }
}

fn draw_editor(f: &mut Frame, ed: &Editor, area: Rect) {
    let title = match &ed.purpose {
        Purpose::Start { domain } => format!("GOAL · {domain}"),
        Purpose::Log => "LOG ENTRY".into(),
        Purpose::Report { label, .. } => format!("REPORT · {label}"),
        Purpose::Suggest => "SUGGESTION · for the keeper".into(),
        Purpose::TicketTitle { kind } | Purpose::TicketBody { kind, .. } => format!("TICKET · {kind}"),
        Purpose::NewProject { domain } => format!("NEW PROJECT · {domain}"),
        Purpose::RenameProject { slug } => format!("RENAME @{slug}"),
        Purpose::NewTask { project } => format!("NEW TASK · @{project}"),
        Purpose::RenameTask { .. } => "RENAME TASK".into(),
    };
    let hint = match &ed.purpose {
        Purpose::Start { .. } => "optional · @project/task · #tag",
        Purpose::Log => "@mention · #tag",
        Purpose::Report { then_break: true, .. } => "how did it go? then the long break",
        Purpose::Report { .. } => "how did it go? · ~ idea for the world",
        Purpose::Suggest => "what should the world have or do?",
        Purpose::TicketTitle { .. } => "short title · tab: kind",
        Purpose::TicketBody { .. } => "details? what happened, what helps",
        Purpose::NewProject { .. } => "name · tab: domain",
        Purpose::RenameProject { .. } | Purpose::RenameTask { .. } => "new name",
        Purpose::NewTask { .. } => "what needs doing?",
    };
    let w = area.width.max(4) as usize - 2;
    let (ranges, (cx, cy)) = ed.input.layout(w);
    let mut lines = vec![Line::styled(title, Style::default().fg(ACCENT).bold()), Line::styled(hint, dim())];
    let mut input_top = area.y + 2;
    if let Purpose::TicketBody { title, .. } = &ed.purpose {
        let t = wrap(title, w + 2, Style::default().bold());
        input_top += t.len() as u16;
        lines.extend(t);
    }
    for (i, r) in ranges.iter().enumerate() {
        let prefix = if i == 0 { "› " } else { "  " };
        let mut spans = vec![Span::styled(prefix, Style::default().fg(ACCENT))];
        spans.extend(focus_md(&ed.input.text[r.clone()]).spans);
        lines.push(Line::from(spans));
    }
    for (i, c) in ed.candidates.iter().enumerate() {
        let sel = i == ed.sel;
        let style = if sel { Style::default().fg(Color::Black).bg(MENTION) } else { Style::default().fg(MENTION) };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(c.replacement.clone(), style),
            Span::styled(format!(" {}", c.label), dim()),
        ]));
    }
    f.render_widget(Paragraph::new(lines), area);
    let pos = Position { x: area.x + 2 + cx, y: input_top + cy };
    if pos.y < area.y + area.height {
        f.set_cursor_position(pos);
    }
}

fn agent_lines(view: &AgentView, w: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for item in &view.items {
        match item {
            Item::User(t) => {
                for (i, l) in wrap(t, w.saturating_sub(2), Style::default().fg(MENTION)).into_iter().enumerate() {
                    let mut spans = vec![Span::styled(if i == 0 { "› " } else { "  " }, Style::default().fg(MENTION))];
                    spans.extend(l.spans);
                    lines.push(Line::from(spans));
                }
            }
            Item::Agent(r) => {
                if !r.message.is_empty() {
                    lines.extend(wrap(&r.message, w, Style::default()));
                }
                for (i, d) in r.decisions.iter().enumerate() {
                    let style = if d.action.is_some() { Style::default().fg(ACTION).bold() } else { Style::default() };
                    let text = format!("{}. {}", i + 1, d.text);
                    lines.extend(wrap(&text, w, style));
                }
                if !r.tags.is_empty() {
                    let tags = r.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ");
                    lines.extend(wrap(&tags, w, Style::default().fg(TAG)));
                }
                for t in &r.trends {
                    lines.extend(wrap(&format!("↗ trend: {t}"), w, dim().add_modifier(Modifier::ITALIC)));
                }
            }
            Item::Outcome { ok, text } => {
                let (mark, color) = if *ok { ("✓ ", ACCENT) } else { ("✗ ", Color::Red) };
                lines.extend(wrap(&format!("{mark}{text}"), w, Style::default().fg(color)));
            }
            Item::Info(t) => lines.extend(wrap(t, w, dim())),
        }
        lines.push(Line::raw(""));
    }
    if let Some((_, since)) = &view.pending {
        let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let i = (since.elapsed().as_millis() / 100) as usize % frames.len();
        lines.push(Line::styled(format!("{} thinking…", frames[i]), dim()));
    }
    if let Some(e) = &view.error {
        lines.extend(wrap(e, w, Style::default().fg(Color::Red)));
    }
    lines
}

fn draw_agent(f: &mut Frame, view: &AgentView, area: Rect) {
    let w = area.width as usize;
    let (ranges, (cx, cy)) = view.input.layout(w.saturating_sub(2).max(1));
    let input_h = (ranges.len() as u16).clamp(1, 4);
    let [title, transcript, input] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(2), Constraint::Length(input_h + 1)]).areas(area);
    f.render_widget(Paragraph::new(Line::styled("REPORT · coach", Style::default().fg(ACCENT).bold())), title);

    let lines = agent_lines(view, w);
    let h = transcript.height as usize;
    let max_scroll = lines.len().saturating_sub(h);
    let scroll = (view.scroll as usize).min(max_scroll);
    let start = lines.len().saturating_sub(h + scroll);
    let visible: Vec<Line> = lines.into_iter().skip(start).take(h).collect();
    f.render_widget(Paragraph::new(visible), transcript);

    let mut in_lines = vec![Line::styled("─".repeat(w), dim())];
    let skip = ranges.len().saturating_sub(input_h as usize);
    for (i, r) in ranges.iter().enumerate().skip(skip) {
        let prefix = if i == 0 { "› " } else { "  " };
        in_lines.push(Line::from(vec![Span::styled(prefix, Style::default().fg(ACCENT)), Span::raw(view.input.text[r.clone()].to_string())]));
    }
    f.render_widget(Paragraph::new(in_lines), input);
    let row = (cy as usize).saturating_sub(skip) as u16;
    f.set_cursor_position(Position { x: input.x + 2 + cx, y: input.y + 1 + row });
}

fn draw_help(f: &mut Frame, area: Rect) {
    let rows = [
        ("main menu", ""),
        ("s", "start / the running session"),
        ("g", "idle world and its controls"),
        ("p", "projects: n new d delete r rename"),
        ("", "t tasks: n d r · c done"),
        ("t", "ticket about the app"),
        ("z", "quiet mode 1h on/off"),
        ("r", "report (due before the long break)"),
        ("+ - D", "target ±1 FU · delete domain"),
        ("? q", "help · quit"),
        ("session", ""),
        ("␣ n", "pause (then: end early) · next"),
        ("x x e", "stop · add 5 minutes"),
        ("l", "log entry"),
        ("floating menu", ""),
        ("1-9 ↑↓", "pick · move (enter picks)"),
        ("editor", ""),
        ("@ # tab", "mention, tag, complete"),
        ("coach", ""),
        ("12 1-4", "accept decisions (or all)"),
        ("text", "keep talking · enter ends"),
    ];
    let lines: Vec<Line> = rows
        .iter()
        .map(|(k, d)| {
            if d.is_empty() {
                Line::styled(k.to_uppercase(), dim().add_modifier(Modifier::BOLD))
            } else {
                Line::from(vec![Span::styled(format!("{k:<8}"), Style::default().fg(ACCENT).bold()), Span::raw(*d)])
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

/// The main menu: static options and modes, by letter. The current mode is highlighted.
fn main_menu(app: &App) -> Vec<(String, String, bool)> {
    let active = app.active();
    let it = |k: &str, label: &str| (k.to_string(), label.to_string(), false);
    let mut items = vec![(
        "s".to_string(),
        if active.is_some() { "session" } else { "start" }.to_string(),
        app.view == View::Main,
    )];
    if app.game.is_some() {
        items.push(("g".into(), "world".into(), app.view == View::World));
    }
    items.push(("p".into(), "projects".into(), matches!(app.view, View::Projects | View::Tasks { .. })));
    match app.view {
        View::Main => match active {
            Some(v) => {
                let paused = v.state.status == Status::Paused;
                items.extend([it("␣", if paused { "resume" } else { "pause" }), it("n", "next"), it("x", "stop"), it("e", "+5m"), it("l", "log")]);
                if app.report_due.as_ref().is_some_and(|d| d.session.id == v.session.id) {
                    items.push(it("r", "report"));
                }
            }
            None => {
                if let Some(v) = &app.report_due {
                    items.push(it("r", &format!("report {}", app.session_label(v))));
                }
                items.push(it("±", "target"));
            }
        },
        View::World => {}
        View::Projects => items.extend([it("n", "new"), it("d", "delete"), it("r", "rename"), it("t", "tasks")]),
        View::Tasks { .. } => items.extend([it("n", "new"), it("d", "delete"), it("r", "rename"), it("c", "done")]),
    }
    if !matches!(app.view, View::Projects | View::Tasks { .. }) {
        items.push(it("t", "ticket"));
    }
    let quiet = app.ov.as_ref().is_some_and(|o| o.quiet_until.is_some());
    items.push(it("z", if quiet { "quiet off" } else { "quiet" }));
    items.push(it("?", "help"));
    if app.view == View::Main {
        items.push(it("q", "quit"));
    } else {
        items.push(it("esc", "back"));
    }
    items
}

/// Lays out `key label` pairs over as many lines as needed.
fn menu_bar(items: &[(String, String, bool)], w: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for (k, label, current) in items {
        let n = k.chars().count() + 1 + label.chars().count();
        if used > 0 && used + 2 + n > w {
            lines.push(Line::from(std::mem::take(&mut cur)));
            used = 0;
        }
        if used > 0 {
            cur.push(Span::raw("  "));
            used += 2;
        }
        if *current {
            let style = Style::default().fg(Color::Black).bg(ACCENT).bold();
            cur.push(Span::styled(format!("{k} {label}"), style));
        } else {
            cur.push(Span::styled(k.clone(), Style::default().fg(ACCENT).bold()));
            cur.push(Span::styled(format!(" {label}"), dim()));
        }
        used += n;
    }
    if !cur.is_empty() {
        lines.push(Line::from(cur));
    }
    lines
}

fn spinner() -> char {
    const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    SPIN[(ms / 100) as usize % SPIN.len()]
}

fn clip(mut text: String, w: usize) -> String {
    if text.chars().count() > w {
        text = text.chars().take(w.saturating_sub(1)).chain(std::iter::once('…')).collect();
    }
    text
}

/// The status bar: what runs in the background (the keeper building or tending the world,
/// sync when it needs a word), with a spinner and the time it has taken, so a long run never
/// looks like a frozen screen.
fn status_bar(app: &App, w: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(k) = app.keeper.as_ref() {
        let elapsed = fmt_clock((app.svc.now() - k.started).max(0));
        let mut text = format!("{} keeper · {} · {elapsed}", spinner(), k.task);
        if !k.stage.is_empty() {
            text.push_str(&format!(" · {}", k.stage));
        }
        lines.push(Line::styled(clip(text, w), Style::default().fg(BREAK)));
    }
    match app.sync.as_ref().map(|s| s.state()) {
        Some(crate::sync::State::Checking) => {
            lines.push(Line::styled(clip(format!("{} sync · checking the repo", spinner()), w), Style::default().fg(BREAK)))
        }
        Some(crate::sync::State::Trouble(e)) => {
            lines.push(Line::styled(clip(format!("sync: {e} · retrying"), w), Style::default().fg(Color::Yellow)))
        }
        _ => {}
    }
    lines
}

/// Sync stopped this machine: alone on the screen until `q`.
fn draw_stopped(f: &mut Frame, title: &str, text: &str) {
    let area = f.area();
    let base = Style::default().fg(Color::Black).bg(Color::Yellow);
    f.render_widget(ratatui::widgets::Block::default().style(base), area);
    let w = area.width.saturating_sub(4) as usize;
    let mut lines = vec![Line::styled(title.to_string(), base.bold()), Line::raw("")];
    lines.extend(wrap(text, w, base));
    let h = lines.len() as u16;
    let body = Rect { x: area.x + 2, y: area.y + area.height.saturating_sub(h + 2) / 2, width: area.width.saturating_sub(4), height: h.min(area.height) };
    f.render_widget(Paragraph::new(lines).centered(), body);
    let hint = Rect { y: area.y + area.height.saturating_sub(1), height: 1.min(area.height), ..area };
    f.render_widget(Paragraph::new(Line::styled("q: quit", base)).centered(), hint);
}

fn footer_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let hint = |s: &str| wrap(s, w, dim());
    let mut lines = vec![Line::styled("─".repeat(w), dim())];
    lines.extend(status_bar(app, w));
    if let Some(fl) = &app.flash {
        let style = Style::default().fg(if fl.error { Color::Red } else { ACCENT });
        lines.extend(wrap(&fl.text, w, style).into_iter().take(2));
    }
    let body = match &app.mode {
        Mode::Home => menu_bar(&main_menu(app), w),
        Mode::Help => hint("any key to go back"),
        Mode::Onboard(ob) => hint(super::onboard::hints(ob)),
        Mode::Confirm { .. } => hint("y yes · any other key cancels"),
        Mode::Splash | Mode::Stopped { .. } => vec![],
        Mode::Edit(ed) if !ed.candidates.is_empty() => hint("tab accept · ↑↓ choose · esc close"),
        Mode::Edit(ed) => match &ed.purpose {
            Purpose::TicketTitle { .. } => hint("enter next · tab kind · esc cancel"),
            Purpose::TicketBody { .. } => hint("enter file · tab kind · esc cancel"),
            Purpose::NewProject { .. } => hint("enter save · tab domain · esc cancel"),
            _ => hint("enter save · esc cancel"),
        },
        Mode::Agent(v) if v.pending.is_some() => hint("waiting for the coach… · esc close"),
        Mode::Agent(v) => hint(&crate::cmd::answer_hint(v.reply.as_ref().map_or(0, |r| r.decisions.len()))),
    };
    lines.extend(body.into_iter().take(4));
    lines
}

// ------------------------------------------------------------------ phase-end splash

/// 3x5 block digits for the overrun clock.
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

/// `text` in block digits, or None if it doesn't fit in `width`.
fn big(text: &str, width: usize) -> Option<Vec<String>> {
    let rows: Vec<String> =
        (0..5).map(|r| text.chars().map(|c| glyph(c)[r]).collect::<Vec<_>>().join(" ")).collect();
    (rows[0].chars().count() <= width).then_some(rows)
}

/// What just ended: shown alone on a colored screen with the time since, until any key.
fn draw_splash(f: &mut Frame, app: &App) {
    let area = f.area();
    let Some(v) = app.ov.as_ref().and_then(|o| o.active.as_ref()) else { return };
    let Some(p) = v.state.current() else { return };
    let last = v.state.phase + 1 >= v.session.plan.phases.len();
    let (what, bg) = match p.kind {
        _ if last => ("FOCUS SESSION", Color::Yellow),
        PhaseKind::Focus => ("FOCUS UNIT", ACCENT),
        PhaseKind::ShortBreak => ("SHORT BREAK", BREAK),
        PhaseKind::LongBreak => ("LONG BREAK", BREAK),
    };
    let base = Style::default().fg(Color::Black).bg(bg);
    f.render_widget(ratatui::widgets::Block::default().style(base), area);

    let w = area.width.saturating_sub(2) as usize;
    let clock = format!("+{}", fmt_clock(-p.remaining()));
    let report_first = v.report_before_break() && app.report_due.as_ref().is_some_and(|d| d.session.id == v.session.id);
    let next = match v.session.plan.phases.get(v.state.phase + 1).map(|s| s.kind) {
        _ if report_first => "next: your report, then the long break".to_string(),
        Some(PhaseKind::Focus) => "next: focus".to_string(),
        Some(PhaseKind::ShortBreak) => "next: short break".to_string(),
        Some(PhaseKind::LongBreak) => "next: long break".to_string(),
        None => "time for the report".to_string(),
    };
    let mut lines = vec![Line::styled(what, base.bold()), Line::styled("DONE", base.bold()), Line::raw("")];
    match big(&clock, w) {
        Some(rows) => lines.extend(rows.into_iter().map(|r| Line::styled(r, base.bold()))),
        None => lines.push(Line::styled(clock, base.bold())),
    }
    lines.push(Line::styled("over", base));
    lines.push(Line::raw(""));
    let mut where_ = v.domain.name.clone();
    if let Some(pr) = &v.project {
        where_.push_str(&format!(" · @{}", pr.slug));
    }
    lines.push(Line::styled(where_, base));
    lines.push(Line::styled(next, base));
    let h = lines.len() as u16;
    let body = Rect { y: area.y + area.height.saturating_sub(h + 2) / 2, height: h.min(area.height), ..area };
    f.render_widget(Paragraph::new(lines).centered(), body);
    let hint = Rect { y: area.y + area.height.saturating_sub(1), height: 1.min(area.height), ..area };
    let keys = if report_first { "n: report · any key: back" } else { "n: next · any key: back" };
    f.render_widget(Paragraph::new(Line::styled(keys, base)).centered(), hint);
}

// ------------------------------------------------------------------ idle world

fn world_color(c: Option<dwa_idle::spec::Color>) -> Style {
    use dwa_idle::spec::Color as C;
    let fg = match c {
        Some(C::Red) => Color::Red,
        Some(C::Green) => Color::Green,
        Some(C::Yellow) => Color::Yellow,
        Some(C::Blue) => Color::Blue,
        Some(C::Magenta) => Color::Magenta,
        Some(C::Cyan) => Color::Cyan,
        Some(C::White) => Color::White,
        Some(C::Gray) => Color::DarkGray,
        None => return Style::default(),
    };
    Style::default().fg(fg)
}

/// A cell of the scene: its color, lit (colored background) while its entity blinks.
fn cell_style(app: &App, c: &dwa_idle::render::Cell) -> Style {
    let style = world_color(c.color);
    if c.entity.is_some_and(|id| blink(app.entity_lit.get(&id))) {
        Style::default().fg(Color::Black).bg(style.fg.unwrap_or(Color::White))
    } else {
        style
    }
}

// ------------------------------------------------------------------ resource bar

fn gauge_color(g: &Gauge) -> Color {
    world_color(g.color).fg.unwrap_or(Color::White)
}

/// On and off for a moment after `since`.
fn blink(since: Option<&Instant>) -> bool {
    since.is_some_and(|t| {
        let ms = t.elapsed().as_millis();
        ms < 1500 && (ms / 250) % 2 == 0
    })
}

/// Blinks for a moment after the value changed.
fn gauge_lit(app: &App, g: &Gauge) -> bool {
    blink(app.gauge_changed.get(&g.label))
}

/// The entries that fit in `max_rows` rows of `w` columns, and how many were hidden. Entries
/// keep their order; when they don't fit, the highest priority number goes first (the later one
/// on a tie), and a `+N` entry says how many are hidden.
fn fit(widths: &[usize], priorities: &[u8], w: usize, max_rows: usize, plus_w: impl Fn(usize) -> usize) -> (Vec<Vec<usize>>, usize) {
    let mut shown: Vec<usize> = (0..widths.len()).collect();
    loop {
        let hidden = widths.len() - shown.len();
        let mut items: Vec<(Option<usize>, usize)> = shown.iter().map(|&i| (Some(i), widths[i])).collect();
        if hidden > 0 {
            items.push((None, plus_w(hidden)));
        }
        let mut rows: Vec<Vec<(Option<usize>, usize)>> = vec![vec![]];
        let mut used = 0;
        for it in items {
            if used > 0 && used + 1 + it.1 > w {
                rows.push(vec![]);
                used = 0;
            }
            used += if used > 0 { 1 } else { 0 } + it.1;
            rows.last_mut().expect("never empty").push(it);
        }
        if rows.len() <= max_rows || shown.is_empty() {
            let rows = rows.into_iter().map(|r| r.into_iter().map(|(i, _)| i.unwrap_or(usize::MAX)).collect()).collect();
            return (rows, hidden);
        }
        let drop = shown.iter().enumerate().max_by_key(|(pos, &i)| (priorities[i], *pos)).map(|(pos, _)| pos).expect("not empty");
        shown.remove(drop);
    }
}

/// The resource bar: `[wood 3] [stone 0] [+2]`, each entry in its indicator's color, its
/// background lit while its value changes. At most `max_rows` lines.
fn bar(app: &App, gauges: &[Gauge], w: usize, max_rows: usize) -> Vec<Line<'static>> {
    if gauges.is_empty() {
        return vec![];
    }
    let widths: Vec<usize> = gauges.iter().map(|g| g.label.chars().count() + g.value.chars().count() + 3).collect();
    let prios: Vec<u8> = gauges.iter().map(|g| g.priority).collect();
    let (rows, hidden) = fit(&widths, &prios, w, max_rows, |n| format!("[+{n}]").len());
    rows.into_iter()
        .map(|row| {
            let mut spans = Vec::new();
            for (n, i) in row.into_iter().enumerate() {
                if n > 0 {
                    spans.push(Span::raw(" "));
                }
                match gauges.get(i) {
                    Some(g) => {
                        let c = gauge_color(g);
                        let style = if gauge_lit(app, g) { Style::default().fg(Color::Black).bg(c) } else { Style::default().fg(c) };
                        spans.push(Span::styled(format!("[{} ", g.label), style));
                        spans.push(Span::styled(g.value.clone(), style.bold()));
                        spans.push(Span::styled("]", style));
                    }
                    None => spans.push(Span::styled(format!("[+{hidden}]"), dim())),
                }
            }
            Line::from(spans)
        })
        .collect()
}

/// The session block: 6 rows while a session runs, nothing otherwise.
fn session_height(app: &App) -> u16 {
    if app.active().is_some() {
        6
    } else {
        0
    }
}

/// During a running focus unit the world moves at one frame per second: company, not distraction.
fn calm(app: &App) -> bool {
    app.ov.as_ref().and_then(|o| o.active.as_ref()).is_some_and(|v| {
        v.state.status == Status::Running && v.state.current().is_some_and(|p| p.kind == PhaseKind::Focus)
    })
}

/// The world's title line: its name and the next goal, cut to `w`.
fn world_title(app: &App, w: usize) -> Line<'static> {
    let name = app.world.as_ref().map_or("WORLD".to_string(), |wd| wd.spec().name.to_uppercase());
    let goal = app.world.as_ref().and_then(|wd| goal_line(wd.spec(), &wd.state)).map(|g| format!(" · {g}")).unwrap_or_default();
    let title_style = if app.view == View::World { Style::default().fg(ACCENT).bold() } else { dim().add_modifier(Modifier::BOLD) };
    let goal_style = if app.view == View::World { Style::default().fg(ACCENT) } else { dim() };
    let room = w.saturating_sub(name.chars().count());
    let goal: String = match room {
        0 => String::new(),
        _ if goal.chars().count() > room => goal.chars().take(room - 1).chain(std::iter::once('…')).collect(),
        _ => goal,
    };
    Line::from(vec![Span::styled(name, title_style), Span::styled(goal, goal_style)])
}

/// Draws the world panel; returns how many rows its title and resources line take.
fn draw_world(f: &mut Frame, app: &App, area: Rect) -> u16 {
    if area.height == 0 {
        return 0;
    }
    let mut top_rows = 1;
    let w = area.width as usize;
    let mut lines = vec![world_title(app, w)];
    match &app.world {
        Some(world) => {
            let spec = world.spec();
            let mut now = crate::idle::now_secs();
            if calm(app) {
                now = now.floor();
            }
            let frame = render_wide(spec, &world.state, now, w);
            let mut rows = Vec::new();
            for y in 0..frame.height {
                let mut spans: Vec<Span> = Vec::new();
                let mut run = String::new();
                let mut cur = None;
                for c in frame.row(y).iter().take(w) {
                    // New and changed entities blink, as the boxes do when their value changes.
                    let style = cell_style(app, c);
                    if cur != Some(style) && !run.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut run), cur.unwrap_or_default()));
                    }
                    cur = Some(style);
                    run.push(c.ch);
                }
                if !run.is_empty() {
                    spans.push(Span::styled(run, cur.unwrap_or_default()));
                }
                rows.push(Line::from(spans));
            }
            // Resources on a line above the scene, stats on a line under it, then the world's
            // message and extra status lines. Short on rows, they give way in this order: text
            // lines, the message, the bars' second lines, the top of the scene, the stats line.
            let (resources, stats): (Vec<Gauge>, Vec<Gauge>) = indicators(spec, &world.state).into_iter().partition(|g| g.resource);
            let mut texts = hud_text(spec, &world.state);
            let mut msg = message(&world.state, app.svc.now());
            let max_rows = if app.view == View::World { 2 } else { 1 };
            let budget = (area.height as usize).saturating_sub(1);
            let mut above = bar(app, &resources, w, max_rows);
            let mut below = bar(app, &stats, w, max_rows);
            let need = |above: &[Line], below: &[Line], msg: &Option<String>, texts: &[String]| {
                above.len() + rows.len() + below.len() + usize::from(msg.is_some()) + texts.len()
            };
            while need(&above, &below, &msg, &texts) > budget && !texts.is_empty() {
                texts.pop();
            }
            if need(&above, &below, &msg, &texts) > budget {
                msg = None;
            }
            if need(&above, &below, &msg, &texts) > budget {
                above = bar(app, &resources, w, 1);
                below = bar(app, &stats, w, 1);
            }
            if above.len() + below.len() >= budget {
                below.clear();
            }
            let skip = rows.len().saturating_sub(budget.saturating_sub(above.len() + below.len()));
            top_rows += above.len() as u16;
            lines.extend(above);
            lines.extend(rows.into_iter().skip(skip));
            lines.extend(below);
            lines.extend(msg.map(|m| Line::styled(m, Style::default().fg(WARN))));
            lines.extend(texts.into_iter().map(|h| Line::styled(h, dim())));
        }
        None if app.keeper.is_some() => {
            lines.extend(wrap("The keeper is building your world. The status bar below shows how far it is.", w, dim()));
        }
        None => {
            lines.push(Line::styled("No world yet.", dim()));
            if app.view != View::World {
                lines.extend(wrap("g: grow one from a seed", w, dim()));
            }
        }
    }
    lines.truncate(area.height as usize);
    f.render_widget(Paragraph::new(lines), area);
    top_rows.min(area.height)
}

