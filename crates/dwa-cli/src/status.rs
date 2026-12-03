//! One-line status for status bars (tmux, Claude Code) and people.

use crate::Svc;
use anyhow::Result;
use dwa_core::service::StatusView;
use dwa_core::time::fmt_clock;

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Format {
    Plain,
    Tmux,
}

fn progress(st: &StatusView, domain: &str) -> Option<String> {
    let d = st.today.iter().find(|d| d.domain == domain)?;
    Some(match d.target {
        Some(t) => format!("{}/{t}", d.done),
        None => format!("{} WU", d.done),
    })
}

/// `● work 32:10 · 1/4 · goal`, `! pause due +03:12 · ...`, `‖ pause · ...`, or today's progress.
pub fn render(st: &StatusView, tmux: bool) -> String {
    let paint = |style: &str, s: String| if tmux { format!("#[{style}]{s}#[default]") } else { s };
    let mut out = match &st.active {
        Some(a) => {
            let prog = progress(st, &a.session.domain).map(|p| format!(" · {p}")).unwrap_or_default();
            let goal = format!(" · {}", a.session.goal);
            match a.running {
                Some(r) if r.due => paint("fg=yellow,bold", format!("! pause due +{}", fmt_clock(r.due_for))) + &prog + &goal,
                Some(r) => paint("fg=green", format!("● {} {}", a.session.domain, fmt_clock(r.length))) + &prog + &goal,
                None => paint("fg=cyan", "‖ pause".to_string()) + &prog + &goal,
            }
        }
        None => {
            let parts: Vec<String> = st
                .today
                .iter()
                .filter(|d| d.target.is_some() || d.done > 0)
                .filter_map(|d| progress(st, &d.domain).map(|p| format!("{} {p}", d.domain)))
                .collect();
            let mut s = if parts.is_empty() { "dwa".to_string() } else { parts.join(" · ") };
            if st.awaiting_result.is_some() {
                s.push_str(" · ✎ result");
            }
            paint("fg=colour244", s)
        }
    };
    if st.quiet_until.is_some() {
        out.push_str(&paint("fg=colour244", " z".into()));
    }
    out
}

pub fn line(svc: &Svc, format: Format) -> Result<String> {
    Ok(render(&svc.status()?, matches!(format, Format::Tmux)))
}
