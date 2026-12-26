//! What counts: one process for each tmux server, in the background, whether the sidebar is
//! wide or thin (r-thin). It sees which window is looked at, when something is typed and
//! whether the person is there, for `Service::turn` to bring the clock and the breaks to what
//! they should be, and does whatever else is done once for all panes.

use super::away::Watch;
use super::tmux::{self, Client, Snapshot};
use super::{notice, nudged, view};
use crate::place;
use crate::running::{self, Place};
use crate::sync::lock::{self, Lock};
use crate::sync::Live;
use crate::{notify, paths, programs, update, Svc};
use anyhow::Result;
use dwa_core::model::{Agent, AgentState, Home};
use dwa_core::service::{keys, Looks, Report};
use dwa_core::time::Ts;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Set for the process that outlives tmux.
const APART: &str = "DWA_TRACK_APART";
const TICK: Duration = Duration::from_secs(1);
const NOTICE: Duration = Duration::from_millis(50);
/// What a folder belongs to is asked again after this long.
pub const AGAIN: Duration = Duration::from_secs(60);

struct Tracker {
    svc: Svc,
    machine: String,
    away: Watch,
    sync: Option<Live>,
    /// The break whose screen was opened, and the clients it was opened on.
    splash: (Option<String>, Vec<String>),
    /// When a release was last looked for, or found not to be due.
    looked: Option<Instant>,
    /// The repository used last in each window.
    used: HashMap<String, Home>,
    /// Where the folders of the windows belong, as git told.
    places: HashMap<String, Home>,
    /// When they were last asked for anew: a folder may become a repository, or move to another.
    placed: Instant,
    keys: Keys,
    /// The agents in the panes of this server, which end with it.
    marks: Vec<String>,
    /// Whether dwa was on here at the last turn.
    on: bool,
}

/// When something was last typed. tmux takes that a terminal gains or loses the focus for
/// something done there too, which is no key (r-break-end).
#[derive(Default)]
struct Keys(HashMap<String, (Ts, bool, Ts)>);

impl Keys {
    fn typed(&mut self, clients: &[Client]) -> Ts {
        self.0.retain(|name, _| clients.iter().any(|c| c.name == *name));
        for c in clients {
            let (active, focused, typed) = self.0.entry(c.name.clone()).or_insert((c.active, c.focused, c.active));
            if c.active != *active && c.focused == *focused {
                *typed = c.active;
            }
            (*active, *focused) = (c.active, c.focused);
        }
        self.0.values().map(|k| k.2).max().unwrap_or(0)
    }
}

/// Which pane of a window has the time (r-focus): the one used last, the first of `panes`, but where
/// that is in no repository, one in the repository `used` last there, or in any.
fn counted<T>(panes: &[(Home, T)], used: Option<&Home>) -> usize {
    if panes[0].0.repository().is_some() {
        return 0;
    }
    let of = |home: &Home| panes.iter().position(|p| p.0 == *home);
    used.and_then(of).or_else(|| panes.iter().position(|p| p.0.repository().is_some())).unwrap_or(0)
}

/// Whether the tmux server `me` has the clock of this machine: that of the servers in which
/// something was done last, at `active`; None when no terminal shows it. `file` says which has
/// it, and since when; `alive`, whether that one still counts.
fn has_clock(file: &Path, me: &str, active: Option<Ts>, alive: impl Fn(&str) -> bool) -> bool {
    let said = std::fs::read_to_string(file).unwrap_or_default();
    let holder = said.trim_end().split_once(' ').and_then(|(at, who)| Some((at.parse::<Ts>().ok()?, who)));
    if let Some((at, who)) = holder.filter(|h| h.1 != me) {
        if active.is_none_or(|a| a <= at) && alive(who) {
            return false;
        }
    }
    match active {
        Some(a) if holder != Some((a, me)) => drop(std::fs::write(file, format!("{a} {me}"))),
        None if holder.is_some() => drop(std::fs::remove_file(file)),
        _ => {}
    }
    true
}

/// Starts it, when none runs for this tmux server.
pub fn tend() {
    if !tmux::off() && lock().is_some() {
        let _ = tmux::have_run("track");
    }
}

fn lock() -> Option<Lock> {
    lock::try_exclusive(&tmux::dir().ok()?.join(tmux::lead_file()))
}

/// Runs until the tmux server ends, or another one of these does already.
pub fn run() {
    // tmux ends what it runs when it ends; this one still has to stop the clock then.
    if std::env::var_os(APART).is_none() {
        std::env::set_var(APART, "1");
        let _ = crate::sync::spawn_detached(&["sidebar", "track"]);
        return;
    }
    // Who only looked whether it is free may have it for a moment.
    let Some(held) = (0..10).find_map(|_| lock().or_else(|| { std::thread::sleep(NOTICE); None })) else { return };
    let (renewed, server) = (tmux::renewed(), tmux::server());
    let mut gone = 0;
    let mut tracker = None;
    // Whether another tmux server is in the place of this one.
    let mut another = false;
    while gone < 3 && !another {
        if tmux::renewed() != renewed {
            drop((held, tracker));
            // By the program that is now in the place of this one.
            let _ = tmux::have_run("track");
            return;
        }
        let nudge = nudged();
        match tmux::snapshot() {
            Ok(s) if !server.is_empty() && s.server != server => another = true,
            Ok(s) => {
                gone = 0;
                if tracker.is_none() {
                    tracker = Tracker::open().ok();
                }
                if let Some(t) = &mut tracker {
                    // Whatever failed, the next turn begins with the state as it is.
                    if (if tmux::off() { t.rest(&s) } else { t.turn(s) }).is_err() {
                        tracker = None;
                    }
                }
            }
            Err(_) => gone += 1,
        }
        if gone == 3 && tmux::server_lives() {
            // It is tmux that does not answer: a new one of these tries again.
            drop((held, tracker));
            let _ = crate::sync::spawn_detached(&["sidebar", "track"]);
            return;
        }
        let start = Instant::now();
        while !another && gone < 3 && start.elapsed() < TICK && nudged() == nudge {
            std::thread::sleep(NOTICE);
        }
    }
    // r-leave: the tmux server ended.
    if let Some(mut t) = tracker.or_else(|| Tracker::open().ok()) {
        let _ = t.close_all();
        let _ = t.stop();
        // The next tmux need not wait for the network.
        drop(held);
        if another && tmux::started().unwrap_or(false) {
            // Run by that server, which this one does not belong to.
            let _ = tmux::have_run("track");
        }
        if let Some(sync) = t.sync.take().or_else(|| Live::start(&paths::location().ok()?)) {
            sync.finish();
        }
    }
}

/// The agents in the panes: those that end with them.
fn marks(s: &Snapshot) -> Vec<String> {
    s.panes.iter().filter(|p| !p.mark.is_empty()).map(|p| if p.parked.is_empty() { &p.mark } else { &p.parked }.clone()).collect()
}

impl Tracker {
    fn open() -> Result<Tracker> {
        Ok(Tracker { svc: programs::open()?, machine: crate::sync::machine(), away: Watch::default(), sync: None, splash: (None, Vec::new()), looked: None, places: HashMap::new(), used: HashMap::new(), placed: Instant::now(), keys: Keys::default(), marks: Vec::new(), on: false })
    }

    fn turn(&mut self, mut s: Snapshot) -> Result<()> {
        // Over ssh it shows and does not count: the machine the person sits at does.
        s.clients.retain(|c| !c.ssh);
        programs::close_ended(&self.svc, true)?;
        self.marks = marks(&s);
        self.on = true;
        let looks = self.looks(&s)?;
        let rested = self.svc.status()?.rest.is_some();
        let alive = |server: &str| tmux::dir().is_ok_and(|d| lock::try_exclusive(&d.join(server)).is_none());
        let active = s.clients.iter().map(|c| c.active).max();
        let changed = has_clock(&tmux::dir()?.join("clock"), &tmux::lead_file(), active, alive) && self.svc.turn(&self.machine, looks.as_ref())?;
        let rest = self.svc.status()?.rest;
        let here = looks.as_ref().is_some_and(|l| matches!(l.presence, dwa_core::service::Presence::Here));
        if here && !rested && rest.as_ref().is_some_and(|r| !r.overdue()) {
            notify::alert("Time for a break", "A circle is full");
        }
        self.screen(rest.map(|r| r.id), &s.clients)?;
        if changed {
            tmux::nudge();
        }
        if s.shown && self.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.looked = Some(Instant::now());
            update::look(update::Why::Day);
        }
        if self.sync.is_none() {
            self.sync = Live::start(&paths::location()?);
        }
        if let Some(said) = self.sync.as_ref().and_then(Live::said) {
            notice::add(&said);
        }
        self.icons(&s)
    }

    /// The agents ended with the panes they were in, whether they could still say so or not.
    fn close_all(&self) -> Result<()> {
        for id in &self.marks {
            if let Some(a) = self.svc.agent(id)?.filter(|a| a.state != AgentState::Closed) {
                self.close(&a)?;
            }
        }
        self.close_finished(&[])
    }

    fn close(&self, a: &Agent) -> Result<()> {
        self.svc.report(Report { agent: &a.id, kind: &a.kind, state: AgentState::Closed, open: None })?;
        Ok(())
    }

    /// Those of Claude Code that are done, in the background or without a program any more, and
    /// not `shown` in a pane: nothing else says that they end, and other machines would list them
    /// for ever (r-leave). The next prompt opens one again.
    fn close_finished(&self, shown: &[&str]) -> Result<()> {
        for a in self.svc.status()?.agents {
            let finished = a.state == AgentState::Done && a.kind == keys::CLAUDE && a.machine == self.machine;
            if finished && !shown.contains(&a.id.as_str()) && matches!(running::find(&a.id), None | Some(Place::Background(_))) {
                self.close(&a)?;
            }
        }
        Ok(())
    }

    /// While dwa is off here nothing counts (r-quit), but the agents still end with tmux.
    fn rest(&mut self, s: &Snapshot) -> Result<()> {
        self.marks = marks(s);
        (self.away, self.keys) = (Watch::default(), Keys::default());
        if std::mem::take(&mut self.on) {
            let shown: Vec<&str> = s.panes.iter().flat_map(|p| [p.mark.as_str(), p.parked.as_str()]).filter(|id| !id.is_empty()).collect();
            self.close_finished(&shown)?;
        }
        if let Some(sync) = self.sync.take() {
            self.stop()?;
            std::thread::spawn(move || sync.finish());
        } else if self.svc.status()?.running.is_some_and(|r| r.machine == self.machine) {
            self.stop()?;
        }
        Ok(())
    }

    /// Stops the clock, unless another tmux server has it.
    fn stop(&mut self) -> Result<()> {
        let alive = |server: &str| tmux::dir().is_ok_and(|d| lock::try_exclusive(&d.join(server)).is_none());
        if has_clock(&tmux::dir()?.join("clock"), &tmux::lead_file(), None, alive) {
            self.svc.turn(&self.machine, None)?;
        }
        Ok(())
    }

    /// The pane used last, in whichever terminal something was done last (r-focus): what its
    /// agent works on, or without one the folder it is in.
    fn looks(&mut self, s: &Snapshot) -> Result<Option<Looks>> {
        let typed = self.keys.typed(&s.clients);
        let Some(client) = s.clients.iter().max_by_key(|c| c.active) else {
            // Until a terminal shows it again nobody looks: that gap is no sleep.
            self.away = Watch::default();
            return Ok(None);
        };
        let mut panes: Vec<_> = s.panes.iter().filter(|p| p.window == client.window && !p.sidebar).collect();
        panes.sort_by_key(|p| (!p.active, !p.last));
        let Some(main) = panes.first() else { return Ok(None) };
        if self.placed.elapsed() >= AGAIN {
            (self.placed, self.places) = (Instant::now(), HashMap::new());
        }
        let mut has = Vec::new();
        for p in &panes {
            let agent = if p.mark.is_empty() { None } else { self.svc.agent(&p.mark)?.filter(|a| a.state != AgentState::Closed) };
            let home = match &agent {
                Some(a) => a.home(),
                None => self.places.entry(p.folder.clone()).or_insert_with(|| place::home(&p.folder)).clone(),
            };
            has.push((home, agent));
        }
        let (home, agent) = has.swap_remove(counted(&has, self.used.get(&main.window)));
        if home.repository().is_some() {
            self.used.insert(main.window.clone(), home.clone());
        }
        let (presence, used) = self.away.look(self.svc.now(), typed, self.svc.away_after()?);
        Ok(Some(Looks { home, agent: agent.map(|a| a.id), typed, used, presence }))
    }

    /// Opens the screen of a break, once on each terminal.
    fn screen(&mut self, rest: Option<String>, clients: &[Client]) -> Result<()> {
        if rest != self.splash.0 {
            self.splash = (rest, Vec::new());
        }
        if self.splash.0.is_some() {
            for client in clients.iter().map(|c| c.name.clone()) {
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
    use dwa_core::model::Stretch;
    use dwa_core::service::Service;
    use dwa_core::store::Store;
    use dwa_core::time::FixedClock;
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
                let presence = self.away.judge(now, Signs { idle: now - self.input, ..Default::default() }, 300);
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
        d.until(50, "notes", 't');
        assert!(d.rests(), "a circle was full 5 minutes ago");
        d.until(165, "notes", 'o');
        assert!(d.rests(), "a film");
        d.until(175, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 55));
        d.until(211, "notes", 't');
        assert!(d.rests(), "the next circle");
        d.svc.space("laptop").unwrap();
        assert!(!d.rests(), "Space does at once");
    }

    #[test]
    fn r_break_end_only_a_full_circle_gives_a_length() {
        let mut d = Day::new();
        let meant = |d: &Day| d.svc.status().unwrap().rest.map(|r| (r.meant / 60, r.overdue()));
        d.until(20, "notes", 't');
        d.typed = d.svc.now();
        d.svc.space("laptop").unwrap();
        assert_eq!(meant(&d), Some((0, true)));
        assert!(d.svc.extend(5).is_err());
        d.until(24, "notes", 'o');
        assert!(d.rests(), "neither the key that started it nor another app ends it");
        d.until(25, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 21));
        d.until(31, "notes", '-');
        assert_eq!(meant(&d), Some((0, true)), "away");
        d.until(60, "notes", 't');
        assert_eq!(meant(&d), Some((10, false)), "a full circle");
        d.svc.extend(5).unwrap();
        assert_eq!(meant(&d), Some((15, false)));
    }

    #[test]
    fn r_focus_a_folder_leaves_the_time_to_the_repository_used_last() {
        let (etc, web, notes) = (Home::Folder("/etc".into()), Home::Repository("shop-web".into()), Home::Repository("notes".into()));
        let panes = |all: &[&Home]| all.iter().map(|h| ((*h).clone(), ())).collect::<Vec<_>>();
        let three = panes(&[&etc, &notes, &web]);
        assert_eq!(counted(&three, Some(&web)), 2);
        assert_eq!(counted(&three, None), 1);
        assert_eq!(counted(&panes(&[&web, &notes]), Some(&notes)), 0, "a repository in use has it");
        assert_eq!(counted(&panes(&[&etc]), Some(&web)), 0, "no other pane is in one");
    }

    #[test]
    fn r_away_the_first_five_minutes_count_and_a_break_starts() {
        let mut d = Day::new();
        d.until(30, "notes", 't');
        d.until(34, "notes", '-');
        assert!(!d.rests());
        d.until(150, "notes", '-');
        assert_eq!((d.rests(), d.minutes(None), d.svc.status().unwrap().count()), (true, 35, 0));
        d.until(151, "notes", 'o');
        assert!(d.rests(), "another app does not end it");
        d.until(160, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 44));
    }

    #[test]
    fn r_away_sleep_starts_a_break_at_once() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.clock.advance(300);
        d.until(17, "notes", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 12), "the sleep was a break, which the first key ended");
    }

    #[test]
    fn r_away_a_key_just_before_sleep_does_not_end_the_break() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        let looks = |typed, presence| Looks { home: repo("notes"), agent: None, typed, used: typed, presence };
        let slept = d.svc.now();
        d.clock.advance(600);
        d.svc.turn("laptop", Some(&looks(slept + 2, dwa_core::service::Presence::Slept(slept)))).unwrap();
        d.clock.advance(5);
        d.svc.turn("laptop", Some(&looks(slept + 2, dwa_core::service::Presence::Here))).unwrap();
        assert!(d.rests());
        d.svc.turn("laptop", Some(&looks(d.svc.now(), dwa_core::service::Presence::Here))).unwrap();
        assert_eq!((d.rests(), d.minutes(None)), (false, 10));
    }

    #[test]
    fn r_break_end_a_second_key_starts_no_new_one() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.svc.space("laptop").unwrap();
        let id = d.svc.status().unwrap().rest.unwrap().id;
        d.clock.advance(60);
        for _ in 0..2 {
            d.svc.end_break(&id).unwrap();
            assert!(!d.rests());
        }
    }

    #[test]
    fn r_away_who_goes_on_at_another_machine_has_no_break() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        let input = d.input;
        d.machine = "desktop";
        d.until(20, "shop-api", 't');
        d.machine = "laptop";
        d.input = input;
        d.until(21, "notes", '-');
        assert!(!d.rests());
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
    fn r_one_clock_a_machine_in_use_all_along_takes_it_back() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        let (typed, input) = (d.typed, d.input);
        d.machine = "desktop";
        d.until(11, "shop-api", 't');
        d.machine = "laptop";
        (d.typed, d.input) = (typed, input);
        d.until(40, "notes", 't');
        assert_eq!((d.minutes(Some("notes")), d.minutes(Some("shop-api"))), (39, 1));
    }

    #[test]
    fn of_two_tmux_servers_the_one_used_last_has_the_clock() {
        let f = std::env::temp_dir().join(format!("dwa-clock-{}", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let has = |me: &str, active: Option<Ts>| has_clock(&f, me, active, |_| true);
        assert!(has("a", Some(100)));
        assert!(!has("b", None) && !has("b", Some(90)) && !has("b", Some(100)));
        assert!(has("a", Some(105)) && has("b", Some(110)) && !has("a", Some(105)));
        assert!(has("b", None), "no terminal shows it any more");
        assert!(has("a", Some(105)));
        assert!(has_clock(&f, "b", Some(90), |_| false), "the other ended");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn r_break_end_another_window_of_the_desktop_is_no_key() {
        let mut k = Keys::default();
        let mut at = |active, focused| k.typed(&[Client { window: "@1".into(), name: "/dev/ttys1".into(), active, focused, ssh: false }]);
        assert_eq!((at(10, true), at(20, true)), (10, 20));
        assert_eq!((at(30, false), at(30, false), at(40, true)), (20, 20, 20), "away to the browser, and back");
        assert_eq!(at(41, true), 41);
    }

    #[test]
    fn r_leave_without_tmux_nothing_counts() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.svc.turn("laptop", None).unwrap();
        d.clock.advance(30 * 60);
        assert_eq!(d.minutes(None), 10);
    }

    #[test]
    fn r_leave_a_film_with_tmux_open_fills_no_circle() {
        let mut d = Day::new();
        d.until(30, "notes", 't');
        d.until(150, "notes", '-');
        assert_eq!((d.rests(), d.minutes(None)), (true, 35));
        d.until(151, "notes", 't');
        assert_eq!((d.rests(), d.svc.status().unwrap().count()), (false, 0));
    }

    #[test]
    fn r_break_end_it_does_not_outlast_its_day() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.until(17, "notes", '-');
        assert!(d.rests());
        d.clock.advance(24 * 3600);
        d.start += 24 * 3600;
        assert!(!d.rests());
        d.until(27, "notes", 't');
        assert_eq!(d.minutes(None), 10);
    }

    #[test]
    fn r_one_clock_a_break_holds_on_every_machine() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        d.svc.space("laptop").unwrap();
        d.machine = "desktop";
        d.until(15, "shop-api", 'o');
        assert_eq!((d.rests(), d.minutes(None)), (true, 10));
        d.until(20, "shop-api", 't');
        assert_eq!((d.rests(), d.minutes(None)), (false, 15));
    }

    #[test]
    fn r_one_clock_who_closes_the_machine_they_left_stops_nothing_at_the_other() {
        let mut d = Day::new();
        d.until(10, "notes", 't');
        // The laptop knows nothing of the desktop yet, and its lid is closed after a minute there.
        d.clock.advance(60);
        let looks = Looks { home: repo("notes"), agent: None, typed: d.typed, used: d.input, presence: dwa_core::service::Presence::Away(d.svc.now()) };
        d.svc.turn("laptop", Some(&looks)).unwrap();
        let rest = d.svc.status().unwrap().rest.unwrap();
        // The stretch of the desktop, as the sync brings it.
        d.svc.store().put_stretch(&Stretch { id: "desk".into(), machine: "desktop".into(), home: repo("shop-api"), agent: None, started_at: d.start + 600, ended_at: None, seen_at: d.start + 600 }).unwrap();
        assert!(rest.id.starts_with("away-"));
        d.machine = "desktop";
        d.until(30, "shop-api", 't');
        assert_eq!((d.rests(), d.minutes(Some("shop-api")), d.minutes(None)), (false, 20, 30));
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
