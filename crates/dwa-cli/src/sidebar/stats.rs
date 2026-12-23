//! The stats: a popup of tmux with the time in each repository and what came of the runs, over
//! the last days, weeks or months.

use super::view::{self, cut, hours, DIM};
use super::{splash, tmux};
use crate::{programs, Svc};
use anyhow::Result;
use dwa_core::stats::{Every, Stats, Tally};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const EVERY: [(Every, &str); 3] = [(Every::Day, "days"), (Every::Week, "weeks"), (Every::Month, "months")];
/// How many periods there are at most, and the columns of a name and of a number.
const MOST: usize = 7;
const NAME: usize = 26;
const CELL: usize = 8;
const FRESH: Duration = Duration::from_secs(5);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

pub fn run() -> Result<()> {
    let svc = programs::open()?;
    let renewed = tmux::renewed();
    let mut terminal = ratatui::init();
    let end = show(&svc, &renewed, &mut terminal);
    ratatui::restore();
    end
}

fn show(svc: &Svc, renewed: &str, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
    let (mut tab, mut down) = (0, 0);
    let mut had: Option<(Stats, usize, usize, Instant)> = None;
    let mut resting = None;
    loop {
        if tmux::renewed() != renewed {
            return Ok(());
        }
        let n = fitting(terminal.size()?.width as usize);
        if had.as_ref().is_none_or(|(_, t, m, at)| (*t, *m) != (tab, n) || at.elapsed() >= FRESH) {
            svc.look()?;
            let read = svc.stats(EVERY[tab].0, n as u32).and_then(|s| Ok((s, svc.status()?.brk.is_some())));
            svc.look_away();
            let (stats, rests) = read?;
            // tmux shows one popup at a time: that of a break that begins now takes the place of this.
            if rests && resting == Some(false) {
                let end = splash::show(svc, renewed, terminal);
                tmux::nudge();
                return end;
            }
            resting = Some(rests);
            had = Some((stats, tab, n, Instant::now()));
        }
        let Some((stats, ..)) = &had else { continue };
        terminal.draw(|f| draw(f, stats, tab, &mut down))?;
        if !event::poll(Duration::from_secs(1))? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match k.code {
            KeyCode::Left => tab = tab.saturating_sub(1),
            KeyCode::Right => tab = (tab + 1).min(EVERY.len() - 1),
            KeyCode::Down => down += 1,
            KeyCode::Up => down = down.saturating_sub(1),
            KeyCode::Esc | KeyCode::Char('s' | 'q') => return Ok(()),
            _ => {}
        }
    }
}

/// The periods that fit in `width` columns, beside the names and the sums.
fn fitting(width: usize) -> usize {
    (width.saturating_sub(NAME + CELL + 2) / CELL).clamp(1, MOST)
}

fn draw(f: &mut Frame, s: &Stats, tab: usize, down: &mut u16) {
    let [top, middle, bottom] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1), Constraint::Length(1)]).areas(f.area());
    let mut tabs = vec![Span::raw(" ")];
    for (i, (_, name)) in EVERY.iter().enumerate() {
        tabs.push(Span::styled(format!(" {name} "), if i == tab { BOLD.add_modifier(Modifier::REVERSED) } else { DIM }));
    }
    f.render_widget(Paragraph::new(Line::from(tabs)), top);
    let mut lines = time(s, EVERY[tab].0);
    lines.push(Line::raw(""));
    lines.extend(routing(s));
    *down = (*down).min((lines.len() as u16).saturating_sub(middle.height));
    let more = if lines.len() as u16 > middle.height { "   ↑ ↓  scroll" } else { "" };
    f.render_widget(Paragraph::new(lines).scroll((*down, 0)), middle);
    f.render_widget(Paragraph::new(Line::styled(format!("  ← →  days, weeks, months{more}   Esc  close"), DIM)), bottom);
}

fn row(name: &str, style: Style, cells: impl IntoIterator<Item = Span<'static>>) -> Line<'static> {
    let name = cut(name, NAME - 1);
    let gap = NAME.saturating_sub(Span::raw(name.as_str()).width());
    let mut line = vec![Span::styled(format!("  {name}{}", " ".repeat(gap)), style)];
    line.extend(cells.into_iter().map(|c| {
        let gap = CELL.saturating_sub(c.width());
        Span::styled(format!("{}{}", " ".repeat(gap), c.content), c.style)
    }));
    Line::from(line)
}

fn time(s: &Stats, every: Every) -> Vec<Line<'static>> {
    let last = s.periods.len() - 1;
    let head = s.periods.iter().enumerate().map(|(i, d)| {
        let form = match every {
            Every::Day => "%a %-d",
            Every::Week => "%-d %b",
            Every::Month => "%b",
        };
        Span::styled(d.format(form).to_string(), if i == last { BOLD } else { DIM })
    });
    let title = if every == Every::Week { "Time, week from" } else { "Time" };
    let mut lines = vec![row(title, BOLD, head.chain([Span::styled("all", DIM)]))];
    let mut by: BTreeMap<view::Home, Vec<i64>> = BTreeMap::new();
    for (session, secs) in &s.time {
        let sums = by.entry(view::home(session)).or_insert_with(|| vec![0; secs.len()]);
        sums.iter_mut().zip(secs).for_each(|(sum, secs)| *sum += secs);
    }
    let cell = |secs: i64, style| if secs < 60 { Span::styled("·", DIM) } else { Span::styled(hours(secs), style) };
    let cells = |secs: &[i64], style: Style| {
        let all = cell(secs.iter().sum(), style);
        secs.iter().map(|s| cell(*s, style)).chain([all]).collect::<Vec<_>>()
    };
    let mut homes: Vec<_> = by.iter().collect();
    homes.sort_by_key(|(_, secs)| std::cmp::Reverse(secs.iter().sum::<i64>()));
    lines.extend(homes.iter().map(|(home, secs)| row(&home.name(), Style::new(), cells(secs, Style::new()))));
    let sums: Vec<i64> = (0..=last).map(|i| by.values().map(|secs| secs[i]).sum()).collect();
    lines.push(row("all", BOLD, cells(&sums, BOLD)));
    // Of a day, as the sidebar counts them: what is left over is not carried to the next.
    if every == Every::Day {
        let full: Vec<i64> = sums.iter().map(|secs| secs / s.full).collect();
        let all = full.iter().sum::<i64>();
        lines.push(row("full circles", DIM, full.into_iter().chain([all]).map(|n| Span::styled(if n > 0 { format!("{n} ●") } else { "·".into() }, DIM))));
    }
    lines
}

fn tokens(n: i64) -> String {
    match n {
        0 => "·".into(),
        ..1_000_000 => format!("{}k", (n + 500) / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn tally(t: &Tally) -> Vec<Span<'static>> {
    let n = |n: usize, style: Style| if n == 0 { Span::styled("·", DIM) } else { Span::styled(n.to_string(), style) };
    vec![
        n(t.runs, Style::new()),
        n(t.ok, Style::new().fg(Color::Green)),
        n(t.fixed, Style::new().fg(Color::Yellow)),
        n(t.redone, Style::new().fg(Color::Red)),
        n(t.unjudged(), DIM),
        Span::raw(tokens(t.tokens)),
    ]
}

/// What was given to other agents: by what dwa learns from together, and by model.
fn routing(s: &Stats) -> Vec<Line<'static>> {
    if s.kinds.is_empty() {
        return vec![row("Routing", BOLD, []), Line::styled("  no work was given to other agents", DIM)];
    }
    let head = |name: &str, more: &[&'static str]| {
        let names = ["runs", "ok", "fixed", "redone", "unsaid", "tokens"];
        row(name, BOLD, names.iter().chain(more).map(|n| Span::styled(*n, DIM)))
    };
    let mut lines = vec![head("Routing", &["next"])];
    for k in &s.kinds {
        let mut cells = tally(&k.tally);
        let mut from = None;
        match k.next {
            Some((next, usual)) => {
                cells.push(Span::styled(next, if next == usual { Style::new() } else { BOLD }));
                from = (next != usual).then_some(usual);
            }
            None => cells.push(Span::styled("·", DIM)),
        }
        let mut line = row(&format!("{}, {}", k.kind, k.answer), Style::new(), cells);
        if let Some(usual) = from {
            line.push_span(Span::styled(format!("  not {usual}"), DIM));
        }
        lines.push(line);
    }
    lines.push(Line::raw(""));
    lines.push(head("Models", &[]));
    lines.extend(s.models.iter().map(|(m, t)| row(m, Style::new(), tally(t))));
    let mut all = Tally::default();
    for (_, t) in &s.models {
        all.runs += t.runs;
        all.ok += t.ok;
        all.fixed += t.fixed;
        all.redone += t.redone;
        all.tokens += t.tokens;
    }
    lines.push(row("all", BOLD, tally(&all)));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::model::{Run, Span as Focus, Unit};
    use dwa_core::service::{Service, Start};
    use dwa_core::store::Store;
    use dwa_core::time::FixedClock;
    use dwa_store::SqliteStore;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn lines(svc: &Svc, tab: usize) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(98, 30)).unwrap();
        let s = svc.stats(EVERY[tab].0, 7).unwrap();
        t.draw(|f| draw(f, &s, tab, &mut 0)).unwrap();
        let b = t.backend().buffer();
        (0..30).map(|y| (0..98).map(|x| b[(x, y)].symbol()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")).collect()
    }

    #[test]
    fn time_by_repository_and_runs_by_kind() {
        // A Wednesday.
        let clock = FixedClock::parse("2026-12-23T12:00:00Z").unwrap();
        let svc: Svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock));
        let now = svc.now();
        let web = svc.start(Start { folder: Some("/x/web".into()), ..Start::default() }).unwrap().id;
        let api = svc.start(Start { folder: Some("/x/api".into()), ..Start::default() }).unwrap().id;
        // Only what is put here.
        let store = svc.store();
        for s in store.spans_between(0, now + 1).unwrap() {
            store.remove_span(s.id).unwrap();
        }
        for u in store.units_between(0, now + 1).unwrap() {
            store.remove_unit(u.id).unwrap();
        }
        // At 1 in the night, which is still the day before; two days, nine days and a month ago.
        let put = |id: i64, session, at: i64, minutes: i64| {
            let (started_at, ended_at) = (now + at, Some(now + at + minutes * 60));
            store.put_span(&Focus { id, session, started_at, ended_at, day_done: false }).unwrap();
            store.put_unit(&Unit { id, started_at, ended_at, extension: 0, break_extension: 0, alerted: false }).unwrap();
        };
        put(1, api, -30 * 86400, 60);
        put(2, web, -9 * 86400, 30);
        put(3, web, -2 * 86400, 50);
        put(4, api, -11 * 3600, 100);
        put(5, web, -3600, 20);
        for i in 0..12 {
            let outcome = [None, Some("ok".into())][usize::from(i > 0)].clone();
            let run = Run { id: format!("r{i}"), at: now - 86400 * 20 / (i + 1), kind: "fix".into(), answer: "settled".into(), tier: "sonnet".into(), runner: "agent".into(), tokens: Some(100_000), outcome, ..Run::default() };
            store.put_run(&run).unwrap();
        }

        let l = lines(&svc, 0);
        assert_eq!(l[2], "Time Thu 17 Fri 18 Sat 19 Sun 20 Mon 21 Tue 22 Wed 23 all");
        assert_eq!(l[3..7], ["api · · · · · 1h40 · 1h40", "web · · · · 50m · 20m 1h10", "all · · · · 50m 1h40 20m 2h50", "full circles · · · · 1 ● 2 ● · 3 ●"]);
        assert_eq!(l[8], "Routing runs ok fixed redone unsaid tokens next");
        assert!(l[9].starts_with("fix, settled 9 9 · · · 900k haiku not sonnet"), "{}", l[9]);

        let l = lines(&svc, 1);
        assert_eq!(l[2], "Time, week from 9 Nov 16 Nov 23 Nov 30 Nov 7 Dec 14 Dec 21 Dec all");
        assert_eq!(l[3..6], ["api · · 1h00 · · · 1h40 2h40", "web · · · · · 30m 1h10 1h40", "all · · 1h00 · · 30m 2h50 4h20"]);
        assert!(l[8].starts_with("fix, settled 12 11 · · 1 1.2M haiku"), "{}", l[8]);
        assert_eq!(l[11..13], ["sonnet 12 11 · · 1 1.2M", "all 12 11 · · 1 1.2M"]);

        assert_eq!(lines(&svc, 2)[3], "api · · · · · 1h00 1h40 2h40");
    }
}
