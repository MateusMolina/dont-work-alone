//! Event-sourced session timer.
//!
//! A session is an append-only list of [`Event`]s. Its state at any moment is
//! `fold(plan, events, now)`: no process has to keep ticking, so closing the
//! terminal loses nothing and every frontend shows the same state.
//!
//! Phases never auto-advance: when the time of a phase is up the session is in
//! [`Status::Overrun`] until the user acknowledges it with [`EventKind::Advance`].

use crate::model::{PhaseKind, Plan};
use crate::time::Ts;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    Start,
    Pause,
    Resume,
    /// Ends the current phase and starts the next one (or finishes the session).
    Advance,
    /// Like `Advance`, but the phase counts as done with the time spent: its planned time
    /// becomes what was spent, so a focus unit ended early is a (shorter) completed one.
    EndEarly,
    /// Adds time to the current phase.
    Extend { secs: u32 },
    /// Ends the session early.
    Stop,
    /// The end of phase `phase` was announced (so other panes don't announce it again).
    Notified { phase: usize },
}

impl EventKind {
    pub fn name(&self) -> &'static str {
        match self {
            EventKind::Start => "start",
            EventKind::Pause => "pause",
            EventKind::Resume => "resume",
            EventKind::Advance => "advance",
            EventKind::EndEarly => "end_early",
            EventKind::Extend { .. } => "extend",
            EventKind::Stop => "stop",
            EventKind::Notified { .. } => "notified",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub at: Ts,
    pub kind: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotStarted,
    Running,
    Paused,
    /// The planned time of the current phase is up; waiting for the user.
    Overrun,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhaseRecord {
    pub kind: PhaseKind,
    /// Planned seconds, including extensions.
    pub planned: u32,
    pub started_at: Ts,
    pub ended_at: Option<Ts>,
    /// Active (non-paused) seconds spent in the phase.
    pub active: i64,
    /// When the active time reached the planned time.
    pub reached_at: Option<Ts>,
}

impl PhaseRecord {
    /// Positive: time left. Negative: overrun.
    pub fn remaining(&self) -> i64 {
        i64::from(self.planned) - self.active
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionState {
    pub status: Status,
    /// Index into the plan of the current phase (== plan length when finished).
    pub phase: usize,
    pub total_phases: usize,
    /// One record per phase entered so far.
    pub phases: Vec<PhaseRecord>,
    pub notified: Vec<usize>,
    pub started_at: Option<Ts>,
    pub ended_at: Option<Ts>,
}

impl SessionState {
    pub fn current(&self) -> Option<&PhaseRecord> {
        if self.status == Status::Finished {
            None
        } else {
            self.phases.get(self.phase)
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.status, Status::Finished | Status::NotStarted)
    }

    /// Times at which focus units were completed.
    pub fn completed_focus(&self) -> Vec<Ts> {
        self.phases
            .iter()
            .filter(|p| p.kind == PhaseKind::Focus)
            .filter_map(|p| p.reached_at)
            .collect()
    }

    /// Ordinal (1-based) of the current focus unit among the plan's focus units.
    pub fn focus_ordinal(&self) -> usize {
        self.phases
            .iter()
            .take(self.phase + 1)
            .filter(|p| p.kind == PhaseKind::Focus)
            .count()
    }

    /// The phase whose end should be announced now, if any.
    pub fn pending_notification(&self) -> Option<usize> {
        (self.status == Status::Overrun && !self.notified.contains(&self.phase)).then_some(self.phase)
    }
}

struct Folder<'a> {
    plan: &'a Plan,
    st: SessionState,
    paused: bool,
    run_start: Ts,
}

impl Folder<'_> {
    fn accrue(&mut self, upto: Ts) {
        if self.paused || matches!(self.st.status, Status::Finished | Status::NotStarted) {
            return;
        }
        let run_start = self.run_start;
        if let Some(p) = self.st.phases.get_mut(self.st.phase) {
            let delta = (upto - run_start).max(0);
            let before = p.active;
            p.active += delta;
            let planned = i64::from(p.planned);
            if p.reached_at.is_none() && before < planned && p.active >= planned {
                p.reached_at = Some(run_start + (planned - before));
            }
        }
        self.run_start = upto.max(run_start);
    }

    fn enter(&mut self, idx: usize, at: Ts) {
        let spec = self.plan.phases[idx];
        self.st.phases.push(PhaseRecord {
            kind: spec.kind,
            planned: spec.secs,
            started_at: at,
            ended_at: None,
            active: 0,
            reached_at: if spec.secs == 0 { Some(at) } else { None },
        });
        self.st.phase = idx;
        self.paused = false;
        self.run_start = at;
    }

    fn finish(&mut self, at: Ts) {
        if let Some(p) = self.st.phases.get_mut(self.st.phase) {
            p.ended_at = Some(at);
        }
        self.st.status = Status::Finished;
        self.st.phase = self.plan.phases.len();
        self.st.ended_at = Some(at);
    }

    fn apply(&mut self, ev: &Event) {
        let finished = self.st.status == Status::Finished;
        match ev.kind {
            EventKind::Notified { phase } => {
                if !self.st.notified.contains(&phase) {
                    self.st.notified.push(phase);
                }
            }
            _ if finished => {}
            EventKind::Start => {
                if self.st.status == Status::NotStarted && !self.plan.phases.is_empty() {
                    self.st.status = Status::Running;
                    self.st.started_at = Some(ev.at);
                    self.enter(0, ev.at);
                }
            }
            _ if self.st.status == Status::NotStarted => {}
            EventKind::Pause => {
                self.accrue(ev.at);
                self.paused = true;
            }
            EventKind::Resume => {
                if self.paused {
                    self.paused = false;
                    self.run_start = ev.at;
                }
            }
            EventKind::Extend { secs } => {
                self.accrue(ev.at);
                if let Some(p) = self.st.phases.get_mut(self.st.phase) {
                    p.planned += secs;
                    if p.active < i64::from(p.planned) {
                        p.reached_at = None;
                    }
                }
                self.st.notified.retain(|&n| n != self.st.phase);
            }
            EventKind::Advance | EventKind::EndEarly => {
                self.accrue(ev.at);
                if let Some(p) = self.st.phases.get_mut(self.st.phase) {
                    p.ended_at = Some(ev.at);
                    if ev.kind == EventKind::EndEarly && p.reached_at.is_none() && p.active > 0 {
                        p.planned = p.active as u32;
                        p.reached_at = Some(ev.at);
                    }
                }
                let next = self.st.phase + 1;
                if next >= self.plan.phases.len() {
                    self.finish(ev.at);
                } else {
                    self.enter(next, ev.at);
                }
            }
            EventKind::Stop => {
                self.accrue(ev.at);
                self.finish(ev.at);
            }
        }
    }
}

pub fn fold(plan: &Plan, events: &[Event], now: Ts) -> SessionState {
    let mut f = Folder {
        plan,
        st: SessionState {
            status: Status::NotStarted,
            phase: 0,
            total_phases: plan.phases.len(),
            phases: Vec::new(),
            notified: Vec::new(),
            started_at: None,
            ended_at: None,
        },
        paused: false,
        run_start: 0,
    };
    for ev in events {
        f.apply(ev);
    }
    f.accrue(now);
    if f.st.status != Status::Finished && f.st.status != Status::NotStarted {
        f.st.status = if f.paused {
            Status::Paused
        } else if f.st.phases.get(f.st.phase).is_some_and(|p| p.remaining() <= 0) {
            Status::Overrun
        } else {
            Status::Running
        };
    }
    f.st
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Durations;

    fn ev(at: Ts, kind: EventKind) -> Event {
        Event { at, kind }
    }

    fn plan() -> Plan {
        Plan::standard(&Durations { fu_secs: 100, sb_secs: 10, lb_secs: 50 })
    }

    #[test]
    fn running_then_overrun_without_auto_advance() {
        let p = plan();
        let evs = [ev(0, EventKind::Start)];
        let s = fold(&p, &evs, 40);
        assert_eq!(s.status, Status::Running);
        assert_eq!(s.current().unwrap().remaining(), 60);

        let s = fold(&p, &evs, 130);
        assert_eq!(s.status, Status::Overrun);
        assert_eq!(s.phase, 0);
        assert_eq!(s.current().unwrap().remaining(), -30);
        assert_eq!(s.completed_focus(), vec![100]);
        assert_eq!(s.pending_notification(), Some(0));
    }

    #[test]
    fn pause_excludes_time() {
        let p = plan();
        let evs = [ev(0, EventKind::Start), ev(30, EventKind::Pause), ev(90, EventKind::Resume)];
        let s = fold(&p, &evs, 100);
        assert_eq!(s.status, Status::Running);
        assert_eq!(s.current().unwrap().active, 40);
        let s = fold(&p, &evs[..2], 1000);
        assert_eq!(s.status, Status::Paused);
        assert_eq!(s.current().unwrap().active, 30);
        // reached_at accounts for the pause
        let s = fold(&p, &evs, 200);
        assert_eq!(s.completed_focus(), vec![160]);
    }

    #[test]
    fn advance_through_whole_plan() {
        let p = plan();
        let evs = [
            ev(0, EventKind::Start),
            ev(100, EventKind::Advance),
            ev(110, EventKind::Advance),
            ev(215, EventKind::Advance),
        ];
        let s = fold(&p, &evs, 220);
        assert_eq!(s.phase, 3);
        assert_eq!(s.current().unwrap().kind, PhaseKind::LongBreak);
        assert_eq!(s.focus_ordinal(), 2);
        assert_eq!(s.completed_focus(), vec![100, 210]);
        let mut evs = evs.to_vec();
        evs.push(ev(240, EventKind::Advance));
        let s = fold(&p, &evs, 500);
        assert_eq!(s.status, Status::Finished);
        assert_eq!(s.ended_at, Some(240));
    }

    #[test]
    fn skipping_focus_early_does_not_count() {
        let p = plan();
        let evs = [ev(0, EventKind::Start), ev(50, EventKind::Advance)];
        let s = fold(&p, &evs, 55);
        assert!(s.completed_focus().is_empty());
        assert_eq!(s.current().unwrap().kind, PhaseKind::ShortBreak);
    }

    #[test]
    fn ending_early_counts_the_time_spent() {
        let p = plan();
        let evs = [ev(0, EventKind::Start), ev(30, EventKind::Pause), ev(90, EventKind::EndEarly)];
        let s = fold(&p, &evs, 95);
        assert_eq!(s.completed_focus(), vec![90]);
        assert_eq!((s.phases[0].planned, s.phases[0].active), (30, 30), "30s spent before the pause");
        assert_eq!(s.current().unwrap().kind, PhaseKind::ShortBreak);
        assert_eq!(s.status, Status::Running);
        // A phase already over keeps its time.
        let evs = [ev(0, EventKind::Start), ev(130, EventKind::EndEarly)];
        let s = fold(&p, &evs, 131);
        assert_eq!((s.phases[0].planned, s.completed_focus()), (100, vec![100]));
    }

    #[test]
    fn extend_and_notified() {
        let p = plan();
        let evs = [
            ev(0, EventKind::Start),
            ev(100, EventKind::Notified { phase: 0 }),
            ev(105, EventKind::Extend { secs: 60 }),
        ];
        let s = fold(&p, &evs, 120);
        assert_eq!(s.status, Status::Running);
        assert!(s.completed_focus().is_empty());
        let s = fold(&p, &evs, 170);
        assert_eq!(s.status, Status::Overrun);
        assert_eq!(s.pending_notification(), Some(0));
    }

    #[test]
    fn stop_finishes_and_ignores_later_events() {
        let p = plan();
        let evs = [ev(0, EventKind::Start), ev(20, EventKind::Stop), ev(30, EventKind::Resume)];
        let s = fold(&p, &evs, 100);
        assert_eq!(s.status, Status::Finished);
        assert!(!s.is_active());
        assert_eq!(s.phases[0].active, 20);
    }
}
