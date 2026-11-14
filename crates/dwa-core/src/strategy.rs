//! Strategies: how a domain (or project) decides what "today" looks like.

use crate::model::{fmt_fs, Durations, Plan};
use crate::time::Ts;
use serde::{Deserialize, Serialize};

const DAY: i64 = 86_400;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StrategyKind {
    /// For workers: a default number of focus units per day, adjustable per day.
    DailyTarget { target_fu: u32 },
    /// For hobbyists: no quota, no streaks; a re-entry ramp after time away.
    Comeback { warmup_secs: u32, step_secs: u32 },
    /// Just track; no target, no suggestions.
    Free,
}

impl Default for StrategyKind {
    fn default() -> Self {
        StrategyKind::comeback()
    }
}

impl StrategyKind {
    pub fn comeback() -> Self {
        StrategyKind::Comeback { warmup_secs: 15 * 60, step_secs: 10 * 60 }
    }

    pub fn name(&self) -> &'static str {
        match self {
            StrategyKind::DailyTarget { .. } => "daily",
            StrategyKind::Comeback { .. } => "comeback",
            StrategyKind::Free => "free",
        }
    }

    pub fn describe(&self) -> String {
        match self {
            StrategyKind::DailyTarget { target_fu } => format!("daily target {} FS", fmt_fs(*target_fu)),
            StrategyKind::Comeback { warmup_secs, step_secs } => {
                format!("comeback (warm-up {}m, +{}m per recent FU)", warmup_secs / 60, step_secs / 60)
            }
            StrategyKind::Free => "free".into(),
        }
    }

    /// Builds a strategy from its name. `target_fu` is used by `daily`.
    pub fn parse(name: &str, target_fu: Option<u32>) -> crate::Result<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "daily" | "daily-target" => Ok(StrategyKind::DailyTarget { target_fu: target_fu.unwrap_or(8) }),
            "comeback" => Ok(StrategyKind::comeback()),
            "free" | "none" => Ok(StrategyKind::Free),
            other => Err(crate::Error::invalid(format!(
                "unknown strategy '{other}' (expected daily, comeback or free)"
            ))),
        }
    }
}

/// What the strategy needs to know about the past.
#[derive(Clone, Debug, Default)]
pub struct History {
    /// Completion times of focus units (recent window).
    pub fu_done: Vec<Ts>,
    /// Last time the user practiced at all (may be older than the window).
    pub last_practice: Option<Ts>,
}

#[derive(Clone, Copy, Debug)]
pub struct DayCtx {
    pub now: Ts,
    pub day_start: Ts,
    /// The user's override of today's target, in focus units.
    pub override_target: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Today {
    pub target_fu: Option<u32>,
    pub done_fu: u32,
    pub plan: Plan,
    pub nudge: String,
}

impl Today {
    pub fn target_reached(&self) -> bool {
        self.target_fu.is_some_and(|t| self.done_fu >= t)
    }
}

pub fn today(kind: &StrategyKind, durations: &Durations, hist: &History, ctx: &DayCtx) -> Today {
    let done_fu = hist.fu_done.iter().filter(|&&t| t >= ctx.day_start).count() as u32;
    match kind {
        StrategyKind::DailyTarget { target_fu } => {
            let target = ctx.override_target.unwrap_or(*target_fu);
            let nudge = if target == 0 {
                "Day off here. Enjoy it.".to_string()
            } else if done_fu >= target {
                "Target reached. Anything more is a bonus.".to_string()
            } else if done_fu == 0 {
                format!("{} FS today. One at a time.", fmt_fs(target))
            } else {
                let left = target - done_fu;
                format!("{left} FU to go.")
            };
            Today { target_fu: Some(target), done_fu, plan: Plan::standard(durations), nudge }
        }
        StrategyKind::Comeback { warmup_secs, step_secs } => {
            let recent = hist.fu_done.iter().filter(|&&t| t >= ctx.now - 14 * DAY).count() as u32;
            let fu_secs = warmup_secs.saturating_add(step_secs.saturating_mul(recent));
            let plan = if fu_secs < durations.fu_secs {
                Plan::single(fu_secs)
            } else {
                Plan::standard(durations)
            };
            let mins = plan.phases[0].secs / 60;
            let last = hist.fu_done.iter().copied().max().or(hist.last_practice);
            let nudge = match last {
                None => format!("First time? {mins} minutes is plenty."),
                Some(t) if t >= ctx.day_start => "Practiced today. More is a bonus.".to_string(),
                Some(t) => {
                    let days = ((ctx.now - t) / DAY).max(1);
                    if days <= 3 {
                        format!("Nice rhythm. {mins} minutes keeps it going.")
                    } else if days <= 30 {
                        format!("It's been {days} days. {mins} minutes gets you warm.")
                    } else if days <= 90 {
                        format!("It's been {} weeks. {mins} minutes to get back in.", days / 7)
                    } else {
                        format!("It's been {} months. {mins} minutes to say hi again.", days / 30)
                    }
                }
            };
            Today { target_fu: ctx.override_target, done_fu, plan, nudge }
        }
        StrategyKind::Free => Today {
            target_fu: ctx.override_target,
            done_fu,
            plan: Plan::standard(durations),
            nudge: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PhaseKind;

    fn ctx(now: Ts) -> DayCtx {
        DayCtx { now, day_start: now - 3600, override_target: None }
    }

    #[test]
    fn daily_counts_today_and_respects_override() {
        let k = StrategyKind::DailyTarget { target_fu: 8 };
        let now = 100 * DAY;
        let hist = History { fu_done: vec![now - 2 * DAY, now - 100, now - 50], last_practice: None };
        let t = today(&k, &Durations::default(), &hist, &ctx(now));
        assert_eq!((t.target_fu, t.done_fu), (Some(8), 2));
        assert_eq!(t.nudge, "6 FU to go.");
        let mut c = ctx(now);
        c.override_target = Some(2);
        let t = today(&k, &Durations::default(), &hist, &c);
        assert!(t.target_reached());
    }

    #[test]
    fn comeback_ramps_up() {
        let k = StrategyKind::comeback();
        let now = 1000 * DAY;
        let d = Durations::default();
        let t = today(&k, &d, &History::default(), &ctx(now));
        assert_eq!(t.target_fu, None);
        assert_eq!(t.plan, Plan::single(15 * 60));
        assert!(t.nudge.starts_with("First time"));

        let long_ago = History { fu_done: vec![], last_practice: Some(now - 200 * DAY) };
        let t = today(&k, &d, &long_ago, &ctx(now));
        assert_eq!(t.nudge, "It's been 6 months. 15 minutes to say hi again.");

        let warm = History { fu_done: vec![now - 3 * DAY, now - 2 * DAY], last_practice: None };
        let t = today(&k, &d, &warm, &ctx(now));
        assert_eq!(t.plan.phases[0].secs, 35 * 60);

        let hot = History { fu_done: (1..=4).map(|i| now - i * DAY).collect(), last_practice: None };
        let t = today(&k, &d, &hot, &ctx(now));
        assert_eq!(t.plan.phases.len(), 4);
        assert_eq!(t.plan.phases[1].kind, PhaseKind::ShortBreak);
    }
}
