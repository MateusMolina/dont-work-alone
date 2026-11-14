//! When the keeper tends the world on its own: only with a reason, and not too often. The world
//! grows from focus through its goals; the keeper extends it when that's needed, not after
//! every session.

use crate::sim::Ts;

/// No automatic tending within this many seconds of the last run, unless the user asked.
pub const MIN_GAP: Ts = 6 * 3600;
/// Focus units since the last run that make it time to look at the world again.
pub const RHYTHM_FU: usize = 8;
/// ...or, with any focus at all, once a day.
pub const RHYTHM_SECS: Ts = 24 * 3600;
/// Goals left below which the ladder needs extending.
pub const LADDER_LOW: usize = 3;

/// Why the keeper tends the world now. It is told, so it knows what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TendReason {
    /// The user left suggestions (no waiting for the gap).
    Suggestions(usize),
    /// Few goals left (how many).
    LadderLow(usize),
    /// A goal was reached since the last run (how many are reached now).
    GoalReached(u32),
    /// Focus since the last run (focus units).
    Rhythm(usize),
    /// The user asked for it.
    Manual,
}

impl TendReason {
    /// For the user: `you left 2 suggestions`.
    pub fn describe(&self) -> String {
        match self {
            TendReason::Suggestions(n) => format!("you left {n} suggestion(s)"),
            TendReason::LadderLow(0) => "every goal is reached".into(),
            TendReason::LadderLow(n) => format!("only {n} goal(s) left"),
            TendReason::GoalReached(n) => format!("goal {n} was reached"),
            TendReason::Rhythm(n) => format!("{n} focus unit(s) since it last looked"),
            TendReason::Manual => "you asked".into(),
        }
    }

    /// For the keeper: what this tending is for.
    pub fn instruction(&self) -> String {
        let what = match self {
            TendReason::Suggestions(_) => "act on the user's suggestions (below) where they fit the world",
            TendReason::LadderLow(_) => "extend the goal ladder with harder goals and their rewards",
            TendReason::GoalReached(_) => "make the goal just reached feel rewarding, and keep the next steps inviting",
            TendReason::Rhythm(_) => "add one small touch that fits the recent focus; the goals carry the growth",
            TendReason::Manual => "the user asked you to look at the world: improve what would help most",
        };
        format!("Why now: {}. So: {what}.", self.describe())
    }

    /// For the command line (`dwa idle tend --reason ladder:2`); [`TendReason::parse`] reads it.
    pub fn key(&self) -> String {
        match self {
            TendReason::Suggestions(n) => format!("suggestions:{n}"),
            TendReason::LadderLow(n) => format!("ladder:{n}"),
            TendReason::GoalReached(n) => format!("goal:{n}"),
            TendReason::Rhythm(n) => format!("rhythm:{n}"),
            TendReason::Manual => "manual".into(),
        }
    }

    /// Reads [`TendReason::key`]; anything else is a manual tending.
    pub fn parse(s: &str) -> TendReason {
        let (k, n) = s.split_once(':').unwrap_or((s, "0"));
        let n: u32 = n.parse().unwrap_or(0);
        match k {
            "suggestions" => TendReason::Suggestions(n as usize),
            "ladder" => TendReason::LadderLow(n as usize),
            "goal" => TendReason::GoalReached(n),
            "rhythm" => TendReason::Rhythm(n as usize),
            _ => TendReason::Manual,
        }
    }
}

/// What the decision looks at.
#[derive(Clone, Debug, Default)]
pub struct TendInputs {
    pub pending_suggestions: usize,
    /// Seconds since the keeper last ran (None: never since the world exists).
    pub since_last: Option<Ts>,
    pub goals_total: usize,
    pub goals_reached: u32,
    /// Goals reached when the keeper last ran.
    pub goals_at_last: Option<u32>,
    pub fu_since_last: usize,
}

/// Whether to tend after a report, and why. Suggestions go first; anything else waits
/// [`MIN_GAP`] after the last run.
pub fn due(i: &TendInputs) -> Option<TendReason> {
    if i.pending_suggestions > 0 {
        return Some(TendReason::Suggestions(i.pending_suggestions));
    }
    let since = i.since_last.unwrap_or(Ts::MAX);
    if since < MIN_GAP {
        return None;
    }
    let left = i.goals_total.saturating_sub(i.goals_reached as usize);
    if left < LADDER_LOW {
        return Some(TendReason::LadderLow(left));
    }
    if i.goals_at_last.is_some_and(|g| i.goals_reached > g) {
        return Some(TendReason::GoalReached(i.goals_reached));
    }
    if i.fu_since_last >= RHYTHM_FU || (i.fu_since_last > 0 && since >= RHYTHM_SECS) {
        return Some(TendReason::Rhythm(i.fu_since_last));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tends_with_a_reason_and_not_too_often() {
        let base = TendInputs { since_last: Some(7 * 3600), goals_total: 8, goals_reached: 2, goals_at_last: Some(2), fu_since_last: 2, ..Default::default() };
        assert_eq!(due(&base), None, "a few focus units, nothing reached: the goals carry the growth");
        // Suggestions don't wait for the gap.
        assert_eq!(due(&TendInputs { pending_suggestions: 2, since_last: Some(60), ..base.clone() }), Some(TendReason::Suggestions(2)));
        // Everything else does.
        let soon = TendInputs { since_last: Some(3600), goals_reached: 7, ..base.clone() };
        assert_eq!(due(&soon), None);
        assert_eq!(due(&TendInputs { goals_reached: 7, ..base.clone() }), Some(TendReason::LadderLow(1)));
        assert_eq!(due(&TendInputs { goals_reached: 3, ..base.clone() }), Some(TendReason::GoalReached(3)));
        assert_eq!(due(&TendInputs { fu_since_last: 8, ..base.clone() }), Some(TendReason::Rhythm(8)));
        assert_eq!(due(&TendInputs { since_last: Some(25 * 3600), ..base.clone() }), Some(TendReason::Rhythm(2)), "once a day");
        assert_eq!(due(&TendInputs { since_last: Some(25 * 3600), fu_since_last: 0, ..base }), None, "no focus, no tending");
    }

    #[test]
    fn reasons_travel_on_the_command_line() {
        for r in [TendReason::Suggestions(2), TendReason::LadderLow(1), TendReason::GoalReached(4), TendReason::Rhythm(9), TendReason::Manual] {
            assert_eq!(TendReason::parse(&r.key()), r);
        }
        assert_eq!(TendReason::parse("whatever"), TendReason::Manual);
    }
}
