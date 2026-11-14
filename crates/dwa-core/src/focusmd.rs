//! Focus markdown: plain text with `@mentions` and `#tags`.
//!
//! - `@project` or `@task` (resolved by the service, see `Service::resolve`)
//! - `@project/task`
//! - `#tag`
//!
//! `@` and `#` only start a token at the beginning of the text or after a
//! non-alphanumeric character, so e-mail addresses and `C#` stay plain text.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpanKind {
    Text,
    /// `@first` or `@first/second`.
    Mention { first: String, second: Option<String> },
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    /// Byte range in the source text.
    pub range: Range<usize>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '.'
}

fn starts_token(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
}

/// Reads an identifier starting at byte `start`; trailing dots are not part of it.
fn read_ident(text: &str, start: usize) -> usize {
    let mut end = start;
    for (i, c) in text[start..].char_indices() {
        if is_ident(c) {
            end = start + i + c.len_utf8();
        } else {
            break;
        }
    }
    while end > start && text[..end].ends_with('.') {
        end -= 1;
    }
    end
}

pub fn parse(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut text_start = 0;
    let mut i = 0;
    while i < text.len() {
        let c = text[i..].chars().next().unwrap();
        if (c == '@' || c == '#') && starts_token(text, i) {
            let name_start = i + 1;
            let name_end = read_ident(text, name_start);
            let valid = name_end > name_start
                && (c == '@' || text[name_start..].starts_with(|ch: char| ch.is_alphabetic()));
            if valid {
                let first = text[name_start..name_end].to_string();
                let (kind, end) = if c == '@' {
                    let mut end = name_end;
                    let mut second = None;
                    if text[end..].starts_with('/') {
                        let s_end = read_ident(text, end + 1);
                        if s_end > end + 1 {
                            second = Some(text[end + 1..s_end].to_string());
                            end = s_end;
                        }
                    }
                    (SpanKind::Mention { first, second }, end)
                } else {
                    (SpanKind::Tag(first.to_lowercase()), name_end)
                };
                if text_start < i {
                    spans.push(Span { kind: SpanKind::Text, range: text_start..i });
                }
                spans.push(Span { kind, range: i..end });
                i = end;
                text_start = end;
                continue;
            }
        }
        i += c.len_utf8();
    }
    if text_start < text.len() {
        spans.push(Span { kind: SpanKind::Text, range: text_start..text.len() });
    }
    spans
}

pub fn tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in parse(text) {
        if let SpanKind::Tag(t) = s.kind {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out
}

/// The token being typed at `cursor` (byte offset), for autocompletion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partial {
    /// `'@'` or `'#'`.
    pub sigil: char,
    /// Byte offset of the sigil.
    pub start: usize,
    /// Text after the sigil up to the cursor (may contain one `/`).
    pub text: String,
}

pub fn partial_at(text: &str, cursor: usize) -> Option<Partial> {
    let cursor = cursor.min(text.len());
    let before = &text[..cursor];
    let mut start = None;
    for (i, c) in before.char_indices().rev() {
        if c == '@' || c == '#' {
            start = Some((i, c));
            break;
        }
        if !(is_ident(c) || c == '/') {
            return None;
        }
    }
    let (i, sigil) = start?;
    if !starts_token(text, i) {
        return None;
    }
    let typed = &before[i + 1..];
    if typed.matches('/').count() > 1 || (sigil == '#' && typed.contains('/')) {
        return None;
    }
    Some(Partial { sigil, start: i, text: typed.to_string() })
}

/// Lowercase kebab-case identifier for titles: `Fix the Timer!` -> `fix-the-timer`.
pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.chars().count() > 40 {
        out = out.chars().take(40).collect();
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

/// Turns a slug back into a readable title: `fix-timer` -> `Fix timer`.
pub fn unslug(slug: &str) -> String {
    let s = slug.replace(['-', '_'], " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<SpanKind> {
        parse(text).into_iter().map(|s| s.kind).collect()
    }

    #[test]
    fn parses_mentions_and_tags() {
        let t = "fix @dwa/timer-bug and @docs. #rust #Flow";
        let k = kinds(t);
        assert_eq!(
            k,
            vec![
                SpanKind::Text,
                SpanKind::Mention { first: "dwa".into(), second: Some("timer-bug".into()) },
                SpanKind::Text,
                SpanKind::Mention { first: "docs".into(), second: None },
                SpanKind::Text,
                SpanKind::Tag("rust".into()),
                SpanKind::Text,
                SpanKind::Tag("flow".into()),
            ]
        );
        let spans = parse(t);
        assert_eq!(&t[spans[1].range.clone()], "@dwa/timer-bug");
        assert_eq!(&t[spans[3].range.clone()], "@docs");
    }

    #[test]
    fn ignores_emails_and_numbers() {
        assert_eq!(kinds("mail a@b.com about C# and #1"), vec![SpanKind::Text]);
        assert_eq!(tags("#a #b #a"), vec!["a", "b"]);
    }

    #[test]
    fn partial_tokens() {
        let t = "work on @dwa/ti";
        assert_eq!(
            partial_at(t, t.len()),
            Some(Partial { sigil: '@', start: 8, text: "dwa/ti".into() })
        );
        assert_eq!(partial_at("hello wor", 9), None);
        assert_eq!(partial_at("#ru", 3).unwrap().text, "ru");
        assert_eq!(partial_at("@", 1).unwrap().text, "");
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Fix the Timer!"), "fix-the-timer");
        assert_eq!(slugify("  --a__b "), "a-b");
        assert_eq!(unslug("fix-timer"), "Fix timer");
    }
}
