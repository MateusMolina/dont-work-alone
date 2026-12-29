//! The models file (`models.toml`): which runners make a tier, and which types need no route.

use crate::quota::{ask, Answer, POOLS, WAITS};
use crate::route::{self, Runner, AGENT, AGY};
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::path::Path;

pub const DEFAULT_MODELS: &str = include_str!("models.toml");

/// Which runners make a tier: the person's to edit, for models change every few months.
pub struct Models {
    /// Low to high.
    pub tiers: [Vec<Runner>; 3],
    pub unrouted: Vec<String>,
    pub free_types: Vec<String>,
}

/// Reads the models file at `file`, writing the default one first when there is none.
pub fn load(file: &Path) -> Result<Models> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::write(file, DEFAULT_MODELS).with_context(|| format!("writing {}", file.display()))?;
            DEFAULT_MODELS.to_string()
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    parse(&text).with_context(|| format!("in {}", file.display()))
}

pub fn parse(text: &str) -> Result<Models> {
    let t: toml::Table = text.parse()?;
    let texts = |key: &str| -> Result<Vec<String>> {
        let Some(v) = t.get(key) else { return Ok(Vec::new()) };
        let list = v.as_array().with_context(|| format!("`{key}` is not a list"))?;
        list.iter().map(|v| v.as_str().map(str::to_string).with_context(|| format!("`{key}` holds something that is no text"))).collect()
    };
    let runners = |tier: &str| -> Result<Vec<Runner>> {
        let list = t.get(tier).and_then(|v| v.as_array()).with_context(|| format!("the tier `{tier}` has no list of runners"))?;
        let one = |v: &toml::Value| {
            let get = |k: &str| v.get(k).and_then(|v| v.as_str()).map(str::to_string).with_context(|| format!("a runner of `{tier}` has no `{k}`"));
            // A models file from before `dwa run` has "agent" for claude.
            let program = Some(get("runner")?).filter(|p| p != "agent").unwrap_or_else(|| AGENT.into());
            let r = Runner { program, model: get("model")?, pool: get("pool")? };
            if ![AGENT, AGY].contains(&r.program.as_str()) {
                bail!("the runner of {} is \"{AGENT}\" or \"{AGY}\", not \"{}\"", r.model, r.program);
            }
            if !POOLS.contains(&r.pool.as_str()) {
                bail!("the pool of {} is one of {}, not \"{}\"", r.model, POOLS.join(", "), r.pool);
            }
            Ok(r)
        };
        list.iter().map(one).collect()
    };
    let [low, middle, high] = route::TIERS;
    Ok(Models { tiers: [runners(low)?, runners(middle)?, runners(high)?], unrouted: texts("unrouted")?, free_types: texts("free-types")? })
}

/// Whether a subagent of Claude Code of this type only stands in for a tool. A models file that
/// cannot be read lets none through that the one dwa comes with does not.
pub fn needs_no_route(file: Option<&Path>, kind: &str) -> bool {
    file.and_then(|f| load(f).ok())
        .or_else(|| parse(DEFAULT_MODELS).ok())
        .is_some_and(|m| m.free_types.iter().any(|t| t == kind))
}

/// A model without its reasoning effort, which `agy` offers each with.
fn family(model: &str) -> &str {
    ["-low", "-medium", "-high", "-xhigh"].iter().find_map(|e| model.strip_suffix(e)).unwrap_or(model)
}

/// In what the models file differs from what `agy` offers, so that the person can bring it up to
/// date; nothing when `agy` does not say.
pub fn outdated(m: &Models) -> Vec<String> {
    let Answer::Said(out) = ask(AGY, &["models"], WAITS) else { return Vec::new() };
    let offered: BTreeSet<&str> = out.lines().filter_map(|l| l.split_once('\t')).map(|(m, _)| family(m.trim())).filter(|m| !m.is_empty() && !m.contains(' ')).collect();
    if offered.is_empty() {
        return Vec::new();
    }
    let routed = m.tiers.iter().flatten().filter(|r| r.program == AGY).map(|r| r.model.as_str());
    let named: BTreeSet<&str> = routed.chain(m.unrouted.iter().map(String::as_str)).map(family).collect();
    let new = offered.difference(&named).map(|m| format!("agy offers {m}, which it does not name"));
    new.chain(named.difference(&offered).map(|m| format!("agy no longer offers {m}"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_dwa_comes_with() {
        let m = parse(DEFAULT_MODELS).unwrap();
        assert_eq!(m.tiers.each_ref().map(Vec::len), [2, 3, 3]);
        for (tier, runners) in route::TIERS.iter().zip(&m.tiers) {
            assert_eq!((runners[0].program.as_str(), runners[0].model.as_str()), (AGENT, *tier));
        }
        assert!(m.unrouted.len() == 5 && m.free_types.contains(&"web-fetch".to_string()));
        for bad in ["opus = 1", "haiku = []\nsonnet = []", &DEFAULT_MODELS.replace("\"agy\"", "\"x\""), &DEFAULT_MODELS.replace("agy-gemini", "x")] {
            assert!(parse(bad).is_err());
        }
    }
}
