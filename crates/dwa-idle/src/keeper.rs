//! The keeper: an agent that builds (genesis) and evolves (tending) a world.
//! It writes data, never code; every spec is validated and dry-run before it is accepted.

use crate::render::{goal_line, hud, render};
use crate::sim::{EventKind, GameEvent, Outcome, State, Ts};
use crate::spec::{limits, Spawn, WorldSpec};
use serde_json::{json, Value};

pub const MAX_ATTEMPTS: usize = 3;
/// How wide the keeper sees its world when tending.
pub const PREVIEW_WIDTH: usize = 120;
/// Tickets the keeper may file in one reply.
pub const MAX_TICKETS: usize = 2;

/// An agent that answers with JSON matching a schema, in a conversation.
pub trait JsonAgent: Send + Sync {
    /// `conversation` None starts a new one. Returns the conversation id and the JSON.
    fn ask(&self, conversation: Option<&str>, system: &str, message: &str, schema: &Value) -> Result<(String, Value), String>;

    /// Like `ask`, telling `on` what the agent has produced so far while it works.
    fn ask_with(
        &self,
        conversation: Option<&str>,
        system: &str,
        message: &str,
        schema: &Value,
        on: &mut dyn FnMut(Output),
    ) -> Result<(String, Value), String> {
        let _ = on;
        self.ask(conversation, system, message, schema)
    }
}

/// What the agent has produced so far in a turn (characters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Thinking(usize),
    Writing(usize),
}

/// Where a keeper run is, for a progress line: `writing the world · 8.1k chars`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Waiting for the agent's first output.
    Asking { attempt: usize },
    Working { attempt: usize, output: Output },
    /// Validating and simulating a week of the world.
    Checking { attempt: usize },
    /// The world was rejected; asking again with the problems.
    Rejected { attempt: usize, problems: usize },
}

impl Progress {
    pub fn describe(&self) -> String {
        let again = |attempt: usize| if attempt > 1 { format!(" (attempt {attempt}/{MAX_ATTEMPTS})") } else { String::new() };
        let k = |n: usize| if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() };
        match *self {
            Progress::Asking { attempt } => format!("waiting for the keeper{}", again(attempt)),
            Progress::Working { attempt, output: Output::Thinking(n) } => format!("thinking · {} chars{}", k(n), again(attempt)),
            Progress::Working { attempt, output: Output::Writing(n) } => format!("writing the world · {} chars{}", k(n), again(attempt)),
            Progress::Checking { attempt } => format!("checking it: a simulated week{}", again(attempt)),
            Progress::Rejected { attempt, problems } => {
                format!("{problems} problem(s) found, asking for fixes (attempt {}/{MAX_ATTEMPTS})", attempt + 1)
            }
        }
    }
}

pub const SYSTEM_PROMPT: &str = r#"You are the keeper of a small ASCII world inside "Don't Work Alone", a focus app. The world sits next to the user's focus timer and grows from their focus. It is company during work: calm, beautiful, never demanding, never punishing. You design everything: art, creatures, animations, paths, rules, controls. The app only fixes the format below.

Reply with JSON. Its shape depends on the message:
- GENESIS: {"note": "...", "spec": {...}, "spawn_now": [], "addressed": [], "tickets": [...]}, with the COMPLETE world spec.
- TENDING: {"note": "...", "changes": [...], "spawn_now": [...], "addressed": [...], "tickets": [...]}. You change the world; you don't rewrite it. "changes" is a JSON Patch (RFC 6902) against the current spec, which the message lists one part per line with its path (/name, /sprites/fish, /rules/3). Operations:
    {"op": "add", "path": "/sprites/turtle", "value": {...}}       a new entry in a map (sprites, kinds, paths, vars)
    {"op": "add", "path": "/rules/-", "value": {...}}              appends to a list ("/goals/-", "/controls/-", "/backgrounds/-"...); "/rules/2" inserts before index 2
    {"op": "replace", "path": "/kinds/fish/max", "value": 14}      any existing part, however deep
    {"op": "remove", "path": "/rules/4"}
  They apply in order (indices shift after an insert or a remove). At most 40; usually a handful.
- note: ONE short sentence for the user about what you made or changed.
- spawn_now: entities to add right now when tending, e.g. [{"kind": "turtle", "count": 1}]; usually [].
- addressed: ids of user suggestions you acted on.
- tickets: requests to the app's developer, usually []. See TICKETS.

WORLD SPEC FORMAT (JSON; unknown fields are rejected):
{
  "name": "Tide Pool", "description": "...",
  "width": 40, "height": 10,            // the scene; stretched to the pane width (see WIDE PANES); max 120x40
  "background_color": "blue",            // optional: red green yellow blue magenta cyan white gray
  "backgrounds": [ {"name": "meadow", "rows": ["...", "..."], "left": "grass", "right": "grass", "repeat": true, "weight": 3},
                   {"name": "hills", "rows": [...], "left": "grass", "right": "grass", "repeat": true},
                   {"name": "shore", "rows": [...], "left": "grass", "right": "sand"},
                   {"name": "beach", "rows": [...], "left": "sand", "right": "sand", "repeat": true},
                   {"name": "back", "rows": [...], "left": "sand", "right": "grass"},
                   {"name": "tower", "rows": [...], "left": "grass", "right": "grass", "when": ["goals >= 3"]} ],
      // the background: tiles laid side by side across the pane (which can be 200+ columns), each as
      // wide as its longest row (4-120 columns, at most `height` rows; max 16 tiles). A tile follows
      // another only when its "left" equals the other's "right", picked by weight (1-100) among those
      // that fit, the same way every frame. The scene starts at the FIRST tile's left edge.
      // SCENERY vs LANDMARKS: "repeat": true marks scenery (sky, stars, grass, sand, water) that may
      // show up any number of times: it fills the width. Every other tile is a landmark (a station, a
      // castle, a planet, a shore): at most "max" of it across the pane (default 1, up to 9), and
      // scenery follows a landmark whenever scenery fits, so landmarks stand apart. Anything there
      // should be one of goes in a landmark tile or is an entity, never in scenery.
      // "when": the tile shows up only once the conditions hold (the world visibly grows). The edge
      // the scene starts at and every tile's right edge need scenery (a "repeat" tile without "when")
      // with that left edge, so the scene can always go on. Optional "color" instead of
      // background_color. Keep row 0 and the ground row continuous across tiles. A multi-part structure
      // (dock, modules, dock) chains landmarks through its own edge labels, ending on a scenery edge.
  "sprites": { "fish": { "frames": [["><>"], ["><>"]], "frames_left": [["<><"]], "fps": 1, "color": "yellow" } },
      // frames: list of frames, each a list of rows (max 24 wide, 10 tall, 16 frames). Spaces are transparent.
      // frames_left: optional, used while moving left. fps: 0.1-12 (calm: 0.5-2).
  "kinds": { "fish": { "sprite": "fish", "motion": {"type": "bounce", "vx": 1.0, "vy": 0.3}, "z": 1, "max": 10, "ttl_secs": null, "label": "fish" } },
      // motion types: {"type":"still"} | {"type":"bounce","vx":..,"vy":..} (reflects at edges)
      //   | {"type":"drift","vx":..,"vy":..} (wraps around) | {"type":"wander","speed":..}
      //   | {"type":"path","path":"loop1","speed":..} | {"type":"bob","amp":..,"period":..}
      // speeds in cells/second, keep them gentle (0.2-2). ttl_secs: optional lifetime (bubbles, sparks).
  "paths": { "loop1": [[2,2],[20,3],[28,7],[5,6]] },   // waypoints inside the world, looped
  "vars": { "pearls": 0, "food": 2 },                   // integer counters (declare every var you use)
  "start": [ {"kind": "fish", "count": 3}, {"kind": "rock", "at": [4, 8]} ],  // genesis entities; at = top-left, random if omitted
  "rules": [
    { "on": {"type": "fu_completed"}, "when": ["count(fish) < 10"], "chance": 0.5,
      "then": [ {"type": "spawn", "kind": "egg"}, {"type": "add", "var": "pearls", "amount": 1}, {"type": "say", "text": "+1 pearl"} ] }
  ],
      // triggers: world_created | session_started | fu_completed {min_minutes} | break_started
      //   | session_finished | report_written | focus_minutes {every}  (each may have "domain": "work")
      //   fu_completed = the user finished a focus unit (usually 45 min); the main source of growth.
      // when: conditions "a OP b" with OP < <= > >= == != and terms: number, var, count(kind), focus (total minutes),
      //   entities, goals (how many goals are reached)
      // effects: spawn {kind, at?, count} | remove {kind, count} | morph {from, to, count} | add {var, amount}
      //   | set {var, value} | say {text, secs}   (text may use {var}, {count:kind}, {focus}, {entities}, {goals})
      // at most 8 effects per rule, counts 1-20, 64 rules
  "controls": [ { "key": "f", "label": "feed", "cost": {"food": 1}, "cooldown_secs": 60,
                  "then": [ {"type": "spawn", "kind": "bubble", "count": 3} ] },
                { "key": "t", "label": "build tower", "cost": {"stone": 20}, "cost_growth": 1.5, "after_goal": 2,
                  "then": [ {"type": "spawn", "kind": "tower"} ] } ],
      // keys a-z or 0-9, at most 9 controls. The user presses them; make them meaningful.
      // cost_growth (1-3, default 1): each use multiplies the cost, so the 5th tower costs far more than the 1st.
      // after_goal: locked until that many goals are reached (shown as "after goal N" one goal ahead).
  "goals": [ {"title": "Hatch a school", "when": ["count(fish) >= 5"], "then": [ {"type": "add", "var": "food", "amount": 2} ]},
             {"title": "Ten hours of focus", "when": ["focus >= 600"], "then": []} ],
      // the progression: reached one at a time, in order (at most 24; title up to 48 chars; 1-4
      // conditions; then = the reward, may be []). The next goal and its progress (`fish 3/5`) are
      // shown on the world's title line. Unlock things with after_goal and "goals >= N" conditions.
  "indicators": [ {"label": "pearls", "value": "{pearls}", "kind": "pearl", "priority": 1},
                  {"label": "fish", "value": "{count:fish}", "priority": 2} ],
      // shown as `[pearls 3] [fish 2]` (at most 12; label up to 16 chars, value a template).
      // Resources (vars a control spends) go on a line above the world, stats (levels,
      // victories, counts) on a line under it. On each line, when the pane is narrow, the
      // highest priority number (1-9) is hidden first.
      // COLOR: a box takes the color of the thing it is about, so the box and the thing on screen
      // match: a {count:kind} value takes that kind's sprite color; for a var, set "kind" to the drawn
      // thing it stands for, or it takes the color of what its control makes. Set "color" only when
      // nothing drawn fits. Give the sprites behind different indicators different colors. New and
      // changed entities blink for a moment in the world, as the boxes do when their value changes.
  "hud": []   // optional extra status lines of free text (at most 4); counters belong in indicators
}

WIDE PANES: you design ONE scene (width 32-48 is ideal); the app stretches it to the terminal width. Background tiles are laid side by side to fill it, so each tile's edges must flow into the tiles that may follow (and a scenery tile into itself). x positions (start, at, paths) scale proportionally and motions use the whole width; sprites keep their size. Don't draw a frame or border on the left/right edges of a tile: it would show up in the middle.

LIMITS: printable ASCII only (characters 32-126: no tabs, no unicode, no emoji); names lowercase a-z 0-9 _ -; at most 200 entities alive (use max and ttl_secs).

DESIGN PRINCIPLES
- Growth comes from focus (fu_completed, focus_minutes, session_finished). There is no trigger for time passing without focus, and you must never punish absence: nothing withers because the user was away; after a long absence the world simply waits.
- Calm motion: few fast things, gentle speeds, low fps. It is watched from the corner of an eye.
- Make sprites with character: 2-4 animation frames, left-facing frames for things that turn.
- Give the user 2-5 controls that spend what focus earns, and indicators that show it (3-5 is plenty).
- PROGRESSION: the world needs a clear path with some challenge, not lots of stuff from a few focus units. Give it a ladder of 6-12 goals: the first reachable in a day or two, each next one needing clearly more, the last ones weeks of focus away. Reward each goal visibly: a new creature, a control unlocked with after_goal, a background tile or rules gated by "goals >= N". Make spending matter: growing costs (cost_growth 1.2-1.6), big things costing more than a session earns, choices between controls. Earnings should stay modest (a focus unit is worth a little). A world without goals is invalid, and the app simulates a heavy week (56 focus units, every control pressed twice a day) and REJECTS a world whose ladder that week finishes.
- Genesis: build a complete, alive world: background tiles that join, 5-10 sprites, kinds with varied motions, start entities, rules for growth with surprises at milestones (focus_minutes every 90/180/600...), controls, goals, indicators.
- Tending: the world grows from the user's focus through its goals, so the keeper doesn't hand out growth. You tend only now and then, for a reason the message gives ("Why now"): do that, and keep the changes small. When fewer than 3 goals remain, add harder ones at the end. Act on the user's suggestions when they fit; mention it in the note. The progression stays fair, so the app refuses changes to the goals already reached and to the one being worked toward, to the cost, cost_growth and after_goal of existing controls, removing unlocked controls, removing vars, or removing kinds that have entities. Later goals may change.
- If the app rejects your reply it sends the errors; fix them and resend: genesis, the complete spec; tending, the complete list of changes against the ORIGINAL spec (not on top of the rejected ones).

TICKETS
The world format above is all the app can do today. When you come across something you can't build with it but that would make the world nicer (a user suggestion it can't express, or an idea of your own: sound, mouse clicks, per-character colors, a new motion, trigger or effect...), you may file a ticket for the app's developer: {"kind": "feature" | "bug" | "friction", "title": "short, names the capability", "body": "what you wanted to build and what the format would need"}. At most 2 per reply, and only for real gaps: build what you can with the format first. The message lists the open tickets; filing one with the same title as an open ticket counts as a vote for it, so reuse its title when it covers your need. Tickets go to a shared board: describe the capability, never the user or their work. If the message says the ticket board is not connected, send []."#;

/// The reply: the complete spec for genesis, changes to it when tending.
pub fn reply_schema(genesis: bool) -> Value {
    let (body, body_schema) = if genesis {
        ("spec", json!({ "type": "object" }))
    } else {
        (
            "changes",
            json!({
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "op": { "type": "string", "enum": ["add", "replace", "remove"] },
                        "path": { "type": "string" },
                        "value": {}
                    },
                    "required": ["op", "path"]
                }
            }),
        )
    };
    json!({
        "type": "object",
        "properties": {
            "note": { "type": "string" },
            body: body_schema,
            "spawn_now": { "type": "array", "items": { "type": "object" } },
            "addressed": { "type": "array", "items": { "type": "integer" } },
            "tickets": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "enum": ["feature", "bug", "friction"] },
                        "title": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "required": ["kind", "title", "body"]
                }
            }
        },
        "required": ["note", body, "spawn_now", "addressed", "tickets"]
    })
}

/// Everything the keeper sees. Pure data, so it can be sent to a background thread.
#[derive(Clone, Debug)]
pub struct KeeperRequest {
    pub message: String,
    /// The current world (None for genesis).
    pub current: Option<(WorldSpec, State)>,
    pub now: Ts,
}

/// A request to the app's developer: something the keeper wanted but the world format
/// can't express. The app files it on its ticket board (kind: feature, bug or friction).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeeperTicket {
    pub kind: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct KeeperResult {
    pub spec: WorldSpec,
    pub note: String,
    pub spawn_now: Vec<Spawn>,
    pub addressed: Vec<i64>,
    pub tickets: Vec<KeeperTicket>,
    pub attempts: usize,
    pub conversation: String,
    pub dry_run: DryRun,
    /// Built from scratch (replaces any current world).
    pub genesis: bool,
    /// Tending: how many changes it made.
    pub changes: usize,
}

pub fn genesis_message(theme: &str) -> String {
    format!(
        "GENESIS. Build a new world from this seed theme: {}\n\nTake your time to make it rich and alive. \
         Return the complete spec; spawn_now and addressed are [].",
        crate::seeds::prompt_for(theme)
    )
}

/// What a tending looks at besides the world itself.
#[derive(Clone, Debug, Default)]
pub struct TendContext<'a> {
    /// `Why now: ... So: ...` (see [`crate::tend::TendReason::instruction`]).
    pub why: String,
    pub recent: &'a str,
    pub controls_used: &'a str,
    pub suggestions: &'a [(i64, String)],
    pub history: &'a [String],
}

/// The tending message: why now, a rendered frame, state, recent focus, suggestions, and the
/// current spec listed path by path (for the changes).
pub fn tend_message(spec: &WorldSpec, state: &State, now: Ts, ctx: &TendContext) -> String {
    let TendContext { why, recent, controls_used, suggestions, history } = ctx;
    // As wide as a roomy pane, so repeated scenery and landmarks show.
    let frame = crate::render::render_wide(spec, state, now as f64, PREVIEW_WIDTH).lines().join("\n");
    let mut counts: Vec<String> = spec.kinds.keys().map(|k| format!("{k} {}", state.count(k))).collect();
    counts.retain(|c| !c.ends_with(" 0"));
    let mut m = String::from("TENDING. Reply with changes to the current world.\n");
    m.push_str(&format!("{why}\n\n"));
    m.push_str(&format!("What the world looks like now, in a {PREVIEW_WIDTH}-column pane:\n```\n{frame}\n```\n"));
    for h in hud(spec, state, now) {
        m.push_str(&format!("HUD: {h}\n"));
    }
    m.push_str(&format!("Entities: {}\n", if counts.is_empty() { "none".into() } else { counts.join(", ") }));
    m.push_str(&format!("Vars: {}\n", serde_json::to_string(&state.vars).unwrap_or_default()));
    m.push_str(&format!("Total focus since genesis: {} minutes\n", state.focus));
    match goal_line(spec, state) {
        Some(g) => m.push_str(&format!("Goals: {} of {} reached; {g}\n", state.goals, spec.goals.len())),
        None => m.push_str("Goals: none yet (add a ladder)\n"),
    }
    m.push_str(&format!("Recent focus: {recent}\n"));
    m.push_str(&format!("Controls used recently: {controls_used}\n"));
    if !history.is_empty() {
        m.push_str("Your earlier changes (newest first):\n");
        for h in history.iter() {
            m.push_str(&format!("- {h}\n"));
        }
    }
    if suggestions.is_empty() {
        m.push_str("User suggestions: none\n");
    } else {
        m.push_str("User suggestions (act on them if they fit; list their ids in addressed):\n");
        for (id, s) in suggestions.iter() {
            m.push_str(&format!("- id {id}: {s}\n"));
        }
    }
    m.push_str(&format!("\nCurrent spec, one part per line with its path:\n{}", crate::patch::listing(spec)));
    m
}

/// What a simulated week did to the world.
#[derive(Clone, Debug, Default)]
pub struct DryRun {
    pub entities: usize,
    pub counts: Vec<(String, usize)>,
    pub vars: Vec<(String, i64)>,
    pub denied_controls: usize,
    /// Goals reached at the end of the week, of how many.
    pub goals_reached: u32,
    pub goals: usize,
    pub preview: Vec<String>,
}

/// Simulates a heavy week of focus (4 sessions of 2 FU a day, every control pressed twice a
/// day) and renders along the way. The week must not finish the goal ladder: the last goals
/// take weeks. Errors make the keeper try again.
pub fn dry_run(spec: &WorldSpec, from: Option<&State>, now: Ts) -> Result<DryRun, Vec<String>> {
    spec.validate()?;
    let mut state = match from {
        Some(s) => s.clone().migrate(spec),
        None => State::genesis(spec, now, 7),
    };
    let mut errors = Vec::new();
    let mut denied = 0;
    let mut t = now;
    let ev = |at: Ts, kind: EventKind| GameEvent { at, kind };
    for day in 0..7 {
        for session in 0..4 {
            let d = "work".to_string();
            let mut events = vec![
                ev(t, EventKind::SessionStarted { domain: d.clone() }),
                ev(t + 2700, EventKind::FuCompleted { domain: d.clone(), minutes: 45 }),
                ev(t + 2700, EventKind::BreakStarted { domain: d.clone() }),
                ev(t + 5700, EventKind::FuCompleted { domain: d.clone(), minutes: 45 }),
                ev(t + 7200, EventKind::SessionFinished { domain: d.clone(), focus_units: 2 }),
                ev(t + 7300, EventKind::ReportWritten { domain: d }),
            ];
            if session % 2 == 0 {
                for c in &spec.controls {
                    events.push(ev(t + 7400, EventKind::Control { key: c.key.clone() }));
                }
            }
            for e in &events {
                if let Some(Outcome::Denied(_)) = state.apply(spec, e) {
                    denied += 1;
                }
            }
            if state.entities.len() > limits::MAX_ENTITIES {
                errors.push("dry run: more than 200 entities".into());
            }
            let frame = render(spec, &state, (t + 7400) as f64 + 0.5);
            if frame.cells.len() != usize::from(spec.width) * usize::from(spec.height) {
                errors.push("dry run: render size mismatch".into());
            }
            t += 3 * 3600;
        }
        t += 86_400 - 12 * 3600 + day;
    }
    if from.is_none() && spec.start.is_empty() && !spec.rules.iter().any(|r| matches!(r.on, crate::spec::Trigger::WorldCreated)) {
        errors.push("genesis: the world starts empty; add start entities".into());
    }
    if state.goals as usize >= spec.goals.len() {
        errors.push(format!(
            "progression: a simulated heavy week (56 focus units) reaches all {} goals; the last goals must take weeks: raise their targets or add harder ones",
            spec.goals.len()
        ));
    }
    if !errors.is_empty() {
        errors.dedup();
        return Err(errors);
    }
    let preview = render(spec, &state, t as f64).lines();
    Ok(DryRun {
        entities: state.entities.len(),
        counts: spec.kinds.keys().map(|k| (k.clone(), state.count(k))).collect(),
        vars: state.vars.iter().map(|(k, v)| (k.clone(), *v)).collect(),
        denied_controls: denied,
        goals_reached: state.goals,
        goals: spec.goals.len(),
        preview,
    })
}

/// spec, note, spawn_now, addressed, dry run, changes made
type Parsed = (WorldSpec, String, Vec<Spawn>, Vec<i64>, DryRun, usize);

/// Tickets are a side channel: malformed ones are dropped, never a reason to reject a world.
fn parse_tickets(v: &Value) -> Vec<KeeperTicket> {
    let field = |t: &Value, k: &str, max: usize| -> String {
        t.get(k).and_then(Value::as_str).unwrap_or("").trim().chars().take(max).collect()
    };
    v.get("tickets")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|t| KeeperTicket { kind: field(t, "kind", 16), title: field(t, "title", 120), body: field(t, "body", 2000) })
                .filter(|t| !t.title.is_empty())
                .take(MAX_TICKETS)
                .collect()
        })
        .unwrap_or_default()
}

/// The new spec from a reply: genesis sends it whole; tending sends changes, applied to the
/// current spec, that must keep the progression.
fn reply_spec(v: &Value, current: Option<&(WorldSpec, State)>) -> Result<(WorldSpec, usize), Vec<String>> {
    let Some((old, state)) = current else {
        return Ok((WorldSpec::from_json(v.get("spec").unwrap_or(&Value::Null))?, 0));
    };
    let ops = v.get("changes").and_then(Value::as_array).ok_or_else(|| vec!["changes: a list of operations is required when tending".to_string()])?;
    let mut doc = serde_json::to_value(old).map_err(|e| vec![e.to_string()])?;
    crate::patch::apply(&mut doc, ops).map_err(|e| vec![e])?;
    let spec = WorldSpec::from_json(&doc)?;
    let broken = crate::patch::continuity(old, &spec, state);
    if !broken.is_empty() {
        return Err(broken);
    }
    Ok((spec, ops.len()))
}

fn parse(v: &Value, current: Option<&(WorldSpec, State)>, now: Ts) -> Result<Parsed, Vec<String>> {
    let (spec, changes) = reply_spec(v, current)?;
    let current = current.map(|(_, s)| s);
    let note: String = v.get("note").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
    let spawn_now: Vec<Spawn> = match v.get("spawn_now") {
        Some(s) => serde_json::from_value(s.clone()).map_err(|e| vec![format!("spawn_now: {e}")])?,
        None => vec![],
    };
    for s in &spawn_now {
        if !spec.kinds.contains_key(&s.kind) {
            return Err(vec![format!("spawn_now: unknown kind '{}'", s.kind)]);
        }
    }
    let addressed = v
        .get("addressed")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    let dry = dry_run(&spec, current, now)?;
    Ok((spec, note, spawn_now.into_iter().take(10).collect(), addressed, dry, changes))
}

/// Runs the keeper: asks, validates and dry-runs, and sends errors back (up to 3 attempts).
pub fn run(agent: &dyn JsonAgent, req: &KeeperRequest) -> Result<KeeperResult, String> {
    run_with(agent, req, &mut |_| {})
}

/// [`run`], telling `on` where it is.
pub fn run_with(agent: &dyn JsonAgent, req: &KeeperRequest, on: &mut dyn FnMut(Progress)) -> Result<KeeperResult, String> {
    let schema = reply_schema(req.current.is_none());
    let mut conversation: Option<String> = None;
    let mut message = req.message.clone();
    let mut last_errors = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        on(Progress::Asking { attempt });
        let (conv, value) = agent.ask_with(conversation.as_deref(), SYSTEM_PROMPT, &message, &schema, &mut |output| {
            on(Progress::Working { attempt, output })
        })?;
        conversation = Some(conv.clone());
        on(Progress::Checking { attempt });
        match parse(&value, req.current.as_ref(), req.now) {
            Ok((spec, note, spawn_now, addressed, dry_run, changes)) => {
                return Ok(KeeperResult {
                    spec,
                    note,
                    spawn_now,
                    addressed,
                    tickets: parse_tickets(&value),
                    attempts: attempt,
                    conversation: conv,
                    dry_run,
                    genesis: req.current.is_none(),
                    changes,
                });
            }
            Err(errors) => {
                let again = if req.current.is_some() {
                    "Fix these and send the complete list of changes again, against the original spec."
                } else {
                    "Fix these and return the complete JSON again."
                };
                message = format!("The app rejected your reply:\n- {}\n{again}", errors.join("\n- "));
                if attempt < MAX_ATTEMPTS {
                    on(Progress::Rejected { attempt, problems: errors.len() });
                }
                last_errors = errors;
            }
        }
    }
    Err(format!("the keeper's world was rejected {MAX_ATTEMPTS} times: {}", last_errors.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Scripted(Mutex<Vec<Value>>);
    impl JsonAgent for Scripted {
        fn ask(&self, _c: Option<&str>, _s: &str, _m: &str, _schema: &Value) -> Result<(String, Value), String> {
            Ok(("conv".into(), self.0.lock().unwrap().remove(0)))
        }
    }

    #[test]
    fn builtin_world_survives_a_dry_run() {
        let spec = crate::seeds::aquarium();
        let d = dry_run(&spec, None, 1_000_000).unwrap();
        assert!(d.entities > 5 && d.entities <= limits::MAX_ENTITIES);
        assert!(d.vars.iter().any(|(k, v)| k == "pearls" && *v > 0));
        assert_eq!(d.preview.len(), 10);
    }

    #[test]
    fn rejected_specs_are_retried_with_errors() {
        let good = serde_json::to_value(crate::seeds::aquarium()).unwrap();
        let mut bad = good.clone();
        bad["sprites"]["fish"]["frames"] = json!([["><\u{00e9}"]]);
        let agent = Scripted(Mutex::new(vec![
            json!({"note": "x", "spec": bad, "spawn_now": [], "addressed": []}),
            json!({"note": "A calm tank.", "spec": good, "spawn_now": [], "addressed": [3]}),
        ]));
        let req = KeeperRequest { message: genesis_message("aquarium"), current: None, now: 0 };
        let mut seen = vec![];
        let r = run_with(&agent, &req, &mut |p| seen.push(p.describe())).unwrap();
        assert_eq!(
            seen,
            vec![
                "waiting for the keeper",
                "checking it: a simulated week",
                "1 problem(s) found, asking for fixes (attempt 2/3)",
                "waiting for the keeper (attempt 2/3)",
                "checking it: a simulated week (attempt 2/3)"
            ]
        );
        assert_eq!(r.attempts, 2);
        assert_eq!(r.addressed, vec![3]);
        assert_eq!(r.note, "A calm tank.");
        assert!(r.tickets.is_empty(), "tickets are optional");
    }

    #[test]
    fn tickets_ride_along_with_the_world() {
        let good = serde_json::to_value(crate::seeds::aquarium()).unwrap();
        let agent = Scripted(Mutex::new(vec![json!({
            "note": "A calm tank.", "spec": good, "spawn_now": [], "addressed": [],
            "tickets": [
                {"kind": "feature", "title": " Sound effects ", "body": "bubbles could pop"},
                {"kind": "feature", "title": "", "body": "no title: dropped"},
                {"kind": "feature", "title": "Mouse clicks", "body": ""},
                {"kind": "feature", "title": "Third one", "body": "over the limit"}
            ]
        })]));
        let req = KeeperRequest { message: "m".into(), current: None, now: 0 };
        let r = run(&agent, &req).unwrap();
        let titles: Vec<&str> = r.tickets.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Sound effects", "Mouse clicks"]);
        assert_eq!(r.tickets[0].body, "bubbles could pop");
    }

    #[test]
    fn worlds_need_a_ladder_a_week_cannot_finish() {
        let aquarium = crate::seeds::aquarium();
        let d = dry_run(&aquarium, None, 0).unwrap();
        assert!(d.goals_reached >= 1 && (d.goals_reached as usize) < d.goals, "{} of {}", d.goals_reached, d.goals);
        let mut easy = aquarium.clone();
        easy.goals.truncate(2);
        let mut none = aquarium.clone();
        none.goals.clear();
        for c in none.controls.iter_mut() {
            c.after_goal = 0;
        }
        let reply = |spec: &WorldSpec| json!({"note": "", "spec": spec, "spawn_now": [], "addressed": [], "tickets": []});
        let agent = Scripted(Mutex::new(vec![reply(&easy), reply(&none), reply(&aquarium)]));
        let r = run(&agent, &KeeperRequest { message: "m".into(), current: None, now: 0 }).unwrap();
        assert_eq!(r.attempts, 3, "too easy, then no goals, then fine");
        let errors = dry_run(&easy, None, 0).unwrap_err().join(" ");
        assert!(errors.contains("reaches all 2 goals"), "{errors}");
        let errors = none.validate().unwrap_err().join(" ");
        assert!(errors.contains("goals: a world needs"), "{errors}");
    }

    #[test]
    fn tending_sends_changes_that_keep_the_progression() {
        let spec = crate::seeds::aquarium();
        let mut state = State::genesis(&spec, 0, 1);
        state.goals = 1;
        let turtle = json!([
            {"op": "add", "path": "/sprites/turtle", "value": {"frames": [["_@_"]], "color": "green"}},
            {"op": "add", "path": "/kinds/turtle", "value": {"sprite": "turtle", "max": 1}},
            {"op": "add", "path": "/goals/-", "value": {"title": "Two hundred hours", "when": ["focus >= 12000"]}}
        ]);
        let reply = |changes: Value| json!({"note": "A turtle.", "changes": changes, "spawn_now": [{"kind": "turtle"}], "addressed": [], "tickets": []});
        // First the keeper makes goal 2 (the one being worked toward) easier: refused.
        let easier = json!([{"op": "replace", "path": "/goals/1/when/0", "value": "count(weed) >= 4"}]);
        let agent = Scripted(Mutex::new(vec![reply(easier), reply(turtle)]));
        let message = tend_message(&spec, &state, 0, &TendContext { why: crate::tend::TendReason::Manual.instruction(), ..Default::default() });
        assert!(message.contains("Why now: you asked") && message.contains("/goals/1 {"));
        let r = run(&agent, &KeeperRequest { message, current: Some((spec.clone(), state)), now: 0 }).unwrap();
        assert_eq!((r.attempts, r.changes, r.genesis), (2, 3, false));
        assert!(r.spec.kinds.contains_key("turtle"));
        assert_eq!(r.spec.goals.len(), spec.goals.len() + 1);
        assert_eq!(r.spec.goals[..spec.goals.len()], spec.goals[..], "the rest as it was");
        assert!(reply_schema(false)["required"].as_array().unwrap().contains(&json!("changes")));
    }

    #[test]
    fn gives_up_after_three_attempts() {
        let bad = json!({"note": "", "spec": {"name": "x"}, "spawn_now": [], "addressed": []});
        let agent = Scripted(Mutex::new(vec![bad.clone(), bad.clone(), bad]));
        let req = KeeperRequest { message: "m".into(), current: None, now: 0 };
        assert!(run(&agent, &req).unwrap_err().contains("rejected 3 times"));
    }
}
