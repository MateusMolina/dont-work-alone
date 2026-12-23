//! What counts: one process for each tmux server, in the background, whether the sidebar is
//! shown or hidden (r-hidden). It sees which window is looked at, when something is typed and
//! whether the person is there, for `Service::turn` to bring the clock and the breaks to what
//! they should be, and does whatever else is done once for all panes.

use super::away::Watch;
use super::tmux::{self, Snapshot};
use super::{notice, nudged, view};
use crate::place;
use crate::sync::lock::{self, Lock};
use crate::sync::Live;
use crate::{notify, paths, programs, update, Svc};
use anyhow::Result;
use dwa_core::model::{AgentState, Home};
use dwa_core::service::Looks;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(1);
const NOTICE: Duration = Duration::from_millis(50);

struct Tracker {
    svc: Svc,
    machine: String,
    away: Watch,
    sync: Option<Live>,
    /// The break whose screen was opened, and the clients it was opened on.
    splash: (Option<String>, Vec<String>),
    /// When a release was last looked for, or found not to be due.
    looked: Option<Instant>,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Home>,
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
        Ok(Tracker { svc: programs::open()?, machine: crate::sync::machine(), away: Watch::default(), sync: None, splash: (None, Vec::new()), looked: None, places: HashMap::new() })
    }

    fn turn(&mut self, s: Snapshot) -> Result<()> {
        programs::close_ended(&self.svc, true)?;
        let looks = self.looks(&s)?;
        let rested = self.svc.status()?.rest.is_some();
        let changed = self.svc.turn(&self.machine, looks.as_ref())?;
        let rest = self.svc.status()?.rest;
        if !rested && rest.as_ref().is_some_and(|r| !r.overdue()) {
            notify::alert("Time for a break", "A circle is full");
        }
        self.screen(rest.map(|r| r.id))?;
        if changed {
            tmux::nudge();
        }
        if s.shown && self.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.looked = Some(Instant::now());
            update::look(update::Why::Day);
        }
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

    /// The window looked at last, in whichever terminal something was done last (r-focus): what
    /// its agent works on, or without one the place it is in.
    fn looks(&mut self, s: &Snapshot) -> Result<Option<Looks>> {
        let Some(client) = s.clients.iter().max_by_key(|c| c.typed) else { return Ok(None) };
        let mut panes: Vec<_> = s.panes.iter().filter(|p| p.window == client.window && !p.sidebar).collect();
        panes.sort_by_key(|p| (!p.active, !p.last));
        let Some(main) = panes.first() else { return Ok(None) };
        let mut agent = None;
        for p in panes.iter().filter(|p| !p.mark.is_empty()) {
            if agent.is_none() {
                agent = self.svc.agent(&p.mark)?.filter(|a| a.state != AgentState::Closed);
            }
        }
        let home = match &agent {
            Some(a) => a.home(),
            None => self.places.entry(main.folder.clone()).or_insert_with(|| place::home(&main.folder)).clone(),
        };
        let (presence, used) = self.away.look(self.svc.now(), client.typed);
        Ok(Some(Looks { home, agent: agent.map(|a| a.id), typed: client.typed, used, presence }))
    }

    /// Opens the screen of a break, once on each terminal.
    fn screen(&mut self, rest: Option<String>) -> Result<()> {
        if rest != self.splash.0 {
            self.splash = (rest, Vec::new());
        }
        if self.splash.0.is_some() {
            for client in tmux::clients()? {
                if !self.splash.1.contains(&client) {
                    tmux::splash(&client)?;
                    self.splash.1.push(client);
                }
            }
        }
        Ok(())
    }

    /// The names of the windows show what their agents do.
    fn icons(&self, s: &Snapshot) -> Result<()> {
        for p in s.panes.iter().filter(|p| !p.sidebar) {
            let hidden = !s.shown || p.mark.is_empty();
            let state: Option<AgentState> = if hidden { None } else { self.svc.agent(&p.mark)?.map(|a| a.state) };
            let icon = state.map(|s| format!("{} ", view::state_icon(s))).unwrap_or_default();
            if icon != p.icon {
                tmux::set_icon(&p.id, &icon);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::away::Signs;
    use super::*;
    use dwa_core::service::Service;
    use dwa_core::time::{FixedClock, Ts};
    use dwa_store::SqliteStore;
    use std::sync::Arc;

    fn repo(name: &str) -> Home {
        Home::Repository(name.into())
    }

    /// A day from 9:00 on, by the minute.
    struct Day {
        svc: Svc,
        clock: Arc<FixedClock>,
        start: Ts,
        away: Watch,
        typed: Ts,
        input: Ts,
        machine: &'static str,
    }

    impl Day {
        fn new() -> Day {
            let clock = Arc::new(FixedClock::parse("2026-12-03T09:00:00Z").unwrap());
            let svc: Svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
            let start = svc.now();
            Day { svc, clock, start, away: Watch::default(), typed: 0, input: 0, machine: "laptop" }
        }

        /// Until minute `to` the window of `name` is looked at, with a key in tmux (`t`), input
        /// in another app (`o`) or none (`-`) all along.
        fn until(&mut self, to: i64, name: &str, does: char) {
            while self.svc.now() < self.start + to * 60 {
                let now = self.svc.now();
                match does {
                    't' => (self.typed, self.input) = (now, now),
                    'o' => self.input = now,
                    _ => {}
                }
                let presence = self.away.judge(now, Signs { idle: now - self.input, ..Default::default() });
                let looks = Looks { home: repo(name), agent: None, typed: self.typed, used: self.input, presence };
                self.svc.turn(self.machine, Some(&looks)).unwrap();
                self.clock.advance(5);
            }
        }

        /// The minutes on the clock so far: of the day, or of a repository.
        fn minutes(&self, name: Option<&str>) -> i64 {
            let st = self.svc.status().unwrap();
            let secs = name.map_or_else(|| st.total(), |n| st.in_home(&repo(n)));
            (secs + 20) / 60
        }

        fn rests(&self) -> bool {
            self.svc.status().unwrap().rest.is_some()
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
    fn r_start_the_first_thing_done_in_tmux_starts_the_clock() {
        let mut d = Day::new();
        d.typed = d.start - 9 * 3600;
        d.until(10, "notes", 'o');
        assert_eq!(d.minutes(None), 0, "typed yesterday only");
        d.until(11, "notes", 't');
        d.until(30, "notes", 'o');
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
        assert_eq!(d.svc.status().unwrap().count(), 1);
    }

    #[test]
    fn r_break_the_clock_goes_on_where_it_stood() {
        let mut d = Day::new();
        d.until(40, "notes", 't');
        d.svc.space("laptop").unwrap();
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
        d.svc.space("laptop").unwrap();
        d.until(15, "notes", 't');
        assert!(d.rests(), "not overdue yet");
        d.until(120, "notes", 'o');
        assert!(d.rests(), "a film");
        d.until(130, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 20));
        d.svc.space("laptop").unwrap();
        d.until(131, "notes", 't');
        d.svc.space("laptop").unwrap();
        assert!(!d.rests(), "Space does at once");
        d.until(140, "notes", 't');
        assert_eq!(d.minutes(None), 29);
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
    fn asleep_nothing_counts() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.clock.advance(3600);
        d.until(75, "notes", 't');
        assert_eq!(d.minutes(None), 15);
    }

    #[test]
    fn r_one_clock_the_machine_used_last_has_it() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        // The desktop is used from here on, over the same state as a sync would give it.
        d.machine = "desktop";
        d.until(20, "shop-api", 't');
        d.machine = "laptop";
        d.input = d.start + 9 * 60;
        d.until(21, "notes", '-');
        let running = |d: &Day| d.svc.status().unwrap().running.map(|s| s.machine);
        assert_eq!(running(&d).as_deref(), Some("desktop"));
        d.until(30, "notes", 't');
        assert_eq!(running(&d).as_deref(), Some("laptop"));
        assert_eq!(d.minutes(None), 30, "each moment once");
        assert_eq!(d.minutes(Some("shop-api")), 11);
    }

    #[test]
    fn r_hidden_without_tmux_nothing_counts() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.svc.turn("laptop", None).unwrap();
        d.clock.advance(30 * 60);
        assert_eq!(d.minutes(None), 10);
    }

    #[test]
    fn r_target_a_full_day_goes_on() {
        let mut d = Day::new();
        d.svc.set_target("1", true).unwrap();
        d.until(130, "notes", 't');
        let st = d.svc.status().unwrap();
        assert!(st.reached() && st.count() == 2, "{}", st.count());
    }

    #[test]
    fn a_day_begins_with_no_time() {
        let mut d = Day::new();
        d.svc.set_setting("day-start", Some("10")).unwrap();
        d.start += 45 * 60; // from 9:45 on
        d.clock.advance(45 * 60);
        d.until(20, "notes", 't');
        assert_eq!(d.minutes(None), 5);
    }
}
