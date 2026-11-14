//! An ASCII idle world that grows from focus (see `idle.medl`).
//!
//! Independent of the rest of the app: the frontend feeds it [`sim::GameEvent`]s translated
//! from the app's activity feed. Everything about a world is data ([`spec::WorldSpec`]),
//! written by an agent (the keeper), validated and dry-run before it is accepted.

pub mod keeper;
pub mod motion;
pub mod patch;
pub mod render;
pub mod seeds;
pub mod sim;
pub mod spec;
pub mod tend;
#[cfg(feature = "sqlite")]
pub mod store;

/// Splits `~ suggestion` lines out of a report: they go to the keeper, not the coach.
pub fn split_suggestions(text: &str) -> (String, Vec<String>) {
    let mut report = Vec::new();
    let mut suggestions = Vec::new();
    for line in text.lines() {
        match line.trim_start().strip_prefix('~') {
            Some(s) if !s.trim().is_empty() => suggestions.push(s.trim().to_string()),
            Some(_) => {}
            None => report.push(line),
        }
    }
    // A single-line report can carry an inline suggestion: "done. ~ add a turtle"
    if suggestions.is_empty() && report.len() == 1 {
        if let Some((r, s)) = report[0].split_once(" ~ ") {
            if !s.trim().is_empty() {
                return (r.trim_end().to_string(), vec![s.trim().to_string()]);
            }
        }
    }
    (report.join("\n").trim().to_string(), suggestions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_split_from_reports() {
        let (r, s) = split_suggestions("did the thing\n~ a turtle?\nfelt good");
        assert_eq!(r, "did the thing\nfelt good");
        assert_eq!(s, vec!["a turtle?"]);
        let (r, s) = split_suggestions("done ~ more bubbles");
        assert_eq!((r.as_str(), s), ("done", vec!["more bubbles".to_string()]));
        let (r, s) = split_suggestions("approx ~5 minutes");
        assert_eq!((r.as_str(), s.len()), ("approx ~5 minutes", 0));
    }
}
