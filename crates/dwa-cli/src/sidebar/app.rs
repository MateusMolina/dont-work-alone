//! What one pane of the sidebar keeps, and its keys (@sidebar/keys): which tile is selected,
//! and what it asks. It knows nothing of tmux: what a key does there is for its caller.

use super::tmux::Snapshot;
use super::view::{self, Question, View};
use crate::{cmd, Svc};
use anyhow::Result;
use dwa_core::model::{AgentState, Id};
use dwa_core::service::{DayView, StatusView};
use dwa_core::time::Ts;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

/// What is left to do in tmux after a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    Go(Id),
    Leave,
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Target,
}

pub struct App {
    machine: String,
    status: Option<StatusView>,
    now: Ts,
    selected: Option<Id>,
    /// Whether the person is in this pane, and the agent session of its window.
    pub active: bool,
    beside: Option<String>,
    /// Where the selected tile was, for when it goes.
    at: usize,
    ask: Option<(Ask, String, String)>,
    /// What there is to say until the next key, and whether something failed.
    said: Option<(String, bool)>,
    help: bool,
    pub turn: usize,
    /// What did not come of a key here, until the next one.
    pub notice: Option<String>,
}

impl App {
    pub fn new(machine: String) -> App {
        App { machine, status: None, now: 0, selected: None, active: false, beside: None, at: 0, ask: None, said: None, help: false, turn: 0, notice: None }
    }

    pub fn status(&self) -> Option<&StatusView> {
        self.status.as_ref()
    }

    /// Reads the state again.
    pub fn read(&mut self, svc: &Svc) -> Result<()> {
        svc.look()?;
        let status = svc.status();
        self.now = svc.now();
        svc.look_away();
        let status = status?;
        let ids: Vec<Id> = view::tiles(&status).iter().map(|(s, _)| s.id).collect();
        self.at = match self.selected.and_then(|id| ids.iter().position(|i| *i == id)) {
            Some(at) => at,
            None => self.at.min(ids.len().saturating_sub(1)),
        };
        self.selected = ids.get(self.at).copied();
        self.status = Some(status);
        Ok(())
    }

    /// Takes note of where the person is. The selection begins at the session of the window.
    pub fn at(&mut self, active: bool, beside: Option<&str>) {
        self.beside = beside.map(str::to_string);
        if active && !self.active && self.ask.is_none() {
            self.selected = self.here().or_else(|| view::tiles(self.status.as_ref()?).first().map(|(s, _)| s.id));
            self.at = self.status.iter().flat_map(view::tiles).position(|(s, _)| Some(s.id) == self.selected).unwrap_or(0);
        }
        self.active = active;
    }

    /// The session of the window this pane is in.
    fn here(&self) -> Option<Id> {
        let beside = self.beside.as_deref()?;
        view::tiles(self.status.as_ref()?).iter().find(|(_, a)| a.is_some_and(|a| a.id == beside)).map(|(s, _)| s.id)
    }

    /// Whether a spinner turns.
    pub fn turns(&self) -> bool {
        let working = |st: &StatusView| view::tiles(st).iter().any(|(_, a)| a.is_some_and(|a| a.state == AgentState::Working));
        !self.help && self.status.as_ref().is_some_and(working)
    }

    pub fn say(&mut self, what: String, failed: bool) {
        self.said = Some((what, failed));
    }

    pub fn view<'a>(&'a self, s: &'a Snapshot) -> View<'a> {
        View {
            status: self.status.as_ref(),
            now: self.now,
            machine: &self.machine,
            titles: s.panes.iter().filter(|p| !p.mark.is_empty()).map(|p| (p.mark.as_str(), p.title.as_str())).collect(),
            selected: if self.active { self.selected } else { self.here() },
            turn: self.turn,
            asks: self.ask.as_ref().map(|(_, prompt, answer)| Question { prompt, answer }),
            said: self.notice.as_deref().map(|s| (s, false)).or(self.said.as_ref().map(|(s, failed)| (s.as_str(), *failed))),
            help: self.help,
            prefix: &s.prefix,
        }
    }

    pub fn key(&mut self, svc: &Svc, code: KeyCode, mods: KeyModifiers) -> Then {
        // AltGr comes as Ctrl+Alt on Windows: it types characters such as `@` on many layouts.
        let types = !mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT);
        // @sidebar/sidebar-ask
        if let Some((ask, _, answer)) = &mut self.ask {
            match code {
                KeyCode::Esc => self.ask = None,
                KeyCode::Enter => {
                    let (ask, answer) = (*ask, std::mem::take(answer));
                    self.ask = None;
                    self.did(give(svc, ask, answer.trim()));
                }
                KeyCode::Backspace => drop(answer.pop()),
                KeyCode::Char(c) if types => answer.push(c),
                _ => {}
            }
            return Then::Nothing;
        }
        if mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return Then::Nothing;
        }
        self.said = None;
        // @sidebar/sidebar-reach
        if code == KeyCode::Esc {
            return Then::Leave;
        }
        let help = std::mem::take(&mut self.help);
        // By what there is now, not a second ago.
        if let Err(e) = self.read(svc) {
            self.say(format!("{e:#}"), true);
            return Then::Nothing;
        }
        let Some(st) = &self.status else { return Then::Nothing };
        let runs = st.focus.as_ref().is_some_and(|f| f.running.is_some());
        let paused = st.focus.as_ref().and_then(|f| f.running).map_or_else(|| st.brk.is_some_and(|b| b.paused.is_some()), |r| r.paused.is_some());
        match (code, self.selected) {
            (KeyCode::Down | KeyCode::Char('j'), _) => self.select(1),
            (KeyCode::Up | KeyCode::Char('k'), _) => self.select(-1),
            (KeyCode::Enter, Some(id)) => return Then::Go(id),
            (KeyCode::Char('x'), Some(id)) => {
                // A unit is of the day, and goes on without the session: the next one has the
                // focus until another window is looked at.
                let had = st.focus.as_ref().is_some_and(|f| f.session.id == id);
                if let Some(next) = view::tiles(st).iter().map(|(s, _)| s.id).find(|s| had && *s != id) {
                    if let Err(e) = svc.focus_on(next) {
                        self.say(e.to_string(), true);
                        return Then::Nothing;
                    }
                }
                let ended = svc.end(Some(id), None, Some(String::new()), false, false);
                self.did(ended.map(|(s, day)| with_day(format!("ended {}, U brings it back", view::name(&s)), day)));
            }
            (KeyCode::Char('u'), _) if runs => {
                self.did(svc.stop_unit(false).map(|(_, length, day)| with_day(format!("focus unit ended after {} min", length / 60), day)));
            }
            (KeyCode::Char('u'), _) => self.did(svc.start_unit().map(|_| "focus unit started".into())),
            (KeyCode::Char(' '), _) if paused => self.did(svc.resume().map(|_| "resumed".into())),
            (KeyCode::Char(' '), _) => self.did(svc.pause().map(|_| "paused".into())),
            (KeyCode::Char('+'), _) => self.did(svc.extend("5").map(extended)),
            (KeyCode::Char('-'), _) => self.did(svc.extend("-5").map(extended)),
            (KeyCode::Char('t'), _) => self.ask = Some((Ask::Target, "focus units planned today".into(), String::new())),
            (KeyCode::Char('U'), _) => self.did(svc.revert().map(|r| cmd::reverted(&r))),
            (KeyCode::Char('?'), _) => self.help = !help,
            (KeyCode::Char('q'), _) => return Then::Hide,
            _ => {}
        }
        Then::Nothing
    }

    fn select(&mut self, by: isize) {
        let ids: Vec<Id> = self.status.iter().flat_map(view::tiles).map(|(s, _)| s.id).collect();
        self.at = self.at.saturating_add_signed(by).min(ids.len().saturating_sub(1));
        self.selected = ids.get(self.at).copied();
    }

    /// @sidebar/sidebar-fail
    fn did(&mut self, r: dwa_core::Result<String>) {
        match r {
            Ok(s) => self.say(s, false),
            Err(e) => self.say(e.to_string(), true),
        }
    }
}

fn give(svc: &Svc, ask: Ask, answer: &str) -> dwa_core::Result<String> {
    match ask {
        Ask::Target => svc.set_target(answer, true).map(|n| format!("today's target: {n}")),
    }
}

fn extended((unit, length): (bool, i64)) -> String {
    format!("{}: {length} min in all", if unit { "focus unit" } else { "break" })
}

/// @domain/day-done-said
fn with_day(said: String, day: Option<DayView>) -> String {
    match day {
        Some(d) => format!("{said}; the day is done: {} of {}", d.count, d.target),
        None => said,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::{Service, Start};
    use dwa_core::time::FixedClock;
    use dwa_store::SqliteStore;

    struct T {
        svc: Svc,
        app: App,
    }

    impl T {
        fn new(goals: &[&str]) -> T {
            let clock = FixedClock::parse("2026-12-03T09:00:00Z").unwrap();
            let svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock));
            for g in goals {
                let goal = Some(g.to_string()).filter(|g| !g.is_empty());
                svc.start(Start { goal, project: Some("Me/p".into()), folder: Some("/p".into()), ..Start::default() }).unwrap();
            }
            let mut app = App::new("here".into());
            app.read(&svc).unwrap();
            T { svc, app }
        }

        fn key(&mut self, code: KeyCode) -> Then {
            let then = self.app.key(&self.svc, code, KeyModifiers::NONE);
            self.app.read(&self.svc).unwrap();
            then
        }

        fn keys(&mut self, s: &str) {
            for c in s.chars() {
                assert_eq!(self.key(KeyCode::Char(c)), Then::Nothing);
            }
        }

        fn focus(&self) -> Option<Id> {
            self.app.status.as_ref()?.focus.as_ref().map(|f| f.session.id)
        }

        fn said(&self) -> (&str, bool) {
            self.app.said.as_ref().map_or(("", false), |(s, f)| (s, *f))
        }
    }

    #[test]
    fn the_keys_of_a_tile() {
        // In the order they started, whichever has the focus.
        let mut t = T::new(&["one", "two", "three"]);
        assert_eq!((t.focus(), t.app.selected), (Some(3), Some(1)));
        t.keys("k");
        assert_eq!(t.app.selected, Some(1), "the first");
        t.keys("jjjj");
        assert_eq!(t.app.selected, Some(3), "the last");
        t.key(KeyCode::Up);
        assert_eq!(t.key(KeyCode::Enter), Then::Go(2));

        // Keys go into the answer, also those that do something.
        t.keys("t q?");
        t.app.key(&t.svc, KeyCode::Char('c'), KeyModifiers::CONTROL);
        t.key(KeyCode::Down);
        t.key(KeyCode::Backspace);
        assert_eq!(t.app.ask.as_ref().unwrap().2, " q");
        t.key(KeyCode::Esc);
        assert!(t.app.ask.is_none());

        t.keys("x");
        assert_eq!(t.svc.session(2).map(|s| (s.is_active(), s.result)).unwrap(), (false, None));
        assert_eq!(t.app.selected, Some(3), "the tile that took its place");
        t.keys("U");
        assert!(t.svc.session(2).unwrap().is_active());
        t.keys("kkkx");
        assert!(!t.svc.session(1).unwrap().is_active());
        assert_eq!((t.focus(), t.app.selected), (Some(3), Some(2)), "the next one");
        t.keys("jx");
        assert_eq!(t.focus(), Some(2));
        assert!(t.app.status.as_ref().unwrap().focus.as_ref().unwrap().running.is_some(), "the unit goes on");
    }

    #[test]
    fn the_bar_is_at_the_session_of_the_window_until_it_is_moved() {
        let mut t = T::new(&["one", "two"]);
        for agent in ["a", "b"] {
            let open = Some(dwa_core::service::Opening::default());
            t.svc.report(dwa_core::service::Report { agent, kind: "claude", state: AgentState::Done, open, prompt: false }).unwrap();
        }
        t.app.read(&t.svc).unwrap();
        let of = |t: &T, agent: &str| t.svc.session_of(agent).unwrap().map(|s| s.id);
        let bar = |t: &T| t.app.view(&Snapshot::default()).selected;
        let (a, b) = (of(&t, "a"), of(&t, "b"));
        assert!(a.is_some() && a != b);
        t.app.at(false, Some("a"));
        assert_eq!(bar(&t), a);
        t.app.at(true, Some("a"));
        assert_eq!(bar(&t), a);
        t.key(KeyCode::Up);
        t.app.at(true, Some("a"));
        assert_ne!(bar(&t), a, "it stays where it was moved");
        t.app.at(false, Some("a"));
        assert_eq!(bar(&t), a, "back when the person leaves");
        t.app.at(false, None);
        assert_eq!(bar(&t), None);
    }

    #[test]
    fn the_keys_of_the_timer() {
        let mut t = T::new(&["one"]);
        let paused = |t: &T| t.app.status.as_ref().unwrap().focus.as_ref().unwrap().running.unwrap().paused.is_some();
        t.keys(" ");
        assert!(paused(&t));
        t.keys(" ");
        assert!(!paused(&t));
        t.keys("+");
        assert_eq!(t.said(), ("focus unit: 50 min in all", false));
        t.keys("--");
        assert_eq!(t.said(), ("focus unit: 40 min in all", false));
        t.keys("u");
        assert!(t.svc.focus().unwrap().unwrap().running.is_none());
        t.keys("u");
        assert!(t.svc.focus().unwrap().unwrap().running.is_some());
        t.keys("t3");
        t.key(KeyCode::Enter);
        assert_eq!(t.app.status.as_ref().unwrap().day.target, 3);
    }

    #[test]
    fn what_fails_is_said_until_the_next_key() {
        let mut t = T::new(&[]);
        for key in ["u", " ", "+", "U"] {
            t.keys(key);
            assert!(t.said().1 && !t.said().0.is_empty(), "{key}");
        }
        t.keys("tmany");
        t.key(KeyCode::Enter);
        assert!(t.said().1);
        // Without a tile its keys do nothing, and ask nothing.
        t.keys("x");
        assert_eq!(t.key(KeyCode::Enter), Then::Nothing);
        assert!(t.said() == ("", false) && t.app.ask.is_none());
    }

    #[test]
    fn the_keys_are_shown_and_the_sidebar_hidden() {
        let mut t = T::new(&["one"]);
        t.keys("?");
        assert!(t.app.help);
        t.keys("?");
        assert!(!t.app.help);
        assert_eq!(t.key(KeyCode::Esc), Then::Leave);
        assert_eq!(t.key(KeyCode::Char('q')), Then::Hide);
        assert_eq!(t.app.key(&t.svc, KeyCode::Char('q'), KeyModifiers::CONTROL), Then::Nothing);
    }
}
