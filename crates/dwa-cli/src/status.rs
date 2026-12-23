//! The state in one line, for people (`dwa status`, and `dwa` outside tmux). Status lines are
//! built from `dwa status --json`.

use dwa_core::model::AgentState;
use dwa_core::service::Status;
use dwa_core::time::fmt_clock;

/// `32:10 / 45 · 3/8 · 1 waits for you`; `standing still`, `break 04:10 / 10` or `break +03:12`
/// say when the clock does not run.
pub fn render(st: &Status) -> String {
    let mut parts = Vec::new();
    match &st.rest {
        Some(r) if r.overdue() => parts.push(format!("break +{}", fmt_clock(r.length - r.meant))),
        Some(r) => parts.push(format!("break {} / {}", fmt_clock(r.length), r.meant / 60)),
        None => {
            parts.push(format!("{} / {}", fmt_clock(st.total() % st.full), st.full / 60));
            if st.running.is_none() {
                parts.push("standing still".into());
            }
        }
    }
    parts.push(format!("{}/{}{}", st.count(), st.target, if st.reached() { ", the day is done" } else { "" }));
    let waiting = st.agents.iter().filter(|a| a.state == AgentState::Waiting).count();
    if waiting > 0 {
        parts.push(format!("{waiting} wait{} for you", if waiting == 1 { "s" } else { "" }));
    }
    parts.join(" · ")
}
