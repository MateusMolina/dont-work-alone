//! The state in one line, for people (`dwa`, `dwa status`). Status lines are built from
//! `dwa status --json`.

use crate::Svc;
use anyhow::Result;
use dwa_core::service::StatusView;
use dwa_core::time::fmt_clock;

/// `● 32:10 · 3/8 · goal`, `! break due +03:12 · ...`, `‖ break 04:10 · ...`, `⏸ 20:00 paused
/// 05:00 · ...`, or, while no session has the focus, `3/8`; then the background sessions.
pub fn render(st: &StatusView) -> String {
    let paused = |what: &str, length: i64, secs: i64| format!("⏸ {what}{} paused {}", fmt_clock(length), fmt_clock(secs));
    let mut parts = Vec::new();
    if let Some(f) = &st.focus {
        parts.push(match (f.running, f.brk) {
            (Some(r), _) if r.paused.is_some() => paused("", r.length, r.paused_for),
            (Some(r), _) if r.due => format!("! break due +{}", fmt_clock(r.due_for)),
            (Some(r), _) => format!("● {}", fmt_clock(r.length)),
            (None, Some(b)) if b.paused.is_some() => paused("break ", b.length, b.paused_for),
            (None, Some(b)) if b.over => format!("! break over +{}", fmt_clock(b.over_for)),
            (None, Some(b)) => format!("‖ break {}", fmt_clock(b.length)),
            (None, None) => "‖ break".to_string(),
        });
    }
    parts.push(match st.day.target {
        0 => format!("{} FU", st.day.count),
        t => format!("{}/{t}{}", st.day.count, if st.day.done() { " day done" } else { "" }),
    });
    match &st.focus {
        Some(f) => parts.push(f.session.title().to_string()),
        None if !st.awaiting_result.is_empty() => parts.push("✎ result".to_string()),
        None => {}
    }
    if !st.background.is_empty() {
        parts.push(format!("{} bg", st.background.len()));
    }
    let mut out = parts.join(" · ");
    if st.quiet_until.is_some() {
        out.push_str(" z");
    }
    out
}

pub fn line(svc: &Svc) -> Result<String> {
    Ok(render(&svc.status()?))
}
