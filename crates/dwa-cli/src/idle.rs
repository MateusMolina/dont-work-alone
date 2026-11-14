//! The idle world in the CLI: commands, the activity feed → game events bridge, and the
//! keeper (which runs as a detached background process so nothing waits for it).

use crate::style::{bold, dim, red};
use crate::Svc;
use anyhow::{anyhow, bail, Result};
use clap::Subcommand;
use dwa_agent_claude::ClaudeCli;
use dwa_core::agent::{AgentBackend, AgentRequest};
use dwa_core::service::{keys, ActivityKind};
use dwa_idle::keeper::{self, JsonAgent, KeeperRequest};
use dwa_idle::render::{hud, legend, render_wide, Frame};
use dwa_idle::seeds::{self, SEEDS};
use dwa_idle::sim::{EventKind, GameEvent, Outcome};
use dwa_idle::spec::{Color, WorldSpec};
use dwa_idle::store::{Game, World};
use dwa_idle::tend::TendReason;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum IdleCmd {
    /// Grow a new world from a seed theme (`dwa idle seeds`) or your own description
    New {
        theme: Vec<String>,
        /// Use the built-in aquarium instead of asking the keeper
        #[arg(long)]
        offline: bool,
        /// Model for the keeper (default: agent.model)
        #[arg(long)]
        model: Option<String>,
        /// Run in the background (used by the TUI)
        #[arg(long, hide = true)]
        quiet: bool,
        /// The keeper was claimed by whoever started this process
        #[arg(long, hide = true)]
        claimed: bool,
    },
    /// Print the world once
    Show,
    /// Watch the world move (control keys act, q quits)
    Watch,
    /// Use a control
    Press { key: String },
    /// A suggestion for the keeper
    Suggest { text: Vec<String> },
    /// Let the keeper evolve the world now
    Tend {
        #[arg(long)]
        model: Option<String>,
        /// Why now, told to the keeper (set by the app when it tends on its own)
        #[arg(long, hide = true, default_value = "manual")]
        reason: String,
        #[arg(long, hide = true)]
        quiet: bool,
        #[arg(long, hide = true)]
        claimed: bool,
    },
    /// World versions
    History,
    /// Go back to the previous version
    Undo,
    /// Print the world spec as JSON, or install one from a file
    Spec {
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Seed themes
    Seeds,
    /// `auto`: the keeper tends the world after every report; `off`: only on `dwa idle tend`
    Keeper { mode: Option<String> },
}

pub fn game_path() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("DWA_IDLE") {
        return Ok(PathBuf::from(p));
    }
    Ok(crate::paths::location()?.idle())
}

pub fn open_game() -> Result<Game> {
    Game::open(&game_path()?).map_err(|e| anyhow!(e))
}

/// The app's activity feed as game events.
pub fn activity(svc: &Svc, since: i64) -> Vec<GameEvent> {
    svc.activity_since(since)
        .unwrap_or_default()
        .into_iter()
        .map(|a| {
            let domain = a.domain;
            let kind = match a.kind {
                ActivityKind::SessionStarted => EventKind::SessionStarted { domain },
                ActivityKind::FuCompleted { minutes } => EventKind::FuCompleted { domain, minutes },
                ActivityKind::BreakStarted => EventKind::BreakStarted { domain },
                ActivityKind::SessionFinished { focus_units } => EventKind::SessionFinished { domain, focus_units },
                ActivityKind::ReportWritten => EventKind::ReportWritten { domain },
            };
            GameEvent { at: a.at, kind }
        })
        .collect()
}

/// Activity since the current world version (what the fold needs).
pub fn world_activity(svc: &Svc, game: &Game) -> Vec<GameEvent> {
    let since = game.latest().ok().flatten().map_or(svc.now(), |v| v.at);
    activity(svc, since)
}

pub fn world(svc: &Svc, game: &Game) -> Result<Option<World>> {
    game.world(&world_activity(svc, game), svc.now()).map_err(|e| anyhow!(e))
}

/// A short summary of recent focus for the keeper (no report text: that stays with the coach).
fn recent_summary(svc: &Svc) -> String {
    let now = svc.now();
    let week = activity(svc, now - 7 * 86_400);
    let fus: Vec<&GameEvent> = week.iter().filter(|e| matches!(e.kind, EventKind::FuCompleted { .. })).collect();
    let today_start = svc.today().start;
    let today = fus.iter().filter(|e| e.at >= today_start).count();
    let mut days: Vec<String> = fus.iter().map(|e| svc.day_key(e.at)).collect();
    days.dedup();
    let last = fus.last().map(|e| format!("; last focus unit {} min ago", (now - e.at) / 60)).unwrap_or_default();
    format!("{today} focus units today; {} in the last 7 days over {} days{last}", fus.len(), days.len())
}

struct KeeperAgent(ClaudeCli);

impl JsonAgent for KeeperAgent {
    fn ask(&self, conversation: Option<&str>, system: &str, message: &str, schema: &serde_json::Value) -> Result<(String, serde_json::Value), String> {
        let req = AgentRequest { conversation: conversation.map(str::to_string), system: system.into(), message: message.into() };
        self.0.turn_json(&req, schema).map_err(|e| e.to_string())
    }

    fn ask_with(
        &self,
        conversation: Option<&str>,
        system: &str,
        message: &str,
        schema: &serde_json::Value,
        on: &mut dyn FnMut(keeper::Output),
    ) -> Result<(String, serde_json::Value), String> {
        let req = AgentRequest { conversation: conversation.map(str::to_string), system: system.into(), message: message.into() };
        self.0
            .turn_json_streaming(&req, schema, &mut |s| {
                on(match s {
                    dwa_agent_claude::Stream::Thinking(n) => keeper::Output::Thinking(n),
                    dwa_agent_claude::Stream::Writing(n) => keeper::Output::Writing(n),
                })
            })
            .map_err(|e| e.to_string())
    }
}

fn agent(svc: &Svc, model: Option<String>) -> KeeperAgent {
    KeeperAgent(ClaudeCli::new(
        svc.setting(keys::AGENT_COMMAND).ok().flatten(),
        model.or_else(|| svc.setting(keys::AGENT_MODEL).ok().flatten()),
    ))
}

/// The open tickets, so the keeper reuses a title (a vote) instead of filing a duplicate.
fn ticket_context(svc: &Svc) -> String {
    let Ok(open) = svc.tickets(false) else {
        return "\n\nTicket board: not connected (send tickets: []).\n".into();
    };
    if open.is_empty() {
        return "\n\nOpen tickets about the app: none yet.\n".into();
    }
    let mut s = String::from("\n\nOpen tickets about the app (most voted first):\n");
    for t in open.iter().take(30) {
        s.push_str(&format!("- [{}] {} · {} vote(s)\n", t.kind, t.title, t.votes));
    }
    s
}

/// Files what the keeper asked the developer for; returns one line per ticket.
fn file_keeper_tickets(svc: &Svc, tickets: &[keeper::KeeperTicket], conversation: &str) -> Vec<String> {
    tickets
        .iter()
        .map(|t| {
            let kind = t.kind.parse().unwrap_or(dwa_tickets::Kind::Feature);
            match svc.raise_ticket(kind, &t.title, &t.body, dwa_tickets::Source::Keeper, Some(conversation.to_string())) {
                Ok((tk, true)) => format!("raised ticket {}: {}", tk.id, tk.title),
                Ok((tk, false)) => format!("voted for ticket {}: {} ({} votes)", tk.id, tk.title, tk.votes),
                Err(e) => format!("ticket \"{}\" not filed: {e}", t.title),
            }
        })
        .collect()
}

/// Beats for the keeper every few seconds from its own connection while it works (an agent
/// turn can take minutes without a word), until dropped.
struct Heartbeat(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Heartbeat {
    fn start() -> Result<Heartbeat> {
        use std::sync::atomic::Ordering;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let game = open_game()?;
        let flag = stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                let _ = game.keeper_beat(now_f64() as i64);
                for _ in 0..30 {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
        Ok(Heartbeat(stop))
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Runs the keeper in this process; records the outcome in the idle store, and where it is
/// while it works (the TUI shows it).
fn run_keeper(svc: &Svc, game: &Game, mut req: KeeperRequest, model: Option<String>, quiet: bool, task: &str, claimed: bool) -> Result<()> {
    if claimed {
        game.keeper_stage("starting", svc.now()).map_err(|e| anyhow!(e))?;
    } else if !game.claim_keeper(task, svc.now()).map_err(|e| anyhow!(e))? {
        bail!("the keeper is already at work");
    }
    let _beat = Heartbeat::start().ok();
    req.message.push_str(&ticket_context(svc));
    if !quiet {
        eprintln!("{}", dim("The keeper is at work. This can take several minutes…"));
    }
    let mut last: Option<(std::time::Instant, String)> = None;
    let result = keeper::run_with(&agent(svc, model), &req, &mut |p| {
        let stage = p.describe();
        // Output counts change many times a second: write them once a second.
        let streaming = matches!(p, keeper::Progress::Working { .. });
        if streaming && last.as_ref().is_some_and(|(t, _)| t.elapsed() < std::time::Duration::from_secs(1)) {
            return;
        }
        if last.as_ref().is_some_and(|(_, s)| *s == stage) {
            return;
        }
        let _ = game.keeper_stage(&stage, svc.now());
        if !quiet {
            eprint!("\r\x1b[2K{}", dim(&format!("keeper: {stage}")));
        }
        last = Some((std::time::Instant::now(), stage));
    });
    if !quiet {
        eprintln!();
    }
    match result {
        Ok(r) => {
            let v = game.apply_keeper(&r, &world_activity(svc, game), svc.now()).map_err(|e| anyhow!(e));
            match v {
                Ok(v) => {
                    let _ = game.release_keeper(Ok(&r.note));
                    let filed = file_keeper_tickets(svc, &r.tickets, &r.conversation);
                    if !quiet {
                        for f in &filed {
                            println!("{}", dim(&format!("keeper: {f}")));
                        }
                        println!("{} {}", bold(&format!("v{}", v.id)), r.note);
                        if r.attempts > 1 {
                            println!("{}", dim(&format!("(accepted after {} attempts)", r.attempts)));
                        }
                    }
                    Ok(())
                }
                Err(e) => {
                    let _ = game.release_keeper(Err(&e.to_string()));
                    Err(e)
                }
            }
        }
        Err(e) => {
            let _ = game.release_keeper(Err(&e));
            Err(anyhow!(e))
        }
    }
}

/// Starts the keeper in the background (`dwa idle new|tend ... --claimed`), claiming it here
/// first: its status shows at once, and a second one can't start in between.
pub fn spawn_keeper(game: &Game, now: i64, args: &[&str], task: &str) -> Result<()> {
    if !game.claim_keeper(task, now).map_err(|e| anyhow!(e))? {
        bail!("the keeper is already at work");
    }
    let mut args = args.to_vec();
    args.push("--claimed");
    if let Err(e) = spawn_detached(&args) {
        let _ = game.release_keeper(Err(&e.to_string()));
        return Err(e);
    }
    Ok(())
}

/// `a garden`, `an ant farm`; a description stays as it is.
pub fn article(theme: &str) -> String {
    let t = theme.trim();
    if t.contains(' ') {
        return t.to_string();
    }
    let an = t.starts_with(['a', 'e', 'i', 'o', 'u']);
    format!("{} {}", if an { "an" } else { "a" }, t.replace('-', " "))
}

/// Whether this process runs a keeper someone else claimed for it (`dwa idle new|tend --claimed`).
pub fn claimed(cmd: &IdleCmd) -> bool {
    matches!(cmd, IdleCmd::New { claimed: true, .. } | IdleCmd::Tend { claimed: true, .. })
}

/// The claim this process was started with (when the keeper was claimed: `keeper_running`).
/// Read before anything can fail; None if the idle world can't be opened.
pub fn current_claim() -> Option<String> {
    // Never create the data folder on the way (see `paths`).
    crate::paths::location().ok()?.check().ok()?;
    open_game().ok()?.setting("keeper_running").ok().flatten()
}

/// A claimed keeper failed before it could say so itself (it couldn't open the data, or
/// the world): records the error so the TUI shows it instead of "stopped without finishing".
/// Only while the claim is still `claim`: a keeper that already released it, or a newer
/// keeper, is left alone.
pub fn release_failed_claim(claim: Option<String>, err: &anyhow::Error) {
    let Some(claim) = claim else { return };
    let Ok(game) = open_game() else { return };
    if game.setting("keeper_running").ok().flatten().as_ref() == Some(&claim) {
        let _ = game.release_keeper(Err(&format!("{err:#}")));
    }
}

/// Where a background `dwa` writes: a fresh log next to the idle world, with a header line.
/// Without one (no data folder yet), nowhere.
fn background_log(args: &[&str]) -> Option<std::fs::File> {
    use std::io::Write;
    let path = crate::paths::location().ok()?.keeper_log();
    let mut f = std::fs::File::create(path).ok()?;
    let _ = writeln!(f, "{} dwa {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), args.join(" "));
    Some(f)
}

/// Starts `dwa <args>` detached, so it outlives this process and never blocks it. What it
/// prints goes to the keeper log (`dwa where`).
pub fn spawn_detached(args: &[&str]) -> Result<()> {
    use std::process::Stdio;
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    let log = background_log(args);
    let out = log.as_ref().and_then(|f| f.try_clone().ok()).map_or_else(Stdio::null, Stdio::from);
    let err = log.map_or_else(Stdio::null, Stdio::from);
    cmd.args(args).stdin(Stdio::null()).stdout(out).stderr(err);
    if crate::test_mode() {
        // The background keeper must work on the test world too.
        cmd.env(crate::TEST_ENV, "1");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()?;
    Ok(())
}

/// What the status bar says the keeper is doing: `tending the world: goal 3 was reached`.
fn tend_task(reason: &TendReason) -> String {
    format!("tending the world: {}", reason.describe())
}

/// After a report: if the keeper is on auto and has a reason to (see `dwa_idle::tend`), tend
/// the world in the background. Returns what to tell the user.
pub fn tend_after_report(svc: &Svc) -> Option<String> {
    tend_after_report_with(&open_game().ok()?, svc)
}

pub fn tend_after_report_with(game: &Game, svc: &Svc) -> Option<String> {
    let now = svc.now();
    if !game.keeper_auto() || !svc.agent_enabled() || game.keeper_busy(now) {
        return None;
    }
    let w = world(svc, game).ok().flatten()?;
    let last = game.last_tend().ok().flatten().unwrap_or(0);
    let fu = activity(svc, last + 1).iter().filter(|e| matches!(e.kind, EventKind::FuCompleted { .. })).count();
    let reason = game.tend_due(&w, fu, now).ok().flatten()?;
    tend_now(game, svc, &reason).ok()
}

/// Starts tending in the background for `reason`; returns what to tell the user.
pub fn tend_now(game: &Game, svc: &Svc, reason: &TendReason) -> Result<String> {
    spawn_keeper(game, svc.now(), &["idle", "tend", "--quiet", "--reason", &reason.key()], &tend_task(reason))?;
    Ok(format!("the keeper is tending your world: {}", reason.describe()))
}

/// Saves `~` suggestions from a report; returns the report text without them.
pub fn take_suggestions(svc: &Svc, text: &str) -> (String, usize) {
    match open_game() {
        Ok(game) => save_suggestions(&game, svc, text),
        Err(_) => (dwa_idle::split_suggestions(text).0, 0),
    }
}

pub fn save_suggestions(game: &Game, svc: &Svc, text: &str) -> (String, usize) {
    let (report, suggestions) = dwa_idle::split_suggestions(text);
    let saved = suggestions.iter().filter(|s| game.suggest(s, svc.now()).is_ok()).count();
    (report, saved)
}

/// Now in fractional seconds, for smooth animation.
pub fn now_secs() -> f64 {
    now_f64()
}

fn ansi(c: Option<Color>) -> &'static str {
    match c {
        Some(Color::Red) => "31",
        Some(Color::Green) => "32",
        Some(Color::Yellow) => "33",
        Some(Color::Blue) => "34",
        Some(Color::Magenta) => "35",
        Some(Color::Cyan) => "36",
        Some(Color::White) => "37",
        Some(Color::Gray) => "90",
        None => "0",
    }
}

fn frame_text(frame: &Frame, color: bool) -> Vec<String> {
    (0..frame.height)
        .map(|y| {
            if !color {
                return frame.row(y).iter().map(|c| c.ch).collect();
            }
            let mut s = String::new();
            let mut cur: Option<Option<Color>> = None;
            for c in frame.row(y) {
                if cur != Some(c.color) {
                    s.push_str(&format!("\x1b[{}m", ansi(c.color)));
                    cur = Some(c.color);
                }
                s.push(c.ch);
            }
            s.push_str("\x1b[0m");
            s
        })
        .collect()
}

fn now_f64() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn world_lines(svc: &Svc, game: &Game, w: &World, color: bool) -> Vec<String> {
    let now = svc.now();
    let spec: &WorldSpec = w.spec();
    let mut out = vec![bold(&spec.name)];
    out.extend(dwa_idle::render::goal_line(spec, &w.state).map(|g| dim(&g)));
    // Fill the terminal width (the scene tiles); fall back to the spec's width when not a terminal.
    let width = ratatui::crossterm::terminal::size().map_or(usize::from(spec.width), |(c, _)| usize::from(c).max(8));
    out.extend(frame_text(&render_wide(spec, &w.state, now_f64(), width), color));
    out.extend(hud(spec, &w.state, now).into_iter().map(|h| dim(&h)));
    let controls: Vec<String> = legend(spec, &w.state, now)
        .into_iter()
        .map(|(k, label, ok)| {
            let s = format!("[{k}] {label}");
            if ok {
                s
            } else {
                dim(&s)
            }
        })
        .collect();
    if !controls.is_empty() {
        out.push(controls.join("  "));
    }
    if let Ok(Some(k)) = game.keeper_status(now) {
        out.push(dim(&format!("keeper: {} · {}", k.task, k.stage)));
    } else if let Ok(Some(err)) = game.setting("keeper_error") {
        out.push(red(&format!("keeper: {err}")));
    }
    out
}

fn watch(svc: &Svc, game: &Game) -> Result<()> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
    use ratatui::crossterm::{cursor, execute, terminal};
    use std::io::Write;
    let mut out = std::io::stdout();
    terminal::enable_raw_mode()?;
    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;
    let mut msg = String::new();
    let result = (|| -> Result<()> {
        loop {
            let lines = match world(svc, game)? {
                Some(w) => world_lines(svc, game, &w, true),
                None => vec!["No world yet: `dwa idle new aquarium`".into()],
            };
            execute!(out, cursor::MoveTo(0, 0), terminal::Clear(terminal::ClearType::All))?;
            for l in lines.iter().chain(std::iter::once(&msg)).chain(std::iter::once(&dim("q quits"))) {
                write!(out, "{l}\r\n")?;
            }
            out.flush()?;
            if event::poll(std::time::Duration::from_millis(250))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind != KeyEventKind::Press {
                        continue;
                    }
                    match k.code {
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        KeyCode::Char(c) => {
                            msg = match game.press(&c.to_string(), &world_activity(svc, game), svc.now()) {
                                Ok(Outcome::Done(l)) => l,
                                Ok(Outcome::Denied(m)) => m,
                                Err(e) => e,
                            };
                        }
                        _ => {}
                    }
                }
            }
        }
    })();
    execute!(out, cursor::Show, terminal::LeaveAlternateScreen)?;
    terminal::disable_raw_mode()?;
    result
}

pub fn run(svc: &Svc, cmd: IdleCmd) -> Result<()> {
    let game = open_game()?;
    let color = crate::style::color();
    match cmd {
        IdleCmd::New { theme, offline, model, quiet, claimed } => {
            let theme = if theme.is_empty() { "aquarium".to_string() } else { theme.join(" ") };
            if offline {
                let v = game.genesis(seeds::aquarium(), "app", "the built-in aquarium", svc.now()).map_err(|e| anyhow!(e))?;
                println!("{} the built-in aquarium. `dwa idle watch` to look at it.", bold(&format!("v{}", v.id)));
            } else {
                // Only to say so: a new world never needs the current one (in the background,
                // a failure here would be lost and the keeper would never start).
                if !quiet && game.latest().map_err(|e| anyhow!(e))?.is_some() {
                    println!("{}", dim("Your current world stays in `dwa idle history`."));
                }
                run_keeper(svc, &game, game.genesis_request(&theme, svc.now()), model, quiet, &format!("building {}", article(&theme)), claimed)?;
            }
        }
        IdleCmd::Show => match world(svc, &game)? {
            Some(w) => world_lines(svc, &game, &w, color).iter().for_each(|l| println!("{l}")),
            None => println!("No world yet. `dwa idle new aquarium` (or `--offline` for the built-in one)."),
        },
        IdleCmd::Watch => watch(svc, &game)?,
        IdleCmd::Press { key } => match game.press(&key, &world_activity(svc, &game), svc.now()).map_err(|e| anyhow!(e))? {
            Outcome::Done(label) => println!("{label}"),
            Outcome::Denied(m) => bail!(m),
        },
        IdleCmd::Suggest { text } => {
            let id = game.suggest(&text.join(" "), svc.now()).map_err(|e| anyhow!(e))?;
            println!("suggestion {id} saved; the keeper sees it next time it tends the world");
        }
        IdleCmd::Tend { model, reason, quiet, claimed } => {
            let reason = TendReason::parse(&reason);
            let req = game
                .tend_request(&world_activity(svc, &game), &recent_summary(svc), &reason, svc.now())
                .map_err(|e| anyhow!(e))
                .and_then(|r| r.ok_or_else(|| anyhow!("no world yet: `dwa idle new aquarium`")));
            match req {
                Ok(req) => run_keeper(svc, &game, req, model, quiet, &tend_task(&reason), claimed)?,
                // Whoever claimed the keeper for us hears why (see `release_failed_claim`).
                Err(e) => return Err(e),
            }
        }
        IdleCmd::History => {
            for (id, at, author, note) in game.history(30).map_err(|e| anyhow!(e))? {
                println!("{} {}  {}", bold(&format!("v{id:<3}")), dim(&format!("{} {} {author:<7}", svc.day_key(at), svc.fmt_time(at))), note);
            }
        }
        IdleCmd::Undo => {
            let v = game.undo(&world_activity(svc, &game), svc.now()).map_err(|e| anyhow!(e))?;
            println!("{} {}", bold(&format!("v{}", v.id)), v.note);
        }
        IdleCmd::Spec { file } => match file {
            None => {
                let v = game.latest().map_err(|e| anyhow!(e))?.ok_or_else(|| anyhow!("no world yet"))?;
                println!("{}", serde_json::to_string_pretty(&v.spec)?);
            }
            Some(path) => {
                let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
                let spec = WorldSpec::from_json(&json).map_err(|e| anyhow!("invalid spec:\n- {}", e.join("\n- ")))?;
                let had_world = game.latest().map_err(|e| anyhow!(e))?.is_some();
                keeper::dry_run(&spec, world(svc, &game)?.as_ref().map(|w| &w.state), svc.now())
                    .map_err(|e| anyhow!("dry run failed:\n- {}", e.join("\n- ")))?;
                let note = format!("installed from {}", path.display());
                let v = if had_world {
                    game.install(spec, "user", &note, &[], &world_activity(svc, &game), svc.now())
                } else {
                    game.genesis(spec, "user", &note, svc.now())
                }
                .map_err(|e| anyhow!(e))?;
                println!("{} {note}", bold(&format!("v{}", v.id)));
            }
        },
        IdleCmd::Seeds => {
            for s in SEEDS {
                println!("{:<14} {}", bold(s.name), dim(s.prompt));
            }
            println!("{}", dim("…or describe your own: dwa idle new a tiny volcano island"));
        }
        IdleCmd::Keeper { mode } => match mode.as_deref() {
            None => println!("keeper: {}", if game.keeper_auto() { "auto" } else { "off" }),
            Some(m @ ("auto" | "off")) => {
                game.set_setting("keeper", m).map_err(|e| anyhow!(e))?;
                println!("keeper: {m}");
            }
            Some(other) => bail!("expected auto or off, got '{other}'"),
        },
    }
    Ok(())
}
