//! Interactive TUI.

mod app;
mod input;
mod onboard;
mod ui;

use crate::Svc;
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::time::Duration;

pub fn run(svc: Svc) -> Result<()> {
    let game = crate::idle::open_game().ok();
    let mut app = app::App::new(svc, game);
    let mut terminal = ratatui::init();
    let result = (|| -> Result<()> {
        while !app.quit {
            app.tick();
            terminal.draw(|f| ui::draw(f, &app))?;
            if event::poll(Duration::from_millis(200))? {
                match event::read()? {
                    // Windows reports key releases too.
                    Event::Key(k) if k.kind == KeyEventKind::Press => app.on_key(k),
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use dwa_core::service::Service;
    use dwa_core::strategy::StrategyKind;
    use dwa_core::time::FixedClock;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;

    fn render(app: &app::App) -> String {
        let mut t = Terminal::new(TestBackend::new(36, 26)).unwrap();
        t.draw(|f| ui::draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn key(app: &mut app::App, c: KeyCode) {
        app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
    }

    #[test]
    fn narrow_pane_flow() {
        let svc = Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(FixedClock::new(1_800_000_000)));
        svc.add_domain("work", StrategyKind::DailyTarget { target_fu: 8 }).unwrap();
        svc.add_domain("guitar", StrategyKind::comeback()).unwrap();
        svc.add_project("work", "dwa", None, None).unwrap();
        svc.add_task("dwa", "Timer core").unwrap();
        let mut app = app::App::new(svc, Some(dwa_idle::store::Game::open_in_memory().unwrap()));

        let home = render(&app);
        println!("{home}\n");
        assert!(home.contains("No session running"));
        assert!(home.contains("› work"));

        // Start with autocomplete: "@d" + Tab -> "@dwa ".
        key(&mut app, KeyCode::Char('s'));
        for c in "fix @d".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        let editing = render(&app);
        println!("{editing}\n");
        assert!(editing.contains("@dwa"));
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Char('/'));
        let editing = render(&app);
        println!("{editing}\n");
        assert!(editing.contains("@dwa/timer-core"));
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Enter);

        let running = render(&app);
        println!("{running}\n");
        assert!(running.contains("FOCUS 1/2"));
        assert!(running.contains("45:00 left"));
        assert!(running.contains("fix @dwa/timer-core"));

        // Stopping while watching opens the report editor.
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Char('x'));
        app.refresh();
        let report = render(&app);
        println!("{report}\n");
        assert!(report.contains("REPORT"));
        assert!(report.contains("report on last session"));

        // Esc closes it; help is reachable from home.
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('?'));
        let help = render(&app);
        println!("{help}");
        assert!(help.contains("keep talking"));
    }

    fn typ(app: &mut app::App, s: &str) {
        for c in s.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn first_run_onboarding() {
        let svc = Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(FixedClock::new(1_800_000_000)));
        let mut app = app::App::new(svc, Some(dwa_idle::store::Game::open_in_memory().unwrap()));
        let welcome = render(&app);
        println!("{welcome}\n");
        assert!(welcome.contains("WELCOME"));

        // First domain: work, daily target of 3 sessions.
        typ(&mut app, "Work");
        key(&mut app, KeyCode::Enter);
        let strategy = render(&app);
        println!("{strategy}\n");
        assert!(strategy.contains("HOW SHOULD WORK WORK?"));
        key(&mut app, KeyCode::Char('1'));
        key(&mut app, KeyCode::Backspace);
        typ(&mut app, "3");
        key(&mut app, KeyCode::Enter);
        let more = render(&app);
        println!("{more}\n");
        assert!(more.contains("+ work added (3 FS a day)"));

        // A second one: guitar, comeback.
        key(&mut app, KeyCode::Char('y'));
        typ(&mut app, "guitar");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('2'));
        key(&mut app, KeyCode::Char('n'));
        let world = render(&app);
        println!("{world}\n");
        assert!(world.contains("ONE MORE THING"));

        // 0: the built-in aquarium, then home.
        key(&mut app, KeyCode::Char('0'));
        let home = render(&app);
        println!("{home}");
        assert!(home.contains("AQUARIUM"));
        assert!(home.contains("› work"));
        assert_eq!(app.svc.domains().unwrap().len(), 2);
    }

    #[test]
    fn delete_domain_asks_first() {
        let svc = Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(FixedClock::new(1_800_000_000)));
        svc.add_domain("work", StrategyKind::Free).unwrap();
        svc.add_domain("old", StrategyKind::Free).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char('D'));
        let confirm = render(&app);
        println!("{confirm}");
        assert!(confirm.contains("Delete old with 0 session(s)"));
        key(&mut app, KeyCode::Char('n'));
        assert_eq!(app.svc.domains().unwrap().len(), 2, "any other key keeps it");
        key(&mut app, KeyCode::Char('D'));
        key(&mut app, KeyCode::Char('y'));
        assert_eq!(app.svc.domains().unwrap().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["work"]);
    }

    #[test]
    fn world_panel_and_controls() {
        let svc = Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(FixedClock::new(1_800_000_000)));
        svc.add_domain("work", StrategyKind::Free).unwrap();
        let game = dwa_idle::store::Game::open_in_memory().unwrap();
        let mut app = app::App::new(svc, Some(game));
        let empty = render(&app);
        println!("{empty}\n");
        assert!(empty.contains("No world yet."));

        // g, then 0: the offline aquarium.
        key(&mut app, KeyCode::Char('g'));
        key(&mut app, KeyCode::Char('0'));
        let world = render(&app);
        println!("{world}\n");
        assert!(world.contains("AQUARIUM"));
        assert!(world.contains("~~~~~~~~"));
        assert!(world.contains("pearls 0  food 2  fish 3"));
        assert!(world.contains("b bubbles"), "world mode shows the controls");

        // Controls act; costs are enforced.
        key(&mut app, KeyCode::Char('b'));
        assert!(app.flash.as_ref().is_some_and(|f| f.text == "bubbles" && !f.error));
        key(&mut app, KeyCode::Char('p'));
        assert!(app.flash.as_ref().is_some_and(|f| f.error && f.text.contains("needs 2 pearls")));

        // ~ writes a suggestion for the keeper.
        key(&mut app, KeyCode::Char('~'));
        for c in "a turtle".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.game.as_ref().unwrap().pending_suggestions().unwrap().len(), 1);
        key(&mut app, KeyCode::Esc);
        assert!(!app.world_mode);
    }

    #[test]
    fn coach_view_shows_decisions_and_chat_hint() {
        use dwa_core::agent::{Action, AgentReply, Decision};
        let svc = Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(FixedClock::new(1_800_000_000)));
        let mut app = app::App::new(svc, None);
        let reply = AgentReply {
            message: "Timer core is too big. Split it so each session has one finish line.".into(),
            decisions: vec![
                Decision {
                    text: "Split into events, fold and storage".into(),
                    action: Some(Action::SplitTask { task_id: 1, titles: vec!["a".into(), "b".into()] }),
                },
                Decision { text: "No research next session".into(), action: None },
            ],
            tags: vec!["too-big".into()],
            trends: vec!["Big tasks stall the first FU".into()],
        };
        app.mode = app::Mode::Agent(app::AgentView {
            report_id: 1,
            items: vec![app::Item::Agent(reply.clone())],
            reply: Some(reply),
            input: input::Input { text: "why not".into(), cursor: 7 },
            pending: None,
            error: None,
            scroll: 0,
        });
        let out = render(&app);
        println!("{out}");
        assert!(out.contains("1. Split into events, fold"));
        assert!(out.contains("#too-big"));
        assert!(out.contains("trend: Big tasks stall"));
        assert!(out.contains("type to chat"));
        assert!(out.contains("› why not"));
    }
}
