//! Where the sidebar is while it is a floating pane (::float).

use super::tmux::{THIN, WIDTH};

/// The columns, and the lines, that the border of a floating pane takes.
pub const BORDER: i32 = 2;
/// The narrowest it can be made, wide, with its border.
const NARROWEST: i32 = 20;
/// How tall it comes, until it has said what it needs.
pub const TALL: i32 = 24;

/// A floating pane with its border, in columns and lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// With the border around what tmux says is inside.
    pub fn around(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x: x - BORDER / 2, y: y - BORDER / 2, w: w + BORDER, h: h + BORDER }
    }

    /// Left, top, width and height inside the border.
    pub fn inside(self) -> [i32; 4] {
        [self.x + BORDER / 2, self.y + BORDER / 2, self.w - BORDER, self.h - BORDER]
    }
}

/// Where the person put it: counted from the corner of the window it is nearest to, so that it
/// stays there in a window of any size. Its width is that when wide; its height is that of what it
/// shows, and not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    left: bool,
    top: bool,
    x: i32,
    y: i32,
    width: i32,
}

impl Default for Spot {
    /// At the top right: text begins at the left.
    fn default() -> Spot {
        Spot { left: false, top: true, x: 0, y: 0, width: i32::from(WIDTH) + BORDER }
    }
}

impl Spot {
    /// Reads what `write` wrote; anything else is as if it was never moved.
    pub fn read(s: &str) -> Spot {
        let f: Vec<&str> = s.split_whitespace().collect();
        let one = || {
            let [side, end, x, y, width] = f[..] else { return None };
            Some(Spot { left: side == "left", top: end == "top", x: x.parse().ok()?, y: y.parse().ok()?, width: width.parse().ok()? })
        };
        one().unwrap_or_default()
    }

    pub fn write(&self) -> String {
        format!("{} {} {} {} {}\n", if self.left { "left" } else { "right" }, if self.top { "top" } else { "bottom" }, self.x, self.y, self.width)
    }

    /// The person put it at `to`, in a window of `wide` columns and `high` lines.
    pub fn moved(self, to: Rect, (wide, high): (i32, i32), thin: bool) -> Spot {
        let (left, top) = (to.x * 2 + to.w <= wide, to.y * 2 + to.h <= high);
        Spot {
            left,
            top,
            x: if left { to.x } else { wide - to.x - to.w },
            y: if top { to.y } else { high - to.y - to.h },
            width: if thin { self.width } else { to.w.max(NARROWEST) },
        }
    }

    /// Where it is in a window of that size, as near as it can be, when it is `h` lines tall.
    pub fn at(self, (wide, high): (i32, i32), thin: bool, h: i32) -> Rect {
        let w = if thin { i32::from(THIN) + BORDER } else { self.width }.min(wide);
        let h = h.min(high);
        let x = if self.left { self.x } else { wide - self.x - w };
        let y = if self.top { self.y } else { high - self.y - h };
        Rect { x: x.clamp(0, (wide - w).max(0)), y: y.clamp(0, (high - h).max(0)), w, h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn rule_float_it_keeps_its_corner_in_a_window_of_any_size() {
        assert_eq!(Spot::default().at((160, 40), false, 20), rect(128, 0, 32, 20));
        let spot = Spot::default().moved(rect(105, 16, 32, 22), (150, 39), false);
        for (size, at) in [
            ((150, 39), rect(105, 16, 32, 22)),
            ((340, 68), rect(295, 45, 32, 22)),
            ((70, 99), rect(25, 76, 32, 22)),
            ((80, 23), rect(35, 0, 32, 22)),
            ((36, 13), rect(0, 0, 32, 13)),
            ((20, 5), rect(0, 0, 20, 5)),
        ] {
            assert_eq!(spot.at(size, false, 22), at, "{size:?}");
        }
        assert_eq!(spot.at((150, 39), false, 30).y, 8, "at the bottom it grows upwards");
    }

    #[test]
    fn rule_float_thin_it_goes_to_its_side() {
        let left = Spot::default().moved(rect(10, 3, 40, 20), (150, 39), false);
        assert_eq!(left.at((150, 39), true, 12), rect(10, 3, 5, 12));
        let right = left.moved(rect(140, 3, 5, 12), (150, 39), true);
        assert_eq!(right.at((150, 39), false, 20), rect(105, 3, 40, 20), "moved thin, it has the width it had");
    }

    #[test]
    fn a_spot_is_read_as_it_was_written() {
        let spot = Spot::default().moved(rect(3, 30, 40, 8), (150, 39), false);
        assert_eq!(Spot::read(&spot.write()), spot);
        for bad in ["", "nonsense", "left top 1", "left top a b c"] {
            assert_eq!(Spot::read(bad), Spot::default());
        }
    }
}
