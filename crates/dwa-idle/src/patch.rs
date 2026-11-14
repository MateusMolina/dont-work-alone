//! Tending by changes, not rewrites: the keeper sends a JSON Patch (RFC 6902: `add`, `replace`,
//! `remove`) against the current spec, which the app lists path by path. The result must keep
//! the progression the user is working through (see [`continuity`]).

use crate::sim::State;
use crate::spec::WorldSpec;
use serde_json::Value;

/// At most this many operations per tending.
pub const MAX_OPS: usize = 40;

/// The spec, one line per part with its JSON Pointer: `/sprites/fish {...}`, `/rules/0 {...}`,
/// `/width 40`. What the keeper reads to write paths and indices.
pub fn listing(spec: &WorldSpec) -> String {
    let v = serde_json::to_value(spec).unwrap_or(Value::Null);
    let mut out = String::new();
    let Some(top) = v.as_object() else { return out };
    for (key, value) in top {
        match value {
            Value::Object(m) if !m.is_empty() => {
                for (name, inner) in m {
                    out.push_str(&format!("/{key}/{} {inner}\n", escape(name)));
                }
            }
            Value::Array(a) if !a.is_empty() => {
                for (i, inner) in a.iter().enumerate() {
                    out.push_str(&format!("/{key}/{i} {inner}\n"));
                }
            }
            _ => out.push_str(&format!("/{key} {value}\n")),
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

fn unescape(s: &str) -> String {
    s.replace("~1", "/").replace("~0", "~")
}

/// Applies `ops` to `doc` in order. Every operation must apply, or nothing is kept (the caller
/// works on a copy). Errors name the operation.
pub fn apply(doc: &mut Value, ops: &[Value]) -> Result<(), String> {
    if ops.len() > MAX_OPS {
        return Err(format!("changes: at most {MAX_OPS} operations (send fewer, larger ones)"));
    }
    for (n, op) in ops.iter().enumerate() {
        apply_one(doc, op).map_err(|e| format!("change {} ({}): {e}", n + 1, describe(op)))?;
    }
    Ok(())
}

fn describe(op: &Value) -> String {
    let s = |k: &str| op.get(k).and_then(Value::as_str).unwrap_or("?").to_string();
    format!("{} {}", s("op"), s("path"))
}

fn apply_one(doc: &mut Value, op: &Value) -> Result<(), String> {
    let kind = op.get("op").and_then(Value::as_str).ok_or("needs \"op\"")?;
    let path = op.get("path").and_then(Value::as_str).ok_or("needs \"path\"")?;
    let value = || op.get("value").cloned().ok_or_else(|| "needs \"value\"".to_string());
    let Some(rest) = path.strip_prefix('/') else {
        return Err("a path starts with / (the whole spec can't be replaced)".into());
    };
    let mut parts: Vec<String> = rest.split('/').map(unescape).collect();
    let last = parts.pop().expect("split yields at least one part");
    let mut parent = &mut *doc;
    for p in &parts {
        parent = match parent {
            Value::Object(m) => m.get_mut(p).ok_or_else(|| format!("no /{p} in the spec"))?,
            Value::Array(a) => {
                let i: usize = p.parse().map_err(|_| format!("'{p}' is not an index"))?;
                let len = a.len();
                a.get_mut(i).ok_or_else(|| format!("index {i} is out of range (length {len})"))?
            }
            _ => return Err(format!("/{p}: can't go into a plain value")),
        };
    }
    match (kind, parent) {
        ("add", Value::Object(m)) => {
            m.insert(last, value()?);
        }
        ("replace", Value::Object(m)) => {
            let slot = m.get_mut(&last).ok_or_else(|| format!("nothing at '{last}' to replace (use add)"))?;
            *slot = value()?;
        }
        ("remove", Value::Object(m)) => {
            m.remove(&last).ok_or_else(|| format!("nothing at '{last}' to remove"))?;
        }
        ("add", Value::Array(a)) => {
            let v = value()?;
            if last == "-" {
                a.push(v);
            } else {
                let i: usize = last.parse().map_err(|_| format!("'{last}' is not an index or -"))?;
                if i > a.len() {
                    return Err(format!("index {i} is past the end (length {}; - appends)", a.len()));
                }
                a.insert(i, v);
            }
        }
        ("replace" | "remove", Value::Array(a)) => {
            let i: usize = last.parse().map_err(|_| format!("'{last}' is not an index"))?;
            if i >= a.len() {
                return Err(format!("index {i} is out of range (length {})", a.len()));
            }
            if kind == "replace" {
                a[i] = value()?;
            } else {
                a.remove(i);
            }
        }
        ("add" | "replace" | "remove", _) => return Err("its parent is a plain value".into()),
        (other, _) => return Err(format!("unknown op '{other}' (use add, replace or remove)")),
    }
    Ok(())
}

/// What tending may not change, so the progression the user is working through stays fair:
/// - the goals already reached and the next one (the one being worked toward);
/// - the cost, cost growth and unlock of existing controls; unlocked controls stay;
/// - vars (their values would be lost) and kinds that have entities.
///
/// Returns every problem found.
pub fn continuity(old: &WorldSpec, new: &WorldSpec, state: &State) -> Vec<String> {
    let mut errors = Vec::new();
    let reached = state.goals as usize;
    for (i, g) in old.goals.iter().enumerate().take(reached + 1) {
        let what = if i < reached { "already reached" } else { "the one being worked toward" };
        match new.goals.get(i) {
            Some(n) if n == g => {}
            Some(_) => errors.push(format!("goal {} (\"{}\") is {what}: leave it as it is (later goals may change)", i + 1, g.title)),
            None => errors.push(format!("goal {} (\"{}\") is {what}: it can't be removed", i + 1, g.title)),
        }
    }
    for c in &old.controls {
        match new.controls.iter().find(|n| n.key == c.key) {
            Some(n) => {
                if n.cost != c.cost || n.cost_growth != c.cost_growth || n.after_goal != c.after_goal {
                    errors.push(format!(
                        "control '{}' ({}): its cost, cost_growth and after_goal stay as they are (add a new control instead)",
                        c.key, c.label
                    ));
                }
            }
            None if c.after_goal <= state.goals => {
                errors.push(format!("control '{}' ({}) is unlocked: it can't be removed", c.key, c.label))
            }
            None => {}
        }
    }
    for v in old.vars.keys() {
        if !new.vars.contains_key(v) {
            errors.push(format!("var '{v}' can't be removed: its value would be lost"));
        }
    }
    for k in old.kinds.keys() {
        if !new.kinds.contains_key(k) && state.count(k) > 0 {
            errors.push(format!("kind '{k}' can't be removed: {} of them are in the world", state.count(k)));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_patch_add_replace_remove() {
        let mut doc = json!({"name": "Tank", "rules": [1, 2], "vars": {"pearls": 0}});
        apply(
            &mut doc,
            &[
                json!({"op": "add", "path": "/vars/shells", "value": 0}),
                json!({"op": "add", "path": "/rules/-", "value": 3}),
                json!({"op": "add", "path": "/rules/0", "value": 0}),
                json!({"op": "replace", "path": "/name", "value": "Reef"}),
                json!({"op": "remove", "path": "/rules/1"}),
            ],
        )
        .unwrap();
        assert_eq!(doc, json!({"name": "Reef", "rules": [0, 2, 3], "vars": {"pearls": 0, "shells": 0}}));
        let err = |op: Value| apply(&mut doc.clone(), &[op]).unwrap_err();
        assert!(err(json!({"op": "replace", "path": "/nope", "value": 1})).contains("use add"));
        assert!(err(json!({"op": "remove", "path": "/rules/9"})).contains("out of range"));
        assert!(err(json!({"op": "move", "path": "/name"})).contains("unknown op 'move'"));
        assert!(err(json!({"op": "add", "path": "", "value": {}})).contains("starts with /"));
        assert!(err(json!({"op": "add", "path": "/rules/1"})).starts_with("change 1 (add /rules/1)"));
    }

    #[test]
    fn listing_gives_every_part_its_path() {
        let l = listing(&crate::seeds::aquarium());
        assert!(l.contains("/name \"Aquarium\""));
        assert!(l.contains("/sprites/fish {"));
        assert!(l.lines().any(|line| line.starts_with("/goals/0 {") && line.contains("Hatch a school")));
        assert!(l.contains("/hud []"));
        // A path from the listing works in a change.
        let mut doc = serde_json::to_value(crate::seeds::aquarium()).unwrap();
        apply(&mut doc, &[json!({"op": "replace", "path": "/sprites/fish/color", "value": "red"})]).unwrap();
        assert_eq!(doc["sprites"]["fish"]["color"], "red");
    }

    #[test]
    fn tending_keeps_the_progression() {
        let old = crate::seeds::aquarium();
        let mut state = State::genesis(&old, 0, 1);
        state.goals = 1;
        let mut new = old.clone();
        assert!(continuity(&old, &new, &state).is_empty());
        // Later goals may change; reached ones and the next one may not.
        new.goals[3].title = "A very full tank".into();
        assert!(continuity(&old, &new, &state).is_empty());
        new.goals[1].when = vec!["count(weed) >= 7".into()];
        new.goals.remove(0);
        new.controls.iter_mut().find(|c| c.key == "p").unwrap().cost.insert("pearls".into(), 5);
        new.controls.retain(|c| c.key != "f");
        new.vars.remove("food");
        new.kinds.remove("fish");
        let errors = continuity(&old, &new, &state).join("\n");
        for e in ["goal 1 (\"Hatch a school\") is already reached", "goal 2 (\"A garden of weeds\") is the one being worked toward", "control 'p'", "control 'f' (feed) is unlocked", "var 'food'", "kind 'fish' can't be removed: 3"] {
            assert!(errors.contains(e), "missing {e:?} in\n{errors}");
        }
    }
}
