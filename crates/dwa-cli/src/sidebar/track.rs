//! What counts: one process for each tmux server, in the background, whether the sidebar is
//! shown or hidden (model/model.medl, r-focus to r-hidden). It sees which window is looked at
//! and when something is typed, gives the time to the place of that window, starts and ends the
//! breaks, and does whatever else is done once for all panes.

use super::away::{Told, Watch};
use super::tmux::{self, Snapshot};
use super::{belongs, nudged, notice, view};
use crate::place::Place;
use crate::sync::lock::{self, Lock};
use crate::sync::Live;
use crate::{notify, paths, programs, update, Svc};
use anyhow::Result;
use dwa_core::model::{AgentState, Id};
use dwa_core::time::Ts;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(1);
const NOTICE: Duration = Duration::from_millis(50);

/// What the person looks at in tmux, and when they last did something there.
#[derive(Clone, Copy, Debug)]
pub struct Looks {
    pub session: Id,
    pub typed: Ts,
}

/// Brings the clock to what it should be. Whether anything changed.
pub fn count(svc: &Svc, looks: Option<Looks>, told: Option<Told>) -> dwa_core::Result<bool> {
    let st = svc.status()?;
    let running = st.focus.as_ref().and_then(|f| f.running.as_ref());
    // Without tmux nothing counts.
    let Some(looks) = looks else {
        return Ok(running.is_some_and(|r| r.paused.is_none()) && svc.away(svc.now())?);
    };
    let mut changed = false;
    if let Some(r) = running {
        changed |= match (told, r.paused.is_some()) {
            (Some(Told::Away(since)), false) => svc.away(since)?,
            (Some(Told::Slept(since)), false) => svc.away(since)? && svc.resume().is_ok(),
            (Some(Told::Here | Told::Slept(_)), true) => svc.resume().is_ok(),
            _ => false,
        };
        if st.break_due {
            // A full circle starts a break.
            svc.stop_unit(false)?;
            changed = true;
        }
    }
    let focus = st.focus.as_ref().map(|f| f.session.id);
    let begins = running.is_none()
        && match st.brk {
            Some(b) => b.over && looks.typed >= svc.now() - b.over_for,
            None => looks.typed >= svc.today()?.start,
        };
    if focus != Some(looks.session) && (focus.is_some() || begins) {
        svc.focus_on(looks.session)?;
        changed = true;
    }
    if begins && svc.focus()?.is_some_and(|f| f.running.is_none()) {
        svc.start_unit()?;
        changed = true;
    }
    Ok(changed)
}

struct Tracker {
    svc: Svc,
    away: Watch,
    sync: Option<Live>,
    /// The break whose screen was opened, and the clients it was opened on.
    splash: (Option<Id>, Vec<String>),
    /// When a release was last looked for, or found not to be due.
    looked: Option<Instant>,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Place>,
}

/// Starts it, when none runs for this tmux server.
pub fn tend() {
    if lock().is_some() {
        let _ = tmux::have_run("track");
    }
}

fn lock() -> Option<Lock> {
    lock::try_exclusive(&tmux::dir().ok()?.join(tmux::lead_file()))
}

/// Runs until the tmux server ends, or another one of these does already.
pub fn run() {
    // Who only looked whether it is free may have it for a moment.
    let Some(held) = (0..10).find_map(|_| lock().or_else(|| { std::thread::sleep(NOTICE); None })) else { return };
    let renewed = tmux::renewed();
    let mut gone = 0;
    let mut tracker = None;
    while gone < 3 {
        if tmux::renewed() != renewed {
            drop((held, tracker));
            // By the program that is now in the place of this one.
            let _ = tmux::have_run("track");
            return;
        }
        let nudge = nudged();
        match tmux::snapshot() {
            Ok(s) => {
                gone = 0;
                if tracker.is_none() {
                    tracker = Tracker::open().ok();
                }
                if let Some(t) = &mut tracker {
                    // Whatever failed, the next turn begins with the state as it is.
                    if t.turn(s).is_err() {
                        tracker = None;
                    }
                }
            }
            Err(_) => gone += 1,
        }
        let start = Instant::now();
        while start.elapsed() < TICK && nudged() == nudge {
            std::thread::sleep(NOTICE);
        }
    }
}

impl Tracker {
    fn open() -> Result<Tracker> {
        Ok(Tracker { svc: programs::open()?, away: Watch::default(), sync: None, splash: (None, Vec::new()), looked: None, places: HashMap::new() })
    }

    fn turn(&mut self, s: Snapshot) -> Result<()> {
        programs::close_ended(&self.svc, true)?;
        let looks = self.looks(&s)?;
        let st = self.svc.status()?;
        let paused = st.focus.as_ref().and_then(|f| f.running.as_ref()).map(|r| r.paused.is_some());
        let told = looks.and_then(|l| self.away.look(self.svc.now(), l.typed, paused == Some(true)));
        self.svc.look_away();
        let changed = count(&self.svc, looks, told);
        self.svc.look_away();
        let after = self.svc.status()?;
        self.svc.look_away();
        if paused.is_some() && st.break_due && after.brk.is_some() {
            notify::alert("Time for a break", "A circle is full");
        }
        self.screen(after.brk.map(|b| b.after.id))?;
        if changed? {
            tmux::nudge();
        }
        // @setup/update-auto
        if s.shown && self.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.looked = Some(Instant::now());
            update::look(update::Why::Day);
        }
        // @sidebar/sidebar-syncs
        if !s.attached() {
            self.sync = None;
        } else if self.sync.is_none() {
            self.sync = Live::start(&paths::location()?);
        }
        if let Some(said) = self.sync.as_ref().and_then(Live::said) {
            notice::add(&said);
        }
        self.icons(&s)
    }

    /// The window looked at last, in whichever terminal something was typed last: the session of
    /// its agent, or without one that of its place.
    fn looks(&mut self, s: &Snapshot) -> Result<Option<Looks>> {
        let Some(client) = s.clients.iter().max_by_key(|c| c.typed) else { return Ok(None) };
        let mut panes: Vec<_> = s.panes.iter().filter(|p| p.window == client.window && !p.sidebar).collect();
        panes.sort_by_key(|p| (!p.active, !p.last));
        let Some(main) = panes.first() else { return Ok(None) };
        let place = self.places.entry(main.folder.clone()).or_insert_with(|| belongs(&main.folder)).clone();
        // That of the place is there before it is needed: the clock goes on when the agent closes.
        let plain = self.svc.place_session(place.project, place.folder, place.branch)?;
        let mut session = plain.id;
        for p in panes.iter().rev().filter(|p| !p.mark.is_empty()) {
            if let Some(of) = self.svc.session_of(&p.mark)?.filter(|s| s.is_active()) {
                session = of.id;
            }
        }
        Ok(Some(Looks { session, typed: client.typed }))
    }

    /// Opens the screen of a break, once on each terminal.
    fn screen(&mut self, brk: Option<Id>) -> Result<()> {
        if brk != self.splash.0 {
            self.splash = (brk, Vec::new());
        }
        if brk.is_some() {
            for client in tmux::clients()? {
                if !self.splash.1.contains(&client) {
                    tmux::splash(&client)?;
                    self.splash.1.push(client);
                }
            }
        }
        Ok(())
    }

    /// @sidebar/window-icon
    fn icons(&self, s: &Snapshot) -> Result<()> {
        for p in s.panes.iter().filter(|p| !p.sidebar) {
            let hidden = !s.shown || p.mark.is_empty();
            let state: Option<AgentState> = if hidden { None } else { self.svc.agent(&p.mark)?.map(|a| a.state) };
            let icon = state.map(|s| format!("{} ", view::state_icon(Some(s)))).unwrap_or_default();
            if icon != p.icon {
                tmux::set_icon(&p.id, &icon);
            }
        }
        self.svc.look_away();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::Service;
    use dwa_core::time::FixedClock;
    use dwa_store::SqliteStore;
    use std::sync::Arc;

    /// A day from 9:00 on, by the minute.
    struct Day {
        svc: Svc,
        clock: Arc<FixedClock>,
        start: Ts,
        away: Watch,
        typed: Ts,
        input: Ts,
    }

    impl Day {
        fn new() -> Day {
            let clock = Arc::new(FixedClock::parse("2026-12-03T09:00:00Z").unwrap());
            let svc: Svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
            let start = svc.now();
            Day { svc, clock, start, away: Watch::default(), typed: 0, input: 0 }
        }

        fn place(&self, name: &str) -> Id {
            self.svc.place_session(Some(name.into()), None, None).unwrap().id
        }

        /// Until minute `to` the window of `name` is looked at, with a key in tmux (`t`), input
        /// in another app (`o`) or none (`-`) all along.
        fn until(&mut self, to: i64, name: &str, does: char) {
            let session = self.place(name);
            while self.svc.now() < self.start + to * 60 {
                self.clock.advance(5);
                let now = self.svc.now();
                match does {
                    't' => (self.typed, self.input) = (now, now),
                    'o' => self.input = now,
                    _ => {}
                }
                let signs = super::super::away::Signs { idle: now - self.input, ..Default::default() };
                let told = self.away.judge(now, signs);
                count(&self.svc, Some(Looks { session, typed: self.typed }), Some(told)).unwrap();
            }
        }

        /// The minutes of focus so far: of the day, or of a place.
        fn minutes(&self, name: Option<&str>) -> i64 {
            let focused = self.svc.status().unwrap().focused;
            let of = name.map(|n| self.place(n));
            let secs: i64 = focused.iter().filter(|(id, _)| of.is_none_or(|of| of == **id)).map(|(_, s)| s).sum();
            (secs + 20) / 60
        }

        fn rests(&self) -> bool {
            self.svc.status().unwrap().brk.is_some()
        }
    }

    #[test]
    fn r_focus_the_window_looked_at_last_has_the_time() {
        let mut d = Day::new();
        d.until(5, "notes", 't');
        d.until(20, "notes", 'o');
        assert_eq!((d.minutes(Some("notes")), d.minutes(Some("shop-api"))), (20, 0));
    }

    #[test]
    fn r_start_and_r_hidden_the_first_thing_done_in_tmux_starts_the_clock() {
        let mut d = Day::new();
        d.typed = d.start - 9 * 3600;
        d.until(10, "notes", 'o');
        assert_eq!(d.minutes(None), 0, "typed yesterday only");
        d.until(40, "notes", 't');
        assert_eq!(d.minutes(None), 30);
    }

    #[test]
    fn r_circle_the_time_adds_up_and_a_full_one_starts_a_break() {
        let mut d = Day::new();
        d.until(30, "shop-api", 't');
        d.until(44, "shop-web", 't');
        assert!(!d.rests());
        d.until(46, "shop-web", 't');
        assert!(d.rests());
        assert_eq!((d.minutes(Some("shop-api")), d.minutes(Some("shop-web"))), (30, 15));
    }

    #[test]
    fn r_break_the_clock_goes_on_where_it_stood() {
        let mut d = Day::new();
        d.until(40, "notes", 't');
        d.svc.stop_unit(false).unwrap();
        d.until(100, "notes", '-');
        assert!(d.rests());
        d.until(104, "notes", 't');
        assert!(!d.rests());
        d.until(106, "notes", 't');
        assert!(d.rests());
        assert_eq!(d.minutes(None), 45);
    }

    #[test]
    fn r_break_end_only_a_key_in_tmux_ends_an_overdue_one() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.svc.stop_unit(false).unwrap();
        d.until(15, "notes", 't');
        assert!(d.rests(), "not overdue yet");
        d.until(120, "notes", 'o');
        assert!(d.rests(), "a film");
        d.until(130, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 20));
    }

    #[test]
    fn r_away_the_first_five_minutes_count() {
        let mut d = Day::new();
        d.until(20, "notes", 't');
        d.until(24, "notes", '-');
        d.input = d.svc.now();
        d.until(54, "notes", '-');
        assert_eq!(d.minutes(None), 29);
        d.until(55, "notes", 'o');
        assert_eq!(d.minutes(None), 30, "any input starts it again");
    }

    #[test]
    fn r_target_a_full_day_goes_on() {
        let mut d = Day::new();
        d.svc.set_target("1", true).unwrap();
        d.until(45, "notes", 't');
        d.until(60, "notes", 't');
        d.until(130, "notes", 't');
        assert!(d.minutes(None) >= 90, "{}", d.minutes(None));
        assert_eq!(d.svc.status().unwrap().day.target, 1);
    }

    #[test]
    fn without_tmux_nothing_counts() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        count(&d.svc, None, None).unwrap();
        d.clock.advance(30 * 60);
        assert_eq!(d.minutes(None), 10);
    }
}
