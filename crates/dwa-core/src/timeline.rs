//! The focus, the units and the pauses against each other: which session a unit counts as one
//! of (@session/unit-session), and how units and pauses are cut to the moments at which a
//! session has the focus (@session/trim, @sync/merge-one).

use crate::model::*;
use crate::store::Store;
use crate::time::Ts;
use crate::{Error, Result};
use std::collections::BTreeMap;

const OPEN: Ts = Ts::MAX;

/// The units of a stretch of time, with every span and pause that shares a moment with them.
pub struct Timeline {
    pub units: Vec<Unit>,
    spans: Vec<Span>,
    pauses: Vec<Pause>,
    now: Ts,
    /// The minimum unit length in seconds (@session/unit-short).
    min: i64,
}

impl Timeline {
    /// Of the units that touch `[from, to]`.
    pub fn load(store: &impl Store, from: Ts, to: Ts, now: Ts, min: i64) -> Result<Timeline> {
        let units = store.units_between(from, to.saturating_add(1))?;
        let lo = units.iter().map(|u| u.started_at).min().unwrap_or(from);
        let hi = units.iter().map(|u| u.ended_at.unwrap_or(now)).max().unwrap_or(to).saturating_add(1);
        Ok(Timeline { units, spans: store.spans_between(lo, hi)?, pauses: store.pauses_between(lo, hi)?, now, min })
    }

    pub fn length(&self, u: &Unit) -> i64 {
        u.length(&self.pauses, self.now)
    }

    /// The seconds of `u` that belong to each session that has the focus while it runs, the one
    /// it ran longest in first; of several it ran equally long in, the one that had it last.
    pub fn shares(&self, u: &Unit) -> Vec<(Id, i64)> {
        let end = u.ended_at.unwrap_or(self.now);
        let mut by: BTreeMap<Id, (i64, (Ts, Id))> = BTreeMap::new();
        // Spans are in order and never overlap, so their ends are in order too.
        let first = self.spans.partition_point(|s| s.ended_at.unwrap_or(OPEN) < u.started_at);
        for s in self.spans[first..].iter().take_while(|s| s.started_at <= end) {
            let e = by.entry(s.session).or_default();
            e.0 += u.within(s, &self.pauses, self.now);
            e.1 = e.1.max((s.started_at, s.id));
        }
        let mut out: Vec<(Id, i64, (Ts, Id))> = by.into_iter().map(|(id, (secs, last))| (id, secs, last)).collect();
        out.sort_by_key(|(_, secs, last)| std::cmp::Reverse((*secs, *last)));
        out.into_iter().map(|(id, secs, _)| (id, secs)).collect()
    }

    /// The session `u` is counted as one of (@session/unit-session), a running one as if it
    /// ended now; none when it is too short (@session/unit-short).
    pub fn counted(&self, u: &Unit) -> Option<Id> {
        if self.length(u) < self.min {
            return None;
        }
        self.shares(u).first().map(|(id, _)| *id)
    }

    /// The seconds of `u` that belong to session `id`.
    pub fn share(&self, u: &Unit, id: Id) -> i64 {
        self.shares(u).into_iter().find(|(s, _)| *s == id).map_or(0, |(_, secs)| secs)
    }
}

/// The moment a unit became due (@session/due): once its length reached `meant` seconds.
pub fn due_at(u: &Unit, pauses: &[Pause], meant: i64) -> Ts {
    let mut at = u.started_at + meant;
    for p in pauses {
        if let Some(end) = p.ended_at.filter(|_| p.started_at >= u.started_at && p.started_at < at) {
            at += end - p.started_at;
        }
    }
    at
}

/// The spans in which some session has the focus, merged where they touch.
fn merged(spans: &[Span]) -> Vec<(Ts, Ts)> {
    let mut out: Vec<(Ts, Ts)> = Vec::new();
    for s in spans {
        let (a, b) = (s.started_at, s.ended_at.unwrap_or(OPEN));
        match out.last_mut() {
            _ if a >= b => {}
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

struct Cut {
    /// Its start and end from its first to its last moment with the focus held, or none.
    kept: Option<(Ts, Option<Ts>)>,
    /// Whether no session has the focus at a moment between these.
    gap: bool,
}

fn cut(spans: &[(Ts, Ts)], from: Ts, to: Option<Ts>) -> Cut {
    let to = to.unwrap_or(OPEN);
    let within: Vec<(Ts, Ts)> = spans.iter().map(|(a, b)| (from.max(*a), to.min(*b))).filter(|(a, b)| a < b).collect();
    let kept = within.first().zip(within.last()).map(|(f, l)| (f.0, (l.1 != OPEN).then_some(l.1)));
    Cut { kept, gap: within.len() > 1 }
}

/// Trims the units and pauses that share a moment with `[lo, hi)` (@session/trim); fails when
/// one would keep a gap and `gaps` allows none (@session/trim-gap).
pub fn trim(store: &impl Store, lo: Ts, hi: Ts, gaps: bool) -> Result<()> {
    let spans = merged(&store.spans_between(Ts::MIN, OPEN)?);
    let touches = |from: Ts, to: Option<Ts>| from < hi && to.unwrap_or(OPEN) > lo;
    let check = |c: &Cut, what: &str| {
        if c.gap && !gaps {
            return Err(Error::invalid(format!("that would leave {what} with time in which no session has the focus between its start and its end")));
        }
        Ok(())
    };
    for u in store.units_between(lo, hi)?.into_iter().filter(|u| touches(u.started_at, u.ended_at)) {
        let c = cut(&spans, u.started_at, u.ended_at);
        check(&c, "a focus unit")?;
        match c.kept {
            None => store.remove_unit(u.id)?,
            Some((a, b)) if (a, b) != (u.started_at, u.ended_at) => store.put_unit(&Unit { started_at: a, ended_at: b, ..u })?,
            _ => {}
        }
    }
    for p in store.pauses_between(lo, hi)?.into_iter().filter(|p| touches(p.started_at, p.ended_at)) {
        let c = cut(&spans, p.started_at, p.ended_at);
        check(&c, "a pause")?;
        match c.kept {
            None => store.remove_pause(p.id)?,
            Some((a, b)) if (a, b) != (p.started_at, p.ended_at) => store.put_pause(&Pause { id: p.id, started_at: a, ended_at: b })?,
            _ => {}
        }
    }
    Ok(())
}

/// Puts a state that two hands wrote back in order (@sync/merge-one): each session has lost
/// the focus no later than its end and than the moment another got it; of several units
/// running or pauses lasting, each but the one that started last ends when the next of them
/// started; then every unit and pause is trimmed. Returns how many of the focus, units and
/// pauses were open twice.
pub fn one_attention(store: &impl Store) -> Result<usize> {
    let ends: BTreeMap<Id, Option<Ts>> = store.sessions()?.into_iter().map(|s| (s.id, s.ended_at)).collect();
    let spans = store.spans_between(Ts::MIN, OPEN)?;
    let mut twice = 0;
    for (i, s) in spans.iter().enumerate() {
        let Some(session_end) = ends.get(&s.session) else {
            store.remove_span(s.id)?;
            continue;
        };
        let next = spans[i + 1..].iter().find(|n| ends.contains_key(&n.session));
        let end = [s.ended_at, *session_end, next.map(|n| n.started_at)].into_iter().flatten().min();
        if end.is_some_and(|e| e < s.started_at) {
            store.remove_span(s.id)?;
        } else if end != s.ended_at {
            twice += usize::from(s.ended_at.is_none() && session_end.is_none());
            store.put_span(&Span { ended_at: end, ..*s })?;
        }
    }
    let running: Vec<Unit> = store.units_between(Ts::MIN, OPEN)?.into_iter().filter(Unit::is_running).collect();
    for w in running.windows(2) {
        store.put_unit(&Unit { ended_at: Some(w[1].started_at), ..w[0] })?;
        twice += 1;
    }
    let lasting: Vec<Pause> = store.pauses_between(Ts::MIN, OPEN)?.into_iter().filter(|p| p.ended_at.is_none()).collect();
    for w in lasting.windows(2) {
        store.put_pause(&Pause { ended_at: Some(w[1].started_at), ..w[0] })?;
        twice += 1;
    }
    trim(store, Ts::MIN, OPEN, true)?;
    Ok(twice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(start: Ts, end: Option<Ts>) -> Unit {
        Unit { id: 1, started_at: start, ended_at: end, ..Default::default() }
    }

    fn p(start: Ts, end: Option<Ts>) -> Pause {
        Pause { id: 1, started_at: start, ended_at: end }
    }

    /// Spans one after the other: each its session, its start and its end.
    fn t(spans: &[(Id, Ts, Option<Ts>)], pauses: &[Pause], now: Ts) -> Timeline {
        let spans = (1..).zip(spans).map(|(id, (session, a, b))| Span { id, session: *session, started_at: *a, ended_at: *b, day_done: false }).collect();
        Timeline { units: vec![], spans, pauses: pauses.to_vec(), now, min: 0 }
    }

    #[test]
    fn a_unit_counts_for_the_session_it_ran_longest_in_the_later_on_a_tie() {
        let l = t(&[(1, 0, Some(100)), (2, 100, Some(300)), (3, 300, None)], &[], 1000);
        assert_eq!(l.counted(&u(50, Some(120))), Some(1));
        assert_eq!(l.counted(&u(80, Some(130))), Some(2));
        assert_eq!(l.counted(&u(50, Some(150))), Some(2), "50 and 50: the later");
        assert_eq!(l.counted(&u(290, None)), Some(3), "running: to the present");
        assert_eq!(l.counted(&u(100, Some(100))), Some(2), "no length: the later it touches");
        assert_eq!(l.shares(&u(50, Some(150))), [(2, 50), (1, 50)]);
        assert_eq!(l.share(&u(290, None), 3), 700);
        // The focus goes to 2 and comes back to 1: 30 and 25 against 40.
        let l = t(&[(1, 0, Some(30)), (2, 30, Some(70)), (1, 70, None)], &[], 1000);
        assert_eq!(l.shares(&u(0, Some(95))), [(1, 55), (2, 40)]);
        // 20 each: 1 had it last.
        assert_eq!(l.counted(&u(20, Some(80))), Some(2));
        let l = t(&[(1, 0, Some(10)), (2, 10, Some(30)), (1, 30, Some(40)), (3, 40, None)], &[], 1000);
        assert_eq!(l.counted(&u(0, Some(40))), Some(1));
    }

    #[test]
    fn a_pause_is_no_moment_of_the_unit() {
        // Paused from 60 to 90, and again from 130 to the present.
        let pauses = [p(60, Some(90)), p(130, None)];
        assert_eq!(u(0, None).length(&pauses, 150), 150 - 30 - 20);
        assert_eq!(u(0, Some(120)).length(&pauses, 150), 90);
        assert_eq!(paused_within(&pauses, 70, 140, 150), 20 + 10);
        // 60 of the unit's moments in session 1 (0..80 less 60..80), 30 in session 2 (80..120 less 80..90).
        let spans = [(1, 0, Some(80)), (2, 80, None)];
        assert_eq!(t(&spans, &pauses, 150).shares(&u(0, Some(120))), [(1, 60), (2, 30)]);
        // Paused from 10 to 70 instead: 20 in session 1 against 40 in session 2.
        assert_eq!(t(&spans, &[p(10, Some(70))], 150).counted(&u(0, Some(120))), Some(2));
    }

    #[test]
    fn a_unit_becomes_due_later_by_the_pauses_before_that() {
        let unit = u(100, None);
        assert_eq!(due_at(&unit, &[], 50), 150);
        // One within, one that the first moves the moment past, one after it was due.
        assert_eq!(due_at(&unit, &[p(120, Some(140)), p(160, Some(165)), p(200, Some(300))], 50), 175);
        assert_eq!(due_at(&unit, &[p(50, Some(90))], 50), 150, "of the break before");
    }

    #[test]
    fn cut_to_the_first_and_the_last_moment_with_the_focus() {
        let spans = [(0, 100), (200, OPEN)];
        let of = |from, to| {
            let c = cut(&spans, from, to);
            (c.kept, c.gap)
        };
        assert_eq!(of(10, Some(50)), (Some((10, Some(50))), false));
        assert_eq!(of(10, Some(150)), (Some((10, Some(100))), false));
        assert_eq!(of(120, Some(150)), (None, false));
        assert_eq!(of(150, None), (Some((200, None)), false));
        assert_eq!(of(50, Some(250)), (Some((50, Some(250))), true));
    }
}
