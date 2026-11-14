//! The keeper: an agent that builds (genesis) and evolves (tending) a world.
//! It writes data, never code; every spec is validated and dry-run before it is accepted.

use crate::render::{hud, render};
use crate::sim::{EventKind, GameEvent, Outcome, State, Ts};
use crate::spec::{limits, Spawn, WorldSpec};
use serde_json::{json, Value};

pub const MAX_ATTEMPTS: usize = 3;
/// Tickets the keeper may file in one reply.
pub const MAX_TICKETS: usize = 2;

/// An agent that answers with JSON matching a schema, in a conversation.
pub trait JsonAgent: Send + Sync {
    /// `conversation` None starts a new one. Returns the conversation id and the JSON.
    fn ask(&self, conversation: Option<&str>, system: &str, message: &str, schema: &Value) -> Result<(String, Value), String>;
}

pub const SYSTEM_PROMPT: &str = r#"You are the keeper of a small ASCII world inside "Don't Work Alone", a focus app. The world sits next to the user's focus timer and grows from their focus. It is company during work: calm, beautiful, never demanding, never punishing. You design everything: art, creatures, animations, paths, rules, controls. The app only fixes the format below.

Reply with JSON: {"note": "...", "spec": {...}, "spawn_now": [...], "addressed": [...], "tickets": [...]}.
- note: ONE short sentence for the user about what you made or changed.
- spec: the COMPLETE world spec (always the whole thing, not a diff).
- spawn_now: entities to add right now when tending, e.g. [{"kind": "turtle", "count": 1}]; usually [].
- addressed: ids of user suggestions you acted on.
- tickets: requests to the app's developer, usually []. See TICKETS.

WORLD SPEC FORMAT (JSON; unknown fields are rejected):
{
  "name": "Tide Pool", "description": "...",
  "width": 40, "height": 10,            // the scene; stretched to the pane width (see WIDE PANES); max 120x40
  "background": ["row 0", "row 1", ...], // ASCII rows, padded with spaces; at most `height` rows
  "background_color": "blue",            // optional: red green yellow blue magenta cyan white gray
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
      // when: conditions "a OP b" with OP < <= > >= == != and terms: number, var, count(kind), focus (total minutes), entities
      // effects: spawn {kind, at?, count} | remove {kind, count} | morph {from, to, count} | add {var, amount}
      //   | set {var, value} | say {text, secs}   (text may use {var}, {count:kind}, {focus}, {entities})
      // at most 8 effects per rule, counts 1-20, 64 rules
  "controls": [ { "key": "f", "label": "feed", "cost": {"food": 1}, "cooldown_secs": 60,
                  "then": [ {"type": "spawn", "kind": "bubble", "count": 3} ] } ],
      // keys a-z or 0-9, at most 9 controls. The user presses them; make them meaningful and cheap enough to use.
  "indicators": [ {"label": "pearls", "value": "{pearls}", "color": "cyan", "priority": 1},
                  {"label": "fish", "value": "{count:fish}", "color": "yellow", "priority": 2} ],
      // shown as `[pearls 3] [fish 2]` (at most 12; label up to 16 chars, value a template).
      // Resources (vars a control spends) go on a line under the world, stats (levels,
      // victories, counts) on a line above it. On each line, when the pane is narrow, the
      // highest priority number (1-9) is hidden first. Give each its own color.
  "hud": []   // optional extra status lines of free text (at most 4); counters belong in indicators
}

WIDE PANES: you design ONE scene (width 32-48 is ideal); the app stretches it to the terminal width. Background rows repeat horizontally, so make each row tile seamlessly (its last column must flow into its first). x positions (start, at, paths) scale proportionally and motions use the whole width; sprites keep their size. Don't draw a frame or border on the left/right edges: it would repeat in the middle.

LIMITS: printable ASCII only (characters 32-126: no tabs, no unicode, no emoji); names lowercase a-z 0-9 _ -; at most 200 entities alive (use max and ttl_secs).

DESIGN PRINCIPLES
- Growth comes from focus (fu_completed, focus_minutes, session_finished). There is no trigger for time passing without focus, and you must never punish absence: nothing withers because the user was away; after a long absence the world simply waits.
- Calm motion: few fast things, gentle speeds, low fps. It is watched from the corner of an eye.
- Make sprites with character: 2-4 animation frames, left-facing frames for things that turn.
- Give the user 2-5 controls that spend what focus earns, and indicators that show it (3-5 is plenty).
- Genesis: build a complete, alive world: background, 5-10 sprites, kinds with varied motions, start entities, rules for growth with surprises at milestones (focus_minutes every 90/180/600...), controls, HUD.
- Tending: take over from the current world. Keep existing names, kinds and vars (renaming loses state). Add something small and delightful that fits recent focus: a new creature, a milestone rule, a control, a decoration, a seasonal touch. Act on the user's suggestions when they fit; mention it in the note.
- If the app rejects your spec it sends the errors; fix them and resend the complete JSON.

TICKETS
The world format above is all the app can do today. When you come across something you can't build with it but that would make the world nicer (a user suggestion it can't express, or an idea of your own: sound, mouse clicks, per-character colors, a new motion, trigger or effect...), you may file a ticket for the app's developer: {"kind": "feature" | "bug" | "friction", "title": "short, names the capability", "body": "what you wanted to build and what the format would need"}. At most 2 per reply, and only for real gaps: build what you can with the format first. The message lists the open tickets; filing one with the same title as an open ticket counts as a vote for it, so reuse its title when it covers your need. Tickets go to a shared board: describe the capability, never the user or their work. If the message says the ticket board is not connected, send []."#;

pub fn reply_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "note": { "type": "string" },
            "spec": { "type": "object" },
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
        "required": ["note", "spec", "spawn_now", "addressed", "tickets"]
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
}

pub fn genesis_message(theme: &str) -> String {
    format!(
        "GENESIS. Build a new world from this seed theme: {}\n\nTake your time to make it rich and alive. \
         Return the complete spec; spawn_now and addressed are [].",
        crate::seeds::prompt_for(theme)
    )
}

/// The tending message: current spec, a rendered frame, state, recent focus and suggestions.
pub fn tend_message(spec: &WorldSpec, state: &State, now: Ts, recent: &str, controls_used: &str, suggestions: &[(i64, String)], history: &[String]) -> String {
    let frame = render(spec, state, now as f64).lines().join("\n");
    let mut counts: Vec<String> = spec.kinds.keys().map(|k| format!("{k} {}", state.count(k))).collect();
    counts.retain(|c| !c.ends_with(" 0"));
    let mut m = String::from("TENDING. Take over from the current world and evolve it.\n\n");
    m.push_str(&format!("What the world looks like now:\n```\n{frame}\n```\n"));
    for h in hud(spec, state, now) {
        m.push_str(&format!("HUD: {h}\n"));
    }
    m.push_str(&format!("Entities: {}\n", if counts.is_empty() { "none".into() } else { counts.join(", ") }));
    m.push_str(&format!("Vars: {}\n", serde_json::to_string(&state.vars).unwrap_or_default()));
    m.push_str(&format!("Total focus since genesis: {} minutes\n", state.focus));
    m.push_str(&format!("Recent focus: {recent}\n"));
    m.push_str(&format!("Controls used recently: {controls_used}\n"));
    if !history.is_empty() {
        m.push_str("Your earlier changes (newest first):\n");
        for h in history {
            m.push_str(&format!("- {h}\n"));
        }
    }
    if suggestions.is_empty() {
        m.push_str("User suggestions: none\n");
    } else {
        m.push_str("User suggestions (act on them if they fit; list their ids in addressed):\n");
        for (id, s) in suggestions {
            m.push_str(&format!("- id {id}: {s}\n"));
        }
    }
    m.push_str(&format!(
        "\nCurrent spec:\n{}\n",
        serde_json::to_string(spec).unwrap_or_default()
    ));
    m
}

/// What a simulated week did to the world.
#[derive(Clone, Debug, Default)]
pub struct DryRun {
    pub entities: usize,
    pub counts: Vec<(String, usize)>,
    pub vars: Vec<(String, i64)>,
    pub denied_controls: usize,
    pub preview: Vec<String>,
}

/// Simulates a week of typical focus (4 sessions of 2 FU a day, every control pressed
/// twice a day) and renders along the way. Errors make the keeper try again.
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
        preview,
    })
}

/// spec, note, spawn_now, addressed, dry run
type Parsed = (WorldSpec, String, Vec<Spawn>, Vec<i64>, DryRun);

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

fn parse(v: &Value, current: Option<&State>, now: Ts) -> Result<Parsed, Vec<String>> {
    let spec = WorldSpec::from_json(v.get("spec").unwrap_or(&Value::Null))?;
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
    Ok((spec, note, spawn_now.into_iter().take(10).collect(), addressed, dry))
}

/// Runs the keeper: asks, validates and dry-runs, and sends errors back (up to 3 attempts).
pub fn run(agent: &dyn JsonAgent, req: &KeeperRequest) -> Result<KeeperResult, String> {
    let schema = reply_schema();
    let current_state = req.current.as_ref().map(|(_, s)| s);
    let mut conversation: Option<String> = None;
    let mut message = req.message.clone();
    let mut last_errors = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let (conv, value) = agent.ask(conversation.as_deref(), SYSTEM_PROMPT, &message, &schema)?;
        conversation = Some(conv.clone());
        match parse(&value, current_state, req.now) {
            Ok((spec, note, spawn_now, addressed, dry_run)) => {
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
                });
            }
            Err(errors) => {
                message = format!(
                    "The app rejected the spec:\n- {}\nFix these and return the complete JSON again.",
                    errors.join("\n- ")
                );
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
        let r = run(&agent, &req).unwrap();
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
    fn gives_up_after_three_attempts() {
        let bad = json!({"note": "", "spec": {"name": "x"}, "spawn_now": [], "addressed": []});
        let agent = Scripted(Mutex::new(vec![bad.clone(), bad.clone(), bad]));
        let req = KeeperRequest { message: "m".into(), current: None, now: 0 };
        assert!(run(&agent, &req).unwrap_err().contains("rejected 3 times"));
    }
}
