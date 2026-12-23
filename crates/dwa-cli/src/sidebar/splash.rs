//! The screen of a break: a popup of tmux over the whole terminal, until the person goes on.

use super::{app, tmux, view};
use crate::{programs, Svc};
use anyhow::Result;
use dwa_core::service::StatusView;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::time::{Duration, Instant};

/// A break may begin while the person types: keys count only once none came for this long.
const STILL: Duration = Duration::from_millis(1500);

const DIGITS: [[&str; 5]; 10] = [
    ["███", "█ █", "█ █", "█ █", "███"],
    [" █ ", "██ ", " █ ", " █ ", "███"],
    ["███", "  █", "███", "█  ", "███"],
    ["███", "  █", "███", "  █", "███"],
    ["█ █", "█ █", "███", "  █", "  █"],
    ["███", "█  ", "███", "  █", "███"],
    ["███", "█  ", "███", "█ █", "███"],
    ["███", "  █", "  █", "  █", "  █"],
    ["███", "█ █", "███", "█ █", "███"],
    ["███", "█ █", "███", "  █", "███"],
];

pub fn run() -> Result<()> {
    let svc = programs::open()?;
    let renewed = tmux::renewed();
    let mut terminal = ratatui::init();
    let end = show(&svc, &renewed, &mut terminal);
    ratatui::restore();
    tmux::nudge();
    end
}

pub fn show(svc: &Svc, renewed: &str, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
    let (mut last, mut still) = (Instant::now(), false);
    let mut failed = String::new();
    loop {
        svc.look()?;
        let status = svc.status();
        svc.look_away();
        let st = status?;
        if st.brk.is_none() || tmux::renewed() != renewed {
            return Ok(());
        }
        terminal.draw(|f| draw(f, &st, &failed))?;
        if !event::poll(Duration::from_millis(500))? {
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
        let did = match k.code {
            // Any key in tmux ends an overdue one.
            _ if st.brk.is_some_and(|b| b.over) => app::go_on(svc, &st, None),
            KeyCode::Char('+' | '=') => svc.extend("5").map(|_| ()),
            KeyCode::Char('-') => svc.extend("-5").map(|_| ()),
            KeyCode::Char(' ') => app::go_on(svc, &st, None),
            KeyCode::Esc => return Ok(()),
            _ => Ok(()),
        };
        failed = did.err().map(|e| e.to_string()).unwrap_or_default();
    }
}

/// `secs` as `mm:ss`, in large digits.
fn large(secs: i64, over: bool) -> Vec<String> {
    let text = format!("{}{:02}:{:02}", if over { "+" } else { "" }, secs / 60, secs % 60);
    let row = |y: usize| {
        let cell = |c: char| c.to_digit(10).map_or(if c == '+' { ["   ", " █ ", "███", " █ ", "   "][y] } else { [" ", "█", " ", "█", " "][y] }, |d| DIGITS[d as usize][y]);
        text.chars().map(cell).collect::<Vec<_>>().join(" ")
    };
    (0..5).map(row).collect()
}

fn draw(f: &mut Frame, st: &StatusView, failed: &str) {
    let Some(b) = st.brk else { return };
    let color = if b.over { Color::Yellow } else { Color::Green };
    let bold = Style::new().fg(color).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(Color::DarkGray);
    let mut lines = vec![Line::styled(if b.over { "The break is over" } else { "Break" }, bold), Line::raw("")];
    let secs = if b.over { b.over_for } else { b.meant - b.length };
    lines.extend(large(secs.max(0), b.over).into_iter().map(|l| Line::styled(l, Style::new().fg(color))));
    let under = if b.over { format!("over the {} min", b.meant / 60) } else { format!("left of {} min", b.meant / 60) };
    lines.extend([Line::raw(""), Line::styled(under, dim), Line::raw(""), Line::from(view::day_circles(st, Style::new())), Line::raw("")]);
    lines.push(Line::styled(if b.over { "any key  go on" } else { "+ -  5 min more, less   ·   Space  go on   ·   Esc  hide this" }, dim));
    lines.push(Line::styled(failed.to_string(), Style::new().fg(Color::Red)));
    let area = f.area();
    let height = (lines.len() as u16).min(area.height);
    let at = Rect { y: area.y + (area.height - height) / 2, height, ..area };
    f.render_widget(Paragraph::new(lines).centered(), at);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_digits() {
        assert_eq!(large(605, false)[0], " █  ███   ███ ███");
        assert!(large(6000, true).iter().all(|l| l.chars().count() == 25));
    }
}
