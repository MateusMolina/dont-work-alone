//! The screen of a break: a popup of tmux over the whole terminal, until the person goes on.

use super::{tmux, view};
use crate::{programs, Svc};
use anyhow::Result;
use dwa_core::service::Status;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::time::{Duration, Instant};

/// Typing is over once no key came for this long.
const STILL: Duration = Duration::from_millis(1500);
/// The same key as often as this in a row is no typing.
const MEANT: u32 = 3;
/// Shown as long as keys do not count.
pub const TYPING: &str = "keys count once you stop typing   ·   or press one 3 times";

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

/// A screen may come while the person types: which keys are meant for it (::break).
pub struct Typing {
    last: Instant,
    over: bool,
    same: (KeyCode, u32),
}

impl Typing {
    /// For a screen that comes at `at`, by itself unless the person `asked` for it.
    pub fn new(at: Instant, asked: bool) -> Typing {
        Typing { last: at, over: asked, same: (KeyCode::Null, 0) }
    }

    pub fn over(&mut self, at: Instant) -> bool {
        self.over |= at.duration_since(self.last) >= STILL;
        self.over
    }

    /// Whether `key`, pressed at `at`, counts.
    pub fn meant(&mut self, key: KeyCode, at: Instant) -> bool {
        self.same = (key, if self.same.0 == key { self.same.1 + 1 } else { 1 });
        let over = self.over(at);
        self.last = at;
        over || self.same.1 >= MEANT
    }
}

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
    let mut typing = Typing::new(Instant::now(), false);
    let mut failed = String::new();
    loop {
        let st = svc.status()?;
        let Some(rest) = &st.rest else { return Ok(()) };
        if tmux::renewed() != renewed {
            return Ok(());
        }
        let heard = typing.over(Instant::now());
        terminal.draw(|f| draw(f, &st, heard, &failed))?;
        if !event::poll(Duration::from_millis(if heard { 500 } else { 100 }))? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind == KeyEventKind::Release || !typing.meant(k.code, Instant::now()) {
            continue;
        }
        let did = match k.code {
            // Any key in tmux ends an overdue one.
            _ if rest.overdue() => svc.end_break(&rest.id),
            KeyCode::Char('+' | '=') => svc.extend(5),
            KeyCode::Char('-') => svc.extend(-5),
            KeyCode::Char(' ') => svc.end_break(&rest.id),
            KeyCode::Esc => return Ok(()),
            _ => Ok(()),
        };
        failed = did.err().map(|e| e.to_string()).unwrap_or_default();
    }
}

/// `secs` as `mm:ss`, in large digits.
fn large(secs: i64, over: bool) -> Vec<String> {
    let text = format!("{}{:02}:{:02}", if over { "+" } else { "" }, secs / 60, secs % 60);
    glyphs(&text)
}

/// Digits, `+`, `:`, `h` and `m`, five lines high.
pub fn glyphs(text: &str) -> Vec<String> {
    let row = |y: usize| {
        let cell = |c: char| match c {
            '+' => ["   ", " █ ", "███", " █ ", "   "][y],
            'h' => ["█  ", "█  ", "███", "█ █", "█ █"][y],
            'm' => ["     ", "     ", "█████", "█ █ █", "█ █ █"][y],
            _ => c.to_digit(10).map_or([" ", "█", " ", "█", " "][y], |d| DIGITS[d as usize][y]),
        };
        text.chars().map(cell).collect::<Vec<_>>().join(" ")
    };
    (0..5).map(row).collect()
}

fn draw(f: &mut Frame, st: &Status, heard: bool, failed: &str) {
    let Some(b) = &st.rest else { return };
    let over = b.overdue();
    let color = if over { Color::Yellow } else { Color::Green };
    let bold = Style::new().fg(color).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(Color::DarkGray);
    let mut lines = vec![Line::styled(if over && b.meant > 0 { "The break is over" } else { "Break" }, bold), Line::raw("")];
    let secs = (b.meant - b.length).abs();
    lines.extend(large(secs, over).into_iter().map(|l| Line::styled(l, Style::new().fg(color))));
    let under = if b.meant == 0 { String::new() } else if over { format!("over the {} min", b.meant / 60) } else { format!("left of {} min", b.meant / 60) };
    lines.extend([Line::raw(""), Line::styled(under, dim), Line::raw(""), Line::from(view::day_circles(st, Style::new())), Line::raw("")]);
    let keys = if over { "any key  go on" } else { "+ -  5 min more, less   ·   Space  go on   ·   Esc  hide this" };
    lines.push(Line::styled(if heard { keys } else { TYPING }, dim));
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

    /// Which of `keys` count, one every `every` ms, on a screen that came by itself.
    fn heard(keys: &str, every: u64) -> Vec<bool> {
        let start = Instant::now();
        let mut typing = Typing::new(start, false);
        keys.chars().zip(1..).map(|(c, n)| typing.meant(KeyCode::Char(c), start + Duration::from_millis(n * every))).collect()
    }

    #[test]
    fn rule_break_typing_under_way_does_not_count() {
        assert!(!heard("one more. And  a - b, c++ and then the rest of it", 200).contains(&true));
        assert_eq!(heard("a ", 1500), [true, true], "after a pause every key does");
    }

    #[test]
    fn rule_break_a_key_pressed_again_and_again_counts() {
        assert_eq!(heard("    ", 200), [false, false, true, true]);
        assert_eq!(heard("a    b ", 200), [false, false, false, true, true, false, false], "what is typed after it does not");
    }
}
