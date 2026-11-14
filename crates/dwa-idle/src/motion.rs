//! Positions as pure functions of time: animation needs no saved state.

use crate::spec::{Motion, WorldSpec};

/// SplitMix64: small, fast, deterministic.
pub fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A deterministic value in [0, 1).
pub fn unit(seed: u64) -> f64 {
    (mix(seed) >> 11) as f64 / (1u64 << 53) as f64
}

/// Reflects `v` into `[lo, hi]` (a triangle wave).
fn reflect(v: f64, lo: f64, hi: f64) -> f64 {
    let r = hi - lo;
    if r <= 0.0 {
        return lo;
    }
    let m = (v - lo).rem_euclid(2.0 * r);
    lo + if m < r { m } else { 2.0 * r - m }
}

/// Wraps `v` into `[lo, hi)`.
fn wrap(v: f64, lo: f64, hi: f64) -> f64 {
    let r = hi - lo;
    if r <= 0.0 {
        return lo;
    }
    lo + (v - lo).rem_euclid(r)
}

pub struct Ctx<'a> {
    pub spec: &'a WorldSpec,
    /// Sprite size.
    pub size: (usize, usize),
    /// Width of the view the world is rendered into (may differ from the spec's width).
    pub width: f64,
}

impl Ctx<'_> {
    /// Maps an x position of the spec's coordinate space into the view, keeping the sprite
    /// inside: `[0, spec.width - sprite]` → `[0, view - sprite]`.
    pub fn map_x(&self, x: f64) -> f64 {
        let sw = self.size.0 as f64;
        let spec_free = f64::from(self.spec.width) - sw;
        let view_free = (self.width - sw).max(0.0);
        if spec_free <= 0.0 {
            x.min(view_free)
        } else {
            (x * view_free / spec_free).clamp(0.0, view_free.max(0.0))
        }
    }
}

/// Top-left position of an entity `t` seconds after it was born.
pub fn position(ctx: &Ctx, motion: &Motion, start: (f64, f64), seed: u64, t: f64) -> (f64, f64) {
    let (w, h) = (ctx.width, f64::from(ctx.spec.height));
    let (sw, sh) = (ctx.size.0 as f64, ctx.size.1 as f64);
    let max_x = (w - sw).max(0.0);
    let max_y = (h - sh).max(0.0);
    match motion {
        Motion::Still => start,
        Motion::Bounce { vx, vy } => (
            reflect(start.0 + f64::from(*vx) * t, 0.0, max_x),
            reflect(start.1 + f64::from(*vy) * t, 0.0, max_y),
        ),
        Motion::Drift { vx, vy } => {
            // Wraps through the off-screen margin, so things enter and leave smoothly.
            let x = if *vx == 0.0 { start.0 } else { wrap(start.0 + f64::from(*vx) * t, -sw, w) };
            let y = if *vy == 0.0 { start.1 } else { wrap(start.1 + f64::from(*vy) * t, -sh, h) };
            (x, y)
        }
        Motion::Wander { speed } => {
            let speed = f64::from(speed.abs()).max(0.05);
            let leg = (6.0 / speed).clamp(0.5, 120.0);
            let k = (t / leg).floor();
            let frac = t / leg - k;
            let point = |i: f64| -> (f64, f64) {
                if i < 0.5 {
                    return start;
                }
                let s = mix(seed ^ (i as u64).wrapping_mul(0x9E37));
                (unit(s) * max_x, unit(s ^ 0xABCD) * max_y)
            };
            let (a, b) = (point(k), point(k + 1.0));
            // Smoothstep easing.
            let e = frac * frac * (3.0 - 2.0 * frac);
            (a.0 + (b.0 - a.0) * e, a.1 + (b.1 - a.1) * e)
        }
        Motion::Path { path, speed } => {
            let Some(pts) = ctx.spec.paths.get(path) else { return start };
            if pts.len() == 1 {
                return (ctx.map_x(f64::from(pts[0][0])), f64::from(pts[0][1]));
            }
            let p = |i: usize| (ctx.map_x(f64::from(pts[i % pts.len()][0])), f64::from(pts[i % pts.len()][1]));
            let lens: Vec<f64> = (0..pts.len())
                .map(|i| {
                    let (a, b) = (p(i), p(i + 1));
                    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
                })
                .collect();
            let total: f64 = lens.iter().sum();
            if total <= 0.0 {
                return p(0);
            }
            let mut s = (f64::from(*speed) * t + unit(seed) * total).rem_euclid(total);
            for (i, l) in lens.iter().enumerate() {
                if s <= *l || i == lens.len() - 1 {
                    let (a, b) = (p(i), p(i + 1));
                    let f = if *l > 0.0 { (s / l).min(1.0) } else { 0.0 };
                    return (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
                }
                s -= l;
            }
            p(0)
        }
        Motion::Bob { amp, period } => {
            let phase = unit(seed) * std::f64::consts::TAU;
            let y = start.1 + f64::from(*amp) * (t / f64::from(*period) * std::f64::consts::TAU + phase).sin();
            (start.0, y.clamp(0.0, max_y))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflect_and_wrap() {
        assert_eq!(reflect(12.0, 0.0, 10.0), 8.0);
        assert_eq!(reflect(-3.0, 0.0, 10.0), 3.0);
        assert_eq!(wrap(12.0, 0.0, 10.0), 2.0);
        assert_eq!(wrap(-1.0, -2.0, 10.0), -1.0);
    }

    #[test]
    fn deterministic_unit() {
        assert_eq!(unit(42), unit(42));
        assert!((0.0..1.0).contains(&unit(7)));
    }
}
