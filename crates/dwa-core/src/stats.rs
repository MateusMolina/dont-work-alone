//! The time and the runs of the last days, weeks or months.

use crate::model::*;
use crate::route::{self, RunView, KINDS, TIERS};
use crate::service::Service;
use crate::store::Store;
use crate::time::{Day, Ts};
use crate::Result;
use chrono::{Datelike, Days, Months, NaiveDate};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Every {
    Day,
    /// From Monday.
    Week,
    Month,
}

impl Every {
    /// The first day of the period that `day` is in, or of the one `back` periods before it.
    fn first(self, day: NaiveDate, back: u32) -> NaiveDate {
        let days = |n: u32| day - Days::new(n.into());
        match self {
            Every::Day => days(back),
            Every::Week => days(day.weekday().num_days_from_monday() + 7 * back),
            Every::Month => days(day.day0()) - Months::new(back),
        }
    }
}

pub struct Stats {
    /// The first day of each period, the present one last.
    pub periods: Vec<NaiveDate>,
    /// The sessions with focus in them, and the seconds of it in each.
    pub time: Vec<(Session, Vec<i64>)>,
    /// The seconds of a full circle.
    pub full: i64,
    pub kinds: Vec<Kind>,
    pub models: Vec<(String, Tally)>,
}

/// The runs that dwa learns from together: those of a kind of task and an answer.
pub struct Kind {
    pub kind: String,
    pub answer: String,
    pub tally: Tally,
    /// The tier the next such run goes to, by all runs until now, and the one it would without
    /// any; none for a run that goes on with the agent of another.
    pub next: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub runs: usize,
    pub ok: usize,
    pub fixed: usize,
    pub redone: usize,
    /// Of the runs whose tokens are known.
    pub tokens: i64,
}

impl Tally {
    fn add(&mut self, v: &RunView) {
        self.runs += 1;
        match v.outcome() {
            Some("ok") => self.ok += 1,
            Some("fixed") => self.fixed += 1,
            Some("redone") => self.redone += 1,
            _ => {}
        }
        self.tokens += v.tokens().unwrap_or(0);
    }

    pub fn unjudged(&self) -> usize {
        self.runs - self.ok - self.fixed - self.redone
    }
}

impl<S: Store> Service<S> {
    /// Of the last `n` periods, the present one included.
    pub fn stats(&self, every: Every, n: u32) -> Result<Stats> {
        let (today, hour) = (self.today()?.date, self.day_start()?);
        let periods: Vec<NaiveDate> = (0..n.max(1)).rev().map(|back| every.first(today, back)).collect();
        let starts: Vec<Ts> = periods.iter().map(|d| Day::on(self.clock(), *d, hour).start).collect();
        let now = self.now();

        let mut by: BTreeMap<Id, Vec<i64>> = BTreeMap::new();
        let t = self.timeline(starts[0], now)?;
        // A unit is of the day it started on, as in the sidebar.
        for u in t.units.iter().filter(|u| u.started_at >= starts[0]) {
            let at = starts.partition_point(|s| *s <= u.started_at) - 1;
            for (id, secs) in t.shares(u) {
                by.entry(id).or_insert_with(|| vec![0; starts.len()])[at] += secs;
            }
        }
        let mut time = Vec::new();
        for (id, secs) in by {
            if let Some(s) = self.store().session(id)?.filter(|_| secs.iter().any(|s| *s > 0)) {
                time.push((s, secs));
            }
        }

        let runs = self.runs()?;
        let (mut kinds, mut models) = (BTreeMap::new(), BTreeMap::new());
        for v in runs.iter().filter(|v| v.run.at >= starts[0]) {
            let kind = KINDS.iter().position(|(k, _)| *k == v.run.kind).unwrap_or(KINDS.len());
            kinds.entry((kind, v.run.kind.as_str(), v.run.answer.as_str())).or_insert_with(Tally::default).add(v);
            models.entry(v.model().unwrap_or(&v.run.tier)).or_insert_with(Tally::default).add(v);
        }
        let next = |kind: &str, answer: &str| {
            let alike = runs.iter().filter(|v| v.run.kind == kind && v.run.answer == answer);
            (TIERS[route::tier(answer, alike.filter_map(RunView::outcome))], TIERS[route::tier(answer, [])])
        };
        let kinds = kinds.into_iter().map(|((_, kind, answer), tally)| Kind {
            kind: kind.into(),
            answer: answer.into(),
            tally,
            next: (answer != "warm").then(|| next(kind, answer)),
        });
        let kinds = kinds.collect();
        let mut models: Vec<(String, Tally)> = models.into_iter().map(|(m, t)| (m.to_string(), t)).collect();
        models.sort_by_key(|(_, t)| std::cmp::Reverse(t.runs));
        Ok(Stats { periods, time, full: (self.due_minutes()? * 60).max(60), kinds, models })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_starts_on_its_first_day() {
        let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let of = |every: Every, back| every.first(day(3, 31), back);
        assert_eq!([of(Every::Day, 0), of(Every::Day, 31)], [day(3, 31), day(2, 28)]);
        assert_eq!([of(Every::Week, 0), of(Every::Week, 1)], [day(3, 30), day(3, 23)]);
        assert_eq!([of(Every::Month, 0), of(Every::Month, 1)], [day(3, 1), day(2, 1)]);
        assert_eq!(Every::Month.first(day(1, 5), 1), NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());
    }
}
