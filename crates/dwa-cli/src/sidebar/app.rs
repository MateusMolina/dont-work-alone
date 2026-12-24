//! What one pane of the sidebar keeps, and its keys. It knows nothing of tmux:
//! what a key does there is for its caller.

use super::git::Git;
use super::tmux::Snapshot;
use super::view::{self, Key, Question, Row, View, Window};
use crate::Svc;
use anyhow::Result;
use dwa_core::model::AgentState;
use dwa_core::service::{keys, Status};
use dwa_core::time::Ts;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use std::collections::HashMap;

/// What is left to do in tmux after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// The other panes have something new to show.
    Tell,
    /// Go to the window of an agent.
    Go(String),
    /// Go to a window without an agent.
    Window(String),
    /// End an agent.
    Close(String),
    Leave,
    Quit,
    /// Make the sidebar thin, or wide again
    Thin,
    Stats,
}

pub struct App {
    machine: String,
    status: Option<Status>,
    now: Ts,
    /// Whether the person is in this pane, and the agent of its window.
    pub active: bool,
    beside: Option<String>,
    /// The windows of this tmux session, and the one this pane is in.
    pub windows: Vec<Window>,
    pub window: Option<String>,
    /// Where the agents in other tmux sessions are.
    pub elsewhere: HashMap<String, String>,
    /// Whether what git says of the windows is shown, and what it says.
    pub shows_git: bool,
    pub git: Git,
    /// Where the arrows moved the bar, while the person is in this pane.
    moved: Option<Key>,
    /// The agent `x` was pressed on while it was busy: once more closes it.
    sure: Option<String>,
    /// The answer so far, while it asks for the target.
    ask: Option<String>,
    /// What there is to say until the next key, and whether something failed.
    said: Option<(String, bool)>,
    help: bool,
    pub turn: usize,
    /// How the last sync went.
    sync: Option<crate::sync::seen::Seen>,
    /// What did not come of a key here, until the next one.
    pub notice: Option<String>,
}

impl App {
    pub fn new(machine: String) -> App {
        App { machine, status: None, now: 0, active: false, beside: None, windows: Vec::new(), window: None, elsewhere: HashMap::new(), shows_git: false, git: Git::default(), moved: None, sure: None, ask: None, said: None, help: false, turn: 0, sync: None, notice: None }
    }

    /// Reads the state again.
    pub fn read(&mut self, svc: &Svc) -> Result<()> {
        self.now = svc.now();
        self.status = Some(svc.status()?);
        self.sync = crate::sync::seen();
        self.shows_git = svc.shows_git()?;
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
        self.status.as_ref().map(|st| view::rows(st, &self.windows, &self.machine, Some(&self.elsewhere))).unwrap_or_default()
    }

    /// What has the bar: this window, until an arrow moves it.
    fn bar(&self) -> Option<Key> {
        let rows = self.rows();
        let there = |key: &Key| rows.iter().any(|r| r.key() == *key);
        let agent = || self.agent_here().map(Key::Agent).filter(there);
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

    /// The agent of this window.
    fn agent_here(&self) -> Option<String> {
        let beside = self.beside.as_deref()?;
        self.status.as_ref()?.agents.iter().find(|a| a.id == beside).map(|a| a.id.clone())
    }

    /// Whether a spinner turns.
    pub fn turns(&self) -> bool {
        let working = |st: &Status| st.agents.iter().any(|a| a.state == AgentState::Working);
        !self.help && self.status.as_ref().is_some_and(working)
    }

    pub fn say(&mut self, what: String, failed: bool) {
        self.said = Some((what, failed));
    }

    /// What there is to say, for a pane too thin to show it.
    pub fn take_said(&mut self) -> Option<String> {
        self.said.take().map(|(what, _)| what)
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
            git: self.shows_git.then(|| s.folders().into_iter().filter_map(|(of, folder)| Some((of, self.git.of(folder)?))).collect()),
            here: self.bar(),
            turn: self.turn,
            sync: self.sync.as_ref(),
            asks: self.ask.as_ref().map(|answer| Question { prompt: "target for today", answer }),
            said: self.notice.as_deref().map(|s| (s, false)).or(self.said.as_ref().map(|(s, failed)| (s.as_str(), *failed))),
            help: self.help,
            prefix: &s.prefix,
        }
    }

    pub fn key(&mut self, svc: &Svc, code: KeyCode, mods: KeyModifiers) -> Then {
        // AltGr comes as Ctrl+Alt on Windows: it types characters such as `@` on many layouts.
        let types = !mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT);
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
            KeyCode::Esc => return Then::Leave,
            KeyCode::Char('q') => return Then::Quit,
            KeyCode::Char('a') => return Then::Thin,
            KeyCode::Down => self.step(1),
            KeyCode::Up => self.step(-1),
            KeyCode::Char('x') => {
                let id = match self.bar() {
                    Some(Key::Agent(id)) => id,
                    Some(Key::Window(_)) => {
                        self.say("no agent in this window".into(), false);
                        return Then::Nothing;
                    }
                    None => return Then::Nothing,
                };
                let state = self.status.iter().flat_map(|st| &st.agents).find(|a| a.id == id).map(|a| a.state);
                let busy = match state {
                    Some(AgentState::Working) => "it is still working",
                    Some(AgentState::Waiting) => "it waits for you",
                    _ => return Then::Close(id),
                };
                if sure.as_deref() == Some(id.as_str()) {
                    return Then::Close(id);
                }
                self.sure = Some(id);
                self.say(format!("{busy}: x again closes it"), false);
            }
            KeyCode::Enter => {
                return match self.bar() {
                    Some(Key::Agent(id)) => Then::Go(id),
                    Some(Key::Window(id)) => Then::Window(id),
                    None => Then::Nothing,
                }
            }
            KeyCode::Char('?') => self.help = !help,
            KeyCode::Char('s') => return Then::Stats,
            KeyCode::Char('g') => {
                match svc.set_setting(keys::GIT, Some(if self.shows_git { "off" } else { "on" })) {
                    Ok(()) => return Then::Tell,
                    Err(e) => self.say(e.to_string(), true),
                }
            }
            KeyCode::Char('t') => self.ask = Some(String::new()),
            KeyCode::Char(' ') => {
                match svc.space(&self.machine) {
                    Ok(()) => return Then::Tell,
                    Err(e) => self.say(e.to_string(), true),
                }
            }
            _ => {}
        }
        Then::Nothing
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::{Opening, Report, Service};
    use dwa_core::time::FixedClock;
    use dwa_store::SqliteStore;

    fn new(agents: &[&str]) -> (Svc, App) {
        let clock = FixedClock::parse("2026-12-03T09:00:00Z").unwrap();
        let svc: Svc = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock));
        for agent in agents {
            svc.report(Report { agent, kind: "claude", state: AgentState::Done, open: Some(Opening::default()) }).unwrap();
        }
        let mut app = App::new("here".into());
        app.read(&svc).unwrap();
        (svc, app)
    }

    fn agent(id: &str) -> Key {
        Key::Agent(id.into())
    }

    #[test]
    fn space_starts_a_break_and_ends_it() {
        let (svc, mut app) = new(&[]);
        for rests in [true, false, true] {
            assert_eq!(app.key(&svc, KeyCode::Char(' '), KeyModifiers::NONE), Then::Tell);
            assert_eq!(svc.status().unwrap().rest.is_some(), rests);
        }
    }

    #[test]
    fn r_git_g_hides_it_and_shows_it() {
        let (svc, mut app) = new(&[]);
        for shows in [true, false, true] {
            app.read(&svc).unwrap();
            assert_eq!(app.shows_git, shows);
            assert_eq!(app.key(&svc, KeyCode::Char('g'), KeyModifiers::NONE), Then::Tell);
        }
    }

    #[test]
    fn the_arrows_move_the_bar_and_enter_goes_there() {
        let (svc, mut app) = new(&["a", "b", "c"]);
        let key = |app: &mut App, code| app.key(&svc, code, KeyModifiers::NONE);
        app.at(true, Some("b"));
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go("b".into()), "at the agent of the window");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        app.at(true, Some("b"));
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go("c".into()), "it stays at the last");
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Up);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go("a".into()));
        app.at(false, Some("b"));
        assert_eq!(app.bar(), Some(agent("b")), "back at the window's when the person leaves");
        // By the order of the windows.
        let window = |id: &str, number, marks: &[&str]| Window { id: id.into(), number, marks: marks.iter().map(|m| m.to_string()).collect(), name: "zsh".into(), home: dwa_core::model::Home::Folder("".into()) };
        app.windows = vec![window("@1", 0, &["b"]), window("@2", 1, &[]), window("@3", 2, &["a"])];
        app.at(true, Some("b"));
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Window("@2".into()));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing, "it closes only agents");
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Go("a".into()));
        app.window = Some("@2".into());
        app.at(false, None);
        assert_eq!(app.bar(), Some(Key::Window("@2".into())), "a window without an agent has the bar too");
        app.window = None;
        app.at(true, None);
        assert_eq!(key(&mut app, KeyCode::Enter), Then::Nothing);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.bar(), Some(agent("b")));
    }

    #[test]
    fn r_close_x_closes_at_once_only_what_is_done() {
        let (svc, mut app) = new(&["a", "b"]);
        svc.report(Report { agent: "b", kind: "claude", state: AgentState::Working, open: None }).unwrap();
        app.read(&svc).unwrap();
        let key = |app: &mut App, code| app.key(&svc, code, KeyModifiers::NONE);
        app.at(true, Some("a"));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Close("a".into()));
        app.at(true, Some("b"));
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing);
        // Any other key in between takes it back.
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Down);
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Nothing);
        assert_eq!(key(&mut app, KeyCode::Char('x')), Then::Close("b".into()));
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
        assert_eq!(app.status.as_ref().unwrap().target, 3);
        keys(&mut app, "?");
        assert!(app.help);
        assert_eq!(app.key(&svc, KeyCode::Esc, KeyModifiers::NONE), Then::Leave);
        assert_eq!(app.key(&svc, KeyCode::Char('a'), KeyModifiers::NONE), Then::Thin);
        assert_eq!(app.key(&svc, KeyCode::Char('s'), KeyModifiers::NONE), Then::Stats);
    }
}
