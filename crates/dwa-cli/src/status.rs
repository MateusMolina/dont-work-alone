//! One-line status for tmux status bars and scripts.

use crate::Svc;
use anyhow::Result;
use dwa_core::model::{fmt_fs, PhaseKind};
use dwa_core::service::Overview;
use dwa_core::time::fmt_clock;
use dwa_core::timer::Status;
use serde_json::json;

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Format {
    Plain,
    Tmux,
    Json,
}

fn progress(ov: &Overview, domain_id: i64) -> Option<String> {
    let row = ov.rows.iter().find(|r| r.domain.id == domain_id && r.project.is_none())?;
    Some(match row.today.target_fu {
        Some(t) => format!("{}/{}", fmt_fs(row.today.done_fu), fmt_fs(t)),
        None => format!("{} FS", fmt_fs(row.today.done_fu)),
    })
}

pub fn line(svc: &Svc, format: Format) -> Result<String> {
    let ov = svc.overview()?;
    let quiet = ov.quiet_until.is_some();
    if let Format::Json = format {
        let active = ov.active.as_ref().map(|v| {
            let cur = v.state.current();
            json!({
                "session_id": v.session.id,
                "domain": v.domain.name,
                "goal": v.session.goal,
                "status": format!("{:?}", v.state.status).to_lowercase(),
                "phase": cur.map(|p| format!("{:?}", p.kind).to_lowercase()),
                "remaining_secs": cur.map(|p| p.remaining()),
            })
        });
        let rows: Vec<_> = ov
            .rows
            .iter()
            .map(|r| {
                json!({
                    "domain": r.domain.name,
                    "project": r.project.as_ref().map(|p| p.slug.clone()),
                    "done_fu": r.today.done_fu,
                    "target_fu": r.today.target_fu,
                    "nudge": r.today.nudge,
                })
            })
            .collect();
        return Ok(json!({ "active": active, "today": rows, "quiet_until": ov.quiet_until }).to_string());
    }

    let tmux = matches!(format, Format::Tmux);
    let paint = |style: &str, s: String| if tmux { format!("#[{style}]{s}#[default]") } else { s };
    let mut out = match &ov.active {
        Some(v) => {
            let p = v.state.current().expect("active session has a phase");
            let prog = progress(&ov, v.domain.id).map(|p| format!(" · {p}")).unwrap_or_default();
            match (v.state.status, p.kind) {
                (Status::Overrun, k) => paint(
                    "fg=yellow,bold",
                    format!("! {} done +{}", if k == PhaseKind::Focus { "focus" } else { "break" }, fmt_clock(-p.remaining())),
                ) + &prog,
                (Status::Paused, _) => paint("fg=colour244", format!("‖ {} {}", v.domain.name, fmt_clock(p.remaining()))) + &prog,
                (_, PhaseKind::Focus) => paint("fg=green", format!("● {} {}", v.domain.name, fmt_clock(p.remaining()))) + &prog,
                (_, _) => paint("fg=cyan", format!("○ break {}", fmt_clock(p.remaining()))) + &prog,
            }
        }
        None => {
            let parts: Vec<String> = ov
                .rows
                .iter()
                .filter(|r| r.project.is_none() && r.today.target_fu.is_some())
                .filter_map(|r| progress(&ov, r.domain.id).map(|p| format!("{} {p}", r.domain.name)))
                .collect();
            let mut s = if parts.is_empty() { "dwa".to_string() } else { parts.join(" · ") };
            if svc.report_due()?.is_some() {
                s.push_str(" · ✎ report");
            }
            paint("fg=colour244", s)
        }
    };
    if quiet {
        out.push_str(&paint("fg=colour244", " z".into()));
    }
    Ok(out)
}
