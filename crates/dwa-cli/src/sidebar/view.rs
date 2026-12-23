//! What the sidebar shows (@sidebar/showing). It draws a `View` and knows nothing of tmux.
//!
//! The look of the tiles is adapted from workmux (https://github.com/raine/workmux),
//! src/command/sidebar/ui.rs: Copyright (c) 2025 workmux contributors, MIT licence; see
//! THIRD_PARTY_LICENSES.

use dwa_core::model::{AgentSession, AgentState, Id, Session};
use dwa_core::service::StatusView;
use dwa_core::time::{fmt_clock, Ts};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::{BTreeSet, HashMap};

const DIM: Style = Style::new().fg(Color::DarkGray);
const FOCUS: Color = Color::Cyan;
const SELECTED: Color = Color::Indexed(236);
const WARN: Style = Style::new().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const KEYS: [(&str, &str); 9] = [
    ("↑ ↓", "move the bar"),
    ("Enter", "go to that session"),
    ("x", "close that session"),
    ("Space", "break, and go on"),
    ("t", "today's target"),
    ("Esc", "back to your pane"),
    ("q", "hide the sidebar"),
    ("dwa", "hide, show it"),
    ("?", "these keys"),
];

/// What the sidebar asks, and the answer so far.
#[derive(Clone, Copy, Debug)]
pub struct Question<'a> {
    pub prompt: &'a str,
    pub answer: &'a str,
}

/// All there is to draw.
#[derive(Default)]
pub struct View<'a> {
    pub status: Option<&'a StatusView>,
    pub now: Ts,
    pub machine: &'a str,
    /// The titles of the panes with a mark, by their agent session.
    pub titles: HashMap<&'a str, &'a str>,
    /// The numbers of the windows of the agent sessions.
    pub windows: Option<&'a HashMap<String, u32>>,
    /// The session that has the bar.
    pub here: Option<Id>,
    /// Counts up while a spinner turns.
    pub turn: usize,
    pub asks: Option<Question<'a>>,
    /// What a key did, or why it failed.
    pub said: Option<(&'a str, bool)>,
    pub help: bool,
    /// The prefix key of tmux, when it and `a` lead here (@sidebar/sidebar-reach).
    pub prefix: &'a str,
}

/// @sidebar/state-icon, but for `working` on a tile, which turns.
pub fn state_icon(state: Option<AgentState>) -> &'static str {
    match state {
        Some(AgentState::Working) => SPINNER[2],
        Some(AgentState::Waiting) => "?",
        Some(AgentState::Done) => "✓",
        Some(AgentState::Closed) => "○",
        None => "·",
    }
}

fn icon_style(state: Option<AgentState>) -> Style {
    match state {
        Some(AgentState::Working) => Style::new().fg(Color::Blue),
        Some(AgentState::Waiting) => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Some(AgentState::Done) => Style::new().fg(Color::Green),
        Some(AgentState::Closed) | None => DIM,
    }
}

/// The sessions that have a tile, in the order they started.
pub fn sessions(st: &StatusView) -> Vec<(&Session, Option<&AgentSession>)> {
    let focus = st.focus.iter().map(|f| (&f.session, f.agent.as_ref()));
    let mut all: Vec<_> = focus.chain(st.background.iter().map(|b| (&b.session, b.agent.as_ref()))).collect();
    all.sort_by_key(|(s, _)| (s.started_at, s.id));
    all
}

/// The number of the window of an agent session.
fn number(agent: Option<&AgentSession>, windows: &HashMap<String, u32>) -> Option<u32> {
    windows.get(&agent?.id).copied()
}

/// The sessions as their tiles stand: by the numbers of their windows, those without one last,
/// but the ones of a repository together, where the first of them is.
pub fn tiles<'a>(st: &'a StatusView, windows: &HashMap<String, u32>) -> Vec<(&'a Session, Option<&'a AgentSession>)> {
    let mut all = sessions(st);
    all.sort_by_key(|(_, a)| number(*a, windows).unwrap_or(u32::MAX));
    let mut groups: Vec<Vec<(&Session, Option<&AgentSession>)>> = Vec::new();
    for t in all {
        match groups.iter_mut().find(|g| same_place(g[0].0, t.0)) {
            Some(g) => g.push(t),
            None => groups.push(vec![t]),
        }
    }
    groups.into_iter().flatten().collect()
}

/// Whether two sessions are in one repository, or without one in one folder.
fn same_place(a: &Session, b: &Session) -> bool {
    a.id == b.id || match (&a.project, &b.project) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a.folder.is_some() && a.folder == b.folder,
        _ => false,
    }
}

pub fn draw(f: &mut Frame, v: &View) {
    let area = f.area();
    let width = area.width as usize;
    let mut foot = Vec::new();
    if let Some(q) = v.asks {
        foot.extend(cells(q.prompt, width.saturating_sub(2)).into_iter().map(|l| Line::styled(format!(" {l}"), Style::new().fg(FOCUS))));
        let answer = cells(&format!("{}▏", q.answer), width.saturating_sub(2));
        // The end of a long answer, where it is written.
        let skip = answer.len().saturating_sub(6);
        foot.extend(answer.into_iter().skip(skip).map(|l| Line::raw(format!(" {l}"))));
        foot.push(Line::styled(" Enter gives · Esc drops", DIM));
    } else {
        if let Some((said, failed)) = v.said {
            let style = if failed { Style::new().fg(Color::Red) } else { DIM };
            foot.extend(words(said, width.saturating_sub(2)).into_iter().take(8).map(|l| Line::styled(format!(" {l}"), style)));
        }
        let reach = if v.prefix.is_empty() { String::new() } else { format!(" · {} a comes here", v.prefix) };
        foot.push(Line::styled(cut(&format!(" ? keys{reach}"), width), DIM));
    }
    let head = v.status.map(|st| head(st, width)).unwrap_or_default();
    let heights = [Constraint::Length(head.len() as u16), Constraint::Fill(1), Constraint::Length(foot.len() as u16)];
    let [top, middle, bottom] = Layout::vertical(heights).areas(area);
    f.render_widget(Paragraph::new(head), top);
    f.render_widget(Paragraph::new(foot), bottom);
    if v.help {
        let lines: Vec<Line> = KEYS.iter().map(|(k, what)| Line::from(vec![Span::raw(format!(" {k:<6}")), Span::styled(*what, DIM)])).collect();
        f.render_widget(Paragraph::new(lines), middle);
    } else if let Some(st) = v.status {
        draw_tiles(f, middle, v, st);
    }
}

fn head(st: &StatusView, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![clock(st)];
    lines.extend(day(st, width));
    // One only passed through is not counted.
    let n = st.focused.values().filter(|secs| **secs >= 60).count();
    let secs = st.focused.values().sum();
    if n > 0 {
        lines.push(Line::styled(format!("   {} in {n} session{}", hours(secs), if n == 1 { "" } else { "s" }), DIM));
    }
    lines
}

/// @sidebar/sidebar-clock
fn clock(st: &StatusView) -> Line<'static> {
    let line = |what: &str, length: i64, meant: i64, paused: bool, stands_out: bool, color: Color| {
        let text = format!("{what}{} / {}", fmt_clock(length), meant.max(0) / 60);
        let spans = match (stands_out, paused) {
            (true, _) => vec![Span::raw("  "), Span::styled(format!(" {text} "), WARN)],
            (_, true) => vec![Span::styled(format!("   ⏸ {text} paused"), Style::new().fg(Color::Magenta))],
            _ => vec![Span::styled(format!("   {text}"), Style::new().fg(color).add_modifier(Modifier::BOLD))],
        };
        Line::from(spans)
    };
    if st.focus.as_ref().is_some_and(|f| f.running.is_some()) {
        return line("", total(st) % st.full, st.full, false, false, Color::Reset);
    }
    match st.brk.filter(|b| !b.over || st.focus.is_some()) {
        Some(b) => line("break ", b.length, b.meant, b.paused.is_some(), b.over, Color::Green),
        None => Line::raw(""),
    }
}

/// The seconds of focus of the day.
fn total(st: &StatusView) -> i64 {
    st.focused.values().sum()
}

/// The full circles of the day.
fn count(st: &StatusView) -> u32 {
    (total(st) / st.full) as u32
}

/// `secs` of focus in circles, at least `least` of them: the full ones, one half full when the
/// rest is a half or more, and empty ones. The half one is a full one in grey: many fonts lack
/// `◐`, and that of another font stands higher or lower than the others.
fn circles(secs: i64, full: i64, least: usize, style: Style) -> Vec<Span<'static>> {
    let (whole, rest) = ((secs / full) as usize, secs % full);
    let half = usize::from(rest * 2 >= full);
    let empty = usize::from(rest > 0 && half == 0).max(least.saturating_sub(whole + half));
    let parts = [("●", whole, style), ("●", half, DIM), ("○", empty, style)];
    parts.into_iter().filter(|(_, n, _)| *n > 0).map(|(c, n, style)| Span::styled(c.repeat(n), style)).collect()
}

/// The day in circles, with empty ones for those that miss to the target.
pub fn day_circles(st: &StatusView, style: Style) -> Vec<Span<'static>> {
    let mut spans = circles(total(st), st.full, st.day.target as usize, style);
    let gap = if spans.is_empty() { "" } else { "  " };
    spans.push(Span::styled(format!("{gap}{}/{}", count(st), st.day.target), style));
    spans
}

/// @sidebar/sidebar-day, @sidebar/sidebar-done
fn day(st: &StatusView, width: usize) -> Vec<Line<'static>> {
    let done = st.day.target > 0 && count(st) >= st.day.target;
    let style = Style::new().fg(if done { Color::Green } else { Color::Reset });
    let mut lines: Vec<Line> = fold(day_circles(st, style), width.saturating_sub(4).max(1)).into_iter().map(indented).collect();
    if done {
        lines.push(Line::styled("   the day is done", style));
    }
    lines
}

fn indented(mut spans: Vec<Span<'static>>) -> Line<'static> {
    spans.insert(0, Span::raw("   "));
    Line::from(spans)
}

/// `spans` in lines of `width` columns, broken anywhere.
fn fold(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut lines = vec![Vec::new()];
    let mut used = 0;
    for s in spans {
        for c in s.content.chars() {
            let c = Span::styled(c.to_string(), s.style);
            if used > 0 && used + c.width() > width {
                lines.push(Vec::new());
                used = 0;
            }
            used += c.width();
            lines.last_mut().expect("there is a line").push(c);
        }
    }
    lines
}

fn draw_tiles(f: &mut Frame, area: Rect, v: &View, st: &StatusView) {
    let none = HashMap::new();
    let windows = v.windows.unwrap_or(&none);
    let tiles = tiles(st, windows);
    let width = area.width as usize;
    // As wide as the widest number, and nothing without any.
    let wide = tiles.iter().filter_map(|(_, a)| number(*a, windows)).map(|n| n.to_string().len() + 1).max().unwrap_or(0);
    let focused = st.focus.as_ref().map(|f| f.session.id);
    let mut lines: Vec<Line> = Vec::new();
    // Where the lines of the selected tile end: they are always in view.
    let mut reach = 0;
    for (i, (s, agent)) in tiles.iter().enumerate() {
        if i == 0 || !same_place(tiles[i - 1].0, s) {
            lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
            lines.extend(place(st, s, width));
        }
        let number = number(*agent, windows).map(|n| n.to_string()).unwrap_or_default();
        lines.extend(tile(v, s, *agent, focused == Some(s.id), &format!("{number:<wide$}"), width));
        if v.here == Some(s.id) {
            reach = lines.len();
        }
    }
    if !tiles.is_empty() {
        lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
    }
    let skip = reach.saturating_sub(area.height as usize) as u16;
    f.render_widget(Paragraph::new(lines).scroll((skip, 0)), area);
}

/// The name of the repository or folder of `s`, and the circles of all focus there today, that
/// of closed sessions too: beside the name, or below it when they do not fit.
fn place(st: &StatusView, s: &Session, width: usize) -> Vec<Line<'static>> {
    let there = sessions(st).into_iter().map(|(s, _)| s).chain(&st.closed).filter(|o| same_place(s, o));
    let ids: BTreeSet<Id> = there.map(|s| s.id).collect();
    let secs: i64 = ids.iter().filter_map(|id| st.focused.get(id)).sum();
    let circles = if secs >= 60 { circles(secs, st.full, 0, Style::new()) } else { Vec::new() };
    let taken: usize = circles.iter().map(Span::width).sum();
    let name = name(s);
    if columns(&name) + 2 + taken <= width.saturating_sub(3) {
        let mut line = vec![Span::raw(format!(" {name}  "))];
        line.extend(circles);
        return vec![Line::from(line)];
    }
    let mut lines = vec![Line::raw(format!(" {}", cut(&name, width.saturating_sub(3))))];
    if !circles.is_empty() {
        lines.extend(fold(circles, width.saturating_sub(5).max(1)).into_iter().map(indented));
    }
    lines
}

/// @sidebar/tile-lines
fn tile(v: &View, s: &Session, agent: Option<&AgentSession>, focused: bool, number: &str, width: usize) -> Vec<Line<'static>> {
    let state = agent.map(|a| a.state);
    let icon = match state {
        Some(AgentState::Working) => SPINNER[v.turn % SPINNER.len()],
        other => state_icon(other),
    };
    let quiet = matches!(state, Some(AgentState::Done | AgentState::Closed)) && !focused;
    let text = if quiet { DIM } else { Style::new() };

    let room = width.saturating_sub(5 + number.len());
    let title = agent.and_then(|a| v.titles.get(a.id.as_str())).copied().filter(|t| !t.trim().is_empty());
    // One without a title goes by its branch.
    let title = title.or(s.branch.as_deref()).map_or_else(|| format!("session {}", s.id), str::to_string);
    let mut title = words(&title, room);
    if title.len() > 2 {
        title.truncate(2);
        title[1] = cut(&format!("{}…", title[1]), room);
    }
    let bold = text.add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() });
    let mut title = title.into_iter().map(|l| Span::styled(l, bold));
    let first = title.next().unwrap_or_default();
    let mut below: Vec<Vec<Span>> = title.map(|l| vec![l]).collect();
    if let Some(secs) = v.status.filter(|_| focused).and_then(|st| st.focused.get(&s.id)) {
        below.push(vec![Span::raw(format!("{} today", hours(*secs)))]);
    }
    if state == Some(AgentState::Waiting) {
        let since = agent.map_or(0, |a| (v.now - a.since).max(0));
        below.push(vec![Span::styled(format!("waiting for you · {}", hours(since)), icon_style(state))]);
    }
    if let Some(m) = agent.and_then(|a| a.machine.as_deref()).filter(|m| *m != v.machine) {
        below.push(vec![Span::styled(cut(&format!("on {m}"), room), DIM)]);
    }

    let mut lines = vec![Line::from(vec![
        Span::styled(format!(" {number}"), DIM),
        Span::styled(format!("{icon} "), icon_style(state)),
        first,
    ])];
    let by = " ".repeat(number.len());
    lines.extend(below.into_iter().map(|mut l| {
        l.insert(0, Span::raw(by.clone()));
        indented(l)
    }));
    if v.here == Some(s.id) {
        for l in &mut lines {
            let rest = width.saturating_sub(l.width());
            l.spans.push(Span::raw(" ".repeat(rest)));
            l.style = Style::new().bg(SELECTED);
        }
    }
    lines
}

/// `secs` as `48m` or `1h05`.
fn hours(secs: i64) -> String {
    let m = secs.max(0) / 60;
    if m < 60 { format!("{m}m") } else { format!("{}h{:02}", m / 60, m % 60) }
}

/// The last segment of the project, or without one of the folder.
pub fn name(s: &Session) -> String {
    let of = s.project.as_deref().or(s.folder.as_deref()).unwrap_or("");
    let last = of.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
    if last.is_empty() { format!("session {}", s.id) } else { last.to_string() }
}

/// The columns a terminal gives a character.
fn columns(s: &str) -> usize {
    Span::raw(s).width()
}

/// `s` in `width` columns, ending in `…` when it does not fit.
fn cut(s: &str, width: usize) -> String {
    if columns(s) <= width {
        return s.to_string();
    }
    let mut out = String::new();
    for c in s.chars() {
        if columns(&out) + columns(c.encode_utf8(&mut [0; 4])) + 1 > width {
            break;
        }
        out.push(c);
    }
    out + if width > 0 { "…" } else { "" }
}

/// `s` in lines of `width` columns, broken anywhere.
fn cells(s: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for c in s.chars() {
        let last = lines.last_mut().expect("there is a line");
        if !last.is_empty() && columns(last) + columns(c.encode_utf8(&mut [0; 4])) > width {
            lines.push(c.to_string());
        } else {
            last.push(c);
        }
    }
    lines.retain(|l| !l.is_empty());
    lines
}

/// `s` in lines of `width` columns, broken between words where they fit.
fn words(s: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in s.split_whitespace() {
        match lines.last_mut() {
            Some(l) if columns(l) + 1 + columns(word) <= width => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.extend(cells(word, width.max(1))),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::model::Unit;
    use dwa_core::service::{BreakView, DayView, FocusView, SessionView, UnitView};
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::Terminal;

    const NOW: Ts = 100_000;

    fn session(id: Id, project: Option<&str>, goal: Option<&str>) -> Session {
        Session {
            id,
            domain: Some("work".into()),
            project: project.map(str::to_string),
            task: None,
            folder: Some("/x/notes/".into()),
            branch: None,
            agent_session: None,
            goal: goal.map(str::to_string),
            result: None,
            cancelled: false,
            result_at: None,
            goal_told: false,
            started_at: 0,
            ended_at: None,
        }
    }

    fn agent(id: &str, state: AgentState, minutes: i64) -> Option<AgentSession> {
        Some(AgentSession { id: id.into(), kind: "claude".into(), folder: None, state, since: NOW - minutes * 60, machine: Some("here".into()), prompted_at: None })
    }

    fn unit() -> Unit {
        Unit { id: 1, started_at: 0, ended_at: None, extension: 0, break_extension: 0, alerted: false }
    }

    fn running(length: i64) -> UnitView {
        let due = length >= 45 * 60;
        UnitView { unit: unit(), length, meant: 45 * 60, due, due_for: 0, paused: None, paused_for: 0 }
    }

    fn rest(length: i64) -> BreakView {
        BreakView { after: unit(), length, meant: 300, over: length >= 300, over_for: 0, paused: None, paused_for: 0 }
    }

    fn status(count: u32) -> StatusView {
        StatusView {
            focus: Some(FocusView {
                session: session(1, Some("Me/dont-work-alone"), Some("all three tasks done.")),
                agent: agent("a", AgentState::Working, 2),
                units: 1,
                running: Some(running(18 * 60 + 20)),
                brk: None,
            }),
            brk: None,
            background: vec![SessionView { session: session(2, None, None), agent: agent("b", AgentState::Waiting, 6) }],
            focused: (count > 0).then_some((1, i64::from(count) * 2700 + 18 * 60 + 20)).into_iter().collect(),
            closed: Vec::new(),
            full: 2700,
            break_due: false,
            day: DayView { target: 8, count },
            domains: Vec::new(),
            awaiting_result: Vec::new(),
            quiet_until: None,
        }
    }

    fn buffer(v: &View, height: u16) -> Buffer {
        let mut t = Terminal::new(TestBackend::new(30, height)).unwrap();
        t.draw(|f| draw(f, v)).unwrap();
        t.backend().buffer().clone()
    }

    fn lines(v: &View, height: u16) -> Vec<String> {
        let b = buffer(v, height);
        (0..height).map(|y| (0..30).map(|x| b[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
    }

    fn view(st: &StatusView) -> View<'_> {
        View { status: Some(st), now: NOW, machine: "here", here: Some(1), ..View::default() }
    }

    #[test]
    fn the_day_and_the_sessions() {
        let mut st = status(3);
        st.focused = [(1, 48 * 60), (2, 65 * 60)].into();
        let v = View { titles: HashMap::from([("a", "all three tasks done."), ("b", "Fix the parser")]), turn: 2, ..view(&st) };
        assert_eq!(
            lines(&v, 14),
            [
                "   23:00 / 45",
                "   ●●●○○○○○  2/8",
                "   1h53 in 2 sessions",
                "  ──────────────────────────",
                " dont-work-alone  ●○",
                " ⠹ all three tasks done.",
                "   48m today",
                "  ──────────────────────────",
                " notes  ●○",
                " ? Fix the parser",
                "   waiting for you · 6m",
                "  ──────────────────────────",
                "",
                " ? keys",
            ]
        );
        let b = buffer(&v, 15);
        assert_eq!((b[(5, 4)].bg, b[(5, 5)].bg, b[(5, 9)].bg), (Color::Reset, SELECTED, Color::Reset));
        // The half one is the grey one.
        assert_eq!([b[(4, 1)].fg, b[(5, 1)].fg, b[(6, 1)].fg], [Color::Reset, Color::DarkGray, Color::Reset]);
    }

    #[test]
    fn the_sessions_of_a_repository_are_together() {
        let mut st = status(0);
        let of = |id, project, at| SessionView { session: Session { started_at: at, branch: Some(format!("b{id}")), ..session(id, project, None) }, agent: None };
        st.background = vec![of(2, Some("x/web"), 1), of(3, Some("Me/dont-work-alone"), 2), of(4, Some("y/web"), 3), of(5, None, 4), of(6, None, 5)];
        let ids: Vec<Id> = tiles(&st, &HashMap::new()).iter().map(|(s, _)| s.id).collect();
        assert_eq!(ids, [1, 3, 2, 4, 5, 6]);
        let l = lines(&view(&st), 22);
        assert_eq!(l[3..5], [" dont-work-alone", " ⠋ session 1"]);
        assert_eq!(l[5], " · b3");
        assert_eq!(l[7..9], [" web", " · b2"]);
        assert_eq!(l[10..12], [" web", " · b4"], "of another owner");
        assert_eq!(l[13..16], [" notes", " · b5", " · b6"]);

        // The circles are those of the repository, with the time of a session that is over.
        let own = Some("Me/dont-work-alone");
        st.closed = vec![session(7, own, None), session(8, Some("z/gone"), None)];
        st.focused = [(1, 30 * 60), (3, 30 * 60), (7, 40 * 60), (8, 3600)].into();
        let l = lines(&view(&st), 24);
        assert_eq!(l[4..9], [" dont-work-alone  ●●○", " ⠋ session 1", "   30m today", " · b3", "  ──────────────────────────"]);
        st.focused.insert(1, 10 * 2700);
        assert_eq!(lines(&view(&st), 24)[5..7], [" dont-work-alone", "   ●●●●●●●●●●●●"], "no room beside it");
    }

    #[test]
    fn the_tiles_stand_as_the_windows() {
        let mut st = status(0);
        let own = Some("Me/dont-work-alone");
        let of = |id, project, a: &str| SessionView { session: session(id, project, None), agent: agent(a, AgentState::Done, 1) };
        st.background = vec![of(2, Some("x/web"), "b"), of(3, own, "c"), of(4, Some("x/gone"), "d"), of(5, Some("x/web"), "e")];
        let windows = HashMap::from([("a".into(), 12), ("b".into(), 3), ("c".into(), 1), ("e".into(), 2)]);
        let ids: Vec<Id> = tiles(&st, &windows).iter().map(|(s, _)| s.id).collect();
        assert_eq!(ids, [3, 1, 5, 2, 4], "without a window last");
        st.focused = [(1, 600)].into();
        let l = lines(&View { windows: Some(&windows), ..view(&st) }, 24);
        assert_eq!(l[3..8], ["  ──────────────────────────", " dont-work-alone  ○", " 1  ✓ session 3", " 12 ⠋ session 1", "      10m today"]);
        assert_eq!(l[13..15], [" gone", "    ✓ session 4"]);
    }

    #[test]
    fn the_circles_of_the_day() {
        assert_eq!(lines(&view(&status(8)), 9)[1..3], ["   ●●●●●●●●○  8/8", "   the day is done"]);
        let mut st = status(3);
        st.focus.as_mut().unwrap().running = None;
        assert_eq!(lines(&view(&st), 9)[1], "   ●●●○○○○○  3/8");
        *st.focused.get_mut(&1).unwrap() += 5 * 60;
        assert_eq!(lines(&view(&st), 9)[1], "   ●●●●○○○○  3/8", "from its half on");
        st.day.target = 0;
        st.focused.clear();
        assert_eq!(lines(&view(&st), 9)[1], "   0/0");
    }

    #[test]
    fn the_clock_through_focus_and_a_break() {
        let mut st = status(1);
        let clock = |st: &StatusView| lines(&view(st), 12)[0].clone();
        assert_eq!(clock(&st), "   18:20 / 45");
        st.focus.as_mut().unwrap().running = None;
        st.brk = Some(rest(200));
        assert_eq!((clock(&st).as_str(), sessions(&st).len()), ("   break 03:20 / 5", 2));
    }

    #[test]
    fn a_tile_without_an_agent_and_one_elsewhere() {
        let mut st = status(0);
        st.focus.as_mut().unwrap().agent = None;
        st.background[0].agent = agent("b", AgentState::Closed, 6).map(|a| AgentSession { machine: Some("desk".into()), ..a });
        let l = lines(&view(&st), 12);
        assert_eq!(l[3..5], [" dont-work-alone", " · session 1"]);
        assert_eq!(l[6..9], [" notes", " ○ session 2", "   on desk"]);
    }

    #[test]
    fn what_is_long_is_cut_or_broken() {
        let mut st = status(0);
        let s = &mut st.focus.as_mut().unwrap().session;
        s.project = Some("Me/a-project-with-quite-a-long-name".into());
        let title = "a title of so many words that three lines would not be enough for it";
        let l = lines(&View { titles: HashMap::from([("a", title)]), ..view(&st) }, 12);
        assert_eq!(l[3], " a-project-with-quite-a-lon…");
        assert_eq!(l[4..6], [" ⠋ a title of so many words", "   that three lines would…"]);
        assert_eq!(cut("日本語", 5), "日本…");
        assert_eq!(cells("日本語", 4), ["日本", "語"]);
    }

    #[test]
    fn a_question_what_was_said_and_the_keys() {
        let st = status(0);
        let long = "x".repeat(400);
        let v = View { asks: Some(Question { prompt: "goal of session 1", answer: &long }), said: Some(("no", true)), ..view(&st) };
        let l = lines(&v, 14);
        assert_eq!(l[6], " goal of session 1");
        assert!(l[12].ends_with("x▏") && l[13] == " Enter gives · Esc drops", "{l:?}");
        let v = View { said: Some(("no focus unit is running, so there is none to stop", true)), help: true, ..view(&st) };
        let l = lines(&v, 20);
        assert_eq!(l[5], " Space break, and go on");
        assert_eq!(l[7], " Esc   back to your pane");
        assert_eq!(l[17..], [" no focus unit is running, so", " there is none to stop", " ? keys"]);
    }

    #[test]
    fn the_key_that_leads_here() {
        let st = status(0);
        let v = View { prefix: "C-b", ..view(&st) };
        assert_eq!(lines(&v, 14)[13], " ? keys · C-b a comes here");
    }

    #[test]
    fn the_selected_tile_is_in_view() {
        let mut st = status(0);
        st.background = (2..20).map(|id| SessionView { session: session(id, Some(&format!("project-{id}")), None), agent: None }).collect();
        let v = View { here: Some(15), ..view(&st) };
        assert!(lines(&v, 12).iter().any(|l| l.contains("project-15")));
        // Whatever the size, it draws.
        for (w, h) in [(1, 1), (3, 2), (10, 4)] {
            Terminal::new(TestBackend::new(w, h)).unwrap().draw(|f| draw(f, &v)).unwrap();
        }
    }
}
