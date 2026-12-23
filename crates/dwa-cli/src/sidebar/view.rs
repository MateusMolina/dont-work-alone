//! What the sidebar shows (@sidebar/showing). It draws a `View` and knows nothing of tmux.
//!
//! The look of the tiles is adapted from workmux (https://github.com/raine/workmux),
//! src/command/sidebar/ui.rs: Copyright (c) 2025 workmux contributors, MIT licence; see
//! THIRD_PARTY_LICENSES.

use dwa_core::model::{AgentSession, AgentState, Id, Session, Strategy};
use dwa_core::service::{DayView, SessionView, StatusView};
use dwa_core::time::{fmt_clock, Ts};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::HashMap;

const DIM: Style = Style::new().fg(Color::DarkGray);
const FOCUS: Color = Color::Cyan;
const SELECTED: Color = Color::Indexed(236);
const WARN: Style = Style::new().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const KEYS: [(&str, &str); 14] = [
    ("j k", "next, previous"),
    ("Enter", "go to it"),
    ("f", "give it the focus"),
    ("g", "its goal"),
    ("x", "end it"),
    ("u", "stop, start a unit"),
    ("Space", "pause, resume"),
    ("+ -", "5 min more, less"),
    ("t", "today's target"),
    ("U", "revert"),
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
    pub selected: Option<Id>,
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

/// Whether a session has the focus and a break lasts that is not over: until then nothing
/// else asks for attention.
pub fn resting(st: &StatusView) -> bool {
    st.focus.is_some() && st.brk.is_some_and(|b| !b.over)
}

/// The sessions that have a tile, in order (@sidebar/sidebar-tiles).
pub fn tiles(st: &StatusView) -> Vec<(&Session, Option<&AgentSession>)> {
    let focus = st.focus.iter().map(|f| (&f.session, f.agent.as_ref()));
    let background: &[SessionView] = if resting(st) { &[] } else { &st.background };
    focus.chain(background.iter().map(|b| (&b.session, b.agent.as_ref()))).collect()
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
    let (n, secs) = (st.focused.len(), st.focused.values().sum());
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
    if let Some(r) = st.focus.as_ref().and_then(|f| f.running) {
        return line("", r.length, r.meant, r.paused.is_some(), r.due, Color::Reset);
    }
    match st.brk.filter(|b| !b.over || st.focus.is_some()) {
        Some(b) => line("break ", b.length, b.meant, b.paused.is_some(), b.over, Color::Green),
        None => Line::raw(""),
    }
}

/// @sidebar/sidebar-day, @sidebar/sidebar-done
fn day(st: &StatusView, width: usize) -> Vec<Line<'static>> {
    let DayView { target, count } = st.day;
    // A unit in a free domain does not count towards the target.
    let running = st.focus.as_ref().filter(|f| f.running.is_some()).is_some_and(|f| {
        let strategy = st.domains.iter().find(|d| d.domain == f.session.domain).and_then(|d| d.strategy);
        f.session.domain.is_none() || strategy != Some(Strategy::Free)
    });
    let short = target.saturating_sub(count + u32::from(running));
    let units = "●".repeat(count as usize) + if running { "◐" } else { "" } + &"○".repeat(short as usize);
    let done = st.day.done();
    let style = Style::new().fg(if done { Color::Green } else { Color::Reset });
    let mut lines = cells(&units, width.saturating_sub(4).max(1));
    let numbers = format!("{count}/{target}");
    match lines.last_mut() {
        Some(l) if l.chars().count() + 2 + numbers.len() + 3 < width => l.push_str(&format!("  {numbers}")),
        _ => lines.push(numbers),
    }
    if done {
        lines.push("the day is done".into());
    }
    lines.into_iter().map(|l| Line::styled(format!("   {l}"), style)).collect()
}

fn draw_tiles(f: &mut Frame, area: Rect, v: &View, st: &StatusView) {
    let tiles = tiles(st);
    let width = area.width as usize;
    let focused = st.focus.as_ref().map(|f| f.session.id);
    let mut lines: Vec<Line> = Vec::new();
    // Where the lines of the selected tile end: they are always in view.
    let mut reach = 0;
    for (s, agent) in &tiles {
        lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
        lines.extend(tile(v, s, *agent, focused == Some(s.id), width));
        if v.selected == Some(s.id) {
            reach = lines.len();
        }
    }
    if !tiles.is_empty() {
        lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
    }
    let skip = reach.saturating_sub(area.height as usize) as u16;
    f.render_widget(Paragraph::new(lines).scroll((skip, 0)), area);
}

/// @sidebar/tile-lines
fn tile(v: &View, s: &Session, agent: Option<&AgentSession>, focused: bool, width: usize) -> Vec<Line<'static>> {
    let state = agent.map(|a| a.state);
    let icon = match state {
        Some(AgentState::Working) => SPINNER[v.turn % SPINNER.len()],
        other => state_icon(other),
    };
    let quiet = matches!(state, Some(AgentState::Done | AgentState::Closed)) && !focused;
    let text = if quiet { DIM } else { Style::new() };

    let age = match (state, agent) {
        (None | Some(AgentState::Closed), _) | (_, None) => String::new(),
        (_, Some(a)) => format!("{}m", (v.now - a.since).max(0) / 60),
    };
    let room = width.saturating_sub(6 + age.chars().count());
    let name = cut(&name(s), room);
    let gap = " ".repeat(room.saturating_sub(name.chars().count()));
    let title = agent.and_then(|a| v.titles.get(a.id.as_str())).copied();
    let mut below: Vec<(String, Style)> = Vec::new();
    if let Some(what) = s.goal.as_deref().or(title).filter(|t| !t.trim().is_empty()) {
        let mut all = words(what, width.saturating_sub(5));
        if all.len() > 2 {
            all.truncate(2);
            all[1] = cut(&format!("{}…", all[1]), width.saturating_sub(5));
        }
        below.extend(all.into_iter().map(|l| (l, text)));
    }
    let had = v.status.and_then(|st| st.focused.get(&s.id)).copied();
    match (focused, had) {
        (true, _) => below.push((format!("in focus · {} today", hours(had.unwrap_or(0))), Style::new().fg(FOCUS))),
        (false, Some(secs)) => below.push((format!("{} today", hours(secs)), DIM)),
        _ => {}
    }
    if state == Some(AgentState::Waiting) {
        below.push(("waiting for you".into(), icon_style(state)));
    }
    if let Some(m) = agent.and_then(|a| a.machine.as_deref()).filter(|m| *m != v.machine) {
        below.push((cut(&format!("on {m}"), width.saturating_sub(5)), DIM));
    }

    let mut lines = vec![Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{icon} "), icon_style(state)),
        Span::styled(name, text.add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() })),
        Span::raw(gap),
        Span::styled(format!(" {age}"), DIM),
    ])];
    lines.extend(below.into_iter().map(|(l, style)| Line::from(vec![Span::raw("   "), Span::styled(l, style)])));
    if v.selected == Some(s.id) {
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
fn name(s: &Session) -> String {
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
    use dwa_core::model::{Pause, Unit};
    use dwa_core::service::{BreakView, DomainDay, FocusView, UnitView};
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

    fn status(count: u32, strategy: Strategy) -> StatusView {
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
            focused: Default::default(),
            day: DayView { target: 8, count },
            domains: vec![DomainDay { domain: Some("work".into()), strategy: Some(strategy), units: 0, background: 0, last_day: None }],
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
        View { status: Some(st), now: NOW, machine: "here", selected: Some(1), ..View::default() }
    }

    #[test]
    fn the_day_and_the_sessions() {
        let mut st = status(3, Strategy::Daily);
        st.focused = [(1, 48 * 60), (2, 65 * 60)].into();
        let v = View { titles: HashMap::from([("a", "not this"), ("b", "Fix the parser")]), turn: 2, ..view(&st) };
        assert_eq!(
            lines(&v, 15),
            [
                "   18:20 / 45",
                "   ●●●◐○○○○  3/8",
                "   1h53 in 2 sessions",
                "  ──────────────────────────",
                " ⠹ dont-work-alone        2m",
                "   all three tasks done.",
                "   in focus · 48m today",
                "  ──────────────────────────",
                " ? notes                  6m",
                "   Fix the parser",
                "   1h05 today",
                "   waiting for you",
                "  ──────────────────────────",
                "",
                " ? keys",
            ]
        );
        let b = buffer(&v, 15);
        assert_eq!(b[(5, 4)].bg, SELECTED);
        assert_eq!(b[(5, 8)].bg, Color::Reset);
        assert_eq!(b[(5, 6)].fg, FOCUS);
    }

    #[test]
    fn the_units_of_the_day() {
        // A running unit that will not count is not shown among them.
        assert_eq!(lines(&view(&status(3, Strategy::Free)), 9)[1], "   ●●●○○○○○  3/8");
        assert_eq!(lines(&view(&status(8, Strategy::Free)), 9)[1..3], ["   ●●●●●●●●  8/8", "   the day is done"]);
        let mut st = status(40, Strategy::Daily);
        assert_eq!(lines(&view(&st), 9)[2], format!("   {}◐  40/8", "●".repeat(14)));
        st.day = DayView { target: 0, count: 0 };
        st.focus = None;
        assert_eq!(lines(&view(&st), 9)[1], "   0/0");
        // A session in no domain counts.
        let mut st = status(3, Strategy::Free);
        st.focus.as_mut().unwrap().session.domain = None;
        assert_eq!(lines(&view(&st), 9)[1], "   ●●●◐○○○○  3/8");
    }

    #[test]
    fn the_clock_through_a_unit_and_its_break() {
        let mut st = status(1, Strategy::Daily);
        let clock = |st: &StatusView| (lines(&view(st), 12)[0].clone(), buffer(&view(st), 12)[(4, 0)].bg == Color::Yellow);
        let set = |st: &mut StatusView, r: Option<UnitView>, b: Option<BreakView>| {
            let f = st.focus.as_mut().unwrap();
            (f.running, f.brk, st.brk) = (r, b, b);
        };
        set(&mut st, Some(running(47 * 60 + 2)), None);
        assert_eq!(clock(&st), ("   47:02 / 45".into(), true));
        let pause = Some(Pause { id: 1, started_at: 0, ended_at: None });
        set(&mut st, Some(UnitView { paused: pause, ..running(600) }), None);
        assert_eq!(clock(&st), ("   ⏸ 10:00 / 45 paused".into(), false));

        // Background sessions come back once the break is over.
        set(&mut st, None, Some(rest(200)));
        assert_eq!((clock(&st), tiles(&st).len()), (("   break 03:20 / 5".into(), false), 1));
        set(&mut st, None, Some(rest(301)));
        assert_eq!((clock(&st), tiles(&st).len()), (("   break 05:01 / 5".into(), true), 2));

        // Without a focus a break shows until it is over.
        st.focus = None;
        assert_eq!(clock(&st).0, "");
        st.brk = Some(rest(200));
        assert_eq!((clock(&st).0.as_str(), tiles(&st).len()), ("   break 03:20 / 5", 1), "the next one to choose");
    }

    #[test]
    fn a_tile_without_an_agent_and_one_elsewhere() {
        let mut st = status(0, Strategy::Daily);
        st.focus.as_mut().unwrap().agent = None;
        st.background[0].agent = agent("b", AgentState::Closed, 6).map(|a| AgentSession { machine: Some("desk".into()), ..a });
        let l = lines(&view(&st), 12);
        assert_eq!(l[3], " · dont-work-alone");
        assert_eq!(l[7..9], [" ○ notes", "   on desk"]);
    }

    #[test]
    fn what_is_long_is_cut_or_broken() {
        let mut st = status(0, Strategy::Daily);
        let s = &mut st.focus.as_mut().unwrap().session;
        s.project = Some("Me/a-project-with-quite-a-long-name".into());
        s.goal = Some("a goal of so many words that three lines would not be enough for it".into());
        let l = lines(&view(&st), 12);
        assert_eq!(l[3], " ⠋ a-project-with-quite-… 2m");
        assert_eq!(l[4..6], ["   a goal of so many words", "   that three lines would…"]);
        assert_eq!(cut("日本語", 5), "日本…");
        assert_eq!(cells("日本語", 4), ["日本", "語"]);
    }

    #[test]
    fn a_question_what_was_said_and_the_keys() {
        let st = status(0, Strategy::Daily);
        let long = "x".repeat(400);
        let v = View { asks: Some(Question { prompt: "goal of session 1", answer: &long }), said: Some(("no", true)), ..view(&st) };
        let l = lines(&v, 14);
        assert_eq!(l[6], " goal of session 1");
        assert!(l[12].ends_with("x▏") && l[13] == " Enter gives · Esc drops", "{l:?}");
        let v = View { said: Some(("no focus unit is running, so there is none to stop", true)), help: true, ..view(&st) };
        let l = lines(&v, 20);
        assert_eq!(l[2], " j k   next, previous");
        assert_eq!(l[12], " Esc   back to your pane");
        assert_eq!(l[17..], [" no focus unit is running, so", " there is none to stop", " ? keys"]);
    }

    #[test]
    fn the_key_that_leads_here() {
        let st = status(0, Strategy::Daily);
        let v = View { prefix: "C-b", ..view(&st) };
        assert_eq!(lines(&v, 14)[13], " ? keys · C-b a comes here");
    }

    #[test]
    fn the_selected_tile_is_in_view() {
        let mut st = status(0, Strategy::Daily);
        st.background = (2..20).map(|id| SessionView { session: session(id, None, Some(&format!("goal {id}"))), agent: None }).collect();
        let v = View { selected: Some(15), ..view(&st) };
        assert!(lines(&v, 12).iter().any(|l| l.contains("goal 15")));
        // Whatever the size, it draws.
        for (w, h) in [(1, 1), (3, 2), (10, 4)] {
            Terminal::new(TestBackend::new(w, h)).unwrap().draw(|f| draw(f, &v)).unwrap();
        }
    }
}
