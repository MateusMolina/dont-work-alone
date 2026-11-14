use dwa_core::agent::{Action, AgentReply, Decision};
use dwa_core::model::*;
use dwa_core::service::{Notification, Service};
use dwa_core::strategy::StrategyKind;
use dwa_core::time::FixedClock;
use dwa_core::timer::Status;
use dwa_store::SqliteStore;
use std::sync::Arc;

const T0: i64 = 1_800_000_000; // a fixed point in time, 2027-01-15 08:00 UTC

fn svc() -> (Service<SqliteStore>, Arc<FixedClock>) {
    let clock = Arc::new(FixedClock::new(T0));
    let s = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()));
    (s, clock)
}

fn short(s: &Service<SqliteStore>, name: &str) {
    let mut d = s.domain(name).unwrap();
    d.durations = Durations { fu_secs: 100, sb_secs: 10, lb_secs: 50 };
    s.update_domain(&d).unwrap();
}

#[test]
fn worker_day() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::DailyTarget { target_fu: 8 }).unwrap();
    short(&s, "work");
    s.add_project("work", "dwa", None, None).unwrap();

    // Domain is inferred from the project; the task is created from the mention.
    let v = s.start(None, "fix @dwa/timer-bug #rust").unwrap();
    assert_eq!(v.domain.name, "work");
    assert_eq!(v.project.as_ref().unwrap().slug, "dwa");
    let task = v.task.clone().unwrap();
    assert_eq!((task.title.as_str(), task.status), ("Timer bug", TaskStatus::Doing));
    assert_eq!(v.session.plan.phases.len(), 4);
    assert!(s.start(Some("work"), "again").is_err(), "one session at a time");

    // Phase ends: overrun, announced once.
    clock.advance(120);
    assert_eq!(s.active().unwrap().unwrap().state.status, Status::Overrun);
    assert_eq!(s.tick().unwrap(), Some(Notification::Visual));
    assert_eq!(s.tick().unwrap(), None);

    s.log("found the race in @timer-bug #insight").unwrap();
    s.advance().unwrap(); // short break
    clock.advance(10);
    s.advance().unwrap(); // second FU
    clock.advance(50);
    s.pause().unwrap();
    clock.advance(1000);
    s.resume().unwrap();
    clock.advance(50);
    let v = s.advance().unwrap(); // long break
    assert_eq!(v.state.completed_focus().len(), 2);

    let ov = s.overview().unwrap();
    assert_eq!(ov.rows[0].today.done_fu, 2);
    assert_eq!(ov.rows[0].today.target_fu, Some(8));

    // Flexible goal: meetings today.
    s.adjust_goal("work", -4).unwrap();
    let t = s.set_goal("work", Some(2)).unwrap();
    assert!(t.target_reached());

    s.advance().unwrap();
    assert!(s.active().unwrap().is_none());
    assert!(s.report_due().unwrap().is_some());
}

#[test]
fn report_before_the_long_break_and_ending_early() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    short(&s, "work");
    s.start(Some("work"), "write").unwrap();
    clock.advance(40);
    // Ending a focus unit early counts it, with the time spent.
    let v = s.end_early().unwrap();
    assert_eq!(v.state.completed_focus(), vec![T0 + 40]);
    assert_eq!(v.state.phases[0].planned, 40);
    assert!(s.report_due().unwrap().is_none(), "a focus unit is still ahead");
    clock.advance(10);
    let v = s.advance().unwrap(); // the last focus unit
    assert!(v.report_before_break() && !v.focus_done());
    clock.advance(100);
    // Its time is up: the report is due now, before the long break.
    let due = s.report_due().unwrap().expect("due before the long break");
    assert!(due.state.is_active() && due.focus_done());
    s.write_report(None, "went well").unwrap();
    assert!(s.report_due().unwrap().is_none());
    let v = s.advance().unwrap();
    assert_eq!(v.state.current().unwrap().kind, PhaseKind::LongBreak);
    assert!(!v.report_before_break());
    let acts = s.activity_since(T0).unwrap();
    let minutes: Vec<u32> = acts
        .iter()
        .filter_map(|a| match a.kind {
            dwa_core::service::ActivityKind::FuCompleted { minutes } => Some(minutes),
            _ => None,
        })
        .collect();
    assert_eq!(minutes, vec![0, 1], "40s and 100s of focus, in whole minutes");
}

#[test]
fn notification_policy_and_quiet_mode() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    short(&s, "work");
    let mut d = s.domain("work").unwrap();
    d.notify = NotifyPolicy::Os;
    s.update_domain(&d).unwrap();

    s.start(None, "").unwrap();
    clock.advance(100);
    assert!(matches!(s.tick().unwrap(), Some(Notification::Os { .. })));
    s.advance().unwrap();
    s.set_quiet(Some(3600)).unwrap();
    clock.advance(10);
    assert_eq!(s.tick().unwrap(), Some(Notification::Visual), "quiet mode only allows visual");
}

#[test]
fn intuitive_completion() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    s.add_project("work", "alpha", None, None).unwrap();
    s.add_project("work", "beta", None, None).unwrap();
    s.add_task("alpha", "Write docs").unwrap();
    s.add_task("beta", "Write tests").unwrap();
    s.add_task("beta", "Deploy").unwrap();

    // Most recent focus first: beta was focused on last.
    s.start(None, "@alpha").unwrap();
    s.stop().unwrap();
    clock.advance(10);
    s.start(None, "@beta/deploy").unwrap();
    s.stop().unwrap();

    let c = s.complete("@", 1).unwrap();
    assert_eq!(c[0].replacement, "@beta");
    assert_eq!(c[1].replacement, "@alpha");

    // Context from the typed project filters tasks.
    let c = s.complete("@beta/wr", 8).unwrap();
    assert_eq!(c.iter().map(|c| c.replacement.as_str()).collect::<Vec<_>>(), vec!["@beta/write-tests"]);

    // An earlier project mention is context for a bare @task.
    let text = "on @alpha then @wri";
    let c = s.complete(text, text.len()).unwrap();
    assert_eq!(c[0].replacement, "@write-docs");

    let r = s.resolve("on @alpha then @write-docs", false).unwrap();
    assert_eq!(r.mentions.len(), 2);
    assert!(r.task_id.is_some());
    assert!(s.resolve("@nope", false).unwrap().unresolved.contains(&"@nope".to_string()));
}

#[test]
fn report_agent_loop() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    short(&s, "work");
    s.add_project("work", "dwa", None, None).unwrap();
    let v = s.start(None, "@dwa/big-thing").unwrap();
    let task = v.task.unwrap();
    clock.advance(100);
    s.log("this is huge").unwrap();
    s.stop().unwrap();

    let r = s.write_report(None, "Too big, barely started #meh").unwrap();
    let ctx = s.report_context(r.id).unwrap();
    assert!(ctx.contains(&format!("task_id {}", task.id)));
    assert!(ctx.contains("this is huge"));

    let req = s.agent_request(r.id, None).unwrap();
    assert!(req.conversation.is_none());

    let reply = AgentReply {
        message: "Split it.".into(),
        decisions: vec![
            Decision {
                text: "Split into design and build".into(),
                action: Some(Action::SplitTask { task_id: task.id, titles: vec!["Design".into(), "Build".into()] }),
            },
            Decision { text: "Take a walk".into(), action: None },
            Decision { text: "Rename".into(), action: Some(Action::RenameTask { task_id: 999, title: "x".into() }) },
        ],
        tags: vec!["too-big".into()],
        trends: vec!["Big tasks stall the first FU".into()],
    };
    let rec = s.record_agent_reply(r.id, "conv-1", &reply).unwrap();
    assert_eq!(rec.new_tags, vec!["too-big"]);
    assert_eq!(rec.new_trends.len(), 1);
    // The same note is not logged twice.
    assert!(s.record_agent_reply(r.id, "conv-1", &reply).unwrap().new_trends.is_empty());

    // Chat continues the same conversation.
    let req = s.agent_request(r.id, Some("why split?")).unwrap();
    assert_eq!(req.conversation.as_deref(), Some("conv-1"));
    assert_eq!(req.message, "why split?");

    let out = s.apply_decisions(r.id, &reply, &[1, 2, 3]).unwrap();
    assert!(out[0].performed && out[0].result.is_ok());
    assert!(!out[1].performed);
    assert!(out[2].result.is_err(), "unknown task ids are rejected");
    assert_eq!(s.task(task.id).unwrap().status, TaskStatus::Split);
    let parts: Vec<_> = s.tasks(Some("dwa")).unwrap().into_iter().filter(|t| t.parent_id == Some(task.id)).collect();
    assert_eq!(parts.len(), 2);

    let tags = s.report_tags(r.id).unwrap();
    assert!(tags.contains(&("meh".into(), TagSource::User)));
    assert!(tags.contains(&("too-big".into(), TagSource::Agent)));
    assert_eq!(s.agent_turns(r.id).unwrap().len(), 6); // 2 agent, user, 3 actions
    assert!(s.tag_trends(30).unwrap().iter().any(|(t, _, _)| t == "too-big"));
}

#[test]
fn comeback_ramp_after_absence() {
    let (s, clock) = svc();
    s.add_domain("guitar", StrategyKind::comeback()).unwrap();
    let t = s.today_for(&s.domain("guitar").unwrap(), None).unwrap();
    assert_eq!(t.plan, Plan::single(15 * 60));
    assert_eq!(t.target_fu, None);

    s.start(None, "scales").unwrap();
    clock.advance(15 * 60);
    s.advance().unwrap();
    assert!(s.active().unwrap().is_none(), "warm-up is a single focus unit");

    clock.advance(100 * 86_400);
    let t = s.today_for(&s.domain("guitar").unwrap(), None).unwrap();
    assert_eq!(t.plan, Plan::single(15 * 60));
    assert!(t.nudge.contains("months"), "{}", t.nudge);
}

#[test]
fn project_strategy_override_and_settings() {
    let (s, _clock) = svc();
    s.add_domain("hobby", StrategyKind::comeback()).unwrap();
    let mut p = s.add_project("hobby", "novel", None, Some("2027-06-01")).unwrap();
    p.strategy = Some(StrategyKind::DailyTarget { target_fu: 2 });
    s.update_project(&p).unwrap();
    let ov = s.overview().unwrap();
    assert_eq!(ov.rows.len(), 2);
    assert_eq!(ov.rows[1].today.target_fu, Some(2));

    assert!(s.set_setting("day_start_hour", Some("25")).is_err());
    assert!(s.set_setting("bogus", Some("1")).is_err());
    s.set_setting("day_start_hour", Some("0")).unwrap();
    assert_eq!(s.day_start_hour(), 0);
}

#[test]
fn agent_context_includes_history_and_trends() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    s.add_domain("guitar", StrategyKind::comeback()).unwrap();
    short(&s, "work");
    s.add_project("work", "dwa", None, None).unwrap();
    s.set_setting("agent.history", Some("2")).unwrap();

    let mut reports = Vec::new();
    for (i, goal) in ["@dwa/one", "@dwa/two", "@dwa/three"].iter().enumerate() {
        s.start(Some("work"), goal).unwrap();
        clock.advance(100);
        s.stop().unwrap();
        reports.push(s.write_report(None, &format!("report number {i} #tag{i}")).unwrap());
        clock.advance(3600);
    }
    // Another domain's report must not leak into work's history.
    s.start(Some("guitar"), "scales").unwrap();
    s.stop().unwrap();
    s.write_report(None, "guitar report").unwrap();

    s.add_trend(Some("work"), "Mornings go better than afternoons", TagSource::User).unwrap();
    s.add_trend(None, "Global note", TagSource::User).unwrap();
    s.add_trend(Some("guitar"), "Guitar note", TagSource::User).unwrap();

    let ctx = s.report_context(reports[2].id).unwrap();
    println!("{ctx}");
    assert!(ctx.contains("Earlier reports in work"));
    assert!(ctx.contains("report number 1"), "previous report");
    assert!(ctx.contains("report number 0"), "the one before");
    assert!(!ctx.contains("report: report number 2"), "the current report is not history");
    assert!(!ctx.contains("guitar report"));
    assert!(ctx.contains("#tag1"));
    assert!(ctx.contains("Mornings go better"));
    assert!(ctx.contains("Global note"));
    assert!(!ctx.contains("Guitar note"));

    s.set_setting("agent.history", Some("1")).unwrap();
    let ctx = s.report_context(reports[2].id).unwrap();
    assert!(ctx.contains("report number 1") && !ctx.contains("report number 0"));
    assert!(s.set_setting("agent.history", Some("99")).is_err());

    let all = s.trends(None, 10).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(s.trends(Some("work"), 10).unwrap().len(), 2);
}

#[test]
fn tickets_live_on_a_separate_board() {
    use dwa_tickets::{sqlite::SqliteBoard, Kind, Source, Status};
    let clock = Arc::new(FixedClock::new(T0));
    let s = Service::new(SqliteStore::open_in_memory().unwrap(), Box::new(clock.clone()))
        .with_tickets(Box::new(SqliteBoard::open_in_memory().unwrap()));
    s.add_domain("work", StrategyKind::Free).unwrap();
    s.start(None, "").unwrap();
    s.stop().unwrap();
    let r1 = s.write_report(None, "I wish I could see last week's sessions").unwrap();

    // The agent sees an empty pool first.
    assert!(s.report_context(r1.id).unwrap().contains("Open tickets about the app: none yet."));

    let raise = AgentReply {
        decisions: vec![Decision {
            text: "Ticket: weekly history view".into(),
            action: Some(Action::RaiseTicket {
                kind: Kind::Feature,
                title: "Weekly history view".into(),
                body: "User wants to see last week's sessions".into(),
            }),
        }],
        ..Default::default()
    };
    s.record_agent_reply(r1.id, "conv-1", &raise).unwrap();
    let out = s.apply_decisions(r1.id, &raise, &[1]).unwrap();
    assert!(out[0].result.as_ref().unwrap().starts_with("raised ticket"), "{:?}", out[0].result);
    let t = s.tickets(false).unwrap().remove(0);
    assert_eq!((t.votes, t.source, t.app_version.as_str()), (1, Source::Agent, dwa_core::service::APP_VERSION));
    assert_eq!(s.ticket(t.id).unwrap().1[0].voter.as_deref(), Some("conv-1"), "voter is the conversation, not a user record");

    // A later conversation sees the pool with ids, and votes once.
    clock.advance(3600);
    s.start(None, "").unwrap();
    s.stop().unwrap();
    let r2 = s.write_report(None, "again no way to look back at the week").unwrap();
    let ctx = s.report_context(r2.id).unwrap();
    assert!(ctx.contains(&format!("ticket_id {}: [feature] Weekly history view · 1 vote(s)", t.id)), "{ctx}");
    let vote = AgentReply {
        decisions: vec![Decision {
            text: "Vote".into(),
            action: Some(Action::VoteTicket { ticket_id: t.id, reason: "asked again".into() }),
        }],
        ..Default::default()
    };
    s.record_agent_reply(r2.id, "conv-2", &vote).unwrap();
    assert!(s.apply_decisions(r2.id, &vote, &[1]).unwrap()[0].result.is_ok());
    assert!(s.apply_decisions(r2.id, &vote, &[1]).unwrap()[0].result.is_err(), "one vote per conversation");

    // Raising a duplicate title votes instead.
    let (same, new) = s.raise_ticket(Kind::Feature, "weekly HISTORY view!", "", Source::User, None).unwrap();
    assert!(!new);
    assert_eq!((same.id, same.votes), (t.id, 3));
    let (_, votes) = s.ticket(t.id).unwrap();
    assert_eq!(votes.iter().map(|v| v.reason.as_str()).collect::<Vec<_>>(), vec!["raised", "asked again", "raised again"]);

    // Closed tickets leave the pool and can't be voted on.
    s.set_ticket_status(t.id, Status::Closed).unwrap();
    assert!(s.tickets(false).unwrap().is_empty());
    assert_eq!(s.tickets(true).unwrap().len(), 1);
    assert!(s.vote_ticket(t.id, "", Source::User, None).is_err());
    let bad = AgentReply {
        decisions: vec![Decision { text: "Vote".into(), action: Some(Action::VoteTicket { ticket_id: 99, reason: "".into() }) }],
        ..Default::default()
    };
    assert!(s.apply_decisions(r2.id, &bad, &[1]).unwrap()[0].result.is_err());
}

#[test]
fn without_a_ticket_board_the_coach_is_told() {
    let (s, _clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    s.start(None, "").unwrap();
    s.stop().unwrap();
    let r = s.write_report(None, "x").unwrap();
    assert!(s.report_context(r.id).unwrap().contains("Ticket board: not connected."));
    let raise = AgentReply {
        decisions: vec![Decision {
            text: "t".into(),
            action: Some(Action::RaiseTicket { kind: dwa_tickets::Kind::Bug, title: "x".into(), body: "".into() }),
        }],
        ..Default::default()
    };
    let out = s.apply_decisions(r.id, &raise, &[1]).unwrap();
    assert_eq!(out[0].result.as_ref().unwrap_err(), "no ticket board connected");
    assert!(s.tickets(false).is_err());
}

#[test]
fn activity_feed() {
    use dwa_core::service::ActivityKind;
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    short(&s, "work");
    s.start(None, "").unwrap();
    clock.advance(100);
    s.advance().unwrap(); // short break
    clock.advance(10);
    s.advance().unwrap();
    clock.advance(40);
    s.stop().unwrap(); // second FU not completed
    s.write_report(None, "ok").unwrap();
    let feed = s.activity_since(T0).unwrap();
    let kinds: Vec<ActivityKind> = feed.iter().map(|a| a.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            ActivityKind::SessionStarted,
            ActivityKind::FuCompleted { minutes: 1 },
            ActivityKind::BreakStarted,
            ActivityKind::SessionFinished { focus_units: 1 },
            ActivityKind::ReportWritten,
        ]
    );
    assert_eq!(feed[1].at, T0 + 100);
    assert!(feed.iter().all(|a| a.domain == "work"));
    assert_eq!(s.activity_since(T0 + 101).unwrap().len(), 2, "finished + report");
    let json = serde_json::to_value(&feed[1]).unwrap();
    assert_eq!(json, serde_json::json!({"at": T0 + 100, "domain": "work", "type": "fu_completed", "minutes": 1}));
}

#[test]
fn delete_domain_removes_everything_in_it() {
    let (s, clock) = svc();
    s.add_domain("work", StrategyKind::Free).unwrap();
    s.add_domain("guitar", StrategyKind::comeback()).unwrap();
    short(&s, "work");
    s.add_project("work", "dwa", None, None).unwrap();
    let v = s.start(Some("work"), "fix @dwa/timer #rust").unwrap();
    let task = v.task.unwrap();
    s.split_task(task.id, &["a".into(), "b".into()]).unwrap();
    s.log("note @dwa #insight").unwrap();
    assert!(s.delete_domain("work").is_err(), "not while a session runs");
    clock.advance(100);
    s.stop().unwrap();
    let r = s.write_report(None, "done #ok").unwrap();
    s.record_agent_reply(r.id, "c", &AgentReply { trends: vec!["t".into()], ..Default::default() }).unwrap();
    s.set_goal("work", Some(2)).unwrap();
    s.start(Some("guitar"), "scales").unwrap();
    s.stop().unwrap();
    s.write_report(None, "guitar #music").unwrap();

    let (_, usage) = s.domain_usage("work").unwrap();
    assert_eq!((usage.sessions, usage.projects, usage.tasks, usage.reports), (1, 1, 3, 1));
    s.delete_domain("work").unwrap();

    assert!(s.domain("work").is_err());
    assert!(s.projects().unwrap().is_empty());
    assert!(s.tasks(None).unwrap().is_empty());
    assert!(s.trends(None, 10).unwrap().is_empty());
    let tags: Vec<String> = s.tag_trends(30).unwrap().into_iter().map(|(t, _, _)| t).collect();
    assert_eq!(tags, vec!["music"], "only the other domain's tags remain");
    assert_eq!(s.activity_since(0).unwrap().iter().filter(|a| a.domain == "work").count(), 0);
    assert_eq!(s.overview().unwrap().rows.len(), 1);
    // The other domain is untouched.
    assert_eq!(s.domain_usage("guitar").unwrap().1.reports, 1);
}
