//! The state in one line, for people (`dwa status`, the terminal interface's title).
//! Status lines are built from `dwa status --json`.

use crate::Svc;
use anyhow::Result;
use dwa_core::service::StatusView;
use dwa_core::time::fmt_clock;

fn progress(st: &StatusView, domain: Option<&str>) -> Option<String> {
    let d = st.today.iter().find(|d| d.domain.as_deref() == domain)?;
    Some(match d.target {
        Some(t) => format!("{}/{t}", d.done),
        None => format!("{} WU", d.done),
    })
}

/// `● work 32:10 · 1/4 · goal`, `! pause due +03:12 · ...`, `‖ pause · ...`, or today's progress.
pub fn render(st: &StatusView) -> String {
    let mut out = match &st.active {
        Some(a) => {
            let prog = progress(st, a.session.domain.as_deref()).map(|p| format!(" · {p}")).unwrap_or_default();
            let goal = format!(" · {}", a.session.goal);
            match a.running {
                Some(r) if r.due => format!("! pause due +{}", fmt_clock(r.due_for)) + &prog + &goal,
                Some(r) => format!("● {}{}", a.session.domain.as_deref().map(|d| format!("{d} ")).unwrap_or_default(), fmt_clock(r.length)) + &prog + &goal,
                None => match a.pause {
                    Some(p) if p.over => format!("! pause over +{}", fmt_clock(p.over_for)) + &prog + &goal,
                    Some(p) => format!("‖ pause {}", fmt_clock(p.length)) + &prog + &goal,
                    None => "‖ pause".to_string() + &prog + &goal,
                },
            }
        }
        None => {
            let parts: Vec<String> = st
                .today
                .iter()
                .filter(|d| d.target.is_some() || d.done > 0)
                .filter_map(|d| progress(st, d.domain.as_deref()).map(|p| format!("{} {p}", d.domain.as_deref().unwrap_or("(none)"))))
                .collect();
            let mut s = if parts.is_empty() { "dwa".to_string() } else { parts.join(" · ") };
            if st.awaiting_result.is_some() {
                s.push_str(" · ✎ result");
            }
            s
        }
    };
    if st.quiet_until.is_some() {
        out.push_str(" z");
    }
    out
}

pub fn line(svc: &Svc) -> Result<String> {
    Ok(render(&svc.status()?))
}
