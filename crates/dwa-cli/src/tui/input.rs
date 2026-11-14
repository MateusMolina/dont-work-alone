//! A single-line editor with hard wrapping (so cursor placement stays simple in narrow panes).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Default, Clone, Debug)]
pub struct Input {
    pub text: String,
    /// Byte offset, always on a char boundary.
    pub cursor: usize,
}

impl Input {
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// Replaces `start..cursor` with `with`, followed by a space unless `continues`.
    pub fn replace_before_cursor(&mut self, start: usize, with: &str, continues: bool) {
        self.text.replace_range(start..self.cursor, with);
        self.cursor = start + with.len();
        if continues {
            return;
        }
        if !self.text[self.cursor..].starts_with(' ') {
            self.text.insert(self.cursor, ' ');
        }
        self.cursor += 1;
    }

    /// Returns true if the key changed the text.
    pub fn handle(&mut self, k: KeyEvent) -> bool {
        // AltGr arrives as Ctrl+Alt on Windows (it types @, ~, { on many layouts): not a shortcut.
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('u') if ctrl => {
                self.text.replace_range(..self.cursor, "");
                self.cursor = 0;
                true
            }
            KeyCode::Char('w') if ctrl => {
                let before = &self.text[..self.cursor];
                let trimmed = before.trim_end();
                let start = trimmed.rfind(' ').map_or(0, |i| i + 1);
                self.text.replace_range(start..self.cursor, "");
                self.cursor = start;
                true
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                false
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.text.len();
                false
            }
            KeyCode::Char(c) if !ctrl => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                true
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let p = self.prev();
                self.text.replace_range(p..self.cursor, "");
                self.cursor = p;
                true
            }
            KeyCode::Delete if self.cursor < self.text.len() => {
                let n = self.next();
                self.text.replace_range(self.cursor..n, "");
                true
            }
            KeyCode::Left => {
                self.cursor = self.prev();
                false
            }
            KeyCode::Right => {
                self.cursor = self.next();
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.text.len();
                false
            }
            _ => false,
        }
    }

    /// Hard-wraps into lines of `width` chars; returns the lines (as byte ranges) and the
    /// cursor position (column, row).
    pub fn layout(&self, width: usize) -> (Vec<std::ops::Range<usize>>, (u16, u16)) {
        let width = width.max(1);
        let mut lines = Vec::new();
        let mut start = 0;
        let mut count = 0;
        let mut cursor = (0u16, 0u16);
        for (i, c) in self.text.char_indices() {
            if i == self.cursor {
                cursor = (count as u16, lines.len() as u16);
            }
            if count == width {
                lines.push(start..i);
                start = i;
                count = 0;
                if i == self.cursor {
                    cursor = (0, lines.len() as u16);
                }
            }
            count += 1;
            let _ = c;
        }
        if self.cursor == self.text.len() {
            if count == width {
                lines.push(start..self.text.len());
                start = self.text.len();
                count = 0;
            }
            cursor = (count as u16, lines.len() as u16);
        }
        lines.push(start..self.text.len());
        (lines, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_wraps_and_tracks_cursor() {
        let i = Input { text: "abcdefg".into(), cursor: 7 };
        let (lines, cur) = i.layout(3);
        assert_eq!(lines, vec![0..3, 3..6, 6..7]);
        assert_eq!(cur, (1, 2));
        let i = Input { text: "abc".into(), cursor: 3 };
        let (lines, cur) = i.layout(3);
        assert_eq!(lines, vec![0..3, 3..3]);
        assert_eq!(cur, (0, 1));
        let i = Input { text: "abcd".into(), cursor: 3 };
        assert_eq!(i.layout(3).1, (0, 1));
    }

    #[test]
    fn altgr_characters_are_typed() {
        let mut i = Input::default();
        i.handle(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT));
        i.handle(KeyEvent::new(KeyCode::Char('~'), KeyModifiers::CONTROL | KeyModifiers::ALT));
        i.handle(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::SHIFT));
        assert_eq!(i.text, "@~@");
        // A real Ctrl shortcut still works.
        i.handle(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(i.text, "");
    }

    #[test]
    fn completion_replacement() {
        let mut i = Input { text: "fix @dw".into(), cursor: 7 };
        i.replace_before_cursor(4, "@dwa/x", false);
        assert_eq!(i.text, "fix @dwa/x ");
        assert_eq!(i.cursor, 11);
        let mut i = Input { text: "fix @dw".into(), cursor: 7 };
        i.replace_before_cursor(4, "@dwa", true);
        assert_eq!((i.text.as_str(), i.cursor), ("fix @dwa", 8));
    }
}
