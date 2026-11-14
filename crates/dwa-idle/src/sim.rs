//! Deterministic simulation: `state = fold(snapshot, events)`.

use crate::motion::mix;
use crate::spec::{limits, parse_cond, Control, Effect, Op, Spawn, Term, Trigger, WorldSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Unix timestamp in seconds.
pub type Ts = i64;

/// What the game reacts to. The frontend translates the app's activity feed into these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    SessionStarted { domain: String },
    FuCompleted { domain: String, minutes: u32 },
    BreakStarted { domain: String },
    SessionFinished { domain: String, focus_units: u32 },
    ReportWritten { domain: String },
    /// The user pressed a control key.
    Control { key: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEvent {
    pub at: Ts,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub id: u64,
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub born: Ts,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub vars: BTreeMap<String, i64>,
    pub entities: Vec<Entity>,
    pub next_id: u64,
    pub rng: u64,
    /// Total focus minutes since the world was created.
    pub focus: u64,
    pub message: Option<(String, Ts)>,
    /// Last use of each control key.
    pub cooldowns: BTreeMap<String, Ts>,
    pub created_at: Ts,
    /// How many goals are reached (they are reached in order).
    #[serde(default)]
    pub goals: u32,
    /// How many times each control was used (costs can grow with use).
    #[serde(default)]
    pub uses: BTreeMap<String, u32>,
}

/// Result of pressing a control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(String),
    Denied(String),
}

impl State {
    /// A new world: start entities, initial vars, `world_created` rules.
    pub fn genesis(spec: &WorldSpec, at: Ts, seed: u64) -> State {
        let mut s = State {
            vars: spec.vars.clone(),
            entities: Vec::new(),
            next_id: 1,
            rng: mix(seed),
            focus: 0,
            message: None,
            cooldowns: BTreeMap::new(),
            created_at: at,
            goals: 0,
            uses: BTreeMap::new(),
        };
        for sp in &spec.start {
            s.spawn(spec, sp, at);
        }
        s.fire(spec, at, |t| matches!(t, Trigger::WorldCreated));
        s.check_goals(spec, at);
        s
    }

    /// Carries a state over to a new version of the spec: entities of kinds that still exist,
    /// var values (new vars get their initial value), cooldowns of controls that still exist.
    pub fn migrate(mut self, spec: &WorldSpec) -> State {
        self.entities.retain(|e| spec.kinds.contains_key(&e.kind));
        let mut vars = spec.vars.clone();
        for (k, v) in vars.iter_mut() {
            if let Some(old) = self.vars.get(k) {
                *v = *old;
            }
        }
        self.vars = vars;
        self.cooldowns.retain(|k, _| spec.controls.iter().any(|c| &c.key == k));
        self.uses.retain(|k, _| spec.controls.iter().any(|c| &c.key == k));
        self.goals = self.goals.min(spec.goals.len() as u32);
        self.message = None;
        self
    }

    fn next(&mut self) -> u64 {
        self.rng = mix(self.rng);
        self.rng
    }

    fn chance(&mut self, p: f32) -> bool {
        if p >= 1.0 {
            return true;
        }
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < f64::from(p)
    }

    pub fn count(&self, kind: &str) -> usize {
        self.entities.iter().filter(|e| e.kind == kind).count()
    }

    pub fn spawn(&mut self, spec: &WorldSpec, sp: &Spawn, at: Ts) -> usize {
        let mut made = 0;
        let (sw, sh) = spec.sprite_size(&sp.kind);
        let max = spec.kinds.get(&sp.kind).and_then(|k| k.max).map_or(usize::MAX, |m| m as usize);
        for _ in 0..sp.count.min(limits::MAX_COUNT) {
            if self.entities.len() >= limits::MAX_ENTITIES || self.count(&sp.kind) >= max {
                break;
            }
            let (x, y) = match sp.at {
                Some([x, y]) => (f64::from(x), f64::from(y)),
                None => {
                    let mx = (usize::from(spec.width).saturating_sub(sw)) as u64 + 1;
                    let my = (usize::from(spec.height).saturating_sub(sh)) as u64 + 1;
                    ((self.next() % mx) as f64, (self.next() % my) as f64)
                }
            };
            let seed = self.next();
            self.entities.push(Entity { id: self.next_id, kind: sp.kind.clone(), x, y, born: at, seed });
            self.next_id += 1;
            made += 1;
        }
        made
    }

    pub fn term(&self, t: &Term) -> i64 {
        match t {
            Term::Num(n) => *n,
            Term::Var(v) => self.vars.get(v).copied().unwrap_or(0),
            Term::Count(k) => self.count(k) as i64,
            Term::Focus => self.focus as i64,
            Term::Entities => self.entities.len() as i64,
            Term::Goals => i64::from(self.goals),
        }
    }

    pub fn holds(&self, cond: &str) -> bool {
        let Ok(c) = parse_cond(cond) else { return false };
        let (l, r) = (self.term(&c.left), self.term(&c.right));
        match c.op {
            Op::Lt => l < r,
            Op::Le => l <= r,
            Op::Gt => l > r,
            Op::Ge => l >= r,
            Op::Eq => l == r,
            Op::Ne => l != r,
        }
    }

    fn effects(&mut self, spec: &WorldSpec, effects: &[Effect], at: Ts) {
        for e in effects {
            match e {
                Effect::Spawn { kind, at: pos, count } => {
                    self.spawn(spec, &Spawn { kind: kind.clone(), at: *pos, count: *count }, at);
                }
                Effect::Remove { kind, count } => {
                    let mut left = *count as usize;
                    self.entities.retain(|x| {
                        if left > 0 && &x.kind == kind {
                            left -= 1;
                            false
                        } else {
                            true
                        }
                    });
                }
                Effect::Morph { from, to, count } => {
                    let max = spec.kinds.get(to).and_then(|k| k.max).map_or(usize::MAX, |m| m as usize);
                    let mut room = max.saturating_sub(self.count(to)).min(*count as usize);
                    for x in self.entities.iter_mut() {
                        if room == 0 {
                            break;
                        }
                        if &x.kind == from {
                            x.kind = to.clone();
                            room -= 1;
                        }
                    }
                }
                Effect::Add { var, amount } => {
                    let v = self.vars.entry(var.clone()).or_insert(0);
                    *v = (*v + amount).clamp(-limits::VAR_RANGE, limits::VAR_RANGE);
                }
                Effect::Set { var, value } => {
                    self.vars.insert(var.clone(), *value);
                }
                Effect::Say { text, secs } => {
                    let text = crate::render::expand(spec, self, text);
                    self.message = Some((text, at + i64::from(*secs)));
                }
            }
        }
    }

    fn fire(&mut self, spec: &WorldSpec, at: Ts, matches: impl Fn(&Trigger) -> bool) {
        for rule in &spec.rules {
            if !matches(&rule.on) {
                continue;
            }
            if rule.when.iter().all(|c| self.holds(c)) && self.chance(rule.chance) {
                self.effects(spec, &rule.then, at);
            }
        }
    }

    /// Removes entities whose kind has a `ttl_secs` that ran out.
    pub fn prune(&mut self, spec: &WorldSpec, now: Ts) {
        self.entities.retain(|e| {
            spec.kinds.get(&e.kind).and_then(|k| k.ttl_secs).is_none_or(|ttl| now < e.born + i64::from(ttl))
        });
    }

    /// Reaches the next goals whose conditions hold, in order, applying their rewards.
    fn check_goals(&mut self, spec: &WorldSpec, at: Ts) {
        while let Some(g) = spec.goals.get(self.goals as usize) {
            if g.when.is_empty() || !g.when.iter().all(|c| self.holds(c)) {
                break;
            }
            self.goals += 1;
            self.message = Some((format!("Goal {} reached: {}", self.goals, g.title), at + 15));
            self.effects(spec, &g.then, at);
        }
    }

    /// Applies one event. Returns the outcome for control presses.
    pub fn apply(&mut self, spec: &WorldSpec, ev: &GameEvent) -> Option<Outcome> {
        let out = self.apply_event(spec, ev);
        self.check_goals(spec, ev.at);
        out
    }

    fn apply_event(&mut self, spec: &WorldSpec, ev: &GameEvent) -> Option<Outcome> {
        self.prune(spec, ev.at);
        let dom = |d: &Option<String>, actual: &str| d.as_deref().is_none_or(|d| d.eq_ignore_ascii_case(actual));
        match &ev.kind {
            EventKind::SessionStarted { domain } => {
                self.fire(spec, ev.at, |t| matches!(t, Trigger::SessionStarted { domain: d } if dom(d, domain)))
            }
            EventKind::BreakStarted { domain } => {
                self.fire(spec, ev.at, |t| matches!(t, Trigger::BreakStarted { domain: d } if dom(d, domain)))
            }
            EventKind::SessionFinished { domain, .. } => {
                self.fire(spec, ev.at, |t| matches!(t, Trigger::SessionFinished { domain: d } if dom(d, domain)))
            }
            EventKind::ReportWritten { domain } => {
                self.fire(spec, ev.at, |t| matches!(t, Trigger::ReportWritten { domain: d } if dom(d, domain)))
            }
            EventKind::FuCompleted { domain, minutes } => {
                let before = self.focus;
                self.focus += u64::from(*minutes);
                let after = self.focus;
                let m = *minutes;
                self.fire(spec, ev.at, |t| {
                    matches!(t, Trigger::FuCompleted { domain: d, min_minutes } if dom(d, domain) && m >= *min_minutes)
                });
                for rule in spec.rules.iter() {
                    if let Trigger::FocusMinutes { every } = rule.on {
                        let every = u64::from(every.max(1));
                        let crossings = (after / every).saturating_sub(before / every).min(5);
                        for _ in 0..crossings {
                            if rule.when.iter().all(|c| self.holds(c)) && self.chance(rule.chance) {
                                self.effects(spec, &rule.then, ev.at);
                            }
                        }
                    }
                }
            }
            EventKind::Control { key } => return Some(self.press(spec, key, ev.at)),
        }
        None
    }

    /// What the next use of a control costs: its cost grown by `cost_growth` per earlier use.
    pub fn cost(&self, c: &Control) -> BTreeMap<String, i64> {
        let uses = self.uses.get(&c.key).copied().unwrap_or(0).min(200) as i32;
        let factor = f64::from(c.cost_growth.max(1.0)).powi(uses);
        c.cost
            .iter()
            .map(|(v, n)| (v.clone(), ((*n as f64) * factor).ceil().min(limits::VAR_RANGE as f64) as i64))
            .collect()
    }

    /// Checks whether a control can be used now, without using it.
    pub fn can_press(&self, spec: &WorldSpec, key: &str, at: Ts) -> Outcome {
        let Some(c) = spec.controls.iter().find(|c| c.key == key) else {
            return Outcome::Denied(format!("no control on '{key}'"));
        };
        if c.after_goal > self.goals {
            return Outcome::Denied(format!("{}: unlocks with goal {}", c.label, c.after_goal));
        }
        if let Some(last) = self.cooldowns.get(key) {
            let ready = last + i64::from(c.cooldown_secs);
            if at < ready {
                return Outcome::Denied(format!("{}: ready in {}s", c.label, ready - at));
            }
        }
        for (v, amount) in self.cost(c) {
            if self.vars.get(&v).copied().unwrap_or(0) < amount {
                return Outcome::Denied(format!("{}: needs {amount} {v}", c.label));
            }
        }
        Outcome::Done(c.label.clone())
    }

    fn press(&mut self, spec: &WorldSpec, key: &str, at: Ts) -> Outcome {
        let out = self.can_press(spec, key, at);
        if let Outcome::Done(_) = out {
            let c = spec.controls.iter().find(|c| c.key == key).expect("checked");
            for (v, amount) in self.cost(c) {
                *self.vars.entry(v).or_insert(0) -= amount;
            }
            *self.uses.entry(key.to_string()).or_insert(0) += 1;
            self.cooldowns.insert(key.to_string(), at);
            self.effects(spec, &c.then, at);
        }
        out
    }

    /// Folds events (in time order) into the state.
    pub fn fold(mut self, spec: &WorldSpec, events: &[GameEvent]) -> State {
        for e in events {
            self.apply(spec, e);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fu(at: Ts) -> GameEvent {
        GameEvent { at, kind: EventKind::FuCompleted { domain: "work".into(), minutes: 45 } }
    }

    fn press(at: Ts, key: &str) -> GameEvent {
        GameEvent { at, kind: EventKind::Control { key: key.into() } }
    }

    #[test]
    fn goals_are_reached_in_order_and_unlock_controls() {
        let spec = crate::seeds::aquarium();
        let mut s = State::genesis(&spec, 0, 1);
        assert_eq!(s.goals, 0);
        s.vars.insert("pearls".into(), 100);
        // Locked until goal 2.
        assert_eq!(s.apply(&spec, &press(1, "c")), Some(Outcome::Denied("call a big fish: unlocks with goal 2".into())));
        // Goal 3 (ten hours) holds already, but goals come in order: nothing until goal 1.
        s.focus = 600;
        s.apply(&spec, &fu(2));
        assert_eq!(s.goals, 0, "fish 3/5 first");
        for _ in 0..2 {
            s.spawn(&spec, &Spawn { kind: "fish".into(), at: None, count: 1 }, 3);
        }
        for i in 0..6 {
            s.apply(&spec, &press(10 + i, "p"));
        }
        // Then each goal follows as soon as it holds: the school (goal 1, its reward applied),
        // the weeds (goal 2) and right after them the ten hours (goal 3).
        assert_eq!(s.goals, 3);
        assert_eq!(s.vars["food"], 4);
        assert!(matches!(s.apply(&spec, &press(30, "c")), Some(Outcome::Done(_))));
    }

    #[test]
    fn costs_grow_with_use() {
        let spec = crate::seeds::aquarium();
        let mut s = State::genesis(&spec, 0, 1);
        s.vars.insert("pearls".into(), 20);
        let plant = spec.controls.iter().find(|c| c.key == "p").unwrap();
        let mut paid = vec![];
        for i in 0..4 {
            paid.push(s.cost(plant)["pearls"]);
            s.apply(&spec, &press(i, "p"));
        }
        assert_eq!(paid, vec![2, 3, 4, 5], "2 x 1.3^n, rounded up");
        assert_eq!(s.vars["pearls"], 20 - 14);
        assert_eq!(s.uses["p"], 4);
        // An old state without the new fields still loads.
        let mut v = serde_json::to_value(&s).unwrap();
        v.as_object_mut().unwrap().remove("uses");
        v.as_object_mut().unwrap().remove("goals");
        let old: State = serde_json::from_value(v).unwrap();
        assert_eq!((old.goals, old.uses.len()), (0, 0));
    }
}
