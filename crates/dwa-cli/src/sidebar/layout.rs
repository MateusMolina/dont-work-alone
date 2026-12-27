//! tmux window layouts: with the sidebar at the left, and without it.
//!
//! tmux gives a layout as `checksum,WxH,X,Y{child,child}` (side by side), `[...]` (stacked)
//! and `WxH,X,Y,pane` for a pane, and takes the same.
//!
//! Adapted from workmux (https://github.com/raine/workmux), src/command/sidebar/tmux/layout_tree.rs:
//! Copyright (c) 2025 workmux contributors, MIT licence; see THIRD_PARTY_LICENSES.

/// A rectangle in the tmux layout coordinate system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    w: u16,
    h: u16,
    x: u16,
    y: u16,
}

/// A node in the tmux layout tree.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LayoutNode {
    Leaf {
        rect: Rect,
        pane_id: u32,
    },
    HSplit {
        rect: Rect,
        children: Vec<LayoutNode>,
    },
    VSplit {
        rect: Rect,
        children: Vec<LayoutNode>,
    },
}

impl LayoutNode {
    fn rect(&self) -> &Rect {
        match self {
            LayoutNode::Leaf { rect, .. }
            | LayoutNode::HSplit { rect, .. }
            | LayoutNode::VSplit { rect, .. } => rect,
        }
    }

    fn rect_mut(&mut self) -> &mut Rect {
        match self {
            LayoutNode::Leaf { rect, .. }
            | LayoutNode::HSplit { rect, .. }
            | LayoutNode::VSplit { rect, .. } => rect,
        }
    }
}

// ── Parser ──────────────────────────────────────────────────────

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn advance(&mut self) {
        self.pos += 1;
    }

    fn expect(&mut self, ch: u8) -> Option<()> {
        if self.peek() == Some(ch) {
            self.advance();
            Some(())
        } else {
            None
        }
    }

    fn parse_num<T: std::str::FromStr>(&mut self) -> Option<T> {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.advance();
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.input[start..self.pos])
            .ok()?
            .parse()
            .ok()
    }

    /// Parse `WxH,X,Y` prefix shared by all node types.
    fn parse_rect(&mut self) -> Option<Rect> {
        let w = self.parse_num()?;
        self.expect(b'x')?;
        let h = self.parse_num()?;
        self.expect(b',')?;
        let x = self.parse_num()?;
        self.expect(b',')?;
        let y = self.parse_num()?;
        Some(Rect { w, h, x, y })
    }

    /// Parse a single layout node (leaf or split).
    fn parse_node(&mut self) -> Option<LayoutNode> {
        let rect = self.parse_rect()?;

        match self.peek() {
            Some(b'{') => {
                self.advance();
                let children = self.parse_children(b'}')?;
                Some(LayoutNode::HSplit { rect, children })
            }
            Some(b'[') => {
                self.advance();
                let children = self.parse_children(b']')?;
                Some(LayoutNode::VSplit { rect, children })
            }
            Some(b',') => {
                self.advance();
                let pane_id = self.parse_num()?;
                Some(LayoutNode::Leaf { rect, pane_id })
            }
            _ => None,
        }
    }

    /// Parse comma-separated children until the closing bracket.
    fn parse_children(&mut self, close: u8) -> Option<Vec<LayoutNode>> {
        let mut children = Vec::new();
        loop {
            children.push(self.parse_node()?);
            match self.peek() {
                Some(c) if c == close => {
                    self.advance();
                    return Some(children);
                }
                Some(b',') => {
                    self.advance();
                }
                _ => return None,
            }
        }
    }
}

/// Turn a JSON layout (tmux 3.8+) into the old `checksum,WxH,X,Y{...}` form, leaving floating
/// panes out; anything else is returned as it came.
pub fn old(layout: &str) -> String {
    if !layout.starts_with('{') {
        return layout.to_string();
    }
    from_json(layout).map(|root| serialize(&root)).unwrap_or_else(|| layout.to_string())
}

#[derive(serde::Deserialize)]
struct JsonLayout {
    #[serde(rename = "V")]
    version: u32,
    #[serde(rename = "L")]
    root: JsonNode,
}

#[derive(serde::Deserialize)]
struct JsonNode {
    t: String,
    w: u16,
    h: u16,
    x: i32,
    y: i32,
    c: Option<Vec<JsonNode>>,
    z: Option<u32>,
    #[serde(rename = "I")]
    id: Option<String>,
}

fn json_rect(node: &JsonNode) -> Option<Rect> {
    Some(Rect {
        w: node.w,
        h: node.h,
        x: u16::try_from(node.x).ok()?,
        y: u16::try_from(node.y).ok()?,
    })
}

fn json_node(node: JsonNode) -> Option<LayoutNode> {
    match node.t.as_str() {
        "p" => {
            if node.z.is_some() {
                return None;
            }
            let rect = json_rect(&node)?;
            let pane_id = node.id?.strip_prefix('%')?.parse().ok()?;
            Some(LayoutNode::Leaf { rect, pane_id })
        }
        "h" | "v" => {
            let rect = json_rect(&node)?;
            let mut children: Vec<LayoutNode> = node.c?.into_iter().filter_map(json_node).collect();
            match children.len() {
                0 => None,
                1 => Some(children.remove(0)),
                _ if node.t == "h" => Some(LayoutNode::HSplit { rect, children }),
                _ => Some(LayoutNode::VSplit { rect, children }),
            }
        }
        _ => None,
    }
}

fn from_json(layout: &str) -> Option<LayoutNode> {
    let parsed: JsonLayout = serde_json::from_str(layout).ok()?;
    if parsed.version != 2 {
        return None;
    }
    json_node(parsed.root)
}

/// Parse a layout string, such as `#{window_layout}` gives, into a tree.
fn parse(layout: &str) -> Option<LayoutNode> {
    // Skip "XXXX," checksum prefix
    let body = layout.get(5..)?;
    if layout.as_bytes().get(4).copied().is_none_or(|b| b != b',') {
        return None;
    }
    let mut parser = Parser::new(body);
    let node = parser.parse_node()?;
    // Ensure entire input was consumed
    if parser.pos == parser.input.len() {
        Some(node)
    } else {
        None
    }
}

// ── Serializer ──────────────────────────────────────────────────

/// Serialize a layout node back to tmux format (without checksum).
fn serialize_node(node: &LayoutNode) -> String {
    let mut out = String::new();
    write_node(node, &mut out);
    out
}

fn write_node(node: &LayoutNode, out: &mut String) {
    use std::fmt::Write;
    let r = node.rect();
    let _ = write!(out, "{}x{},{},{}", r.w, r.h, r.x, r.y);

    match node {
        LayoutNode::Leaf { pane_id, .. } => {
            let _ = write!(out, ",{}", pane_id);
        }
        LayoutNode::HSplit { children, .. } => {
            out.push('{');
            for (i, child) in children.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_node(child, out);
            }
            out.push('}');
        }
        LayoutNode::VSplit { children, .. } => {
            out.push('[');
            for (i, child) in children.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_node(child, out);
            }
            out.push(']');
        }
    }
}

/// Compute tmux's layout checksum (rotate-right-and-add).
fn layout_checksum(layout: &str) -> u16 {
    let mut csum: u16 = 0;
    for &b in layout.as_bytes() {
        csum = (csum >> 1) | ((csum & 1) << 15);
        csum = csum.wrapping_add(b as u16);
    }
    csum
}

/// Serialize a layout tree into a full tmux layout string with checksum.
fn serialize(root: &LayoutNode) -> String {
    let body = serialize_node(root);
    let checksum = layout_checksum(&body);
    format!("{:04x},{}", checksum, body)
}

/// Distribute `available` length among items proportionally to their old lengths.
/// The last item gets the remainder to avoid rounding gaps.
fn proportional_lengths(old_lengths: &[u16], available: u16) -> Vec<u16> {
    let old_total: u16 = old_lengths.iter().sum();
    if old_total == 0 || old_lengths.is_empty() {
        return vec![0; old_lengths.len()];
    }
    let mut remaining = available;
    let last = old_lengths.len() - 1;
    old_lengths
        .iter()
        .enumerate()
        .map(|(i, &old_len)| {
            if i == last {
                remaining
            } else {
                let scaled = (old_len as f64 * available as f64 / old_total as f64).round() as u16;
                let scaled = scaled.min(remaining);
                remaining = remaining.saturating_sub(scaled);
                scaled
            }
        })
        .collect()
}

/// Scale a subtree to a width, keeping its proportions.
fn scale(node: &mut LayoutNode, w: u16, x: u16) {
    let rect = node.rect_mut();
    (rect.w, rect.x) = (w, x);
    match node {
        LayoutNode::Leaf { .. } => {}
        LayoutNode::HSplit { children, .. } => {
            let seps = children.len().saturating_sub(1) as u16;
            let old: Vec<u16> = children.iter().map(|c| c.rect().w).collect();
            let mut pos = x;
            for (child, w) in children.iter_mut().zip(proportional_lengths(&old, w.saturating_sub(seps))) {
                scale(child, w, pos);
                pos = pos.saturating_add(w).saturating_add(1);
            }
        }
        LayoutNode::VSplit { children, .. } => children.iter_mut().for_each(|c| scale(c, w, x)),
    }
}

fn prune_split_children(
    rect: Rect,
    children: Vec<LayoutNode>,
    target: u32,
    rebuild: impl FnOnce(Rect, Vec<LayoutNode>) -> LayoutNode,
) -> Option<LayoutNode> {
    let mut children: Vec<_> = children
        .into_iter()
        .filter_map(|child| prune_pane(child, target))
        .collect();
    match children.len() {
        0 => None,
        1 => Some(children.remove(0)),
        _ => Some(rebuild(rect, children)),
    }
}

/// Remove a pane from the layout tree by its numeric ID.
/// Collapses any split that ends up with a single child.
fn prune_pane(node: LayoutNode, target: u32) -> Option<LayoutNode> {
    match node {
        LayoutNode::Leaf { pane_id, .. } if pane_id == target => None,
        leaf @ LayoutNode::Leaf { .. } => Some(leaf),
        LayoutNode::HSplit { rect, children } => {
            prune_split_children(rect, children, target, |rect, children| {
                LayoutNode::HSplit { rect, children }
            })
        }
        LayoutNode::VSplit { rect, children } => {
            prune_split_children(rect, children, target, |rect, children| {
                LayoutNode::VSplit { rect, children }
            })
        }
    }
}

/// The layout with the pane `sidebar` in a column of `width` at the left, and the other panes of
/// `layout`, which may hold that pane already, sharing the rest in their proportions.
pub fn with_sidebar(layout: &str, sidebar: u32, width: u16) -> Option<String> {
    let root = parse(layout)?;
    let rect = *root.rect();
    let mut rest = prune_pane(root, sidebar)?;
    let left = width + 1;
    scale(&mut rest, rect.w.checked_sub(left).filter(|w| *w > 0)?, rect.x + left);
    let bar = LayoutNode::Leaf { rect: Rect { w: width, ..rect }, pane_id: sidebar };
    let mut children = vec![bar];
    match rest {
        LayoutNode::HSplit { children: c, .. } => children.extend(c),
        other => children.push(other),
    }
    Some(serialize(&LayoutNode::HSplit { rect, children }))
}

/// The layout without the pane `sidebar`: the others take its room in their proportions.
pub fn without_sidebar(layout: &str, sidebar: u32) -> Option<String> {
    let root = parse(layout)?;
    let rect = *root.rect();
    let mut rest = prune_pane(root, sidebar)?;
    scale(&mut rest, rect.w, rect.x);
    Some(serialize(&rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "120x40,0,0,1";
    const NESTED: &str = "121x40,0,0{60x40,0,0,1,60x40,61,0[60x20,61,0,2,60x19,61,21{30x19,61,21,3,29x19,92,21,4}]}";

    fn full(body: &str) -> String {
        format!("{:04x},{body}", layout_checksum(body))
    }

    #[test]
    fn a_layout_is_read_and_written_as_tmux_does() {
        // As tmux 3.7c printed it.
        let given = "b25d,80x24,0,0,0";
        assert_eq!(serialize(&parse(given).unwrap()), given);
        for body in [ONE, NESTED] {
            assert_eq!(serialize(&parse(&full(body)).unwrap()), full(body));
        }
        assert!(parse("nonsense").is_none());
        assert!(parse("b25d,80x24,0,0").is_none());
    }

    #[test]
    fn a_json_layout_becomes_the_old_form_without_floating_panes() {
        let nested = r#"{"V":2,"L":{"t":"h","w":100,"h":20,"x":0,"y":0,"c":[{"t":"p","w":50,"h":20,"x":0,"y":0,"l":1,"i":0,"I":"%0"},{"t":"v","w":49,"h":20,"x":51,"y":0,"c":[{"t":"p","w":49,"h":10,"x":51,"y":0,"l":0,"i":1,"I":"%1"},{"t":"p","w":49,"h":9,"x":51,"y":11,"a":true,"i":2,"I":"%2"}]}]}}"#;
        let expected = full("100x20,0,0{50x20,0,0,0,49x20,51,0[49x10,51,0,1,49x9,51,11,2]}");
        assert_eq!(old(nested), expected);

        // Changing focus (a, l) keeps the same old form.
        let refocused = r#"{"V":2,"L":{"t":"h","w":100,"h":20,"x":0,"y":0,"c":[{"t":"p","w":50,"h":20,"x":0,"y":0,"a":true,"i":0,"I":"%0"},{"t":"v","w":49,"h":20,"x":51,"y":0,"c":[{"t":"p","w":49,"h":10,"x":51,"y":0,"l":1,"i":1,"I":"%1"},{"t":"p","w":49,"h":9,"x":51,"y":11,"l":0,"i":2,"I":"%2"}]}]}}"#;
        assert_eq!(old(refocused), expected);

        // A floating pane (with z and negative coordinates) is left out, collapsing a single-child split.
        let with_float = r#"{"V":2,"L":{"t":"v","w":160,"h":40,"x":0,"y":0,"c":[{"t":"p","w":160,"h":40,"x":0,"y":0,"a":true,"i":0,"I":"%0"},{"t":"p","w":80,"h":10,"x":-5,"y":-2,"i":1,"z":0,"I":"%1"}]}}"#;
        assert_eq!(old(with_float), full("160x40,0,0,0"));

        // Neither form: stays unparseable so the window is let be.
        assert!(parse(&old("nonsense")).is_none());
        assert!(parse(&old("{bad")).is_none());
        let only_float = r#"{"V":2,"L":{"t":"p","w":80,"h":10,"x":4,"y":2,"z":0,"I":"%1"}}"#;
        assert!(parse(&old(only_float)).is_none());
    }

    #[test]
    fn the_sidebar_takes_its_column_and_the_others_keep_their_proportions() {
        assert_eq!(with_sidebar(&full(ONE), 9, 30).unwrap(), full("120x40,0,0{30x40,0,0,9,89x40,31,0,1}"));
        let with = with_sidebar(&full(NESTED), 9, 30).unwrap();
        assert_eq!(with, full("121x40,0,0{30x40,0,0,9,45x40,31,0,1,44x40,77,0[44x20,77,0,2,44x19,77,21{22x19,77,21,3,21x19,100,21,4}]}"));
        // Once it is there, nothing changes.
        assert_eq!(with_sidebar(&with, 9, 30).unwrap(), with);
        // Scaled by a resize, it gets its width back.
        assert_eq!(
            with_sidebar(&full("160x40,0,0{40x40,0,0,9,119x40,41,0,1}"), 9, 30).unwrap(),
            full("160x40,0,0{30x40,0,0,9,129x40,31,0,1}")
        );
        assert!(with_sidebar(&full("31x40,0,0,1"), 9, 30).is_none(), "no room");
    }

    #[test]
    fn without_the_sidebar_the_others_fill_the_window() {
        assert_eq!(without_sidebar(&full("120x40,0,0{30x40,0,0,9,89x40,31,0,1}"), 9).unwrap(), full(ONE));
        let with = with_sidebar(&full(NESTED), 9, 30).unwrap();
        assert_eq!(parse(&without_sidebar(&with, 9).unwrap()).unwrap().rect().w, 121);
        assert!(without_sidebar(&full(ONE), 1).is_none(), "nothing is left");
    }
}
