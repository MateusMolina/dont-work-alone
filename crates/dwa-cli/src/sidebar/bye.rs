//! What `q` shows: the day, counted up once more, and the agents that wait for the person.
//! With none it quits at once, behind this screen; with one it asks first. A prototype.

use super::{splash, tmux, view};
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
const NAMES: usize = 5;
const NAME: usize = 22;
const BAR: usize = 24;
const TIME: usize = 7;

/// One of these at random. Each must be true of any day, a short or a bad one too, at any hour.
const WORDS: [&str; 12] = [
    "Good work. The rest can wait.",
    "Every minute of it counted.",
    "You showed up. That is most of it.",
    "Enough is a good amount.",
    "The agents did the typing. You did the thinking.",
    "Leave something for next time.",
    "A good stop is part of good work.",
    "Now something without a screen.",
    "It will all still be here.",
    "Go and look at something far away.",
    "The best ideas come away from the keyboard.",
    "Thanks for not working alone.",
];

struct Bye {
    word: &'static str,
    st: Status,
    date: String,
    waiting: Vec<Agent>,
    working: usize,
    titles: HashMap<String, String>,
}

/// `again`: it comes by itself, after the minutes the person asked for.
pub fn run(again: bool) -> Result<()> {
    let svc = programs::open()?;
    let bye = read(&svc)?;
    let asks = !bye.waiting.is_empty();
    let mut terminal = ratatui::init();
    if !asks {
        let _ = tmux::quit();
    }
    let end = show(&bye, asks, again, &mut terminal);
    ratatui::restore();
    match end? {
        End::Quit if asks => tmux::quit(),
        End::More => tmux::bye_later(),
        _ => Ok(()),
    }
}

enum End {
    Quit,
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
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_micros());
    let word = WORDS[nanos as usize % WORDS.len()];
    Ok(Bye { word, st, date, waiting, working, titles })
}

fn show(bye: &Bye, asks: bool, again: bool, terminal: &mut ratatui::DefaultTerminal) -> Result<End> {
    let start = Instant::now();
    let (mut last, mut still) = (start, !again);
    loop {
        let x = (start.elapsed().as_secs_f64() / RISE.as_secs_f64()).min(1.0);
        // Fast first, and slower towards the end.
        let risen = 1.0 - (1.0 - x).powi(3);
        terminal.draw(|f| draw(f, bye, asks, risen))?;
        if !event::poll(if x < 1.0 { FRAME } else { Duration::from_secs(1) })? {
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
            _ if !asks => return Ok(End::Quit),
            KeyCode::Char('q') => return Ok(End::Quit),
            KeyCode::Char('+' | '=') => return Ok(End::More),
            KeyCode::Esc => return Ok(End::Stay),
            _ => {}
        }
    }
}

fn draw(f: &mut Frame, bye: &Bye, asks: bool, risen: f64) {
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

    // Its place is there from the start, so that nothing jumps when it comes.
    lines.push(Line::styled(if risen >= 1.0 { bye.word } else { "" }, Style::new().add_modifier(Modifier::ITALIC)));
    lines.push(Line::raw(""));

    if asks {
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
    lines.push(Line::styled(if asks { "q  quit   ·   +  5 min more   ·   Esc  stay" } else { "dwa is off: `dwa` brings it back   ·   any key" }, dim));

    let area = f.area();
    let height = (lines.len() as u16).min(area.height);
    let at = Rect { y: area.y + (area.height - height) / 2, height, ..area };
    f.render_widget(Paragraph::new(lines).centered(), at);
}

fn pad(s: &str, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(Span::raw(s).width())))
}
