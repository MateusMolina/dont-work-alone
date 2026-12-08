//! The state in one line, for people (`dwa status`, the terminal interface's title).
//! Status lines are built from `dwa status --json`.

use crate::Svc;
use anyhow::Result;
use dwa_core::service::StatusView;
use dwa_core::time::fmt_clock;

fn progress(st: &StatusView, domain: Option<&str>) -> Option<String> {
    let d = st.today.iter().find(|d| d.domain.as_deref() == domain)?;
    let mut s = match d.target {
        Some(t) => format!("{}/{t}", d.done),
        None => format!("{} FU", d.done),
    };
    if d.background > 0 {
        s.push_str(&format!(" +{} BU", d.background));
    }
    Some(s)
}

/// `● work 32:10 · 1/4 · goal`, `! break due +03:12 · ...`, `‖ break 04:10 · ...`, `⏸ work
/// 20:00 paused 05:00 · ...` (or `⏸ break ...`), or today's progress.
pub fn render(st: &StatusView) -> String {
    let in_break = st.focus.as_ref().is_some_and(|f| f.running.is_none());
    let mut out = match &st.focus {
        Some(f) => {
            let prog = progress(st, f.session.domain.as_deref()).map(|p| format!(" · {p}")).unwrap_or_default();
            let goal = format!(" · {}", f.session.goal);
            let domain = f.session.domain.as_deref().map(|d| format!("{d} ")).unwrap_or_default();
            let paused = |secs: i64| format!(" paused {}", fmt_clock(secs));
            match (f.running, f.brk) {
                (Some(r), _) if r.paused.is_some() => format!("⏸ {domain}{}", fmt_clock(r.length)) + &paused(r.paused_for) + &prog + &goal,
                (Some(r), _) if r.due => format!("! break due +{}", fmt_clock(r.due_for)) + &prog + &goal,
                (Some(r), _) => format!("● {domain}{}", fmt_clock(r.length)) + &prog + &goal,
                (None, Some(b)) if b.paused.is_some() => format!("⏸ break {}", fmt_clock(b.length)) + &paused(b.paused_for) + &prog + &goal,
                (None, Some(b)) if b.over => format!("! break over +{}", fmt_clock(b.over_for)) + &prog + &goal,
                (None, Some(b)) => format!("‖ break {}", fmt_clock(b.length)) + &prog + &goal,
                (None, None) => "‖ break".to_string() + &prog + &goal,
            }
        }
        None => {
            let parts: Vec<String> = st
                .today
                .iter()
                .filter(|d| d.target.is_some() || d.done > 0 || d.background > 0)
                .filter_map(|d| progress(st, d.domain.as_deref()).map(|p| format!("{} {p}", d.domain.as_deref().unwrap_or("(none)"))))
                .collect();
            let mut s = if parts.is_empty() { "dwa".to_string() } else { parts.join(" · ") };
            if !st.awaiting_result.is_empty() {
                s.push_str(" · ✎ result");
            }
            s
        }
    };
    if !in_break && !st.background.is_empty() {
        out.push_str(&format!(" · {} bg", st.background.len()));
    }
    if st.quiet_until.is_some() {
        out.push_str(" z");
    }
    out
}

pub fn line(svc: &Svc) -> Result<String> {
    Ok(render(&svc.status()?))
}
