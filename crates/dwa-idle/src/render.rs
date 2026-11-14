//! Renders a world to a grid of ASCII cells.

use crate::motion::{position, unit, Ctx};
use crate::sim::{State, Ts};
use crate::spec::{placeholders, Color, WorldSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub color: Option<Color>,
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
    let blank = Cell { ch: ' ', color: spec.background_color };
    let mut cells = vec![blank; w * h];
    for (y, row) in spec.background.iter().enumerate().take(h) {
        let mut pattern: Vec<char> = row.chars().take(tile).collect();
        pattern.resize(tile, ' ');
        for x in 0..w {
            cells[y * w + x] = Cell { ch: pattern[x % tile], color: spec.background_color };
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
                    cells[cy as usize * w + cx as usize] = Cell { ch, color: sprite.color };
                }
            }
        }
    }
    Frame { width: w, height: h, cells }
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
    if !spec.indicators.is_empty() {
        return spec
            .indicators
            .iter()
            .enumerate()
            .map(|(i, ind)| Gauge {
                label: ind.label.clone(),
                value: expand(spec, state, &ind.value),
                color: Some(ind.color.unwrap_or(PALETTE[i % PALETTE.len()])),
                priority: ind.priority,
                resource: is_resource(&ind.value),
            })
            .collect();
    }
    let pairs: Vec<(String, String)> = spec.hud.iter().filter_map(|l| hud_pairs(l)).flatten().collect();
    let (mut n_res, mut n_stat) = (0u8, 0u8);
    pairs
        .into_iter()
        .enumerate()
        .map(|(i, (label, template))| {
            let resource = is_resource(&template);
            let n = if resource { &mut n_res } else { &mut n_stat };
            *n = (*n + 1).min(9);
            Gauge { label, value: expand(spec, state, &template), color: Some(PALETTE[i % PALETTE.len()]), priority: *n, resource }
        })
        .collect()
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

/// Controls with whether each can be used now.
pub fn legend(spec: &WorldSpec, state: &State, now: Ts) -> Vec<(String, String, bool)> {
    spec.controls
        .iter()
        .map(|c| {
            let ok = matches!(state.can_press(spec, &c.key, now), crate::sim::Outcome::Done(_));
            let cost: Vec<String> = c.cost.iter().map(|(v, n)| format!("{n} {v}")).collect();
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
        assert_eq!(g[0].color, Some(Color::Cyan));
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
        assert!(g[0].color.is_some() && g[0].color != g[1].color, "each its own color");
        assert_eq!(hud_text(&old, &state), vec!["The tank hums (0 min)".to_string()]);
        assert_eq!(hud_pairs("a sentence far too long here {pearls}"), None, "labels are short");
    }

    #[test]
    fn indicators_are_validated() {
        let mut spec = crate::seeds::aquarium();
        spec.indicators[0].value = "{nope}".into();
        spec.indicators[1].priority = 0;
        spec.indicators[2].label = "a label that is far too long".into();
        let errors = spec.validate().unwrap_err().join("
");
        assert!(errors.contains("unknown placeholder {nope}"));
        assert!(errors.contains("priority must be 1-9"));
        assert!(errors.contains("longer than 16"));
    }

    #[test]
    fn wide_views_tile_the_background_and_spread_entities() {
        let spec = crate::seeds::aquarium();
        let state = State::genesis(&spec, 0, 1);
        let narrow = render(&spec, &state, 5.0);
        let wide = render_wide(&spec, &state, 5.0, 100);
        assert_eq!(wide.width, 100);
        let empty = State { entities: vec![], ..state.clone() };
        let bg = render_wide(&spec, &empty, 5.0, 100);
        let floor = bg.lines()[9].clone();
        assert_eq!(&floor[..32], &floor[32..64], "background tiles");
        assert_eq!(bg.lines()[0], "~".repeat(100));
        // Weeds placed at x=27 in a 32-wide spec move right in a 100-wide view.
        let col = |f: &Frame, row: usize| f.lines()[row].rfind(')').unwrap_or(0);
        assert!(col(&wide, 6) > col(&narrow, 6) + 30);
        // And a narrow view keeps every sprite inside.
        let small = render_wide(&spec, &state, 5.0, 20);
        assert!(small.lines().iter().all(|l| l.chars().count() == 20));
    }
}
