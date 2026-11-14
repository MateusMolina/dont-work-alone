//! The floating menu: the variable options of the current view (domains to start in, the
//! world's controls, projects, tasks), drawn over the top right of the screen, over the idle
//! world too. Numbers pick an item directly, ↑↓ move, Enter picks. Letters never reach it:
//! they belong to the main menu at the bottom (static options and modes).

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    /// Shown on the left; pressing it picks the item (a digit).
    pub key: Option<char>,
    pub label: String,
    /// Dim text on the right.
    pub detail: String,
    /// An optional second line, e.g. the day's progress under a domain.
    pub below: Option<Line<'static>>,
    /// Shown dim (e.g. a control that can't be afforded yet, a finished task); still pickable.
    pub dim: bool,
}

impl MenuItem {
    pub fn new(i: usize, label: impl Into<String>) -> MenuItem {
        MenuItem { key: digit(i), label: label.into(), ..Default::default() }
    }

    pub fn detail(mut self, d: impl Into<String>) -> MenuItem {
        self.detail = d.into();
        self
    }
}

/// `1`-`9` for the first nine items.
pub fn digit(i: usize) -> Option<char> {
    (i < 9).then(|| char::from_digit(i as u32 + 1, 10)).flatten()
}

#[derive(Clone, Debug, Default)]
pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub sel: usize,
    /// Shown inside the box when there are no items.
    pub empty: String,
    /// Dim text at the bottom of the box, e.g. the selected domain's nudge.
    pub note: String,
}

/// What a key does to the menu.
#[derive(Debug, PartialEq, Eq)]
pub enum Nav {
    /// Not a menu key: the main menu gets it.
    Pass,
    Select(usize),
    Pick(usize),
}

impl Menu {
    pub fn new(title: impl Into<String>, items: Vec<MenuItem>, sel: usize) -> Menu {
        let sel = sel.min(items.len().saturating_sub(1));
        Menu { title: title.into(), items, sel, ..Default::default() }
    }

    pub fn nav(&self, k: KeyEvent) -> Nav {
        let n = self.items.len();
        match k.code {
            KeyCode::Char(c) if !c.is_ascii_alphabetic() => match self.items.iter().position(|it| it.key == Some(c)) {
                Some(i) => Nav::Pick(i),
                None => Nav::Pass,
            },
            KeyCode::Up if n > 0 => Nav::Select(if self.sel == 0 { n - 1 } else { self.sel - 1 }),
            KeyCode::Down if n > 0 => Nav::Select(if self.sel + 1 >= n { 0 } else { self.sel + 1 }),
            KeyCode::Enter if n > 0 => Nav::Pick(self.sel),
            _ => Nav::Pass,
        }
    }
}

fn width_of(line: &Line) -> usize {
    line.spans.iter().map(|s| s.content.chars().count()).sum()
}

/// Word-wraps dim text to `w` columns.
fn wrap_note(text: &str, w: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_whitespace() {
        let cur = out.last_mut().expect("never empty");
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > w {
            out.push(word.to_string());
        } else {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
    }
    out.retain(|l| !l.is_empty());
    out
}

/// Draws the menu in the top right corner of `area`, over whatever is there.
pub fn draw(f: &mut Frame, menu: &Menu, area: Rect, accent: Color) {
    if area.width < 10 || area.height < 3 {
        return;
    }
    let (rect, shown) = layout(menu, area, accent);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .title(Span::styled(format!(" {} ", menu.title), Style::default().fg(accent).bold()));
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(shown).block(block), rect);
}

/// Rows the menu takes when nothing limits it.
pub fn natural_height(menu: &Menu, area: Rect) -> u16 {
    layout(menu, Rect { height: 1000, ..area }, Color::Reset).0.height
}

/// Where the menu goes in `area`, and its lines.
fn layout(menu: &Menu, area: Rect, accent: Color) -> (Rect, Vec<Line<'static>>) {
    let key_w = if menu.items.iter().any(|i| i.key.is_some()) { 3 } else { 0 };
    let content_w = menu
        .items
        .iter()
        .map(|i| {
            let first = key_w + i.label.chars().count() + if i.detail.is_empty() { 0 } else { 2 + i.detail.chars().count() };
            first.max(key_w + i.below.as_ref().map_or(0, width_of))
        })
        .chain([menu.title.chars().count() + 2, if menu.items.is_empty() { menu.empty.chars().count() } else { 0 }])
        .max()
        .unwrap_or(10);
    let width = (content_w as u16 + 4).clamp(18, area.width);
    let inner_w = width.saturating_sub(4) as usize;

    // Item lines, remembering which item each belongs to (for scrolling).
    let mut lines: Vec<(Option<usize>, Line<'static>)> = Vec::new();
    for (i, it) in menu.items.iter().enumerate() {
        let sel = i == menu.sel;
        let base = if sel { Style::default().fg(Color::Black).bg(accent) } else if it.dim { Style::default().fg(Color::DarkGray) } else { Style::default() };
        let key = it.key.map(String::from).unwrap_or_default();
        let label_room = inner_w.saturating_sub(key_w);
        let label: String = it.label.chars().take(label_room).collect();
        let detail_room = label_room.saturating_sub(label.chars().count() + 2);
        let detail = if it.detail.chars().count() <= detail_room { it.detail.clone() } else { String::new() };
        let pad = label_room.saturating_sub(label.chars().count() + detail.chars().count());
        let mut spans = vec![Span::styled(" ", base)];
        if key_w > 0 {
            let ks = if sel { base.bold() } else { Style::default().fg(accent).bold() };
            spans.push(Span::styled(format!("{key:<3}"), ks));
        }
        spans.push(Span::styled(label, base));
        spans.push(Span::styled(" ".repeat(pad), base));
        spans.push(Span::styled(detail, if sel { base } else { Style::default().fg(Color::DarkGray) }));
        spans.push(Span::styled(" ", base));
        lines.push((Some(i), Line::from(spans)));
        if let Some(below) = &it.below {
            let mut spans = vec![Span::raw(" ".repeat(1 + key_w))];
            spans.extend(below.spans.iter().cloned());
            lines.push((Some(i), Line::from(spans)));
        }
    }
    if menu.items.is_empty() && !menu.empty.is_empty() {
        lines.push((None, Line::styled(format!(" {}", menu.empty), Style::default().fg(Color::DarkGray))));
    }
    let note: Vec<Line<'static>> = wrap_note(&menu.note, inner_w)
        .into_iter()
        .map(|l| Line::styled(format!(" {l}"), Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC)))
        .collect();

    let max_inner = area.height.saturating_sub(2) as usize;
    let note_n = if lines.len() + note.len() <= max_inner { note.len() } else { 0 };
    let visible = (lines.len()).min(max_inner - note_n);
    // Scroll so the selected item's lines are in view.
    let last_sel = lines.iter().rposition(|(i, _)| *i == Some(menu.sel)).unwrap_or(0);
    let start = (last_sel + 1).saturating_sub(visible);
    let mut shown: Vec<Line<'static>> = lines.into_iter().skip(start).take(visible).map(|(_, l)| l).collect();
    shown.extend(note.into_iter().take(note_n));

    let height = (shown.len() as u16 + 2).min(area.height);
    (Rect { x: area.x + area.width - width, y: area.y, width, height }, shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn k(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn numbers_and_arrows_letters_pass() {
        let m = Menu::new("m", vec![MenuItem::new(0, "a"), MenuItem::new(1, "b"), MenuItem::new(2, "c")], 0);
        assert_eq!(m.nav(k(KeyCode::Char('2'))), Nav::Pick(1));
        assert_eq!(m.nav(k(KeyCode::Up)), Nav::Select(2), "up from the top wraps");
        assert_eq!(m.nav(k(KeyCode::Down)), Nav::Select(1));
        assert_eq!(m.nav(k(KeyCode::Enter)), Nav::Pick(0));
        assert_eq!(m.nav(k(KeyCode::Char('j'))), Nav::Pass, "letters belong to the main menu");
        assert_eq!(m.nav(k(KeyCode::Char('7'))), Nav::Pass);
        let empty = Menu::new("m", vec![], 3);
        assert_eq!(empty.nav(k(KeyCode::Enter)), Nav::Pass);
    }
}
