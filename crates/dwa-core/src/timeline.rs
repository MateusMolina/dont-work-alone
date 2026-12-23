//! The stretches against each other: a moment that two machines counted belongs to the stretch
//! that started later, for that machine was used last (r-one-clock). It is settled here, where
//! they are read, so that a sync changes none and machines that hold the same agree.

use crate::model::Stretch;
use crate::time::Ts;

/// How long after it was last seen a running stretch may still be taken to run: more than the
/// time between two writes of it (`service::SEEN`) and a sync.
pub const LAPSE: i64 = 10 * 60;

/// When it ended, or until when it is known to run.
pub fn end(s: &Stretch, now: Ts) -> Ts {
    s.ended_at.unwrap_or(now.min(s.seen_at + LAPSE)).max(s.started_at)
}

/// The moments that belong to each of `all`, which are in the order they started.
pub fn parts(all: &[Stretch], now: Ts) -> Vec<(&Stretch, Vec<(Ts, Ts)>)> {
    let own = |i: usize| {
        let mut parts = Vec::new();
        let (mut from, to) = (all[i].started_at, end(&all[i], now));
        for later in all[i + 1..].iter().take_while(|l| l.started_at < to) {
            if later.started_at > from {
                parts.push((from, later.started_at));
            }
            from = from.max(end(later, now));
        }
        if to > from {
            parts.push((from, to));
        }
        parts
    };
    (0..all.len()).map(|i| (&all[i], own(i))).collect()
}

/// The seconds of `parts` within `[from, to)`.
pub fn within(parts: &[(Ts, Ts)], from: Ts, to: Ts) -> i64 {
    parts.iter().map(|(a, b)| (to.min(*b) - from.max(*a)).max(0)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Home;

    fn stretch(id: &str, started_at: Ts, ended_at: Option<Ts>) -> Stretch {
        Stretch { id: id.into(), machine: id.into(), home: Home::Repository("r".into()), agent: None, started_at, ended_at, seen_at: started_at }
    }

    fn of(all: &[Stretch], now: Ts) -> Vec<Vec<(Ts, Ts)>> {
        parts(all, now).into_iter().map(|(_, p)| p).collect()
    }

    #[test]
    fn a_moment_counted_twice_belongs_to_the_later() {
        let all = [stretch("a", 0, Some(100)), stretch("b", 20, Some(40)), stretch("c", 30, Some(60)), stretch("d", 90, None)];
        assert_eq!(of(&all, 120), [vec![(0, 20), (60, 90)], vec![(20, 30)], vec![(30, 60)], vec![(90, 120)]]);
        let total: i64 = of(&all, 120).iter().map(|p| within(p, 0, 1000)).sum();
        assert_eq!(total, 120, "each moment once");
        assert_eq!(within(&[(0, 20), (60, 90)], 10, 70), 20);
    }

    #[test]
    fn one_that_was_not_seen_for_long_does_not_run_on() {
        assert_eq!(of(&[stretch("a", 100, None)], 100 + 5 * LAPSE), [[(100, 100 + LAPSE)]]);
        assert_eq!(of(&[stretch("a", 100, None)], 90), [Vec::<(Ts, Ts)>::new()], "nor before it began");
    }
}
