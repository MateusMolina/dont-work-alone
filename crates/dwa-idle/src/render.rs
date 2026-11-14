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

/// HUD lines and the current message.
pub fn hud(spec: &WorldSpec, state: &State, now: Ts) -> Vec<String> {
    let mut out: Vec<String> = spec.hud.iter().map(|h| expand(spec, state, h)).collect();
    if let Some((m, until)) = &state.message {
        if now < *until {
            out.push(m.clone());
        }
    }
    out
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
