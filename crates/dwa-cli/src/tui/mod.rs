//! Interactive TUI.

mod app;
mod input;
mod menu;
mod onboard;
mod ui;

use crate::Svc;
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::time::Duration;

/// The TUI; hands sync back for the last push.
pub fn run(svc: Svc, sync: Option<crate::sync::Live>) -> (Result<()>, Option<crate::sync::Live>) {
    let game = crate::idle::open_game().ok();
    let mut app = app::App::new(svc, game);
    app.sync = sync;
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
    (result, app.sync.take())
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
    use std::sync::Arc;

    fn render(app: &app::App) -> String {
        render_at(app, 36, 26)
    }

    fn render_at(app: &app::App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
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

    fn typ(app: &mut app::App, s: &str) {
        for c in s.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    fn service(clock: &Arc<FixedClock>) -> Svc {
        Service::new(dwa_store::SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()))
    }

    fn clock() -> Arc<FixedClock> {
        Arc::new(FixedClock::new(1_800_000_000))
    }

    fn flash(app: &app::App) -> String {
        app.flash.as_ref().map(|f| f.text.clone()).unwrap_or_default()
    }

    #[test]
    fn start_menu_session_and_report() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::DailyTarget { target_fu: 8 }).unwrap();
        svc.add_domain("guitar", StrategyKind::comeback()).unwrap();
        svc.add_project("work", "dwa", None, None).unwrap();
        svc.add_task("dwa", "Timer core").unwrap();
        let mut app = app::App::new(svc, Some(dwa_idle::store::Game::open_in_memory().unwrap()));

        // The app opens in start mode: the domains float at the top right, the day's
        // progress under each one; the main menu is at the bottom.
        let home = render(&app);
        println!("{home}\n");
        assert!(home.contains("start in"));
        assert!(home.contains("1  work"));
        assert!(home.contains("○○ ○○ ○○ ○○"), "8 FU = 4 FS, under the domain");
        assert!(home.contains("2  guitar"));
        assert!(home.contains("s start"));
        assert!(home.contains("p projects"));

        // ↓ selects, the number picks. Start with autocomplete: "@d" + Tab -> "@dwa ".
        key(&mut app, KeyCode::Down);
        assert_eq!(app.selected, 1);
        key(&mut app, KeyCode::Char('1'));
        typ(&mut app, "fix @d");
        assert!(render(&app).contains("@dwa"));
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Char('/'));
        assert!(render(&app).contains("@dwa/timer-core"));
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Enter);

        // Session mode: no floating menu, the session's keys in the main menu.
        let running = render(&app);
        println!("{running}\n");
        assert!(running.contains("FOCUS 1/2"));
        assert!(running.contains("45:00 left"));
        assert!(running.contains("fix @dwa/timer-core"));
        assert!(running.contains("today ○○ ○○ ○○ ○○"));
        assert!(!running.contains("start in"));
        assert!(running.contains("s session"));
        assert!(running.contains("␣ pause"));
        assert!(running.contains("x stop"));

        // Stopping while watching opens the report editor, which says which session it's about.
        c.advance(600);
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Char('x'));
        app.refresh();
        let report = render(&app);
        println!("{report}\n");
        assert!(report.contains("REPORT · work · @dwa ·"));
        assert!(report.contains("today"));

        // Esc leaves it for later: the main menu offers it with the same label.
        key(&mut app, KeyCode::Esc);
        let later = render(&app);
        println!("{later}\n");
        assert!(later.contains("r report work · @dwa"));
        key(&mut app, KeyCode::Char('?'));
        assert!(render(&app).contains("keep talking"));
    }

    #[test]
    fn short_panes_and_nudges() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::DailyTarget { target_fu: 6 }).unwrap();
        svc.add_domain("guitar", StrategyKind::comeback()).unwrap();
        svc.add_domain("writing", StrategyKind::DailyTarget { target_fu: 3 }).unwrap();
        let game = dwa_idle::store::Game::open_in_memory().unwrap();
        game.genesis(dwa_idle::seeds::aquarium(), "app", "x", svc.now()).unwrap();
        let mut app = app::App::new(svc, Some(game));
        let tall = render(&app);
        println!("{tall}\n");
        assert!(tall.contains("○○ ○○ ○○"), "6 FU = 3 FS, grouped in pairs");
        assert!(tall.contains("○○ ○"), "3 FU = 1.5 FS");
        assert!(tall.contains("3 FS today"), "the selected domain's nudge");
        assert!(tall.contains("AQUARIUM"), "the world under the menu");

        // A short pane: every domain stays, the nudge gives way.
        let short = render_at(&app, 36, 14);
        println!("{short}");
        for d in ["work", "guitar", "writing"] {
            assert!(short.contains(d), "{d} is visible");
        }
        assert!(!short.contains("3 FS today"));
        key(&mut app, KeyCode::Up);
        assert_eq!(app.selected, 2, "↑ wraps around");
    }

    #[test]
    fn first_run_onboarding() {
        let c = clock();
        let mut app = app::App::new(service(&c), Some(dwa_idle::store::Game::open_in_memory().unwrap()));
        assert!(render(&app).contains("WELCOME"));

        typ(&mut app, "Work");
        key(&mut app, KeyCode::Enter);
        assert!(render(&app).contains("HOW SHOULD WORK WORK?"));
        key(&mut app, KeyCode::Char('1'));
        key(&mut app, KeyCode::Backspace);
        typ(&mut app, "3");
        key(&mut app, KeyCode::Enter);
        assert!(render(&app).contains("+ work added (3 FS a day)"));

        key(&mut app, KeyCode::Char('y'));
        typ(&mut app, "guitar");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('2'));
        key(&mut app, KeyCode::Char('n'));
        assert!(render(&app).contains("ONE MORE THING"));

        key(&mut app, KeyCode::Char('0'));
        let home = render(&app);
        println!("{home}");
        assert!(home.contains("AQUARIUM"));
        assert!(home.contains("1  work"));
        assert_eq!(app.svc.domains().unwrap().len(), 2);
    }

    #[test]
    fn delete_domain_asks_first() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::Free).unwrap();
        svc.add_domain("old", StrategyKind::Free).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char('D'));
        assert!(render(&app).contains("Delete old with 0 session(s)"));
        key(&mut app, KeyCode::Char('n'));
        assert_eq!(app.svc.domains().unwrap().len(), 2, "any other key keeps it");
        key(&mut app, KeyCode::Char('D'));
        key(&mut app, KeyCode::Char('y'));
        assert_eq!(app.svc.domains().unwrap().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["work"]);
    }

    #[test]
    fn world_mode_lists_controls_and_suggestions() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::Free).unwrap();
        let mut app = app::App::new(svc, Some(dwa_idle::store::Game::open_in_memory().unwrap()));
        assert!(render(&app).contains("No world yet."));

        // g: without a world the floating menu lists seeds; 0 is the offline aquarium.
        key(&mut app, KeyCode::Char('g'));
        let seeds = render(&app);
        println!("{seeds}\n");
        assert!(seeds.contains("grow a world"));
        assert!(seeds.contains("0  aquarium"));
        assert!(seeds.contains("g world"), "the current mode is highlighted in the main menu");
        key(&mut app, KeyCode::Char('0'));

        // Now the controls, numbered; the suggestion is the last item.
        let world = render(&app);
        println!("{world}\n");
        assert!(world.contains("controls"));
        assert!(world.contains("1  feed"));
        assert!(world.contains("suggest something"));
        assert!(world.contains("tend now"), "the keeper on demand, before the suggestion");
        let menu = app.menu().unwrap();
        let plant = menu.items.iter().position(|i| i.label.starts_with("plant weed")).unwrap();
        assert!(menu.items[plant].dim, "can't afford it yet");
        let bubbles = menu.items.iter().position(|i| i.label == "bubbles").unwrap();
        key(&mut app, KeyCode::Char(char::from_digit(bubbles as u32 + 1, 10).unwrap()));
        assert_eq!(flash(&app), "bubbles");
        key(&mut app, KeyCode::Char(char::from_digit(plant as u32 + 1, 10).unwrap()));
        assert!(app.flash.as_ref().is_some_and(|f| f.error && f.text.contains("needs 2 pearls")));

        let last = menu.items.len() as u32;
        key(&mut app, KeyCode::Char(char::from_digit(last, 10).unwrap()));
        typ(&mut app, "a turtle");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.game.as_ref().unwrap().pending_suggestions().unwrap().len(), 1);
        assert_eq!(app.view, app::View::World, "back in world mode after the editor");
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.view, app::View::Main);
    }

    #[test]
    fn resource_bar_boxes_overflow_and_blink() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::Free).unwrap();
        let game = dwa_idle::store::Game::open_in_memory().unwrap();
        let mut spec = dwa_idle::seeds::aquarium();
        // A fourth indicator, the least important.
        spec.indicators.push(dwa_idle::spec::Indicator { label: "focus".into(), value: "{focus}m".into(), kind: None, color: None, priority: 9 });
        game.genesis(spec, "app", "x", svc.now()).unwrap();
        let mut app = app::App::new(svc, Some(game));
        key(&mut app, KeyCode::Char('g'));

        // Resources (pearls, food: the controls spend them) on a line above the scene, stats
        // (fish, focus) on a line under it. The title shows the next goal.
        let line_of = |screen: &str, needle: &str| screen.lines().position(|l| l.contains(needle)).unwrap_or(usize::MAX);
        let wide = render_at(&app, 60, 30);
        println!("{wide}\n");
        assert!(wide.contains("AQUARIUM · goal 1/7: Hatch a school (fish 3/5)"));
        let (res, ground, stats) = (line_of(&wide, "[pearls 0] [food 2]"), line_of(&wide, "__/"), line_of(&wide, "[fish 3] [focus 0m]"));
        assert!(res < ground && ground < stats && stats != usize::MAX, "resources {res}, ground {ground}, stats {stats}");

        // Start mode: the floating menu starts under the resources line, so it stays readable.
        key(&mut app, KeyCode::Esc);
        let home = render(&app);
        println!("{home}\n");
        assert!(line_of(&home, "[pearls 0] [food 2]") < line_of(&home, "start in"));
        assert!(home.contains("[fish 3] [focus 0m]"));

        // Narrow: each line hides its highest priority number first, `[+N]` counts them.
        let narrow = render_at(&app, 20, 30);
        println!("{narrow}\n");
        assert!(narrow.contains("[fish 3] [+1]"));
        assert!(narrow.contains("[pearls 0] [+1]"));
        // In world mode the lines wrap before hiding anything.
        key(&mut app, KeyCode::Char('g'));
        let world = render_at(&app, 20, 30);
        println!("{world}\n");
        assert!(world.contains("[focus 0m]") && world.contains("[food 2]"));
        assert!(!world.contains("[+"));
        key(&mut app, KeyCode::Esc);

        // A short pane: the scene is cropped from the top, both lines stay.
        let short = render_at(&app, 44, 12);
        println!("{short}\n");
        assert!(short.contains("[fish 3] [focus 0m]") && short.contains("[pearls 0] [food 2]"));

        // Feeding spends food: its box blinks for a moment, and so do the bubbles it makes.
        c.advance(5);
        app.refresh();
        assert!(app.entity_lit.is_empty(), "nothing new at first sight");
        key(&mut app, KeyCode::Char('g'));
        key(&mut app, KeyCode::Char('1'));
        assert!(app.gauge_changed.contains_key("food"));
        assert!(!app.gauge_changed.contains_key("pearls"));
        let world = app.world.as_ref().unwrap();
        let lit: Vec<&str> = world.state.entities.iter().filter(|e| app.entity_lit.contains_key(&e.id)).map(|e| e.kind.as_str()).collect();
        assert_eq!(lit, vec!["bubble"; 3]);
    }

    #[test]
    fn end_early_and_report_before_the_long_break() {
        let c = clock();
        let svc = service(&c).with_time_scale(60);
        svc.add_domain("work", StrategyKind::DailyTarget { target_fu: 4 }).unwrap();
        svc.set_setting("agent.enabled", Some("false")).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        assert!(app.menu().is_none(), "no floating menu while the session runs");

        // Paused: the floating menu offers to end the focus unit early.
        c.advance(10);
        key(&mut app, KeyCode::Char(' '));
        let paused = render(&app);
        println!("{paused}\n");
        assert!(paused.contains("paused") && paused.contains("end it now"));
        assert!(paused.contains("keeps 00:10"));
        assert!(paused.contains("‖ 00:35"), "the session's clock stays in sight");
        key(&mut app, KeyCode::Char('2'));
        assert!(render(&app).contains("SHORT BREAK"));
        assert_eq!(app.ov.as_ref().unwrap().rows[0].today.done_fu, 1, "it counts");

        // The last focus unit ends: the report comes first, the long break waits for it.
        key(&mut app, KeyCode::Char('n'));
        c.advance(46);
        app.tick();
        let splash = render(&app);
        println!("{splash}\n");
        assert!(splash.contains("your report, then the long") && splash.contains("n: report"));
        key(&mut app, KeyCode::Char('n'));
        assert!(matches!(&app.mode, app::Mode::Edit(ed) if matches!(ed.purpose, app::Purpose::Report { then_break: true, .. })));
        let v = app.active().unwrap();
        assert_eq!((v.state.current().unwrap().kind, v.state.status), (dwa_core::model::PhaseKind::LongBreak, dwa_core::timer::Status::Paused));
        let editor = render(&app);
        println!("{editor}\n");
        assert!(editor.contains("then the long break"));
        c.advance(60);
        typ(&mut app, "went well");
        key(&mut app, KeyCode::Enter);
        let v = app.active().unwrap();
        assert_eq!(v.state.status, dwa_core::timer::Status::Running, "the long break started");
        assert_eq!(v.state.current().unwrap().active, 0, "writing the report took none of it");
        assert!(flash(&app).contains("enjoy the long break"));

        // The session ends: the report is in, nothing more to ask.
        app.svc.advance().unwrap();
        app.refresh();
        assert!(matches!(app.mode, app::Mode::Home));
    }

    #[test]
    fn the_status_bar_shows_the_keeper_at_work() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::Free).unwrap();
        let game = dwa_idle::store::Game::open_in_memory().unwrap();
        // The background process claims the keeper and reports where it is.
        assert!(game.claim_keeper("building a space station", svc.now()).unwrap());
        game.keeper_stage("writing the world · 8.1k chars", svc.now() + 200).unwrap();
        let mut app = app::App::new(svc, Some(game));
        c.advance(250);
        app.refresh();
        let screen = render_at(&app, 80, 26);
        println!("{screen}\n");
        assert!(screen.contains("keeper · building a space station · 04:10 · writing the world · 8.1k chars"));
        assert!(screen.contains("The keeper is building your world"), "instead of `No world yet`");

        // It stops beating (the process died): the bar goes, and says so.
        c.advance(dwa_idle::store::KEEPER_TIMEOUT);
        app.refresh();
        assert!(app.keeper.is_none() && !render_at(&app, 80, 26).contains("keeper ·"));
        assert!(flash(&app).contains("stopped without finishing"), "{}", flash(&app));

        // A run that fails says why.
        let now = app.svc.now();
        let game = app.game.as_ref().unwrap();
        assert!(game.claim_keeper("tending the world", now).unwrap());
        app.refresh();
        assert!(app.keeper.is_some());
        app.game.as_ref().unwrap().release_keeper(Err("the keeper's world was rejected 3 times")).unwrap();
        app.refresh();
        assert!(flash(&app).contains("keeper: the keeper's world was rejected 3 times"));
    }

    #[test]
    fn projects_and_tasks() {
        let c = clock();
        let svc = service(&c);
        svc.add_domain("work", StrategyKind::Free).unwrap();
        svc.add_domain("guitar", StrategyKind::Free).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Char('p'));
        let empty = render(&app);
        println!("{empty}\n");
        assert!(empty.contains("no projects yet"));
        assert!(empty.contains("n new"));

        // n: a new project; Tab picks its domain.
        key(&mut app, KeyCode::Char('n'));
        key(&mut app, KeyCode::Tab);
        assert!(render(&app).contains("NEW PROJECT · guitar"));
        typ(&mut app, "Scales");
        key(&mut app, KeyCode::Enter);
        let list = render(&app);
        println!("{list}\n");
        assert!(list.contains("1  @scales"));
        assert!(list.contains("guitar"));

        // r: rename (prefilled).
        key(&mut app, KeyCode::Char('r'));
        assert!(render(&app).contains("› scales"));
        typ(&mut app, "-and-arpeggios");
        key(&mut app, KeyCode::Enter);
        assert!(render(&app).contains("@scales-and-arpeggios"));

        // t (or the number): its tasks. n adds, c finishes (done ones go last), d deletes.
        key(&mut app, KeyCode::Char('t'));
        key(&mut app, KeyCode::Char('n'));
        typ(&mut app, "C major");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('n'));
        typ(&mut app, "G major");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('c'));
        let tasks = render(&app);
        println!("{tasks}\n");
        assert!(tasks.contains("1  G major"));
        assert!(tasks.lines().any(|l| l.contains("2  C major") && l.contains("done ✓")));
        key(&mut app, KeyCode::Char('d'));
        key(&mut app, KeyCode::Char('y'));
        assert_eq!(app.menu().unwrap().items.len(), 1);

        // Picking a task starts a session on it.
        key(&mut app, KeyCode::Char('1'));
        let goal = render(&app);
        println!("{goal}\n");
        assert!(goal.contains("GOAL · guitar"));
        assert!(goal.contains("@scales-and-arpeggios/c-major"));
        key(&mut app, KeyCode::Esc);

        // Esc goes up a level; d deletes the project (its history stays).
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.view, app::View::Projects);
        key(&mut app, KeyCode::Char('d'));
        assert!(render(&app).contains("history"));
        key(&mut app, KeyCode::Char('y'));
        assert!(render(&app).contains("no projects yet"));
    }

    #[test]
    fn file_a_ticket_from_the_tui() {
        let c = clock();
        let svc = service(&c).with_tickets(Box::new(dwa_tickets::sqlite::SqliteBoard::open_in_memory().unwrap()));
        svc.add_domain("work", StrategyKind::Free).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Char('t'));
        key(&mut app, KeyCode::Tab); // feature -> bug
        typ(&mut app, "Timer drifts after sleep");
        assert!(render(&app).contains("TICKET · bug"));
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "lost 3 minutes");
        assert!(render(&app).contains("Timer drifts after sleep"), "the title stays visible");
        key(&mut app, KeyCode::Enter);
        assert!(flash(&app).contains("ticket 1 raised"));
        let t = &app.svc.tickets(false).unwrap()[0];
        assert_eq!((t.kind, t.title.as_str(), t.body.as_str(), t.source), (dwa_tickets::Kind::Bug, "Timer drifts after sleep", "lost 3 minutes", dwa_tickets::Source::User));

        // The same title again is a vote; an empty title cancels.
        key(&mut app, KeyCode::Char('t'));
        typ(&mut app, "timer drifts after sleep!");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        assert!(flash(&app).contains("already open: voted (2 votes)"));
        key(&mut app, KeyCode::Char('t'));
        key(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, app::Mode::Home));
        assert_eq!(app.svc.tickets(false).unwrap().len(), 1);
    }

    #[test]
    fn ticket_key_without_a_board() {
        let c = clock();
        let mut app = app::App::new(service(&c), None);
        app.mode = app::Mode::Home;
        key(&mut app, KeyCode::Char('t'));
        assert!(matches!(app.mode, app::Mode::Home));
        assert!(app.flash.as_ref().is_some_and(|f| f.error && f.text.contains("no ticket board")));
    }

    #[test]
    fn phase_end_splash_in_test_mode() {
        let c = clock();
        let svc = service(&c).with_time_scale(60);
        svc.add_domain("work", StrategyKind::DailyTarget { target_fu: 4 }).unwrap();
        let mut app = app::App::new(svc, None);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        let running = render(&app);
        println!("{running}\n");
        assert!(running.contains("TEST"), "test mode is visible");
        assert!(running.contains("00:45 left"), "45 minutes last 45 seconds");

        // The focus unit ends: a full-screen card with the overrun clock.
        c.advance(47);
        app.tick();
        assert!(matches!(app.mode, app::Mode::Splash));
        let splash = render(&app);
        println!("{splash}\n");
        assert!(splash.contains("FOCUS UNIT"));
        assert!(splash.contains("next: short break"));
        assert!(splash.contains("█"), "the overrun clock in block digits");

        // Any key goes back; the splash doesn't come back for the same end.
        key(&mut app, KeyCode::Char('j'));
        assert!(matches!(app.mode, app::Mode::Home));
        app.refresh();
        assert!(matches!(app.mode, app::Mode::Home));
        assert!(render(&app).contains("done +00:02"));

        // +5 minutes is 5 seconds; its end is a new splash. `n` on it starts the next phase.
        key(&mut app, KeyCode::Char('e'));
        c.advance(6);
        app.tick();
        assert!(matches!(app.mode, app::Mode::Splash));
        key(&mut app, KeyCode::Char('n'));
        assert!(matches!(app.mode, app::Mode::Home));
        assert!(render(&app).contains("SHORT BREAK"));

        // `n` in another pane clears the splash.
        c.advance(6);
        app.tick();
        assert!(matches!(app.mode, app::Mode::Splash));
        app.svc.advance().unwrap(); // short break -> focus 2
        app.refresh();
        assert!(matches!(app.mode, app::Mode::Home));

        // The last phase ending is the end of the focus session.
        app.svc.advance().unwrap(); // focus 2 -> long break
        c.advance(30);
        app.refresh();
        let fs = render(&app);
        println!("{fs}");
        assert!(fs.contains("FOCUS SESSION"));
        assert!(fs.contains("time for the report"));
    }

    #[test]
    fn coach_view_shows_decisions_and_chat_hint() {
        use dwa_core::agent::{Action, AgentReply, Decision};
        let c = clock();
        let mut app = app::App::new(service(&c), None);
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
            then_break: false,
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
