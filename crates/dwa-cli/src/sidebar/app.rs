//! What one pane of the sidebar keeps, and its keys (@sidebar/keys). It knows nothing of tmux:
//! what a key does there is for its caller.

use super::tmux::Snapshot;
use super::view::{self, Key, Question, Row, View, Window};
use crate::Svc;
use anyhow::Result;
use dwa_core::model::{AgentState, Id};
use dwa_core::service::{SessionView, StatusView};
use dwa_core::time::Ts;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::collections::HashMap;

/// What is left to do in tmux after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// A break began or ended.
    Tell,
    Go(Id),
    /// Go to a window without an agent.
    Window(String),
    /// Close its agent, and it with it.
    Close(Id),
    Leave,
    Hide,
}

pub struct App {
    pub machine: String,
    status: Option<StatusView>,
    now: Ts,
    /// Whether the person is in this pane, and the agent session of its window.
    pub active: bool,
    beside: Option<String>,
    /// The windows of this tmux session, and the one this pane is in.
    pub windows: Vec<Window>,
    pub window: Option<String>,
    /// Whether the clock is that of the dwa around this one (`outer`).
    pub inner: bool,
    /// Where the agent sessions in other tmux sessions are.
    pub elsewhere: HashMap<String, String>,
    /// Where the arrows moved the bar, while the person is in this pane.
    moved: Option<Key>,
    /// The session `x` was pressed on while its agent was busy: once more closes it.
    sure: Option<Id>,
    /// The answer so far, while it asks for the target.
    ask: Option<String>,
    /// What there is to say until the next key, and whether something failed.
    said: Option<(String, bool)>,
    help: bool,
    pub turn: usize,
    /// What did not come of a key here, until the next one.
    pub notice: Option<String>,
}

/// Ends the break: focus goes on, in the session that had it or else in `here`.
pub fn go_on(svc: &Svc, st: &StatusView, here: Option<Id>) -> dwa_core::Result<()> {
    if st.focus.is_none() {
        if let Some(id) = here.or_else(|| view::sessions(st).last().map(|(s, _)| s.id)) {
            svc.focus_on(id)?;
            if svc.focus()?.is_some_and(|f| f.running.is_some()) {
                return Ok(());
            }
        }
    }
    svc.start_unit().map(|_| ())
}

impl App {
    pub fn new(machine: String) -> App {
        App { machine, status: None, now: 0, active: false, beside: None, windows: Vec::new(), window: None, inner: false, elsewhere: HashMap::new(), moved: None, sure: None, ask: None, said: None, help: false, turn: 0, notice: None }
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
        let mut status = status?;
        if self.inner {
            // Sessions only: whatever time there is here is not the one that counts.
            let had = status.focus.take().map(|f| SessionView { session: f.session, agent: f.agent });
            status.background.extend(had);
            status.focused.clear();
        }
        self.status = Some(status);
        Ok(())
    }

    /// Takes note of where the person is.
    pub fn at(&mut self, active: bool, beside: Option<&str>) {
        self.beside = beside.map(str::to_string);
        if !active {
            self.moved = None;
        }
        self.active = active;
    }

    fn rows(&self) -> Vec<Row<'_>> {
        self.status.as_ref().map(|st| view::rows(st, &self.windows)).unwrap_or_default()
    }

    /// What has the bar: this window, until an arrow moves it.
    fn bar(&self) -> Option<Key> {
        let rows = self.rows();
        let there = |key: &Key| rows.iter().any(|r| r.key() == *key);
        let agent = || self.agent_here().map(Key::Session).filter(there);
        let window = || self.window.clone().map(Key::Window).filter(there);
        self.moved.clone().filter(there).or_else(agent).or_else(window)
    }

    fn step(&mut self, by: isize) {
        let ids: Vec<Key> = self.rows().iter().map(Row::key).collect();
        let at = self.bar().and_then(|id| ids.iter().position(|i| *i == id));
        // Without a bar the first arrow brings it in, at the end it points away from.
        let to = match at {
            Some(at) => at.saturating_add_signed(by).min(ids.len().saturating_sub(1)),
            None if by > 0 => 0,
            None => ids.len().saturating_sub(1),
        };
        self.moved = ids.get(to).cloned();
    }

    /// The session the time in this window belongs to.
    fn here(&self) -> Option<Id> {
        let place = || {
            let window = self.windows.iter().find(|w| Some(&w.id) == self.window.as_ref())?;
            view::plain(self.status.as_ref()?, window).map(|s| s.id)
        };
        self.agent_here().or_else(place)
    }

    /// The session of the agent of this window.
    fn agent_here(&self) -> Option<Id> {
        let beside = self.beside.as_deref()?;
        view::sessions(self.status.as_ref()?).iter().find(|(_, a)| a.is_some_and(|a| a.id == beside)).map(|(s, _)| s.id)
    }

    /// Whether a spinner turns.
    pub fn turns(&self) -> bool {
        let working = |st: &StatusView| view::sessions(st).iter().any(|(_, a)| a.is_some_and(|a| a.state == AgentState::Working));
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
            windows: &self.windows,
            window: self.window.as_deref(),
            elsewhere: Some(&self.elsewhere),
            here: self.bar(),
            turn: self.turn,
            asks: self.ask.as_ref().map(|answer| Question { prompt: "target for today", answer }),
            said: self.notice.as_deref().map(|s| (s, false)).or(self.said.as_ref().map(|(s, failed)| (s.as_str(), *failed))),
            help: self.help,
            inner: self.inner,
            prefix: &s.prefix,
        }
    }

    pub fn key(&mut self, svc: &Svc, code: KeyCode, mods: KeyModifiers) -> Then {
        // AltGr comes as Ctrl+Alt on Windows: it types characters such as `@` on many layouts.
        let types = !mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT);
        // @sidebar/sidebar-ask
        if let Some(answer) = &mut self.ask {
            match code {
                KeyCode::Esc => self.ask = None,
                KeyCode::Enter => {
                    let answer = std::mem::take(answer);
                    self.ask = None;
                    match svc.set_target(answer.trim(), true) {
                        Ok(n) => self.say(format!("today's target: {n}"), false),
                        Err(e) => self.say(e.to_string(), true),
                    }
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
        let help = std::mem::take(&mut self.help);
        let sure = self.sure.take();
        match code {
            // @sidebar/sidebar-reach
            KeyCode::Esc => return Then::Leave,
            KeyCode::Char('q') => return Then::Hide,
            KeyCode::Down => self.step(1),
            KeyCode::Up => self.step(-1),
            KeyCode::Char('x') => {
                let id = match self.bar() {
                    Some(Key::Session(id)) => id,
                    Some(Key::Window(_)) => {
                        self.say("no agent in this window".into(), false);
                        return Then::Nothing;
                    }
                    None => return Then::Nothing,
                };
                let state = self.status.iter().flat_map(view::sessions).find(|(s, _)| s.id == id).and_then(|(_, a)| Some(a?.state));
                let busy = match state {
                    Some(AgentState::Working) => "it is still working",
                    Some(AgentState::Waiting) => "it waits for you",
                    _ => return Then::Close(id),
                };
                if sure == Some(id) {
                    return Then::Close(id);
                }
                self.sure = Some(id);
                self.say(format!("{busy}: x again closes it"), false);
            }
            KeyCode::Enter => {
                return match self.bar() {
                    Some(Key::Session(id)) => Then::Go(id),
                    Some(Key::Window(id)) => Then::Window(id),
                    None => Then::Nothing,
                }
            }
            KeyCode::Char('?') => self.help = !help,
            KeyCode::Char('t' | ' ') if self.inner => self.say("the clock is in the sidebar around this one".into(), false),
            KeyCode::Char('t') => self.ask = Some(String::new()),
            KeyCode::Char(' ') => {
                // By what there is now, not a second ago.
                let read = self.read(svc).map_err(|e| format!("{e:#}"));
                let done = read.and_then(|()| self.turn_over(svc).map_err(|e| e.to_string()));
                match done {
                    Ok(()) => return Then::Tell,
                    Err(e) => self.say(e, true),
                }
            }
            _ => {}
        }
        Then::Nothing
    }

    /// Starts a break, or ends the one that lasts.
    fn turn_over(&self, svc: &Svc) -> dwa_core::Result<()> {
        let Some(st) = &self.status else { return Ok(()) };
        if st.focus.as_ref().is_some_and(|f| f.running.is_some()) {
            svc.stop_unit(false).map(|_| ())
        } else {
            go_on(svc, st, self.here())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::{Opening, Report, Service, Start};
    use dwa_core::time::FixedClock;
    use dwa_store::SqliteStore;

    fn new(agents: &[&str]) -> (Svc, App) {
        let clock = FixedClock::parse("2026-12-03T09:00:00Z").unwrap();
        let svc: Svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock));
        svc.start(Start { folder: Some("/p".into()), ..Start::default() }).unwrap();
        for agent in agents {
            svc.report(Report { agent, kind: "claude", state: AgentState::Done, open: Some(Opening::default()), prompt: false }).unwrap();
        }
        let mut app = App::new("here".into());
        app.read(&svc).unwrap();
        (svc, app)
    }

    #[test]
    fn space_starts_a_break_and_ends_it() {
        let (svc, mut app) = new(&[]);
        let runs = || svc.focus().unwrap().unwrap().running.is_some();
        assert!(runs());
        assert_eq!(app.key(&svc, KeyCode::Char(' '), KeyModifiers::NONE), Then::Tell);
        assert!(!runs());
        assert_eq!(app.key(&svc, KeyCode::Char(' '), KeyModifiers::NONE), Then::Tell);
        assert!(runs());
    }

    #[test]
    fn the_bar_is_at_the_session_of_the_window() {
        let (_svc, mut app) = new(&["a", "b"]);
        let bar = |app: &App| app.view(&Snapshot::default()).here;
        app.at(false, Some("a"));
        let a = bar(&app);
        app.at(true, Some("b"));
        assert!(a.is_some() && bar(&app).is_some() && a != bar(&app));
        app.at(false, None);
        assert_eq!(bar(&app), None);
    }

    #[test]
    fn the_arrows_move_the_bar_and_enter_goes_there() {
        let (svc, mut app) = new(&["a", "b"]);
        let ids: Vec<Id> = view::sessions(app.status().unwrap()).iter().map(|(s, _)| s.id).collect();
        let key = |app: &mut App, code| app.key(&svc, code, KeyModifiers::NONE);
        app.at(true, Some("a"));
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go(ids[1]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        app.at(true, Some("a"));
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go(ids[2]), "it stays at the last");
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Up);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go(ids[0]));
        app.at(false, Some("a"));
        assert_eq!(app.bar(), Some(Key::Session(ids[1])), "back at the window's when the person leaves");
        // By the order of the windows.
        let window = |id: &str, number, marks: &[&str]| Window { id: id.into(), number, marks: marks.iter().map(|m| m.to_string()).collect(), ..Window::default() };
        app.windows = vec![window("@1", 0, &["b"]), window("@2", 1, &[]), window("@3", 2, &["a"])];
        app.at(true, Some("b"));
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Window("@2".into()));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing, "it closes only agents");
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go(ids[1]));
        app.window = Some("@2".into());
        app.at(false, None);
        assert_eq!(app.bar(), Some(Key::Window("@2".into())), "a window without an agent has the bar too");
        app.window = None;
        app.windows.clear();
        app.at(false, None);
        // In a window without a session.
        app.at(true, None);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Nothing);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.bar(), Some(Key::Session(ids[0])));
    }

    #[test]
    fn x_closes_at_once_only_what_is_done() {
        let (svc, mut app) = new(&["a", "b"]);
        svc.report(Report { agent: "b", kind: "claude", state: AgentState::Working, open: None, prompt: false }).unwrap();
        app.read(&svc).unwrap();
        let ids: Vec<Id> = view::sessions(app.status().unwrap()).iter().map(|(s, _)| s.id).collect();
        let key = |app: &mut App, code| app.key(&svc, code, KeyModifiers::NONE);
        app.at(true, Some("a"));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Close(ids[1]));
        app.at(true, Some("b"));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing);
        // Any other key in between takes it back.
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing);
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Close(ids[2]));
    }

    #[test]
    fn the_target_and_what_fails() {
        let (svc, mut app) = new(&[]);
        let keys = |app: &mut App, s: &str| {
            for c in s.chars() {
                let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
                app.key(&svc, code, KeyModifiers::NONE);
            }
        };
        // Keys go into the answer, also those that do something.
        keys(&mut app, "t q?");
        app.key(&svc, KeyCode::Char('c'), KeyModifiers::CONTROL);
        app.key(&svc, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.ask.as_deref(), Some(" q"));
        keys(&mut app, "\n");
        assert!(app.said.as_ref().is_some_and(|(_, failed)| *failed));
        keys(&mut app, "t3\n");
        app.read(&svc).unwrap();
        assert_eq!(app.status().unwrap().day.target, 3);
        keys(&mut app, "?");
        assert!(app.help);
        assert_eq!(app.key(&svc, KeyCode::Esc, KeyModifiers::NONE), Then::Leave);
        assert_eq!(app.key(&svc, KeyCode::Char('q'), KeyModifiers::NONE), Then::Hide);
    }
}
