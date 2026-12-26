//! What `q` shows: the day, counted up once more, and the agents that wait for the person.
//! Only a second `q` quits. The screen then closes by itself once the last sync went well, and
//! stays to say why when it did not (r-quit, r-sync).

use super::{splash, tmux, view};
use crate::sync::seen::{self, Seen, Went};
use crate::{programs, Svc};
use anyhow::Result;
use dwa_core::model::{Agent, AgentState};
use dwa_core::service::Status;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const RISE: Duration = Duration::from_millis(1400);
const FRAME: Duration = Duration::from_millis(33);
/// It may come by itself while the person types: keys count only once none came for this long.
const STILL: Duration = Duration::from_millis(1500);
/// Longer than one that was under way when dwa went off may take.
const LATE: i64 = 150_000;
const NAMES: usize = 5;
const NAME: usize = 22;
const BAR: usize = 24;
const TIME: usize = 7;

struct Bye {
    st: Status,
    date: String,
    waiting: Vec<Agent>,
    working: usize,
    titles: HashMap<String, String>,
}

/// `again`: it comes by itself, after the minutes the person asked for.
pub fn run(again: bool) -> Result<()> {
    let _hold = crate::sync::hold();
    let svc = programs::open()?;
    let bye = read(&svc)?;
    let mut terminal = ratatui::init();
    let end = tmux::bye_shown().and_then(|()| show(&svc, &bye, again, &mut terminal));
    ratatui::restore();
    match end? {
        End::More => tmux::bye_later(),
        _ => Ok(()),
    }
}

/// Turns dwa off; what counts then syncs a last time. When that was.
fn quit() -> Result<i64> {
    let at = seen::millis();
    tmux::quit()?;
    Ok(at)
}

/// How the last sync went; of a dwa that is off since `off`, the one that sends what is left.
fn sync(off: Option<i64>) -> Option<Seen> {
    let mut s = match crate::sync::seen() {
        Some(s) => s,
        // The very first one has not begun yet.
        None if off.is_some() && crate::paths::location().is_ok_and(|l| crate::sync::enabled(&l)) => Seen { went: Went::GoesOn, began: 0, well_at: 0, last: false },
        None => return None,
    };
    if let Some(at) = off.filter(|at| !s.last || s.began < *at) {
        s.went = if seen::millis() - at > LATE { Went::Badly("nothing came of it".into()) } else { Went::GoesOn };
    }
    Some(s)
}

enum End {
    Over,
    More,
    Stay,
}

fn read(svc: &Svc) -> Result<Bye> {
    let st = svc.status()?;
    let machine = crate::sync::machine();
    let here = |state| st.agents.iter().filter(move |a| a.state == state).filter(|a| a.machine == machine);
    let waiting = here(AgentState::Waiting).cloned().collect();
    let working = here(AgentState::Working).count();
    let titles = tmux::snapshot()?.panes.into_iter().filter(|p| !p.mark.is_empty()).map(|p| (p.mark, p.title)).collect();
    let date = svc.today()?.date.format("%A %-d %B").to_string();
    Ok(Bye { st, date, waiting, working, titles })
}

fn show(svc: &Svc, bye: &Bye, again: bool, terminal: &mut ratatui::DefaultTerminal) -> Result<End> {
    let mut off = None;
    let start = Instant::now();
    let (mut last, mut still) = (start, !again);
    let rests = || svc.status().is_ok_and(|st| st.rest.is_some());
    let (rested, mut looked) = (rests(), start);
    // Of the last sync, once it is over: a command run elsewhere may sync after it.
    let mut over = None;
    loop {
        // tmux shows one popup at a time: that of a break that begins now takes the place of this.
        if off.is_none() && !rested && looked.elapsed() >= Duration::from_secs(1) {
            looked = Instant::now();
            if rests() {
                splash::show(svc, &tmux::renewed(), terminal)?;
                tmux::nudge();
                return Ok(End::Stay);
            }
        }
        let went = over.clone().or_else(|| sync(off));
        if off.is_some() && over.is_none() && went.as_ref().is_some_and(|s| s.went != Went::GoesOn) {
            over = went.clone();
            // A key meant for what stood here before does not take away why it failed.
            (last, still) = (Instant::now(), false);
        }
        // Off, and nothing left to say: only a sync that failed stays until a key.
        if off.is_some() && went.as_ref().is_none_or(|s| s.went == Went::Well) {
            return Ok(End::Over);
        }
        let x = (start.elapsed().as_secs_f64() / RISE.as_secs_f64()).min(1.0);
        // Fast first, and slower towards the end.
        let risen = 1.0 - (1.0 - x).powi(3);
        terminal.draw(|f| draw(f, bye, off.is_none(), went.as_ref(), risen))?;
        if !event::poll(if x < 1.0 { FRAME } else { Duration::from_millis(200) })? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        still |= last.elapsed() >= STILL;
        last = Instant::now();
        if !still {
            continue;
        }
        match k.code {
            // While it syncs only Esc leaves: one `q` too many would hide that it failed.
            _ if off.is_some() && over.is_none() && k.code != KeyCode::Esc => {}
            _ if off.is_some() => return Ok(End::Over),
            KeyCode::Char('q') => off = Some(quit()?),
            KeyCode::Char('+' | '=') => return Ok(End::More),
            KeyCode::Esc => return Ok(End::Stay),
            _ => {}
        }
    }
}

fn draw(f: &mut Frame, bye: &Bye, asks: bool, sync: Option<&Seen>, risen: f64) {
    let part = |secs: i64| (secs as f64 * risen).round() as i64;
    let st = &bye.st;
    let color = if st.reached() { Color::Green } else { Color::Cyan };
    let (bold, dim) = (Style::new().add_modifier(Modifier::BOLD), Style::new().fg(Color::DarkGray));
    let total = st.total();
    let minutes = part(total) / 60;
    // As wide from the start as at the end.
    let time = if total >= 3600 { format!("{}h{:02}", minutes / 60, minutes % 60) } else { format!("{minutes}m") };
    let mut lines = vec![Line::styled(bye.date.clone(), bold), Line::raw("")];
    lines.extend(splash::glyphs(&time).into_iter().map(|l| Line::styled(l, Style::new().fg(color))));

    let mut now = st.clone();
    for s in &mut now.spent {
        s.secs = part(s.secs);
    }
    lines.extend([Line::raw(""), Line::from(view::day_circles(&now, Style::new().fg(color)))]);
    if st.reached() {
        lines.push(Line::styled("the day is done", Style::new().fg(color)));
    }
    lines.push(Line::raw(""));

    let mut homes: Vec<_> = Vec::new();
    for s in &st.spent {
        if !homes.contains(&&s.home) {
            homes.push(&s.home);
        }
    }
    homes.retain(|h| st.in_home(h) >= 60);
    homes.sort_by_key(|h| std::cmp::Reverse(st.in_home(h)));
    let most = homes.first().map_or(1, |h| st.in_home(h));
    for h in homes.iter().take(NAMES) {
        let secs = st.in_home(h);
        let bar = ((part(secs) as f64 / most as f64) * BAR as f64).round() as usize;
        let name = view::cut(&h.label(homes.iter().copied()), NAME - 2);
        lines.push(Line::from(vec![
            Span::raw(pad(&name, NAME)),
            Span::styled(pad(&"━".repeat(bar), BAR), Style::new().fg(color)),
            Span::raw(format!("{:>TIME$}", view::hours(part(secs)))),
        ]));
    }
    if homes.len() > NAMES {
        lines.push(Line::styled(format!("and {} more", homes.len() - NAMES), dim));
    }
    lines.push(Line::raw(""));

    if asks && !bye.waiting.is_empty() {
        let n = bye.waiting.len();
        lines.push(Line::styled(if n == 1 { "An agent waits for you".into() } else { format!("{n} agents wait for you") }, Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
        for a in bye.waiting.iter().take(NAMES) {
            let title = bye.titles.get(&a.id).map(String::as_str).unwrap_or_default();
            lines.push(Line::from(vec![Span::styled("? ", Style::new().fg(Color::Yellow)), Span::raw(view::cut(&format!("{}  {title}", a.home().name()), NAME + BAR + TIME - 2))]));
        }
        lines.push(Line::raw(""));
    }
    if bye.working > 0 {
        let n = bye.working;
        lines.push(Line::styled(if n == 1 { "1 agent is at work, and goes on".into() } else { format!("{n} agents are at work, and go on") }, dim));
        lines.push(Line::raw(""));
    }
    if let Some(s) = sync {
        let mut line = view::sync_line(s);
        for span in line.spans.iter_mut().skip(1) {
            span.content = view::cut(&span.content, 70).into();
        }
        lines.push(line);
        lines.push(Line::raw(""));
    }
    let keys = match sync {
        _ if asks => "q  quit   ·   +  5 min more   ·   Esc  stay",
        Some(Seen { went: Went::GoesOn, .. }) => "dwa is off   ·   Esc  don't wait",
        _ => "dwa is off: `dwa` brings it back   ·   any key",
    };
    lines.push(Line::styled(keys, dim));

    let area = f.area();
    let height = (lines.len() as u16).min(area.height);
    let at = Rect { y: area.y + (area.height - height) / 2, height, ..area };
    // In a low terminal the end has to be seen: the keys are there.
    let skip = (lines.len() as u16).saturating_sub(height);
    f.render_widget(Paragraph::new(lines).centered().scroll((skip, 0)), at);
}

fn pad(s: &str, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(Span::raw(s).width())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::model::Home;
    use dwa_core::service::Spent;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn lines(bye: &Bye, asks: bool, sync: Option<&Seen>, risen: f64, height: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(100, height)).unwrap();
        t.draw(|f| draw(f, bye, asks, sync, risen)).unwrap();
        let b = t.backend().buffer();
        let line = |y| (0..100).map(|x| b[(x, y)].symbol()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        (0..height).map(line).filter(|l| !l.is_empty()).collect()
    }

    fn day(waiting: bool) -> Bye {
        let spent = |name: &str, minutes: i64| Spent { home: Home::Repository(format!("me/{name}")), agent: None, secs: minutes * 60 };
        let agent = Agent { id: "a".into(), kind: "claude".into(), repository: Some("me/web".into()), folder: None, branch: None, machine: "m".into(), state: AgentState::Waiting, since: 0, opened_at: 0 };
        Bye {
            st: Status { spent: vec![spent("web", 30), spent("api", 60)], running: None, rest: None, agents: Vec::new(), delegates: Vec::new(), full: 45 * 60, target: 3 },
            date: "Thursday 24 December".into(),
            waiting: if waiting { vec![agent] } else { Vec::new() },
            working: 2,
            titles: HashMap::from([("a".into(), "Choose a date picker".into())]),
        }
    }

    #[test]
    fn r_quit_shows_the_day_and_the_last_sync() {
        let well = Seen { went: Went::GoesOn, began: 0, well_at: 0, last: true };
        let l = lines(&day(true), false, Some(&well), 1.0, 40);
        assert_eq!(l[0], "Thursday 24 December");
        assert_eq!(l[6..9], ["●●○ 2/3".to_string(), format!("api {} 1h00", "━".repeat(24)), format!("web {} 30m", "━".repeat(12))]);
        assert_eq!(l[9..], ["2 agents are at work, and go on", "↕ syncing", "dwa is off · Esc don't wait"]);
        assert_eq!(lines(&day(false), true, None, 0.0, 40)[6], "○○○ 0/3", "it counts up from nothing");
    }

    #[test]
    fn r_quit_asks_first_and_names_who_waits() {
        assert_eq!(lines(&day(false), true, None, 1.0, 40)[9..], ["2 agents are at work, and go on", "q quit · + 5 min more · Esc stay"]);
        let l = lines(&day(true), true, None, 1.0, 40);
        assert_eq!(l[9..11], ["An agent waits for you", "? web Choose a date picker"]);
        assert_eq!(l.last().unwrap(), "q quit · + 5 min more · Esc stay");
        assert_eq!(lines(&day(true), true, None, 1.0, 8).last().unwrap(), "q quit · + 5 min more · Esc stay", "in a low terminal too");
    }
}
