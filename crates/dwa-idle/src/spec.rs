//! The world spec: everything about a world is data, written by the keeper (or by hand).
//! The app fixes only the format and its limits.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod limits {
    pub const MAX_W: u16 = 120;
    pub const MAX_H: u16 = 40;
    pub const MAX_SPRITE_W: usize = 24;
    pub const MAX_SPRITE_H: usize = 10;
    pub const MAX_FRAMES: usize = 16;
    pub const MAX_SPRITES: usize = 64;
    pub const MAX_KINDS: usize = 64;
    pub const MAX_PATHS: usize = 32;
    pub const MAX_PATH_POINTS: usize = 32;
    pub const MAX_VARS: usize = 32;
    pub const MAX_START: usize = 60;
    pub const MAX_RULES: usize = 64;
    pub const MAX_EFFECTS: usize = 8;
    pub const MAX_CONDS: usize = 4;
    pub const MAX_CONTROLS: usize = 9;
    pub const MAX_HUD: usize = 4;
    pub const MAX_INDICATORS: usize = 12;
    pub const MAX_INDICATOR_LABEL: usize = 16;
    pub const MAX_INDICATOR_VALUE: usize = 24;
    pub const MAX_TEXT: usize = 120;
    pub const MAX_TILES: usize = 16;
    pub const MAX_GOALS: usize = 24;
    pub const MAX_GOAL_TITLE: usize = 48;
    pub const MAX_EDGE: usize = 24;
    pub const MAX_COST_GROWTH: f32 = 3.0;
    pub const MAX_COUNT: u32 = 20;
    pub const MAX_ENTITIES: usize = 200;
    pub const MAX_SPEED: f32 = 20.0;
    pub const MAX_FPS: f32 = 12.0;
    pub const MAX_COOLDOWN: u32 = 24 * 3600;
    pub const MAX_SAY_SECS: u32 = 600;
    pub const VAR_RANGE: i64 = 1_000_000_000;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub width: u16,
    pub height: u16,
    /// Rows of ASCII; shorter rows/fewer rows are padded with spaces.
    #[serde(default)]
    pub background: Vec<String>,
    #[serde(default)]
    pub background_color: Option<Color>,
    /// Background tiles that join edge to edge into a scene that doesn't just repeat (see
    /// [`Tile`]). When there are any, they replace `background`.
    #[serde(default)]
    pub backgrounds: Vec<Tile>,
    #[serde(default)]
    pub sprites: BTreeMap<String, Sprite>,
    #[serde(default)]
    pub kinds: BTreeMap<String, Kind>,
    /// Named waypoint lists `[[x, y], ...]` that `path` motions loop along.
    #[serde(default)]
    pub paths: BTreeMap<String, Vec<[i32; 2]>>,
    /// Integer counters with their initial values.
    #[serde(default)]
    pub vars: BTreeMap<String, i64>,
    /// Entities that exist when the world is created.
    #[serde(default)]
    pub start: Vec<Spawn>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub controls: Vec<Control>,
    /// The progression: goals reached one at a time, in order.
    #[serde(default)]
    pub goals: Vec<Goal>,
    /// `[wood 3]` boxes: resources on a line above the world, stats on a line under it.
    #[serde(default)]
    pub indicators: Vec<Indicator>,
    /// Extra status lines (free text): `{var}`, `{count:kind}`, `{focus}` (minutes), `{entities}`,
    /// `{goals}` (goals reached).
    #[serde(default)]
    pub hud: Vec<String>,
}

/// A piece of background. Tiles are laid side by side across the pane: a tile may follow
/// another only when its `left` edge label equals the other's `right` (`"grass"`, `"shore"`),
/// picked at random (by `weight`) among those that fit, the same way every frame.
///
/// _Scenery_ tiles (`repeat`) may show up any number of times: open sky, grass, sand. Any other
/// tile is a _landmark_ (a station, a castle, a planet): at most `max` of it across the pane
/// (default 1), and scenery follows it whenever scenery fits, so landmarks stand apart. The
/// scene starts at the first tile's `left` edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tile {
    #[serde(default)]
    pub name: String,
    /// Rows of ASCII (at most the world height); the tile is as wide as its longest row.
    pub rows: Vec<String>,
    #[serde(default)]
    pub left: String,
    #[serde(default)]
    pub right: String,
    /// How often it is picked relative to the others that fit (1-100).
    #[serde(default = "one_u32")]
    pub weight: u32,
    /// Scenery: may repeat across the pane.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeat: bool,
    /// A landmark shows up at most this many times across the pane (1-9).
    #[serde(default = "one_u32", skip_serializing_if = "is_one_u32")]
    pub max: u32,
    /// Conditions: the tile shows up only once they hold (a castle after a goal).
    #[serde(default)]
    pub when: Vec<String>,
    /// Instead of `background_color`.
    #[serde(default)]
    pub color: Option<Color>,
}

impl Tile {
    pub fn width(&self) -> usize {
        self.rows.iter().map(|r| r.chars().count()).max().unwrap_or(0).max(1)
    }
}

/// A step of the progression: reached when all of `when` holds (and every earlier goal is
/// reached). Its effects are the reward; controls with `after_goal` unlock with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    pub title: String,
    pub when: Vec<String>,
    #[serde(default)]
    pub then: Vec<Effect>,
}

/// One entry of the resource bar (`[wood 3]`): a label, a value, a color. When the bar is too
/// narrow, the entries with the highest `priority` number give way first.
///
/// Vocabulary: _vars_ are the world's counters; a var some control spends (it appears in a
/// `cost`) is a _resource_, anything else shown (a level, victories, entity counts) is a _stat_.
/// Both are indicators.
///
/// An indicator takes the color of the thing it is about, so its box and that thing on screen
/// match: `kind` (or the kind in a `{count:kind}` value) names it. Without one, a resource is
/// about what spending it makes (the first kind its control spawns).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Indicator {
    pub label: String,
    /// A template, usually one placeholder: `{pearls}`, `{count:fish}`, `{focus}`.
    pub value: String,
    /// The kind it is about; its sprite's color wins over `color`.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub color: Option<Color>,
    /// 1 (always shown) to 9 (first to go).
    #[serde(default = "default_priority")]
    pub priority: u8,
}

fn default_priority() -> u8 {
    5
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    Gray,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sprite {
    /// Animation frames; each frame is rows of ASCII. Spaces are transparent.
    pub frames: Vec<Vec<String>>,
    #[serde(default = "one_f32")]
    pub fps: f32,
    /// Used instead of `frames` while moving left (optional).
    #[serde(default)]
    pub frames_left: Vec<Vec<String>>,
    #[serde(default)]
    pub color: Option<Color>,
}

impl Sprite {
    /// Width and height of the largest frame.
    pub fn size(&self) -> (usize, usize) {
        let all = self.frames.iter().chain(self.frames_left.iter());
        let mut w = 0;
        let mut h = 0;
        for f in all {
            h = h.max(f.len());
            for row in f {
                w = w.max(row.chars().count());
            }
        }
        (w.max(1), h.max(1))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kind {
    pub sprite: String,
    #[serde(default)]
    pub motion: Motion,
    #[serde(default)]
    pub z: i32,
    /// At most this many of the kind.
    #[serde(default)]
    pub max: Option<u32>,
    /// Disappears this many seconds after spawning (bubbles, sparks…).
    #[serde(default)]
    pub ttl_secs: Option<u32>,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Motion {
    #[default]
    Still,
    /// Moves and reflects off the edges.
    Bounce { vx: f32, vy: f32 },
    /// Moves and wraps around the edges.
    Drift { vx: f32, vy: f32 },
    /// Smooth random walk.
    Wander { speed: f32 },
    /// Loops along a named path.
    Path { path: String, speed: f32 },
    /// Floats up and down.
    Bob { amp: f32, period: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    pub kind: String,
    /// Top-left position; random when omitted.
    #[serde(default)]
    pub at: Option<[i32; 2]>,
    #[serde(default = "one_u32")]
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub on: Trigger,
    /// Conditions like `pearls >= 10`, `count(fish) < 5`, `focus > 600`; all must hold.
    #[serde(default)]
    pub when: Vec<String>,
    #[serde(default = "one_f32")]
    pub chance: f32,
    pub then: Vec<Effect>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Trigger {
    WorldCreated,
    SessionStarted {
        #[serde(default)]
        domain: Option<String>,
    },
    FuCompleted {
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        min_minutes: u32,
    },
    BreakStarted {
        #[serde(default)]
        domain: Option<String>,
    },
    SessionFinished {
        #[serde(default)]
        domain: Option<String>,
    },
    ReportWritten {
        #[serde(default)]
        domain: Option<String>,
    },
    /// Each time total focus minutes crosses a multiple of `every`.
    FocusMinutes { every: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    Spawn {
        kind: String,
        #[serde(default)]
        at: Option<[i32; 2]>,
        #[serde(default = "one_u32")]
        count: u32,
    },
    Remove {
        kind: String,
        #[serde(default = "one_u32")]
        count: u32,
    },
    Morph {
        from: String,
        to: String,
        #[serde(default = "one_u32")]
        count: u32,
    },
    Add {
        var: String,
        amount: i64,
    },
    Set {
        var: String,
        value: i64,
    },
    Say {
        text: String,
        #[serde(default = "eight")]
        secs: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    /// One of `a-z` or `0-9`.
    pub key: String,
    pub label: String,
    /// Vars spent on each use.
    #[serde(default)]
    pub cost: BTreeMap<String, i64>,
    #[serde(default)]
    pub cooldown_secs: u32,
    /// Each use multiplies the cost by this (1-3): 1.5 makes the third use cost 2.25x.
    #[serde(default = "one_f32", skip_serializing_if = "is_one")]
    pub cost_growth: f32,
    /// Locked until this many goals are reached (0: from the start).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub after_goal: u32,
    pub then: Vec<Effect>,
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn is_one_u32(v: &u32) -> bool {
    *v == 1
}
fn is_zero(v: &u32) -> bool {
    *v == 0
}
fn one_f32() -> f32 {
    1.0
}
fn one_u32() -> u32 {
    1
}
fn eight() -> u32 {
    8
}

// ------------------------------------------------------------------ conditions

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    Num(i64),
    Var(String),
    Count(String),
    Focus,
    Entities,
    /// Goals reached so far.
    Goals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cond {
    pub left: Term,
    pub op: Op,
    pub right: Term,
}

fn parse_term(s: &str) -> Result<Term, String> {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        return Ok(Term::Num(n));
    }
    if let Some(inner) = s.strip_prefix("count(").and_then(|r| r.strip_suffix(')')) {
        return Ok(Term::Count(inner.trim().to_string()));
    }
    match s {
        "focus" => Ok(Term::Focus),
        "entities" => Ok(Term::Entities),
        "goals" => Ok(Term::Goals),
        _ if is_ident(s) => Ok(Term::Var(s.to_string())),
        _ => Err(format!("can't read '{s}' (use a number, a var, count(kind), focus, entities or goals)")),
    }
}

pub fn parse_cond(s: &str) -> Result<Cond, String> {
    for (tok, op) in [("<=", Op::Le), (">=", Op::Ge), ("==", Op::Eq), ("!=", Op::Ne), ("<", Op::Lt), (">", Op::Gt)] {
        if let Some((l, r)) = s.split_once(tok) {
            return Ok(Cond { left: parse_term(l)?, op, right: parse_term(r)? });
        }
    }
    Err(format!("condition '{s}' needs one of < <= > >= == !="))
}

/// Names with a meaning of their own in conditions and templates; no var may take them.
pub const RESERVED: [&str; 3] = ["focus", "entities", "goals"];

pub fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Placeholders in a HUD/say template: `{x}` → `x`.
pub fn placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        match rest[i + 1..].find('}') {
            Some(j) => {
                out.push(rest[i + 1..i + 1 + j].to_string());
                rest = &rest[i + 1 + j + 1..];
            }
            None => break,
        }
    }
    out
}

// ------------------------------------------------------------------ validation

struct Checker<'a> {
    spec: &'a WorldSpec,
    errors: Vec<String>,
}

impl Checker<'_> {
    fn err(&mut self, e: impl Into<String>) {
        if self.errors.len() < 40 {
            self.errors.push(e.into());
        }
    }

    fn text(&mut self, what: &str, s: &str, max: usize) {
        if let Some(c) = s.chars().find(|c| !(' '..='~').contains(c)) {
            self.err(format!("{what}: only printable ASCII is allowed (found {c:?})"));
        }
        if s.chars().count() > max {
            self.err(format!("{what}: longer than {max} characters"));
        }
    }

    fn template(&mut self, what: &str, s: &str) {
        self.text(what, s, limits::MAX_TEXT);
        for p in placeholders(s) {
            let ok = match p.split_once(':') {
                Some(("count", k)) => self.spec.kinds.contains_key(k),
                Some(_) => false,
                None => RESERVED.contains(&p.as_str()) || self.spec.vars.contains_key(&p),
            };
            if !ok {
                self.err(format!("{what}: unknown placeholder {{{p}}}"));
            }
        }
    }

    fn kind(&mut self, what: &str, k: &str) {
        if !self.spec.kinds.contains_key(k) {
            self.err(format!("{what}: unknown kind '{k}'"));
        }
    }

    fn var(&mut self, what: &str, v: &str) {
        if !self.spec.vars.contains_key(v) {
            self.err(format!("{what}: unknown var '{v}' (declare it in vars)"));
        }
    }

    fn point(&mut self, what: &str, p: [i32; 2]) {
        let (w, h) = (i32::from(self.spec.width), i32::from(self.spec.height));
        if p[0] < 0 || p[1] < 0 || p[0] >= w || p[1] >= h {
            self.err(format!("{what}: point {p:?} is outside the {w}x{h} world"));
        }
    }

    fn count(&mut self, what: &str, n: u32) {
        if n == 0 || n > limits::MAX_COUNT {
            self.err(format!("{what}: count must be 1-{}", limits::MAX_COUNT));
        }
    }

    fn effects(&mut self, what: &str, effects: &[Effect]) {
        if effects.is_empty() {
            self.err(format!("{what}: needs at least one effect"));
        }
        if effects.len() > limits::MAX_EFFECTS {
            self.err(format!("{what}: at most {} effects", limits::MAX_EFFECTS));
        }
        for (i, e) in effects.iter().enumerate() {
            let w = format!("{what} effect {}", i + 1);
            match e {
                Effect::Spawn { kind, at, count } => {
                    self.kind(&w, kind);
                    self.count(&w, *count);
                    if let Some(p) = at {
                        self.point(&w, *p);
                    }
                }
                Effect::Remove { kind, count } => {
                    self.kind(&w, kind);
                    self.count(&w, *count);
                }
                Effect::Morph { from, to, count } => {
                    self.kind(&w, from);
                    self.kind(&w, to);
                    self.count(&w, *count);
                }
                Effect::Add { var, amount } => {
                    self.var(&w, var);
                    if amount.abs() > limits::VAR_RANGE {
                        self.err(format!("{w}: amount out of range"));
                    }
                }
                Effect::Set { var, value } => {
                    self.var(&w, var);
                    if value.abs() > limits::VAR_RANGE {
                        self.err(format!("{w}: value out of range"));
                    }
                }
                Effect::Say { text, secs } => {
                    self.template(&w, text);
                    if *secs == 0 || *secs > limits::MAX_SAY_SECS {
                        self.err(format!("{w}: secs must be 1-{}", limits::MAX_SAY_SECS));
                    }
                }
            }
        }
    }

    fn speed(&mut self, what: &str, v: f32) {
        if !v.is_finite() || v.abs() > limits::MAX_SPEED {
            self.err(format!("{what}: speed must be finite and at most {}", limits::MAX_SPEED));
        }
    }

    fn run(&mut self) {
        let s = self.spec;
        self.text("name", &s.name, 40);
        if s.name.trim().is_empty() {
            self.err("name: can't be empty");
        }
        self.text("description", &s.description, 400);
        if s.width < 8 || s.width > limits::MAX_W || s.height < 3 || s.height > limits::MAX_H {
            self.err(format!("size: width 8-{} and height 3-{}", limits::MAX_W, limits::MAX_H));
        }
        if s.background.len() > usize::from(s.height) {
            self.err("background: more rows than the world height");
        }
        for (i, row) in s.background.iter().enumerate() {
            self.text(&format!("background row {}", i + 1), row, usize::from(s.width));
        }
        self.tiles();

        if s.sprites.len() > limits::MAX_SPRITES {
            self.err(format!("sprites: at most {}", limits::MAX_SPRITES));
        }
        for (name, sp) in &s.sprites {
            let w = format!("sprite '{name}'");
            if !is_ident(name) {
                self.err(format!("{w}: names are lowercase a-z, 0-9, _ or -"));
            }
            if sp.frames.is_empty() {
                self.err(format!("{w}: needs at least one frame"));
            }
            if sp.frames.len() > limits::MAX_FRAMES || sp.frames_left.len() > limits::MAX_FRAMES {
                self.err(format!("{w}: at most {} frames", limits::MAX_FRAMES));
            }
            if !sp.fps.is_finite() || sp.fps <= 0.0 || sp.fps > limits::MAX_FPS {
                self.err(format!("{w}: fps must be in (0, {}]", limits::MAX_FPS));
            }
            for (fi, f) in sp.frames.iter().chain(sp.frames_left.iter()).enumerate() {
                if f.is_empty() || f.len() > limits::MAX_SPRITE_H {
                    self.err(format!("{w} frame {}: 1-{} rows", fi + 1, limits::MAX_SPRITE_H));
                }
                for row in f {
                    self.text(&format!("{w} frame {}", fi + 1), row, limits::MAX_SPRITE_W);
                }
            }
        }

        if s.kinds.len() > limits::MAX_KINDS {
            self.err(format!("kinds: at most {}", limits::MAX_KINDS));
        }
        for (name, k) in &s.kinds {
            let w = format!("kind '{name}'");
            if !is_ident(name) {
                self.err(format!("{w}: names are lowercase a-z, 0-9, _ or -"));
            }
            if !s.sprites.contains_key(&k.sprite) {
                self.err(format!("{w}: unknown sprite '{}'", k.sprite));
            }
            self.text(&format!("{w} label"), &k.label, 40);
            if k.ttl_secs.is_some_and(|t| t == 0 || t > limits::MAX_COOLDOWN) {
                self.err(format!("{w}: ttl_secs must be 1-86400"));
            }
            match &k.motion {
                Motion::Still => {}
                Motion::Bounce { vx, vy } | Motion::Drift { vx, vy } => {
                    self.speed(&w, *vx);
                    self.speed(&w, *vy);
                }
                Motion::Wander { speed } => self.speed(&w, *speed),
                Motion::Path { path, speed } => {
                    self.speed(&w, *speed);
                    if !s.paths.contains_key(path) {
                        self.err(format!("{w}: unknown path '{path}'"));
                    }
                }
                Motion::Bob { amp, period } => {
                    if !amp.is_finite() || amp.abs() > 10.0 || !period.is_finite() || *period < 0.5 || *period > 120.0 {
                        self.err(format!("{w}: bob needs amp up to 10 and period 0.5-120 seconds"));
                    }
                }
            }
        }

        if s.paths.len() > limits::MAX_PATHS {
            self.err(format!("paths: at most {}", limits::MAX_PATHS));
        }
        for (name, pts) in &s.paths {
            if !is_ident(name) {
                self.err(format!("path '{name}': names are lowercase a-z, 0-9, _ or -"));
            }
            if pts.is_empty() || pts.len() > limits::MAX_PATH_POINTS {
                self.err(format!("path '{name}': 1-{} points", limits::MAX_PATH_POINTS));
            }
            for p in pts {
                self.point(&format!("path '{name}'"), *p);
            }
        }

        if s.vars.len() > limits::MAX_VARS {
            self.err(format!("vars: at most {}", limits::MAX_VARS));
        }
        for (name, v) in &s.vars {
            if !is_ident(name) || RESERVED.contains(&name.as_str()) {
                self.err(format!("var '{name}': lowercase name, not 'focus', 'entities' or 'goals'"));
            }
            if v.abs() > limits::VAR_RANGE {
                self.err(format!("var '{name}': out of range"));
            }
        }

        if s.start.len() > limits::MAX_START {
            self.err(format!("start: at most {} entries", limits::MAX_START));
        }
        for (i, sp) in s.start.iter().enumerate() {
            let w = format!("start {}", i + 1);
            self.kind(&w, &sp.kind);
            self.count(&w, sp.count);
            if let Some(p) = sp.at {
                self.point(&w, p);
            }
        }

        if s.rules.len() > limits::MAX_RULES {
            self.err(format!("rules: at most {}", limits::MAX_RULES));
        }
        for (i, r) in s.rules.iter().enumerate() {
            let w = format!("rule {}", i + 1);
            if !(0.0..=1.0).contains(&r.chance) {
                self.err(format!("{w}: chance must be 0-1"));
            }
            if let Trigger::FocusMinutes { every } = r.on {
                if every == 0 {
                    self.err(format!("{w}: focus_minutes needs every > 0"));
                }
            }
            if r.when.len() > limits::MAX_CONDS {
                self.err(format!("{w}: at most {} conditions", limits::MAX_CONDS));
            }
            for c in &r.when {
                self.cond(&w, c);
            }
            self.effects(&w, &r.then);
        }

        if s.controls.len() > limits::MAX_CONTROLS {
            self.err(format!("controls: at most {}", limits::MAX_CONTROLS));
        }
        let mut keys = Vec::new();
        for c in &s.controls {
            let w = format!("control '{}'", c.key);
            let ok = c.key.len() == 1 && c.key.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit());
            if !ok {
                self.err(format!("{w}: key must be one of a-z or 0-9"));
            }
            if keys.contains(&c.key) {
                self.err(format!("{w}: key used twice"));
            }
            keys.push(c.key.clone());
            self.text(&format!("{w} label"), &c.label, 24);
            for (v, amount) in &c.cost {
                self.var(&w, v);
                if *amount < 0 || *amount > limits::VAR_RANGE {
                    self.err(format!("{w}: cost must be positive"));
                }
            }
            if c.cooldown_secs > limits::MAX_COOLDOWN {
                self.err(format!("{w}: cooldown at most a day"));
            }
            if !c.cost_growth.is_finite() || !(1.0..=limits::MAX_COST_GROWTH).contains(&c.cost_growth) {
                self.err(format!("{w}: cost_growth must be 1-{}", limits::MAX_COST_GROWTH));
            }
            if c.after_goal as usize > s.goals.len() {
                self.err(format!("{w}: after_goal {} but there are {} goals", c.after_goal, s.goals.len()));
            }
            self.effects(&w, &c.then);
        }

        if s.goals.len() > limits::MAX_GOALS {
            self.err(format!("goals: at most {}", limits::MAX_GOALS));
        }
        for (i, g) in s.goals.iter().enumerate() {
            let w = format!("goal {}", i + 1);
            self.text(&format!("{w} title"), &g.title, limits::MAX_GOAL_TITLE);
            if g.title.trim().is_empty() {
                self.err(format!("{w}: empty title"));
            }
            if g.when.is_empty() || g.when.len() > limits::MAX_CONDS {
                self.err(format!("{w}: 1-{} conditions", limits::MAX_CONDS));
            }
            for c in &g.when {
                self.cond(&w, c);
            }
            if !g.then.is_empty() {
                self.effects(&w, &g.then);
            }
        }

        if s.indicators.len() > limits::MAX_INDICATORS {
            self.err(format!("indicators: at most {}", limits::MAX_INDICATORS));
        }
        for (i, ind) in s.indicators.iter().enumerate() {
            let w = format!("indicator {}", i + 1);
            self.text(&format!("{w} label"), &ind.label, limits::MAX_INDICATOR_LABEL);
            if ind.label.trim().is_empty() {
                self.err(format!("{w}: empty label"));
            }
            self.template(&format!("{w} value"), &ind.value);
            if ind.value.chars().count() > limits::MAX_INDICATOR_VALUE {
                self.err(format!("{w} value: longer than {} characters", limits::MAX_INDICATOR_VALUE));
            }
            if !(1..=9).contains(&ind.priority) {
                self.err(format!("{w}: priority must be 1-9"));
            }
            if let Some(k) = &ind.kind {
                self.kind(&w, k);
            }
        }
        if s.hud.len() > limits::MAX_HUD {
            self.err(format!("hud: at most {} lines", limits::MAX_HUD));
        }
        for (i, h) in s.hud.iter().enumerate() {
            self.template(&format!("hud line {}", i + 1), h);
        }
    }

    fn tiles(&mut self) {
        let s = self.spec;
        if s.backgrounds.len() > limits::MAX_TILES {
            self.err(format!("backgrounds: at most {} tiles", limits::MAX_TILES));
        }
        for (i, t) in s.backgrounds.iter().enumerate() {
            let w = if t.name.is_empty() { format!("background tile {}", i + 1) } else { format!("background tile '{}'", t.name) };
            self.text(&format!("{w} name"), &t.name, 24);
            if t.rows.len() > usize::from(s.height) {
                self.err(format!("{w}: more rows than the world height"));
            }
            for row in &t.rows {
                self.text(&w, row, usize::from(limits::MAX_W));
            }
            if t.width() < 4 {
                self.err(format!("{w}: at least 4 columns wide (pad rows with spaces)"));
            }
            for edge in [&t.left, &t.right] {
                self.text(&format!("{w} edge"), edge, limits::MAX_EDGE);
            }
            if t.weight == 0 || t.weight > 100 {
                self.err(format!("{w}: weight must be 1-100"));
            }
            if t.max == 0 || t.max > 9 {
                self.err(format!("{w}: max must be 1-9"));
            }
            if t.when.len() > limits::MAX_CONDS {
                self.err(format!("{w}: at most {} conditions", limits::MAX_CONDS));
            }
            for c in &t.when {
                self.cond(&w, c);
            }
        }
        // Whatever the state, the scene must go on across any width: from the end of every
        // tile, tiles that are always there must lead back to scenery (a `repeat` tile without
        // conditions), which can go on forever.
        if s.backgrounds.is_empty() {
            return;
        }
        let free: Vec<&Tile> = s.backgrounds.iter().filter(|t| t.when.is_empty()).collect();
        let scenery: Vec<&str> = free.iter().filter(|t| t.repeat).map(|t| t.left.as_str()).collect();
        if scenery.is_empty() {
            self.err("backgrounds: needs scenery: a tile with \"repeat\": true and no conditions (sky, grass, sand) that can fill any width");
            return;
        }
        let first = &s.backgrounds[0];
        if !first.when.is_empty() {
            self.err("backgrounds: the first tile starts the scene, so it can't have conditions");
        }
        for t in &s.backgrounds {
            // Edge labels reachable from this tile's right edge through tiles always there.
            let mut seen = vec![t.right.as_str()];
            let mut i = 0;
            while i < seen.len() {
                let edge = seen[i];
                for f in free.iter().filter(|f| f.left == edge) {
                    if !seen.contains(&f.right.as_str()) {
                        seen.push(f.right.as_str());
                    }
                }
                i += 1;
            }
            if !seen.iter().any(|e| scenery.contains(e)) {
                self.err(format!(
                    "background tile '{}': after it (edge \"{}\") the scene can't get back to scenery: nothing can follow it for long",
                    t.name, t.right
                ));
            }
        }
    }

    fn cond(&mut self, what: &str, c: &str) {
        match parse_cond(c) {
            Ok(cond) => {
                for t in [&cond.left, &cond.right] {
                    match t {
                        Term::Var(v) => self.var(what, v),
                        Term::Count(k) => self.kind(what, k),
                        _ => {}
                    }
                }
            }
            Err(e) => self.err(format!("{what}: {e}")),
        }
    }
}

impl WorldSpec {
    /// Checks the format, references and budgets. Returns every problem found.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut c = Checker { spec: self, errors: Vec::new() };
        c.run();
        if c.errors.is_empty() {
            Ok(())
        } else {
            Err(c.errors)
        }
    }

    pub fn from_json(v: &serde_json::Value) -> Result<WorldSpec, Vec<String>> {
        let spec: WorldSpec = serde_json::from_value(v.clone()).map_err(|e| vec![format!("format: {e}")])?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn sprite_size(&self, kind: &str) -> (usize, usize) {
        self.kinds.get(kind).and_then(|k| self.sprites.get(&k.sprite)).map_or((1, 1), Sprite::size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions() {
        assert_eq!(
            parse_cond("count(fish) >= 3").unwrap(),
            Cond { left: Term::Count("fish".into()), op: Op::Ge, right: Term::Num(3) }
        );
        assert_eq!(parse_cond("pearls<10").unwrap().op, Op::Lt);
        assert_eq!(parse_cond("focus != 0").unwrap().left, Term::Focus);
        assert!(parse_cond("pearls").is_err());
        assert!(parse_cond("Pearls! > 1").is_err());
    }

    #[test]
    fn placeholders_are_found() {
        assert_eq!(placeholders("Pearls {pearls} · fish {count:fish}"), vec!["pearls", "count:fish"]);
    }
}
