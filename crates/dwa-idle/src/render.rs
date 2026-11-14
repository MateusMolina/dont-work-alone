//! Renders a world to a grid of ASCII cells.

use crate::motion::{mix, position, unit, Ctx};
use crate::sim::{State, Ts};
use crate::spec::{parse_cond, placeholders, Color, Effect, Op, Term, Tile, WorldSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub color: Option<Color>,
    /// The entity drawn here (None: background).
    pub entity: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<Cell>,
}

impl Frame {
    pub fn row(&self, y: usize) -> &[Cell] {
        &self.cells[y * self.width..(y + 1) * self.width]
    }

    pub fn lines(&self) -> Vec<String> {
        (0..self.height).map(|y| self.row(y).iter().map(|c| c.ch).collect::<String>()).collect()
    }
}

/// Expands `{var}`, `{count:kind}`, `{focus}` and `{entities}`.
pub fn expand(spec: &WorldSpec, state: &State, template: &str) -> String {
    let mut out = template.to_string();
    for p in placeholders(template) {
        let value = match p.split_once(':') {
            Some(("count", k)) => state.count(k).to_string(),
            _ if p == "focus" => state.focus.to_string(),
            _ if p == "entities" => state.entities.len().to_string(),
            _ if p == "goals" => state.goals.to_string(),
            _ => state.vars.get(&p).map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        };
        out = out.replacen(&format!("{{{p}}}"), &value, 1);
    }
    let _ = spec;
    out
}

/// Renders the world at `now` (seconds, fractional for smooth animation) at its own width.
pub fn render(spec: &WorldSpec, state: &State, now: f64) -> Frame {
    render_wide(spec, state, now, usize::from(spec.width))
}

/// Renders the world into a view `width` columns wide. The spec is designed as a scene that
/// tiles: background rows repeat horizontally, x positions scale to the view, motions use the
/// whole width. Sprites keep their size; the simulation is unaffected.
pub fn render_wide(spec: &WorldSpec, state: &State, now: f64, width: usize) -> Frame {
    let tile = usize::from(spec.width).max(1);
    let (w, h) = (width.clamp(1, 1000), usize::from(spec.height));
    let blank = Cell { ch: ' ', color: spec.background_color, entity: None };
    let mut cells = vec![blank; w * h];
    if spec.backgrounds.is_empty() {
        for (y, row) in spec.background.iter().enumerate().take(h) {
            let mut pattern: Vec<char> = row.chars().take(tile).collect();
            pattern.resize(tile, ' ');
            for x in 0..w {
                cells[y * w + x] = Cell { ch: pattern[x % tile], ..blank };
            }
        }
    } else {
        let mut x = 0;
        for t in tiles(spec, state, w) {
            let color = t.color.or(spec.background_color);
            for y in 0..h {
                let row: Vec<char> = t.rows.get(y).map(|r| r.chars().collect()).unwrap_or_default();
                for dx in 0..t.width() {
                    if x + dx < w {
                        cells[y * w + x + dx] = Cell { ch: row.get(dx).copied().unwrap_or(' '), color, entity: None };
                    }
                }
            }
            x += t.width();
        }
    }
    let mut order: Vec<&crate::sim::Entity> = state.entities.iter().collect();
    order.sort_by_key(|e| (spec.kinds.get(&e.kind).map_or(0, |k| k.z), e.id));
    for e in order {
        let Some(kind) = spec.kinds.get(&e.kind) else { continue };
        if kind.ttl_secs.is_some_and(|ttl| now >= (e.born + i64::from(ttl)) as f64) {
            continue;
        }
        let Some(sprite) = spec.sprites.get(&kind.sprite) else { continue };
        if sprite.frames.is_empty() {
            continue;
        }
        let ctx = Ctx { spec, size: sprite.size(), width: w as f64 };
        let t = (now - e.born as f64).max(0.0);
        let start = (ctx.map_x(e.x), e.y);
        let (x, y) = position(&ctx, &kind.motion, start, e.seed, t);
        let (px, _) = position(&ctx, &kind.motion, start, e.seed, (t - 0.25).max(0.0));
        let frames = if x < px - 1e-6 && !sprite.frames_left.is_empty() { &sprite.frames_left } else { &sprite.frames };
        let phase = unit(e.seed ^ 0xF00D) * frames.len() as f64;
        let idx = ((t * f64::from(sprite.fps) + phase).floor() as usize) % frames.len();
        let (ox, oy) = (x.round() as i64, y.round() as i64);
        for (dy, row) in frames[idx].iter().enumerate() {
            for (dx, ch) in row.chars().enumerate() {
                if ch == ' ' {
                    continue;
                }
                let (cx, cy) = (ox + dx as i64, oy + dy as i64);
                if cx >= 0 && cy >= 0 && (cx as usize) < w && (cy as usize) < h {
                    cells[cy as usize * w + cx as usize] = Cell { ch, color: sprite.color, entity: Some(e.id) };
                }
            }
        }
    }
    Frame { width: w, height: h, cells }
}

/// The background tiles across a view `w` columns wide, left to right, starting at the first
/// tile's left edge. Each tile fits the edge of the one before it. Landmarks (tiles without
/// `repeat`) show up at most `max` times, and scenery follows a landmark when scenery fits.
/// Among what is left, one is picked by weight with a hash of the world and the slot
/// (rendezvous hashing), so the scene is the same every frame, and a tile that becomes
/// available only changes the slots it wins (and what has to follow them).
pub fn tiles<'a>(spec: &'a WorldSpec, state: &State, w: usize) -> Vec<&'a Tile> {
    let avail: Vec<(usize, &Tile)> =
        spec.backgrounds.iter().enumerate().filter(|(_, t)| t.when.iter().all(|c| state.holds(c))).collect();
    let Some(start) = spec.backgrounds.first().map(|t| t.left.as_str()) else { return vec![] };
    let seed = mix(state.created_at as u64 ^ 0x7113_B6D5);
    let mut out: Vec<&Tile> = Vec::new();
    let mut used = vec![0u32; spec.backgrounds.len()];
    let mut x = 0;
    while x < w {
        let slot = out.len() as u64;
        let score = |i: usize, t: &Tile| {
            let u = unit(seed ^ slot.wrapping_mul(0x9E37_79B9) ^ (i as u64).wrapping_mul(0xC2B2_AE35)).max(1e-12);
            u.powf(1.0 / f64::from(t.weight.max(1)))
        };
        let prev = out.last().copied();
        let edge = prev.map_or(start, |p| p.right.as_str());
        let fits: Vec<(usize, &Tile)> = avail.iter().copied().filter(|(_, t)| t.left == edge).collect();
        let mut pool: Vec<(usize, &Tile)> = fits.iter().copied().filter(|(i, t)| t.repeat || used[*i] < t.max).collect();
        if prev.is_some_and(|p| !p.repeat) && pool.iter().any(|(_, t)| t.repeat) {
            pool.retain(|(_, t)| t.repeat);
        }
        let best = |pool: &[(usize, &'a Tile)]| pool.iter().copied().max_by(|a, b| score(a.0, a.1).total_cmp(&score(b.0, b.1)));
        // Nothing left that may show up again (a world from before scenery and landmarks):
        // the heaviest tile that fits, the likeliest scenery; then anything at all.
        let pick = best(&pool)
            .or_else(|| {
                let top = fits.iter().map(|(_, t)| t.weight).max()?;
                best(&fits.iter().copied().filter(|(_, t)| t.weight == top).collect::<Vec<_>>())
            })
            .or_else(|| avail.first().copied());
        let Some((i, t)) = pick else { break };
        used[i] += 1;
        out.push(t);
        x += t.width();
    }
    out
}

/// HUD as plain text (for the CLI and the keeper): the indicators on one line, the extra
/// status lines and the current message.
pub fn hud(spec: &WorldSpec, state: &State, now: Ts) -> Vec<String> {
    let mut out = Vec::new();
    if !spec.indicators.is_empty() {
        let parts: Vec<String> = indicators(spec, state).iter().map(|g| format!("{} {}", g.label, g.value)).collect();
        out.push(parts.join("  "));
    }
    out.extend(spec.hud.iter().map(|h| expand(spec, state, h)));
    out.extend(message(state, now));
    out
}

/// A box of the resource bar, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gauge {
    pub label: String,
    pub value: String,
    pub color: Option<Color>,
    pub priority: u8,
    /// Shows a var some control spends (vs. a stat: a level, victories, a count).
    pub resource: bool,
    /// The kind it is about (its color is that kind's).
    pub kind: Option<String>,
}

/// Colors for indicators that don't name one.
const PALETTE: [Color; 6] = [Color::Yellow, Color::Cyan, Color::Green, Color::Magenta, Color::Blue, Color::Red];

/// The indicators: resources (they show a var some control spends) and stats (anything else).
/// Worlds made before indicators existed get them from HUD lines made only of
/// `label {placeholder}` pairs (`pearls {pearls}  fish {count:fish}`), each group prioritized in
/// HUD order.
pub fn indicators(spec: &WorldSpec, state: &State) -> Vec<Gauge> {
    let spent: Vec<&String> = spec.controls.iter().flat_map(|c| c.cost.keys()).collect();
    let is_resource = |template: &str| placeholders(template).iter().any(|p| spent.contains(&p));
    let gauge = |i: usize, label: String, template: &str, kind: Option<&String>, color: Option<Color>, priority: u8| {
        let (kind, color) = link(spec, template, kind, color);
        Gauge {
            label,
            value: expand(spec, state, template),
            color: Some(color.unwrap_or(PALETTE[i % PALETTE.len()])),
            priority,
            resource: is_resource(template),
            kind,
        }
    };
    if !spec.indicators.is_empty() {
        return spec
            .indicators
            .iter()
            .enumerate()
            .map(|(i, ind)| gauge(i, ind.label.clone(), &ind.value, ind.kind.as_ref(), ind.color, ind.priority))
            .collect();
    }
    let pairs: Vec<(String, String)> = spec.hud.iter().filter_map(|l| hud_pairs(l)).flatten().collect();
    let (mut n_res, mut n_stat) = (0u8, 0u8);
    pairs
        .into_iter()
        .enumerate()
        .map(|(i, (label, template))| {
            let n = if is_resource(&template) { &mut n_res } else { &mut n_stat };
            *n = (*n + 1).min(9);
            gauge(i, label, &template, None, None, *n)
        })
        .collect()
}

/// The kind an indicator is about, and its color. A kind named by the indicator or by its
/// `{count:kind}` value gives its sprite's color, over any declared one. Otherwise a resource is
/// about the first kind its control makes, whose color applies when none is declared.
fn link(spec: &WorldSpec, template: &str, kind: Option<&String>, declared: Option<Color>) -> (Option<String>, Option<Color>) {
    let color_of = |k: &str| spec.kinds.get(k).and_then(|k| spec.sprites.get(&k.sprite)).and_then(|s| s.color);
    let ps = placeholders(template);
    let named = kind.cloned().or_else(|| ps.iter().find_map(|p| p.strip_prefix("count:").map(str::to_string)));
    if let Some(k) = named {
        let c = color_of(&k).or(declared);
        return (Some(k), c);
    }
    let made = spec.controls.iter().filter(|c| c.cost.keys().any(|v| ps.contains(v))).find_map(|c| {
        c.then.iter().find_map(|e| match e {
            Effect::Spawn { kind, .. } => Some(kind.clone()),
            Effect::Morph { to, .. } => Some(to.clone()),
            _ => None,
        })
    });
    let c = declared.or_else(|| made.as_deref().and_then(color_of));
    (made, c)
}

/// The next goal and how far along it is: `goal 2/6: plant a garden (weed 3/5)`, or
/// `all 6 goals reached`. None for worlds without goals.
pub fn goal_line(spec: &WorldSpec, state: &State) -> Option<String> {
    let n = spec.goals.len();
    if n == 0 {
        return None;
    }
    let Some(g) = spec.goals.get(state.goals as usize) else {
        return Some(format!("all {n} goals reached"));
    };
    let progress: Vec<String> = g.when.iter().filter_map(|c| progress(state, c)).collect();
    let mut line = format!("goal {}/{n}: {}", state.goals + 1, g.title);
    if !progress.is_empty() {
        line.push_str(&format!(" ({})", progress.join(", ")));
    }
    Some(line)
}

/// `weed 3/5` for a condition like `count(weed) >= 5`; None when it isn't a target to reach.
fn progress(state: &State, cond: &str) -> Option<String> {
    let c = parse_cond(cond).ok()?;
    let target = match (c.op, &c.right) {
        (Op::Ge | Op::Eq, Term::Num(n)) => *n,
        (Op::Gt, Term::Num(n)) => n + 1,
        _ => return None,
    };
    let name = match &c.left {
        Term::Var(v) => v.clone(),
        Term::Count(k) => k.clone(),
        Term::Focus => "focus min".into(),
        Term::Entities => "entities".into(),
        Term::Goals => "goals".into(),
        Term::Num(_) => return None,
    };
    Some(format!("{name} {}/{target}", state.term(&c.left).min(target)))
}

/// HUD lines that are not part of the resource bar, expanded.
pub fn hud_text(spec: &WorldSpec, state: &State) -> Vec<String> {
    let derived = spec.indicators.is_empty();
    spec.hud.iter().filter(|l| !(derived && hud_pairs(l).is_some())).map(|h| expand(spec, state, h)).collect()
}

/// What the world is saying right now (a `say` effect or a control), if anything.
pub fn message(state: &State, now: Ts) -> Option<String> {
    state.message.as_ref().filter(|(_, until)| now < *until).map(|(m, _)| m.clone())
}

/// Splits `pearls {pearls} · focus {focus}m` into (label, template) pairs (a unit glued to the
/// placeholder stays in the value); None if the line has anything else (free text stays text).
fn hud_pairs(line: &str) -> Option<Vec<(String, String)>> {
    const SEP: &str = ",;|:·/";
    let mut pairs = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('{') {
        let mut end = open + rest[open..].find('}')? + 1;
        // A unit right after the placeholder: `{focus}m`, `{pct}%`.
        end += rest[end..].find(|c: char| c.is_whitespace() || SEP.contains(c) || c == '{').unwrap_or(rest.len() - end);
        let label = rest[..open].trim_matches(|c: char| c.is_whitespace() || SEP.contains(c) || c == '-');
        if label.is_empty() || label.chars().count() > crate::spec::limits::MAX_INDICATOR_LABEL || label.contains('}') {
            return None;
        }
        pairs.push((label.to_string(), rest[open..end].to_string()));
        rest = &rest[end..];
    }
    let tail_ok = rest.trim_matches(|c: char| c.is_whitespace() || SEP.contains(c) || c == '-').is_empty();
    (!pairs.is_empty() && tail_ok).then_some(pairs)
}

/// Controls with their current cost and whether each can be used now. A control that unlocks
/// with the next goal shows as such; later ones stay hidden.
pub fn legend(spec: &WorldSpec, state: &State, now: Ts) -> Vec<(String, String, bool)> {
    spec.controls
        .iter()
        .filter(|c| c.after_goal <= state.goals + 1)
        .map(|c| {
            if c.after_goal > state.goals {
                return (c.key.clone(), format!("{} (after goal {})", c.label, c.after_goal), false);
            }
            let ok = matches!(state.can_press(spec, &c.key, now), crate::sim::Outcome::Done(_));
            let cost: Vec<String> = state.cost(c).iter().map(|(v, n)| format!("{n} {v}")).collect();
            let label = if cost.is_empty() { c.label.clone() } else { format!("{} ({})", c.label, cost.join(", ")) };
            (c.key.clone(), label, ok)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicators_declared_or_derived_from_the_hud() {
        let spec = crate::seeds::aquarium();
        let state = State::genesis(&spec, 0, 1);
        let g = indicators(&spec, &state);
        let got: Vec<(&str, &str, u8, bool)> = g.iter().map(|g| (g.label.as_str(), g.value.as_str(), g.priority, g.resource)).collect();
        assert_eq!(got, vec![("pearls", "0", 1, true), ("food", "2", 2, true), ("fish", "3", 3, false)], "the controls spend pearls and food");
        // Each box has the color of what it is about: fish are yellow, pearls plant (green)
        // weeds, food makes (cyan) bubbles.
        let colors: Vec<(Option<&str>, Option<Color>)> = g.iter().map(|g| (g.kind.as_deref(), g.color)).collect();
        assert_eq!(colors, vec![(Some("weed"), Some(Color::Green)), (Some("bubble"), Some(Color::Cyan)), (Some("fish"), Some(Color::Yellow))]);
        let mut named = spec.clone();
        named.indicators[0].kind = Some("big-fish".into());
        named.indicators[0].color = Some(Color::Red);
        named.indicators[2].color = Some(Color::Red);
        let g2 = indicators(&named, &state);
        assert_eq!((g2[0].color, g2[2].color), (Some(Color::Magenta), Some(Color::Yellow)), "a named kind's color wins");
        assert_eq!(hud(&spec, &state, 0), vec!["pearls 0  food 2  fish 3".to_string()], "plain text for the CLI and keeper");

        // An older world: `label {x}` lines become indicators, prioritized in HUD order within
        // resources (spent by a control: pearls, food) and stats; free text stays text.
        let mut old = spec.clone();
        old.indicators.clear();
        old.hud = vec![
            "keep lv {focus}m   fish {count:fish}".into(),
            "pearls {pearls}  food {food}".into(),
            "raids repelled {entities}".into(),
            "The tank hums ({focus} min)".into(),
        ];
        let g = indicators(&old, &state);
        let got: Vec<(&str, &str, u8, bool)> = g.iter().map(|g| (g.label.as_str(), g.value.as_str(), g.priority, g.resource)).collect();
        assert_eq!(
            got,
            vec![("keep lv", "0m", 1, false), ("fish", "3", 2, false), ("pearls", "0", 1, true), ("food", "2", 2, true), ("raids repelled", "8", 3, false)]
        );
        assert_eq!(g[0].color, Some(Color::Yellow), "no kind: a color from the palette");
        assert_eq!(g[1].color, Some(Color::Yellow), "fish: the fish sprite's color");
        assert_eq!(g[2].color, Some(Color::Green), "pearls: the weeds they plant");
        assert_eq!(hud_text(&old, &state), vec!["The tank hums (0 min)".to_string()]);
        assert_eq!(hud_pairs("a sentence far too long here {pearls}"), None, "labels are short");
    }

    #[test]
    fn indicators_are_validated() {
        let mut spec = crate::seeds::aquarium();
        spec.indicators[0].value = "{nope}".into();
        spec.indicators[1].priority = 0;
        spec.indicators[2].label = "a label that is far too long".into();
        let errors = spec.validate().unwrap_err().join("\n");
        assert!(errors.contains("unknown placeholder {nope}"));
        assert!(errors.contains("priority must be 1-9"));
        assert!(errors.contains("longer than 16"));
    }

    #[test]
    fn wide_views_tile_the_background_and_spread_entities() {
        let mut spec = crate::seeds::aquarium();
        let state = State::genesis(&spec, 0, 1);
        let narrow = render(&spec, &state, 5.0);
        let wide = render_wide(&spec, &state, 5.0, 100);
        assert_eq!(wide.width, 100);
        let empty = State { entities: vec![], ..state.clone() };
        let bg = render_wide(&spec, &empty, 5.0, 100);
        assert_eq!(bg.lines()[0], "~".repeat(100));
        assert!(wide.cells.iter().any(|c| c.entity.is_some()) && bg.cells.iter().all(|c| c.entity.is_none()), "cells know their entity");
        // A single background repeats.
        spec.backgrounds.clear();
        spec.background = vec!["~".repeat(32), String::new(), "__/\\___,,____/\\__,,,___/\\_______".into()];
        let floor = render_wide(&spec, &empty, 5.0, 100).lines()[2].clone();
        assert_eq!(&floor[..32], &floor[32..64], "background tiles");
        // Weeds placed at x=27 in a 32-wide spec move right in a 100-wide view.
        let col = |f: &Frame, row: usize| f.lines()[row].rfind(')').unwrap_or(0);
        assert!(col(&wide, 6) > col(&narrow, 6) + 30);
        // And a narrow view keeps every sprite inside.
        let small = render_wide(&spec, &state, 5.0, 20);
        assert!(small.lines().iter().all(|l| l.chars().count() == 20));
    }

    #[test]
    fn background_tiles_join_by_their_edges() {
        let mut spec = crate::seeds::aquarium();
        // A shore joins sand to grass; grass goes on until a way back.
        let tile = |name: &str, left: &str, right: &str, ch: char, repeat: bool| crate::spec::Tile {
            name: name.into(),
            rows: vec![ch.to_string().repeat(6)],
            left: left.into(),
            right: right.into(),
            weight: 1,
            repeat,
            max: 1,
            when: vec![],
            color: None,
        };
        spec.backgrounds.push(tile("shore", "sand", "grass", 'S', false));
        spec.backgrounds.push(tile("grass", "grass", "grass", 'G', true));
        spec.backgrounds.push(tile("back", "grass", "sand", 'B', false));
        spec.validate().unwrap();
        let state = State::genesis(&spec, 1_700_000_000, 1);
        let ts = tiles(&spec, &state, 600);
        assert!(ts.windows(2).all(|p| p[0].right == p[1].left), "every tile fits the one before");
        assert_eq!(ts[0].left, "sand", "the scene starts at the first tile's edge");
        assert!(ts.iter().map(|t| t.width()).sum::<usize>() >= 600);
        assert_eq!(ts, tiles(&spec, &state, 600), "the same every frame");
        let names: Vec<&str> = ts.iter().map(|t| t.name.as_str()).collect();
        assert!(["sand", "rock", "shore", "grass", "back"].iter().all(|n| names.contains(n)), "{names:?}");
        assert!(!names.contains(&"wreck"), "the wreck waits for goal 3");
        // Landmarks show up once, and scenery follows them.
        let later = State { goals: 3, ..state.clone() };
        let ts = tiles(&spec, &later, 600);
        for landmark in ["wreck", "shore", "back"] {
            assert_eq!(ts.iter().filter(|t| t.name == landmark).count(), 1, "{landmark} once");
        }
        assert!(ts.windows(2).all(|p| p[0].repeat || p[1].repeat), "no two landmarks side by side");

        // A tile after which the scene can't get back to scenery would leave it stuck.
        spec.backgrounds.push(tile("cliff", "grass", "rock", 'C', false));
        let errors = spec.validate().unwrap_err().join("\n");
        assert!(errors.contains("'cliff'") && errors.contains("can't get back to scenery"), "{errors}");
        // So would a world without scenery.
        for t in spec.backgrounds.iter_mut() {
            t.repeat = false;
        }
        assert!(spec.validate().unwrap_err().join("\n").contains("needs scenery"));
    }

    #[test]
    fn old_tiles_without_scenery_still_fill_the_pane() {
        // A world from before scenery and landmarks: every tile counts as a landmark. The scene
        // still fills the pane, with the heaviest tile (the likeliest scenery) once the rest
        // is used up.
        let mut spec = crate::seeds::aquarium();
        for t in spec.backgrounds.iter_mut() {
            t.repeat = false;
        }
        let state = State::genesis(&spec, 1_700_000_000, 1);
        let ts = tiles(&spec, &state, 400);
        assert!(ts.iter().map(|t| t.width()).sum::<usize>() >= 400);
        assert!(ts.iter().filter(|t| t.name == "sand").count() > 5);
        assert!(ts.iter().filter(|t| t.name == "rock").count() <= 1);
    }

    #[test]
    fn goals_show_the_next_step_and_unlock_controls() {
        let spec = crate::seeds::aquarium();
        let mut state = State::genesis(&spec, 0, 1);
        assert_eq!(goal_line(&spec, &state).unwrap(), "goal 1/7: Hatch a school (fish 3/5)");
        let keys: Vec<String> = legend(&spec, &state, 0).into_iter().map(|(k, ..)| k).collect();
        assert_eq!(keys, vec!["f", "p", "b"], "the big fish comes after goal 2, shown one goal ahead");
        state.goals = 1;
        let l = legend(&spec, &state, 0);
        assert_eq!((l[3].1.as_str(), l[3].2), ("call a big fish (after goal 2)", false));
        state.goals = 7;
        assert_eq!(goal_line(&spec, &state).unwrap(), "all 7 goals reached");
    }
}
