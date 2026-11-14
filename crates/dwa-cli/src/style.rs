//! Terminal colors shared by the plain CLI output.

use dwa_core::focusmd::{self, SpanKind};
use std::io::IsTerminal;

pub fn color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn wrap(code: &str, s: &str) -> String {
    if color() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn bold(s: &str) -> String {
    wrap("1", s)
}
pub fn dim(s: &str) -> String {
    wrap("2", s)
}
pub fn green(s: &str) -> String {
    wrap("32", s)
}
pub fn yellow(s: &str) -> String {
    wrap("33", s)
}
pub fn red(s: &str) -> String {
    wrap("31", s)
}
/// Decisions the agent can perform itself are shown in this color.
pub fn action(s: &str) -> String {
    wrap("35;1", s)
}

/// Colors mentions and tags of a focus-markdown text.
pub fn focus_md(text: &str) -> String {
    focusmd::parse(text)
        .into_iter()
        .map(|s| {
            let t = &text[s.range];
            match s.kind {
                SpanKind::Text => t.to_string(),
                SpanKind::Mention { .. } => wrap("36", t),
                SpanKind::Tag(_) => wrap("34", t),
            }
        })
        .collect()
}
