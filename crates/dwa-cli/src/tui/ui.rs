//! Rendering. Designed for a narrow vertical tmux pane (30-40 columns): one column,
//! everything stacked.

use super::app::{AgentView, App, Editor, Item, Mode, Purpose};
use dwa_core::focusmd::{self, SpanKind};
use dwa_core::model::{fmt_fs, PhaseKind};
use dwa_core::service::SessionView;
use dwa_core::time::fmt_clock;
use dwa_core::timer::Status;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{LineGauge, Paragraph, Wrap};
use ratatui::Frame;
use dwa_idle::render::{hud, legend, render_wide};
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
    let area = f.area().inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(4), Constraint::Length(footer_height(app))]).areas(area);
    draw_header(f, app, header);
    match &app.mode {
        Mode::Home => {
            let sh = session_height(app);
            let wh = world_height(app, body.height.saturating_sub(sh));
            let [s, wa, t] =
                Layout::vertical([Constraint::Length(sh), Constraint::Length(wh), Constraint::Min(2)]).areas(body);
            draw_session(f, app, s);
            draw_world(f, app, wa);
            draw_today(f, app, t);
        }
        Mode::Help => draw_help(f, body),
        Mode::Edit(ed) => {
            let [s, e] = Layout::vertical([Constraint::Length(6), Constraint::Min(3)]).areas(body);
            draw_session(f, app, s);
            draw_editor(f, ed, e);
        }
        Mode::Agent(view) => draw_agent(f, view, body),
        Mode::Onboard(ob) => super::onboard::draw(f, app, ob, body),
        Mode::ConfirmDelete { message, .. } => {
            let [s, c] = Layout::vertical([Constraint::Length(session_height(app)), Constraint::Min(3)]).areas(body);
            draw_session(f, app, s);
            let lines = wrap(message, c.width as usize, Style::default().fg(Color::Red).bold());
            f.render_widget(Paragraph::new(lines), c);
        }
    }
    draw_footer(f, app, footer);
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
    let room = (area.width as usize).saturating_sub(right.chars().count() + 1);
    let name = if room >= 18 { "DON'T WORK ALONE" } else { "DWA" };
    let title = if alert {
        Span::styled(format!(" {name} "), Style::default().fg(Color::Black).bg(WARN).bold())
    } else {
        Span::styled(name, Style::default().bold())
    };
    let row = Rect { height: 1, ..area };
    f.render_widget(Paragraph::new(Line::from(title)), row);
    f.render_widget(Paragraph::new(Line::styled(right, dim())).right_aligned(), row);
    f.render_widget(Paragraph::new(Line::styled("─".repeat(area.width as usize), dim())), Rect { y: area.y + 1, height: 1, ..area });
}

fn session_lines(v: &SessionView) -> (Vec<Line<'static>>, Option<(f64, Color)>) {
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
    let ratio = (p.active as f64 / f64::from(p.planned.max(1))).clamp(0.0, 1.0);
    (lines, Some((ratio, color)))
}

fn draw_session(f: &mut Frame, app: &App, area: Rect) {
    let Some(ov) = &app.ov else { return };
    match &ov.active {
        Some(v) => {
            let (lines, gauge) = session_lines(v);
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
        None => {
            let domain = ov.rows.get(app.selected).map(|r| r.domain.name.clone()).unwrap_or_default();
            let mut lines = vec![Line::styled("No session running", dim())];
            if !domain.is_empty() {
                lines.push(Line::from(vec![Span::styled("s", Style::default().bold()), Span::raw(format!("  start in {domain}"))]));
            }
            if app.report_due.is_some() {
                lines.push(Line::from(vec![
                    Span::styled("r", Style::default().bold()),
                    Span::styled("  report on last session ✎", Style::default().fg(WARN)),
                ]));
            }
            f.render_widget(Paragraph::new(lines), area);
        }
    }
}

fn dots(done: u32, target: u32) -> Option<String> {
    (target > 0 && target <= 16).then(|| {
        let filled = done.min(target) as usize;
        let mut s = "●".repeat(filled) + &"○".repeat(target as usize - filled);
        if done > target {
            s.push_str(&format!("+{}", done - target));
        }
        s
    })
}

fn draw_today(f: &mut Frame, app: &App, area: Rect) {
    let Some(ov) = &app.ov else { return };
    let w = area.width as usize;
    let mut lines = vec![Line::styled("TODAY", dim().add_modifier(Modifier::BOLD))];
    if ov.rows.is_empty() {
        lines.extend(wrap("No domains yet. In a shell: dwa domain add work --strategy daily --target 4", w, dim()));
    }
    for (i, r) in ov.rows.iter().enumerate() {
        let sel = i == app.selected;
        let name = match &r.project {
            Some(p) => format!("  @{}", p.slug),
            None => r.domain.name.clone(),
        };
        let progress = match r.today.target_fu {
            Some(t) => format!("{}/{} FS", fmt_fs(r.today.done_fu), fmt_fs(t)),
            None => format!("{} FS", fmt_fs(r.today.done_fu)),
        };
        let marker = if sel { "› " } else { "  " };
        let pad = w.saturating_sub(marker.chars().count() + name.chars().count() + progress.chars().count()).max(1);
        let pstyle = if r.today.target_reached() { Style::default().fg(ACCENT).bold() } else { Style::default() };
        lines.push(Line::from(vec![
            Span::styled(marker, Style::default().fg(ACCENT)),
            Span::styled(name, if sel { Style::default().bold() } else { Style::default() }),
            Span::raw(" ".repeat(pad)),
            Span::styled(progress, pstyle),
        ]));
        if let Some(d) = r.today.target_fu.and_then(|t| dots(r.today.done_fu, t)) {
            lines.push(Line::from(vec![Span::raw("  "), Span::styled(d, Style::default().fg(ACCENT))]));
        }
        if !r.today.nudge.is_empty() {
            for l in wrap(&r.today.nudge, w.saturating_sub(2), dim().add_modifier(Modifier::ITALIC)) {
                let mut spans = vec![Span::raw("  ")];
                spans.extend(l.spans);
                lines.push(Line::from(spans));
            }
        }
    }
    f.render_widget(Paragraph::new(lines), Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area });
}

fn draw_editor(f: &mut Frame, ed: &Editor, area: Rect) {
    let title = match &ed.purpose {
        Purpose::Start { domain } => format!("GOAL · {domain}"),
        Purpose::Log => "LOG ENTRY".into(),
        Purpose::Report { .. } => "REPORT · how did it go?".into(),
        Purpose::Suggest => "SUGGESTION · for the keeper".into(),
    };
    let hint = match &ed.purpose {
        Purpose::Start { .. } => "optional · @project/task · #tag",
        Purpose::Log => "@mention · #tag",
        Purpose::Report { .. } => "done? too big? · ~ line: idea for the world",
        Purpose::Suggest => "what should the world have or do?",
    };
    let w = area.width.max(4) as usize - 2;
    let (ranges, (cx, cy)) = ed.input.layout(w);
    let mut lines = vec![Line::styled(title, Style::default().fg(ACCENT).bold()), Line::styled(hint, dim())];
    for (i, r) in ranges.iter().enumerate() {
        let prefix = if i == 0 { "› " } else { "  " };
        let mut spans = vec![Span::styled(prefix, Style::default().fg(ACCENT))];
        spans.extend(focus_md(&ed.input.text[r.clone()]).spans);
        lines.push(Line::from(spans));
    }
    let input_top = area.y + 2;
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
        ("s", "start a session"),
        ("space", "pause / resume"),
        ("n", "next phase (ends overrun)"),
        ("x x", "stop the session"),
        ("e", "add 5 minutes"),
        ("l", "log entry"),
        ("r", "report on last session"),
        ("↑ ↓", "select domain"),
        ("+ -", "today's target ±1 FU"),
        ("z", "quiet mode 1h on/off"),
        ("q", "quit"),
        ("", ""),
        ("editor", ""),
        ("@ #", "mention / tag"),
        ("tab", "accept completion"),
        ("", ""),
        ("coach", ""),
        ("12", "accept decisions 1 and 2"),
        ("1-4 all", "accept several / all"),
        ("text", "keep talking"),
        ("enter", "finish (empty)"),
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

/// World mode needs room for the controls legend.
fn footer_height(app: &App) -> u16 {
    if app.world_mode && matches!(app.mode, Mode::Home) {
        5
    } else {
        3
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let w = area.width as usize;
    let hints = match &app.mode {
        Mode::Home if app.world_mode => world_hints(app),
        Mode::Home => {
            let active = app.ov.as_ref().is_some_and(|o| o.active.is_some());
            if active {
                "␣ pause  n next  x stop  e +5m  l log  g world  z quiet  ? help"
            } else {
                "s start  r report  ↑↓ select  ± goal  g world  z quiet  ? help  q quit"
            }
            .to_string()
        }
        Mode::Help => "any key to go back".into(),
        Mode::Onboard(ob) => super::onboard::hints(ob).into(),
        Mode::ConfirmDelete { .. } => "y delete · any other key cancels".into(),
        Mode::Edit(ed) if !ed.candidates.is_empty() => "tab accept · ↑↓ choose · esc close".into(),
        Mode::Edit(_) => "enter save · esc cancel".into(),
        Mode::Agent(v) if v.pending.is_some() => "waiting for the coach… · esc close".into(),
        Mode::Agent(v) => crate::cmd::answer_hint(v.reply.as_ref().map_or(0, |r| r.decisions.len())),
    };
    let mut lines = vec![Line::styled("─".repeat(w), dim())];
    match &app.flash {
        // In world mode the controls stay visible under the message.
        Some(fl) if app.world_mode && matches!(app.mode, Mode::Home) => {
            let style = Style::default().fg(if fl.error { Color::Red } else { ACCENT });
            lines.extend(wrap(&fl.text, w, style).into_iter().take(1));
            lines.extend(wrap(&hints, w, dim()).into_iter().take(3));
        }
        Some(fl) => {
            let style = Style::default().fg(if fl.error { Color::Red } else { ACCENT });
            lines.extend(wrap(&fl.text, w, style).into_iter().take(2));
        }
        None => lines.extend(wrap(&hints, w, dim()).into_iter().take(if app.world_mode { 4 } else { 2 })),
    }
    f.render_widget(Paragraph::new(lines), area);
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

/// Rows for the world panel: title, the world, HUD; capped so the rest still fits.
fn world_height(app: &App, body: u16) -> u16 {
    if app.game.is_none() {
        return 0;
    }
    let want = match &app.world {
        Some(w) => 1 + w.spec().height + w.spec().hud.len() as u16 + 1,
        None => 5,
    };
    want.min(body.saturating_sub(3)).max(if body > 6 { 3 } else { 0 })
}

/// The session block: 5 rows while a session runs, 3 otherwise.
fn session_height(app: &App) -> u16 {
    if app.ov.as_ref().is_some_and(|o| o.active.is_some()) {
        5
    } else {
        3
    }
}

/// During a running focus unit the world moves at one frame per second: company, not distraction.
fn calm(app: &App) -> bool {
    app.ov.as_ref().and_then(|o| o.active.as_ref()).is_some_and(|v| {
        v.state.status == Status::Running && v.state.current().is_some_and(|p| p.kind == PhaseKind::Focus)
    })
}

fn draw_world(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let mut lines = Vec::new();
    let status = if app.keeper_busy {
        "keeper at work…"
    } else if app.world_mode {
        "esc back"
    } else {
        "g world"
    };
    let name = app.world.as_ref().map_or("WORLD".to_string(), |wd| wd.spec().name.to_uppercase());
    let pad = w.saturating_sub(name.chars().count() + status.chars().count()).max(1);
    let title_style = if app.world_mode { Style::default().fg(ACCENT).bold() } else { dim().add_modifier(Modifier::BOLD) };
    lines.push(Line::from(vec![
        Span::styled(name, title_style),
        Span::raw(" ".repeat(pad)),
        Span::styled(status, dim()),
    ]));
    match &app.world {
        Some(world) => {
            let spec = world.spec();
            let mut now = crate::idle::now_secs();
            if calm(app) {
                now = now.floor();
            }
            let frame = render_wide(spec, &world.state, now, w);
            for y in 0..frame.height {
                let mut spans: Vec<Span> = Vec::new();
                let mut run = String::new();
                let mut cur = None;
                for c in frame.row(y).iter().take(w) {
                    if cur != Some(c.color) && !run.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut run), world_color(cur.flatten())));
                    }
                    cur = Some(c.color);
                    run.push(c.ch);
                }
                if !run.is_empty() {
                    spans.push(Span::styled(run, world_color(cur.flatten())));
                }
                lines.push(Line::from(spans));
            }
            for h in hud(spec, &world.state, app.svc.now()) {
                lines.push(Line::styled(h, dim()));
            }
        }
        None => {
            lines.push(Line::styled("No world yet.", dim()));
            let seeds: Vec<String> =
                dwa_idle::seeds::SEEDS.iter().enumerate().map(|(i, s)| format!("{} {}", i + 1, s.name)).collect();
            let text = format!("g, then: {} · 0 offline aquarium", seeds.join(" · "));
            lines.extend(wrap(&text, w, dim()));
        }
    }
    lines.truncate(area.height as usize);
    f.render_widget(Paragraph::new(lines), area);
}

fn world_hints(app: &App) -> String {
    match &app.world {
        Some(w) => {
            let mut parts: Vec<String> = legend(w.spec(), &w.state, app.svc.now())
                .into_iter()
                .map(|(k, label, ok)| if ok { format!("{k} {label}") } else { format!("({k} {label})") })
                .collect();
            parts.push("~ suggest".into());
            parts.push("esc back".into());
            parts.join("  ")
        }
        None => "1-5 grow a world · 0 offline aquarium · esc back".into(),
    }
}
