//! What the sidebar shows. It draws a `View` and knows nothing of tmux.
//!
//! The look of the tiles is adapted from workmux (https://github.com/raine/workmux),
//! src/command/sidebar/ui.rs: Copyright (c) 2025 workmux contributors, MIT licence; see
//! THIRD_PARTY_LICENSES.

use crate::place::Checkout;
use crate::sync::seen::{Seen, Went};
use dwa_core::model::{Agent, AgentState, Home};
use dwa_core::service::Status;
use dwa_core::time::{fmt_clock, Ts};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::{BTreeSet, HashMap};

pub const DIM: Style = Style::new().fg(Color::DarkGray);
const FOCUS: Color = Color::Cyan;
const SELECTED: Color = Color::Indexed(236);
const WARN: Style = Style::new().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const KEYS: [(&str, &str); 11] = [
    ("↑ ↓", "move the bar"),
    ("Enter", "go to that window"),
    ("x", "close that agent"),
    ("Space", "break, and go on"),
    ("s", "stats"),
    ("g", "git, or not"),
    ("t", "today's target"),
    ("Esc", "back to your pane"),
    ("a", "thin, or wide"),
    ("q", "quit; dwa starts it"),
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
    pub status: Option<&'a Status>,
    pub now: Ts,
    pub machine: &'a str,
    /// The titles of the panes with a mark, by their agent.
    pub titles: HashMap<&'a str, &'a str>,
    /// The windows of this tmux session, and the one this is drawn in.
    pub windows: &'a [Window],
    pub window: Option<&'a str>,
    /// Where the agents in other tmux sessions are.
    pub elsewhere: Option<&'a HashMap<String, String>>,
    /// What is checked out where, by agent and by window, when that is shown.
    pub git: Option<HashMap<&'a str, &'a Checkout>>,
    /// What has the bar.
    pub here: Option<Key>,
    /// Counts up while a spinner turns.
    pub turn: usize,
    /// How the last sync went, when there is one.
    pub sync: Option<&'a Seen>,
    pub asks: Option<Question<'a>>,
    /// What a key did, or why it failed.
    pub said: Option<(&'a str, bool)>,
    pub help: bool,
    /// The prefix key of tmux, when it and `a` lead here.
    pub prefix: &'a str,
}

/// What stands for a state; on a tile that of `working` turns.
pub fn state_icon(state: AgentState) -> &'static str {
    match state {
        AgentState::Working => SPINNER[2],
        AgentState::Waiting => "?",
        AgentState::Done => "✓",
        AgentState::Closed => "○",
    }
}

fn icon_style(state: AgentState) -> Style {
    match state {
        AgentState::Working => Style::new().fg(Color::Blue),
        AgentState::Waiting => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        AgentState::Done => Style::new().fg(Color::Green),
        AgentState::Closed => DIM,
    }
}

/// A window of tmux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: String,
    pub number: u32,
    /// The agents its panes are marked with.
    pub marks: Vec<String>,
    pub name: String,
    pub home: Home,
}

/// What a tile is of, which the bar and the keys go by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Agent(String),
    Window(String),
}

/// What has a tile: an agent with the number of its window, if it is in one here, or a window
/// without an agent.
pub enum Row<'a> {
    Agent(&'a Agent, Option<u32>),
    Plain(&'a Window),
}

impl Row<'_> {
    pub fn key(&self) -> Key {
        match self {
            Row::Agent(a, _) => Key::Agent(a.id.clone()),
            Row::Plain(w) => Key::Window(w.id.clone()),
        }
    }

    fn number(&self) -> Option<u32> {
        match self {
            Row::Agent(_, n) => *n,
            Row::Plain(w) => Some(w.number),
        }
    }

    fn home(&self) -> Home {
        match self {
            Row::Agent(a, _) => a.home(),
            Row::Plain(w) => w.home.clone(),
        }
    }
}

/// The tiles as they stand (r-windows): by the numbers of the windows, agents that are in none here
/// last, but those of a repository together, where the first of them is.
///
/// One of this `machine` that is in no window of tmux, such as a background session of Claude Code,
/// has one only while it waits for the person; one that works is counted, in `background`.
pub fn rows<'a>(st: &'a Status, windows: &'a [Window], machine: &str, others: Option<&HashMap<String, String>>) -> Vec<Row<'a>> {
    let mut all = Vec::new();
    for w in windows {
        let before = all.len();
        all.extend(st.agents.iter().filter(|a| w.marks.contains(&a.id)).map(|a| Row::Agent(a, Some(w.number))));
        if all.len() == before {
            all.push(Row::Plain(w));
        }
    }
    all.extend(st.agents.iter().filter(|a| (a.state == AgentState::Waiting || !hidden(a, windows, machine, others)) && !windows.iter().any(|w| w.marks.contains(&a.id))).map(|a| Row::Agent(a, None)));
    let mut groups: Vec<(Home, Vec<Row>)> = Vec::new();
    for r in all {
        let home = r.home();
        match groups.iter_mut().find(|(h, _)| *h == home) {
            Some((_, g)) => g.push(r),
            None => groups.push((home, vec![r])),
        }
    }
    groups.into_iter().flat_map(|(_, g)| g).collect()
}

/// Whether `a` is of this machine and in no window of tmux.
fn hidden(a: &Agent, windows: &[Window], machine: &str, others: Option<&HashMap<String, String>>) -> bool {
    a.machine == machine && !others.is_some_and(|o| o.contains_key(&a.id)) && !windows.iter().any(|w| w.marks.contains(&a.id))
}

/// How many agents work for `home` in the background: those given work, and sessions in no window.
fn background(st: &Status, v: &View, home: &Home) -> usize {
    let alone = |a: &&Agent| a.state == AgentState::Working && a.home() == *home && hidden(a, v.windows, v.machine, v.elsewhere);
    st.delegates.iter().filter(|h| *h == home).count() + st.agents.iter().filter(alone).count()
}

/// The mark of the sync, the same wherever it shows: grey when all is in step, white while it
/// syncs, yellow when it could not.
pub fn sync_mark(s: &Seen) -> Span<'static> {
    let style = match s.went {
        Went::Well => DIM,
        Went::GoesOn => Style::new().add_modifier(Modifier::BOLD),
        Went::Badly(_) => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
    };
    Span::styled("↕", style)
}

/// The mark, and what it says.
pub fn sync_line(s: &Seen) -> Line<'static> {
    let (text, style) = match &s.went {
        Went::Well => (format!("synced {}", crate::sync::when(s.well_at).trim_start_matches("today ")), DIM),
        Went::GoesOn => ("syncing".into(), Style::new()),
        Went::Badly(why) => (format!("not synced: {why}"), Style::new().fg(Color::Yellow)),
    };
    Line::from(vec![sync_mark(s), Span::styled(format!(" {text}"), style)])
}

/// The thin sidebar: the minutes in the circle or the break, the full circles, and the windows by
/// number with what their agents do.
fn draw_thin(f: &mut Frame, v: &View, st: &Status) {
    let area = f.area();
    let width = area.width as usize;
    let (text, style) = match &st.rest {
        Some(r) if r.overdue() => (format!("+{}", ((r.length - r.meant) / 60).min(99)), WARN),
        Some(r) => (format!("{}", r.length / 60), Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)),
        None => (format!("{}", st.total() % st.full / 60), if st.running.is_some() { Style::new().add_modifier(Modifier::BOLD) } else { DIM }),
    };
    let mut lines = vec![Line::styled(text, style), Line::styled(format!("{}●", st.count()), if st.reached() { Style::new().fg(Color::Green) } else { Style::new() })];
    let tiles = rows(st, v.windows, v.machine, v.elsewhere);
    let mut reach = 0;
    for (i, row) in tiles.iter().enumerate() {
        if i == 0 || tiles[i - 1].home() != row.home() {
            lines.push(Line::styled("─".repeat(width), DIM));
        }
        let mut spans = vec![Span::styled(row.number().map(|n| n.to_string()).unwrap_or_default(), DIM)];
        if let Row::Agent(a, _) = row {
            let icon = if a.state == AgentState::Working { SPINNER[v.turn % SPINNER.len()] } else { state_icon(a.state) };
            spans.push(Span::styled(icon, icon_style(a.state)));
        }
        let mut own = [Line::from(spans)];
        let has_bar = v.here.as_ref() == Some(&row.key());
        if has_bar {
            bar(&mut own, width);
        }
        lines.extend(own);
        if has_bar {
            reach = lines.len();
        }
    }
    let [area, foot] = Layout::vertical([Constraint::Fill(1), Constraint::Length(u16::from(v.sync.is_some()))]).areas(area);
    if let Some(s) = v.sync {
        f.render_widget(Paragraph::new(sync_mark(s)), foot);
    }
    let skip = reach.saturating_sub(area.height as usize) as u16;
    f.render_widget(Paragraph::new(lines).scroll((skip, 0)), area);
}

pub fn draw(f: &mut Frame, v: &View) {
    let area = f.area();
    if let Some(st) = v.status.filter(|_| area.width <= super::tmux::THIN) {
        return draw_thin(f, v, st);
    }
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
        // The mark of the sync at the right end.
        let room = if v.sync.is_some() { width.saturating_sub(2) } else { width };
        let keys = cut(&format!(" ? keys{reach}"), room);
        let gap = " ".repeat(room.saturating_sub(columns(&keys)));
        let mut line = vec![Span::styled(format!("{keys}{gap}"), DIM)];
        line.extend(v.sync.map(sync_mark));
        foot.push(Line::from(line));
    }
    let head = v.status.map(|st| head(st, width)).unwrap_or_default();
    let heights = [Constraint::Length(head.len() as u16), Constraint::Fill(1), Constraint::Length(foot.len() as u16)];
    let [top, middle, bottom] = Layout::vertical(heights).areas(area);
    f.render_widget(Paragraph::new(head), top);
    f.render_widget(Paragraph::new(foot), bottom);
    if v.help {
        let mut lines: Vec<Line> = KEYS.iter().map(|(k, what)| Line::from(vec![Span::raw(format!(" {k:<6}")), Span::styled(*what, DIM)])).collect();
        if let Some(s) = v.sync {
            let line = sync_line(s);
            let style = line.spans[1].style;
            lines.push(Line::raw(""));
            lines.extend(words(&line.to_string(), width.saturating_sub(2)).into_iter().map(|l| Line::styled(format!(" {l}"), style)));
        }
        f.render_widget(Paragraph::new(lines), middle);
    } else if let Some(st) = v.status {
        draw_tiles(f, middle, v, st);
    }
}

fn head(st: &Status, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![clock(st)];
    lines.extend(day(st, width));
    // One only passed through is not counted.
    let homes: BTreeSet<&Home> = st.spent.iter().map(|s| &s.home).filter(|h| st.in_home(h) >= 60).collect();
    let n = homes.len();
    if n > 0 {
        lines.push(Line::styled(format!("   {} in {n} repositor{}", hours(st.total()), if n == 1 { "y" } else { "ies" }), DIM));
    }
    lines
}

/// The time in the circle, or that of the break.
fn clock(st: &Status) -> Line<'static> {
    let bold = |text: String, color: Color| Line::styled(text, Style::new().fg(color).add_modifier(Modifier::BOLD));
    match &st.rest {
        Some(r) if r.overdue() => Line::from(vec![Span::raw("  "), Span::styled(format!(" break +{} ", fmt_clock(r.length - r.meant)), WARN)]),
        Some(r) => bold(format!("   break {} / {}", fmt_clock(r.length), r.meant / 60), Color::Green),
        None => {
            let text = format!("   {} / {}", fmt_clock(st.total() % st.full), st.full / 60);
            match st.running {
                Some(_) => bold(text, Color::Reset),
                None if st.total() == 0 => Line::raw(""),
                None => Line::styled(format!("{text}  away"), DIM),
            }
        }
    }
}

/// `secs` in circles, at least `least` of them: the full ones, one half full when the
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
pub fn day_circles(st: &Status, style: Style) -> Vec<Span<'static>> {
    let mut spans = circles(st.total(), st.full, st.target as usize, style);
    let gap = if spans.is_empty() { "" } else { "  " };
    spans.push(Span::styled(format!("{gap}{}/{}", st.count(), st.target), style));
    spans
}

/// The circles of the day, and whether they reach the target.
fn day(st: &Status, width: usize) -> Vec<Line<'static>> {
    let done = st.reached();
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

fn draw_tiles(f: &mut Frame, area: Rect, v: &View, st: &Status) {
    let tiles = rows(st, v.windows, v.machine, v.elsewhere);
    let width = area.width as usize;
    // As wide as the widest number, and nothing without any.
    let wide = tiles.iter().filter_map(Row::number).map(|n| n.to_string().len() + 1).max().unwrap_or(0);
    let focused = st.running.as_ref().and_then(|s| s.agent.as_deref());
    let mut lines: Vec<Line> = Vec::new();
    // Where the lines of the selected tile end: they are always in view.
    let mut reach = 0;
    for (i, row) in tiles.iter().enumerate() {
        if i == 0 || tiles[i - 1].home() != row.home() {
            lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
            lines.extend(place(st, row, &tiles, width));
            let n = background(st, v, &row.home());
            if n > 0 {
                lines.push(Line::styled(format!("   +{n} in the background"), Style::new().fg(Color::Blue)));
            }
        }
        let number = format!("{:<wide$}", row.number().map(|n| n.to_string()).unwrap_or_default());
        let mut own = match row {
            Row::Agent(a, _) => tile(v, a, focused == Some(a.id.as_str()), &number, width),
            Row::Plain(w) => plain_tile(v, st, w, &number, width),
        };
        let has_bar = v.here.as_ref() == Some(&row.key());
        if has_bar {
            bar(&mut own, width);
        }
        lines.extend(own);
        if has_bar {
            reach = lines.len();
        }
    }
    if !tiles.is_empty() {
        lines.push(Line::styled(format!("  {}", "─".repeat(width.saturating_sub(4))), DIM));
    }
    let skip = reach.saturating_sub(area.height as usize) as u16;
    f.render_widget(Paragraph::new(lines).scroll((skip, 0)), area);
}

/// The name of the repository or folder of a tile, and the circles of all time there today, that
/// of closed agents too: beside the name, or below it when they do not fit.
fn place(st: &Status, row: &Row, all: &[Row], width: usize) -> Vec<Line<'static>> {
    let home = row.home();
    let homes: Vec<Home> = all.iter().map(Row::home).collect();
    let (name, secs) = (home.label(homes.iter()), st.in_home(&home));
    let name = name.as_str();
    let circles = if secs >= 60 { circles(secs, st.full, 0, Style::new()) } else { Vec::new() };
    let taken: usize = circles.iter().map(Span::width).sum();
    if columns(name) + 2 + taken <= width.saturating_sub(3) {
        let mut line = vec![Span::raw(format!(" {name}  "))];
        line.extend(circles);
        return vec![Line::from(line)];
    }
    let mut lines = vec![Line::raw(format!(" {}", cut(name, width.saturating_sub(3))))];
    if !circles.is_empty() {
        lines.extend(fold(circles, width.saturating_sub(5).max(1)).into_iter().map(indented));
    }
    lines
}

/// A window without an agent: its name, and while it is looked at the time spent so in its
/// repository.
fn plain_tile(v: &View, st: &Status, w: &Window, number: &str, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(format!(" {number}  {}", cut(&w.name, width.saturating_sub(5 + number.len()))), DIM)];
    if let Some(b) = v.git.as_ref().and_then(|g| g.get(w.id.as_str())) {
        let by = " ".repeat(number.len());
        lines.extend(branch(b, folder(v, st, &w.home, b), width.saturating_sub(5 + number.len())).into_iter().map(|mut l| {
            l.insert(0, Span::raw(by.clone()));
            indented(l)
        }));
    }
    let looked_at = v.window == Some(w.id.as_str()) && st.running.as_ref().is_some_and(|s| s.agent.is_none() && s.home == w.home);
    if looked_at {
        let secs = st.spent.iter().filter(|s| s.agent.is_none() && s.home == w.home).map(|s| s.secs).sum();
        lines.push(Line::raw(format!("   {}{} today", " ".repeat(number.len()), hours(secs))));
    }
    lines
}

/// Draws the bar on the lines of a tile.
fn bar(lines: &mut [Line], width: usize) {
    for l in lines {
        let rest = width.saturating_sub(l.width());
        l.spans.push(Span::raw(" ".repeat(rest)));
        l.style = l.style.bg(SELECTED);
    }
}

/// An agent: what it does, its title and where it is; while it is looked at, the time it has had.
fn tile(v: &View, a: &Agent, focused: bool, number: &str, width: usize) -> Vec<Line<'static>> {
    let icon = match a.state {
        AgentState::Working => SPINNER[v.turn % SPINNER.len()],
        other => state_icon(other),
    };
    let quiet = matches!(a.state, AgentState::Done | AgentState::Closed) && !focused;
    let text = if quiet { DIM } else { Style::new() };

    // In another tmux session, its window goes by the name tmux has for it: `other:0`.
    let at = v.elsewhere.and_then(|e| e.get(&a.id)).map(|at| match at.rsplit_once(':') {
        Some((session, n)) => format!("{}:{n} ", cut(session, 8)),
        None => format!("{at} "),
    });
    let first_by = at.unwrap_or_else(|| number.to_string());
    let room = width.saturating_sub(5 + columns(&first_by).max(number.len()));
    let title = v.titles.get(a.id.as_str()).copied().filter(|t| !t.trim().is_empty());
    // One without a title goes by its branch.
    let title = title.or(a.branch.as_deref().filter(|_| v.git.is_none())).unwrap_or(&a.kind);
    let mut title = words(title, room);
    if title.len() > 2 {
        title.truncate(2);
        title[1] = cut(&format!("{}…", title[1]), room);
    }
    let bold = text.add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() });
    let mut title = title.into_iter().map(|l| Span::styled(l, bold));
    let first = title.next().unwrap_or_default();
    let mut below: Vec<Vec<Span>> = title.map(|l| vec![l]).collect();
    if let Some(git) = &v.git {
        // One on another machine has no folder here.
        let opened = || a.branch.as_deref().filter(|_| a.machine != v.machine).map(Checkout::opened_with);
        let checkout = git.get(a.id.as_str()).map(|c| (*c).clone()).or_else(opened);
        below.extend(checkout.iter().flat_map(|c| branch(c, v.status.and_then(|st| folder(v, st, &a.home(), c)), room)));
    }
    if let Some(st) = v.status.filter(|_| focused) {
        let secs = st.spent.iter().filter(|s| s.agent.as_ref() == Some(&a.id)).map(|s| s.secs).sum();
        below.push(vec![Span::raw(format!("{} today", hours(secs)))]);
    }
    if a.state == AgentState::Waiting {
        below.push(vec![Span::styled(format!("waiting for you · {}", hours(v.now - a.since)), icon_style(a.state))]);
    }
    if a.machine != v.machine {
        below.push(vec![Span::styled(cut(&format!("on {}", a.machine), room), DIM)]);
    }

    let mut lines = vec![Line::from(vec![
        Span::styled(format!(" {first_by}"), DIM),
        Span::styled(format!("{icon} "), icon_style(a.state)),
        first,
    ])];
    let by = " ".repeat(number.len());
    lines.extend(below.into_iter().map(|mut l| {
        l.insert(0, Span::raw(by.clone()));
        indented(l)
    }));
    lines
}

/// The folder of `c`, a checkout of `home`: when it is a worktree, or `home` is open here in more
/// folders than that one.
fn folder<'a>(v: &View, st: &Status, home: &Home, c: &'a Checkout) -> Option<&'a str> {
    let other = |r: &Row| {
        let of = match r {
            Row::Agent(a, _) => a.id.as_str(),
            Row::Plain(w) => w.id.as_str(),
        };
        r.home() == *home && v.git.as_ref().and_then(|g| g.get(of)).is_some_and(|o| o.root != c.root)
    };
    let several = || !c.root.is_empty() && rows(st, v.windows, v.machine, v.elsewhere).iter().any(other);
    c.worktree.as_deref().or_else(|| c.root.rsplit(['/', '\\']).next().filter(|_| several()))
}

/// A branch with what is not pushed and not pulled, and its folder below it;
/// all grey when nothing is special about it (r-git). The fonts of Terminal, Menlo, SF Mono and Fira Code have the symbols.
fn branch(c: &Checkout, folder: Option<&str>, width: usize) -> Vec<Vec<Span<'static>>> {
    let style = if c.plain() { DIM } else { Style::new().fg(Color::Magenta) };
    let sign = |s: &'static str| Span::styled(s, style);
    let arrows: String = [("↑", c.ahead), ("↓", c.behind)].iter().filter(|(_, n)| *n > 0).map(|(a, n)| format!(" {a}{n}")).collect();
    // A long name gives way to the arrows.
    let name = cut(&c.branch, width.saturating_sub(2 + columns(&arrows)));
    let mut lines = vec![vec![sign("⌥ "), Span::styled(name, DIM), Span::raw(arrows)]];
    if let Some(folder) = folder {
        lines.push(vec![sign("□ "), Span::styled(cut(folder, width.saturating_sub(2)), DIM)]);
    }
    lines
}

/// `secs` as `48m` or `1h05`.
pub fn hours(secs: i64) -> String {
    let m = secs.max(0) / 60;
    if m < 60 { format!("{m}m") } else { format!("{}h{:02}", m / 60, m % 60) }
}

/// The columns a terminal gives a character.
fn columns(s: &str) -> usize {
    Span::raw(s).width()
}

/// `s` in `width` columns, ending in `…` when it does not fit.
pub fn cut(s: &str, width: usize) -> String {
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
    use dwa_core::model::Stretch;
    use dwa_core::service::{RestView, Spent};
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::Terminal;

    const NOW: Ts = 100_000;
    const OWN: &str = "Me/dont-work-alone";

    fn at(name: &str) -> Home {
        if name.starts_with('/') { Home::Folder(name.into()) } else { Home::Repository(name.into()) }
    }

    fn agent(id: &str, home: &str, state: AgentState) -> Agent {
        let home = at(home);
        Agent {
            id: id.into(),
            kind: "claude".into(),
            repository: home.repository().map(str::to_string),
            folder: Some("/x/notes".into()),
            branch: Some(format!("b-{id}")),
            machine: "here".into(),
            state,
            since: NOW - 360,
            opened_at: 0,
        }
    }

    /// Minutes in a home, for an agent or none.
    fn spent(home: &str, agent: &str, minutes: i64) -> Spent {
        Spent { home: at(home), agent: (!agent.is_empty()).then(|| agent.into()), secs: minutes * 60 }
    }

    /// The first of `spent` is what the clock runs for.
    fn status(spent: Vec<Spent>, agents: Vec<Agent>) -> Status {
        let running = spent.first().map(|s| Stretch { id: "s".into(), machine: "here".into(), home: s.home.clone(), agent: s.agent.clone(), started_at: 0, ended_at: None, seen_at: 0 });
        Status { spent, running, rest: None, agents, delegates: Vec::new(), full: 2700, target: 8 }
    }

    fn one() -> Status {
        status(vec![spent(OWN, "a", 18)], vec![agent("a", OWN, AgentState::Working)])
    }

    fn window(number: u32, home: &str, marks: &[&str]) -> Window {
        Window { id: format!("@{number}"), number, marks: marks.iter().map(|m| m.to_string()).collect(), name: "zsh".into(), home: at(home) }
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

    fn view(st: &Status) -> View<'_> {
        View { status: Some(st), now: NOW, machine: "here", here: Some(Key::Agent("a".into())), ..View::default() }
    }

    const RULE: &str = "  ──────────────────────────";

    #[test]
    fn the_day_and_the_agents() {
        let st = status(vec![spent(OWN, "a", 48), spent("/x/notes", "b", 65)], vec![agent("a", OWN, AgentState::Working), agent("b", "/x/notes", AgentState::Waiting)]);
        let windows = [window(0, OWN, &["a"]), window(1, "/x/notes", &["b"])];
        let v = View { titles: HashMap::from([("a", "all three tasks done."), ("b", "Fix the parser")]), turn: 2, windows: &windows, ..view(&st) };
        assert_eq!(
            lines(&v, 14),
            [
                "   23:00 / 45",
                "   ●●●○○○○○  2/8",
                "   1h53 in 2 repositories",
                RULE,
                " dont-work-alone  ●○",
                " 0 ⠹ all three tasks done.",
                "     48m today",
                RULE,
                " notes  ●○",
                " 1 ? Fix the parser",
                "     waiting for you · 6m",
                RULE,
                "",
                " ? keys",
            ]
        );
        let b = buffer(&v, 15);
        assert_eq!((b[(5, 4)].bg, b[(5, 5)].bg, b[(5, 9)].bg), (Color::Reset, SELECTED, Color::Reset));
        // The half one is the grey one.
        assert_eq!([b[(4, 1)].fg, b[(5, 1)].fg, b[(6, 1)].fg], [Color::Reset, Color::DarkGray, Color::Reset]);
    }

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| match r.key() { Key::Agent(id) | Key::Window(id) => id }).collect()
    }

    #[test]
    fn those_of_a_repository_are_together() {
        let busy = |id, home| agent(id, home, AgentState::Working);
        let mut st = status(vec![spent(OWN, "a", 30), spent(OWN, "c", 30), spent(OWN, "", 40), spent("z/gone", "", 60)], vec![busy("a", OWN), busy("b", "x/web"), busy("c", OWN), busy("d", "y/web"), busy("e", "/x/notes")]);
        let windows = [window(0, OWN, &["a"]), window(1, "x/web", &["b"]), window(2, OWN, &["c"]), window(3, "y/web", &["d"]), window(4, "/x/notes", &["e"])];
        assert_eq!(names(&rows(&st, &windows, "here", None)), ["a", "c", "b", "d", "e"], "two of one name are two");
        let l = lines(&View { windows: &windows, ..view(&st) }, 24);
        // The circles are those of the repository, with the time of an agent that is over.
        assert_eq!(l[4..9], [" dont-work-alone  ●●○", " 0 ⠋ b-a", "     30m today", " 2 ⠋ b-c", RULE]);
        st.spent[0].secs = 10 * 2700;
        assert_eq!(lines(&View { windows: &windows, ..view(&st) }, 24)[5..7], [" dont-work-alone", "   ●●●●●●●●●●●●"], "no room beside it");
    }

    #[test]
    fn r_windows_those_in_no_window_are_counted_or_listed_when_they_wait() {
        let of = |id, state| agent(id, OWN, state);
        let mut st = status(vec![], vec![of("a", AgentState::Done), of("b", AgentState::Working), of("c", AgentState::Done), of("d", AgentState::Done), of("e", AgentState::Waiting)]);
        st.delegates = vec![at(OWN), at(OWN), at("x/web")];
        let windows = [window(0, OWN, &["a"])];
        let elsewhere = HashMap::from([("d".into(), "other:0".into())]);
        assert_eq!(names(&rows(&st, &windows, "here", Some(&elsewhere))), ["a", "d", "e"]);
        assert_eq!(names(&rows(&st, &[], "another", None)).len(), 5, "of another machine nothing is known");
        let l = lines(&View { windows: &windows, elsewhere: Some(&elsewhere), ..view(&st) }, 24);
        assert!(l.contains(&"   +3 in the background".to_string()), "two given work, and b: {l:?}");
    }

    #[test]
    fn r_windows_in_their_order_but_a_repository_together() {
        let st = status(vec![], vec![]);
        let windows = [window(0, "shop-api", &[]), window(1, "shop-web", &[]), window(2, "notes", &[]), window(3, "shop-api", &[])];
        assert_eq!(names(&rows(&st, &windows, "here", None)), ["@0", "@3", "@1", "@2"]);

        let done = |id, home| agent(id, home, AgentState::Done);
        let st = status(vec![spent(OWN, "a", 10)], vec![done("a", OWN), done("c", OWN), done("d", "x/gone")]);
        let windows = [window(1, OWN, &["c"]), window(12, OWN, &["a"])];
        let elsewhere = HashMap::from([("d".into(), "other:0".into())]);
        let l = lines(&View { windows: &windows, elsewhere: Some(&elsewhere), ..view(&st) }, 24);
        assert_eq!(l[3..11], [RULE, " dont-work-alone  ○", " 1  ✓ b-c", " 12 ✓ b-a", "      10m today", RULE, " gone", " other:0 ✓ b-d"]);
    }

    #[test]
    fn r_git_the_branch_grey_when_nothing_is_special() {
        let on = |branch: &str, main, worktree: Option<&str>, ahead, behind| Checkout { branch: branch.into(), main, worktree: worktree.map(str::to_string), root: String::new(), ahead, behind };
        let done = |id, home| agent(id, home, AgentState::Done);
        let mut far = done("far", OWN);
        (far.machine, far.branch) = ("desk".into(), Some("far-away".into()));
        let st = status(vec![], vec![done("a", OWN), done("b", OWN), done("c", "x/web"), far]);
        let windows = [window(0, OWN, &["a"]), window(1, OWN, &["b"]), window(2, OWN, &[]), window(3, "x/web", &["c"])];
        let (main, fix, one) = (on("main", true, None, 0, 0), on("fix-login", false, Some("api-login"), 2, 0), on("main", true, None, 1, 0));
        let long = on("feature/keep-the-cart-between-visits", false, None, 1, 3);
        let git = HashMap::from([("a", &main), ("b", &fix), ("@2", &one), ("c", &long)]);
        let titles = HashMap::from([("a", "Limits"), ("b", "Fix the login"), ("c", "Cart")]);
        let v = View { git: Some(git), titles, windows: &windows, ..view(&st) };
        let shown = [
            " 0 ✓ Limits", "     ⌥ main", " 1 ✓ Fix the login", "     ⌥ fix-login ↑2", "     □ api-login", " 2   zsh", "     ⌥ main ↑1", "   ✓ claude", "     ⌥ far-away", "     on desk",
            RULE, " web", " 3 ✓ Cart", "     ⌥ feature/keep-t… ↑1 ↓3",
        ];
        assert_eq!(lines(&v, 24)[4..18], shown);
        let b = buffer(&v, 24);
        assert_eq!([5, 7, 10].map(|y| b[(5, y)].fg), [Color::DarkGray, Color::Magenta, Color::Magenta]);
        assert!(!lines(&View { git: None, ..v }, 24).concat().contains('⌥'));
    }

    #[test]
    fn r_git_two_clones_show_their_folders_and_two_of_one_name_their_owners() {
        let on = |root: &str| Checkout { branch: "main".into(), main: true, root: root.into(), ..Checkout::default() };
        let (shop, web, bobs) = (on("/x/shop"), on("/x/web"), on("/y/shop-web"));
        let windows = [window(0, "alice/shop-web", &[]), window(1, "alice/shop-web", &[]), window(2, "bob/shop-web", &[]), window(3, "/x/notes", &[])];
        let st = status(vec![], vec![]);
        let git = HashMap::from([("@0", &shop), ("@1", &web), ("@2", &bobs)]);
        let l = lines(&View { git: Some(git), windows: &windows, ..view(&st) }, 24);
        let shown = [" alice/shop-web", " 0   zsh", "     ⌥ main", "     □ shop", " 1   zsh", "     ⌥ main", "     □ web", RULE, " bob/shop-web", " 2   zsh", "     ⌥ main", RULE, " notes"];
        assert_eq!(l.iter().skip_while(|l| !l.contains("alice")).take(13).collect::<Vec<_>>(), shown.iter().collect::<Vec<_>>());
    }

    #[test]
    fn r_close_a_repository_stays_until_its_last_window() {
        let st = status(vec![spent("me/handbook", "gone", 50)], vec![]);
        let with = |windows: &[Window]| lines(&View { windows, ..view(&st) }, 12);
        let l = with(&[window(3, "me/handbook", &["gone"])]);
        assert_eq!(l[4..6], [" handbook  ●○", " 3   zsh"]);
        let l = with(&[]);
        assert!(l[2].contains("50m in 1 repository") && !l.concat().contains("handbook"));
    }

    #[test]
    fn r_thin_the_minutes_the_circles_and_the_windows() {
        let st = status(vec![spent(OWN, "a", 55)], vec![agent("a", OWN, AgentState::Waiting)]);
        let windows = [window(0, OWN, &["a"]), window(1, "x/web", &[])];
        let mut t = Terminal::new(TestBackend::new(super::super::tmux::THIN, 7)).unwrap();
        t.draw(|f| draw(f, &View { windows: &windows, ..view(&st) })).unwrap();
        let b = t.backend().buffer();
        let l: Vec<String> = (0..7).map(|y| (0..3).map(|x| b[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect();
        assert_eq!(l, ["10", "1●", "───", "0?", "───", "1", ""]);
    }

    #[test]
    fn windows_without_an_agent_one_of_them_looked_at() {
        let windows = [window(0, OWN, &[]), window(1, OWN, &["a"]), window(2, "/x/notes", &["gone"])];
        let st = status(vec![spent(OWN, "", 10), spent(OWN, "a", 20)], vec![agent("a", OWN, AgentState::Done)]);
        let v = View { windows: &windows, window: Some("@0"), here: Some(Key::Window("@0".into())), ..view(&st) };
        let l = lines(&v, 14);
        assert_eq!(l[2..11], ["   30m in 1 repository", RULE, " dont-work-alone  ●", " 0   zsh", "     10m today", " 1 ✓ b-a", RULE, " notes", " 2   zsh"]);
        let b = buffer(&v, 14);
        assert_eq!((b[(5, 5)].bg, b[(5, 5)].fg, b[(5, 7)].bg), (SELECTED, Color::DarkGray, Color::Reset));
    }

    #[test]
    fn the_circles_of_the_day() {
        let day = |minutes| {
            let mut st = one();
            st.spent = vec![spent(OWN, "a", minutes)];
            lines(&view(&st), 9)[1..3].to_vec()
        };
        assert_eq!(day(8 * 45 + 18), ["   ●●●●●●●●○  8/8", "   the day is done"]);
        assert_eq!(day(3 * 45 + 18)[0], "   ●●●○○○○○  3/8");
        assert_eq!(day(3 * 45 + 23)[0], "   ●●●●○○○○  3/8", "from its half on");
        let mut st = one();
        (st.target, st.spent) = (0, Vec::new());
        assert_eq!(lines(&view(&st), 9)[1], "   0/0");
    }

    #[test]
    fn the_clock_through_the_day() {
        let clock = |st: &Status| lines(&view(st), 12)[0].clone();
        let mut st = one();
        assert_eq!(clock(&st), "   18:00 / 45");
        st.running = None;
        assert_eq!(clock(&st), "   18:00 / 45  away");
        st.rest = Some(RestView { id: "r".into(), length: 200, meant: 300 });
        assert_eq!(clock(&st), "   break 03:20 / 5");
        st.rest = Some(RestView { id: "r".into(), length: 362, meant: 300 });
        assert_eq!(clock(&st), "   break +01:02");
        assert_eq!(clock(&status(vec![], vec![])), "", "before the first thing done");
    }

    #[test]
    fn what_is_long_is_cut_or_broken_and_what_is_far_says_where() {
        let mut st = one();
        st.agents[0].repository = Some("Me/a-project-with-quite-a-long-name".into());
        st.agents[0].machine = "desk".into();
        let title = "a title of so many words that three lines would not be enough for it";
        let l = lines(&View { titles: HashMap::from([("a", title)]), ..view(&st) }, 12);
        assert_eq!(l[4..9], [" a-project-with-quite-a-lon…", " ⠋ a title of so many words", "   that three lines would…", "   18m today", "   on desk"]);
        assert_eq!(cut("日本語", 5), "日本…");
        assert_eq!(cells("日本語", 4), ["日本", "語"]);
    }

    #[test]
    fn a_question_what_was_said_and_the_keys() {
        let st = one();
        let long = "x".repeat(400);
        let v = View { asks: Some(Question { prompt: "target for today", answer: &long }), said: Some(("no", true)), ..view(&st) };
        let l = lines(&v, 14);
        assert_eq!(l[6], " target for today");
        assert!(l[12].ends_with("x▏") && l[13] == " Enter gives · Esc drops", "{l:?}");
        let v = View { said: Some(("something that failed, with more words than fit", true)), help: true, prefix: "C-b", ..view(&st) };
        let l = lines(&v, 20);
        assert_eq!(l[6], " Space break, and go on");
        assert_eq!(l[17..], [" something that failed, with", " more words than fit", " ? keys · C-b a comes here"]);
    }

    #[test]
    fn the_selected_tile_is_in_view() {
        let agents = (2..20).map(|n| agent(&format!("a{n}"), &format!("project-{n}"), AgentState::Working)).collect();
        let st = status(vec![], agents);
        let marks: Vec<String> = (2..20).map(|n| format!("a{n}")).collect();
        let windows: Vec<Window> = (2..20).map(|n| window(n, &format!("project-{n}"), &[&marks[n as usize - 2]])).collect();
        let v = View { here: Some(Key::Agent("a15".into())), windows: &windows, ..view(&st) };
        assert!(lines(&v, 12).iter().any(|l| l.contains("project-15")));
        // Whatever the size, it draws.
        for (w, h) in [(1, 1), (3, 2), (10, 4)] {
            Terminal::new(TestBackend::new(w, h)).unwrap().draw(|f| draw(f, &v)).unwrap();
        }
    }
}
