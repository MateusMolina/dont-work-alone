//! Seed themes (prompts for the keeper, not content) and a built-in offline world.

use crate::spec::WorldSpec;
use serde_json::json;

pub struct Seed {
    pub name: &'static str,
    pub prompt: &'static str,
}

pub const SEEDS: &[Seed] = &[
    Seed { name: "aquarium", prompt: "A calm aquarium: fish, plants, bubbles, things on the sandy floor." },
    Seed { name: "garden", prompt: "A small garden that grows: seeds, sprouts, flowers, insects, weather." },
    Seed { name: "night-sky", prompt: "A night sky over a quiet landscape: stars, constellations, comets, fireflies." },
    Seed { name: "ant-farm", prompt: "An ant farm cross-section: tunnels, ants carrying things, a queen, food." },
    Seed { name: "space-station", prompt: "A small space station: modules, drifting debris, ships docking, planets." },
];

/// The prompt for a seed name, or the text itself when it describes a custom theme.
pub fn prompt_for(theme: &str) -> String {
    SEEDS
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(theme.trim()))
        .map(|s| s.prompt.to_string())
        .unwrap_or_else(|| theme.trim().to_string())
}

/// A hand-made aquarium, so the game works without an agent (and as a format example).
pub fn aquarium() -> WorldSpec {
    let v = json!({
        "name": "Aquarium",
        "description": "A quiet tank that fills up as you focus.",
        "width": 32,
        "height": 10,
        "background_color": "blue",
        "backgrounds": [
            { "name": "sand", "weight": 3, "repeat": true, "left": "sand", "right": "sand", "rows": [
                "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
                "", "", "", "", "", "", "", "",
                "__/\\___,,____/\\__,,,___/\\_______"
            ]},
            { "name": "rock", "weight": 2, "repeat": true, "left": "sand", "right": "sand", "rows": [
                "~~~~~~~~~~~~~~~~",
                "", "", "", "", "", "", "",
                "      /\\        ",
                "__,__/  \\___,,__"
            ]},
            { "name": "wreck", "weight": 4, "left": "sand", "right": "sand", "when": ["goals >= 3"], "rows": [
                "~~~~~~~~~~~~~~~~~~~~~~~~",
                "", "", "", "",
                "         |\\             ",
                "         | \\            ",
                "     ____|__\\____       ",
                "     \\ o  o  o  /       ",
                "_____,\\__________/,_____"
            ]}
        ],
        "sprites": {
            "fish": { "frames": [["><>"]], "frames_left": [["<><"]], "fps": 1, "color": "yellow" },
            "big-fish": {
                "frames": [["><(((o>"], ["><(((O>"]],
                "frames_left": [["<o)))><"], ["<O)))><"]],
                "fps": 1,
                "color": "magenta"
            },
            "bubble": { "frames": [["."], ["o"], ["O"]], "fps": 1.5, "color": "cyan" },
            "weed": { "frames": [[")", "(", ")"], ["(", ")", "("]], "fps": 0.5, "color": "green" },
            "crab": { "frames": [["(\\/)o.o(\\/)"], ["(\\/)-.-(\\/)"]], "fps": 0.5, "color": "red" },
            "egg": { "frames": [["o"]], "fps": 1, "color": "white" }
        },
        "kinds": {
            "fish": { "sprite": "fish", "motion": { "type": "bounce", "vx": 1.2, "vy": 0.3 }, "z": 1, "max": 12 },
            "big-fish": { "sprite": "big-fish", "motion": { "type": "wander", "speed": 0.6 }, "z": 2, "max": 3 },
            "bubble": { "sprite": "bubble", "motion": { "type": "drift", "vx": 0.0, "vy": -1.5 }, "z": 3, "ttl_secs": 12 },
            "weed": { "sprite": "weed", "z": -1, "max": 8 },
            "crab": { "sprite": "crab", "motion": { "type": "bounce", "vx": 0.4, "vy": 0.0 }, "max": 2 },
            "egg": { "sprite": "egg", "motion": { "type": "bob", "amp": 0.5, "period": 4 }, "max": 6 }
        },
        "vars": { "pearls": 0, "food": 2 },
        "start": [
            { "kind": "fish", "count": 3 },
            { "kind": "weed", "at": [3, 6] },
            { "kind": "weed", "at": [14, 6] },
            { "kind": "weed", "at": [27, 6] },
            { "kind": "bubble", "count": 2 }
        ],
        "rules": [
            { "on": { "type": "fu_completed" }, "then": [
                { "type": "add", "var": "pearls", "amount": 1 },
                { "type": "spawn", "kind": "bubble", "count": 3 },
                { "type": "say", "text": "+1 pearl. The water shimmers." }
            ]},
            { "on": { "type": "fu_completed" }, "when": ["count(fish) < 10"], "chance": 0.5, "then": [
                { "type": "spawn", "kind": "egg" }
            ]},
            { "on": { "type": "session_finished" }, "then": [
                { "type": "morph", "from": "egg", "to": "fish", "count": 3 },
                { "type": "add", "var": "food", "amount": 1 }
            ]},
            { "on": { "type": "focus_minutes", "every": 180 }, "then": [
                { "type": "spawn", "kind": "big-fish" },
                { "type": "say", "text": "Something larger glides in." }
            ]},
            { "on": { "type": "focus_minutes", "every": 600 }, "then": [
                { "type": "spawn", "kind": "crab", "at": [10, 8] }
            ]}
        ],
        "controls": [
            { "key": "f", "label": "feed", "cost": { "food": 1 }, "cooldown_secs": 60, "then": [
                { "type": "spawn", "kind": "bubble", "count": 3 },
                { "type": "say", "text": "The fish dart for the food." }
            ]},
            { "key": "p", "label": "plant weed", "cost": { "pearls": 2 }, "cost_growth": 1.3, "then": [
                { "type": "spawn", "kind": "weed" }
            ]},
            { "key": "b", "label": "bubbles", "cooldown_secs": 30, "then": [
                { "type": "spawn", "kind": "bubble", "count": 4 }
            ]},
            { "key": "c", "label": "call a big fish", "cost": { "pearls": 8 }, "cost_growth": 1.5, "after_goal": 2, "then": [
                { "type": "spawn", "kind": "big-fish" },
                { "type": "say", "text": "A big fish answers the call." }
            ]}
        ],
        "goals": [
            { "title": "Hatch a school", "when": ["count(fish) >= 5"], "then": [
                { "type": "add", "var": "food", "amount": 2 }
            ]},
            { "title": "A garden of weeds", "when": ["count(weed) >= 6"] },
            { "title": "Ten hours of focus", "when": ["focus >= 600"], "then": [
                { "type": "say", "text": "Goal 3: an old wreck settles on the sand." }
            ]},
            { "title": "A full tank", "when": ["count(fish) >= 10", "count(big-fish) >= 2"] },
            { "title": "Thirty pearls saved", "when": ["pearls >= 30"], "then": [
                { "type": "spawn", "kind": "crab", "at": [10, 8] }
            ]},
            { "title": "Fifty hours of focus", "when": ["focus >= 3000"] },
            { "title": "A hundred hours of focus", "when": ["focus >= 6000"] }
        ],
        "indicators": [
            { "label": "pearls", "value": "{pearls}", "priority": 1 },
            { "label": "food", "value": "{food}", "priority": 2 },
            { "label": "fish", "value": "{count:fish}", "priority": 3 }
        ]
    });
    WorldSpec::from_json(&v).expect("the built-in aquarium is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_is_valid_and_prompts_resolve() {
        let a = aquarium();
        assert_eq!((a.width, a.height), (32, 10));
        for t in &a.backgrounds {
            assert!(t.rows.iter().all(|r| r.is_empty() || r.chars().count() == t.width()), "tile '{}' rows are as wide as the tile", t.name);
            assert_eq!(t.rows[0], "~".repeat(t.width()), "the surface runs across tiles");
        }
        assert!(prompt_for("Garden").contains("garden"));
        assert_eq!(prompt_for("a tiny volcano island"), "a tiny volcano island");
    }
}
