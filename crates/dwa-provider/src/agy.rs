//! agy. It runs its hooks alike whether the person opened it or a program did, so only how it was
//! started tells the two apart; and it has none for its end, nor for a permission it waits for.

use crate::ask::{ask, left, percent, Answer, Window, WAITS};
use crate::connect::{self, home, write, Connection, Now, NAME};
use crate::{text, Call, Doing, Event, Left, Provider, Step, Stream, Task, Tells, Told, Verdict};
use anyhow::{Context, Result};
use serde::de::{MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const PROGRAM: &str = "agy";
const CLAUDE_POOL: &str = "agy-claude";
const GEMINI_POOL: &str = "agy-gemini";
const POOLS: [&str; 2] = [CLAUDE_POOL, GEMINI_POOL];
/// The command that makes the title of its terminal, which stays as it is while that prints
/// nothing: only it is told that agy waits for a permission.
const TITLE: &str = "title";
const EVENTS: [&str; 3] = ["SessionStart", "PreInvocation", "Stop"];
const TITLE_KEPT: &str = "settings.json already has a title command, so dwa will not show when agy waits for a permission";

pub struct Agy;

impl Provider for Agy {
    fn name(&self) -> &'static str {
        PROGRAM
    }

    fn arguments<'a>(&self, task: &Task<'a>) -> Vec<&'a str> {
        let mut args = vec![
            "--print=",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            task.model,
            "--mode",
            "auto",
            "--add-dir",
            task.also,
        ];
        args.extend(task.conversation.iter().flat_map(|c| ["--conversation", c]));
        args
    }

    fn message(&self, text: &str) -> String {
        json!({"event": "user", "message": {"content": text}}).to_string()
    }

    fn tells(&self) -> Tells {
        Tells::AfterTurn
    }

    fn stream(&self, line: &str) -> Vec<Stream> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let denied = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        let result = |r: &Value| {
            let mut told = Told::of(r, ["response", "conversation_id", "denied_actions"], denied);
            if r["status"].as_str().is_some_and(|s| s != "SUCCESS") {
                told.end.failed = true;
            }
            Stream::Result(told)
        };
        match v["event"].as_str() {
            Some("result") if v["result"].is_object() => vec![result(&v["result"])],
            Some("step_update") => {
                let mut out = Vec::new();
                if let Some(c) = text(&v, "conversation_id") {
                    out.push(Stream::Conversation(c.into()));
                }
                if let Some(tool) = step_tool(&v) {
                    out.push(Stream::Tool(tool));
                }
                out
            }
            Some(_) => text(&v, "conversation_id").map(|c| Stream::Conversation(c.into())).into_iter().collect(),
            None if v["response"].is_string() || v["status"].is_string() => vec![result(&v)],
            None => Vec::new(),
        }
    }

    fn offers(&self) -> Option<Vec<String>> {
        let Answer::Said(out) = ask(PROGRAM, &["models"], WAITS) else { return None };
        Some(out.lines().filter_map(|l| l.split_once('\t')).map(|(m, _)| m.trim().to_string()).filter(|m| !m.is_empty() && !m.contains(' ')).collect())
    }

    fn family<'a>(&self, model: &'a str) -> &'a str {
        ["-low", "-medium", "-high", "-xhigh"].iter().find_map(|e| model.strip_suffix(e)).unwrap_or(model)
    }

    fn pools(&self) -> &'static [&'static str] {
        &POOLS
    }

    fn left(&self) -> Vec<(&'static str, Left)> {
        let windows = match ask(PROGRAM, &["usage", "--json"], WAITS) {
            Answer::Absent => return POOLS.map(|p| (p, Left::Absent)).to_vec(),
            Answer::Said(said) => serde_json::from_str(&said).map_or(Vec::new(), |v| windows(&v)),
            Answer::Nothing => Vec::new(),
        };
        POOLS.map(|p| (p, left(&windows, p))).to_vec()
    }

    fn event(&self, event: &str, input: &Value) -> Option<Event> {
        let idle = input["fullyIdle"] == true;
        let step = match event {
            "PreToolUse" => return Some(Event::Tool),
            TITLE => {
                let id = text(input, "conversation_id")?.into();
                return Some(Event::Permission { id, pending: input["tool_confirmation_pending"] == true, idle: input["agent_state"].as_str() == Some("idle") });
            }
            "SessionStart" => Step::Opened,
            "PreInvocation" => Step::Began,
            "Stop" if idle => Step::Stopped,
            "Stop" => Step::GoesOn,
            _ => return None,
        };
        let id = text(input, "conversationId")?;
        if let Some(root) = text(input, "rootConversationId").filter(|root| *root != id) {
            return (step != Step::GoesOn).then(|| Event::Subagent { by: root.into(), id: id.into(), kind: None, ended: step == Step::Stopped });
        }
        let alone = matches!(step, Step::Opened | Step::Stopped);
        Some(Event::Agent(Doing { id: id.into(), step, cwd: text(input, "cwd").map(str::to_string), cleared: false, alone }))
    }

    fn call<'a>(&self, input: &'a Value) -> Option<Call<'a>> {
        let (call, given) = (&input["toolCall"], &input["toolCall"]["args"]);
        match call["name"].as_str()? {
            "invoke_subagent" => Some(Call::Subagents { many: given["Subagents"].as_array().map_or(1, Vec::len), kind: None, given }),
            "run_command" => Some(Call::Shell(given["CommandLine"].as_str()?)),
            _ => None,
        }
    }

    /// `force_ask` asks also where the person said always to allow such a call.
    fn answer(&self, verdict: &Verdict) -> String {
        let (decision, reason) = match verdict {
            Verdict::Refuse(why) => ("deny", why),
            Verdict::Ask(why) => ("force_ask", why),
        };
        json!({"decision": decision, "reason": reason}).to_string()
    }

    /// It reads an object from each hook but that of its title.
    fn nothing(&self, event: &str) -> Option<&'static str> {
        (event != TITLE).then_some("{}")
    }

    fn ends_unsaid(&self) -> bool {
        true
    }

    fn by_person(&self, args: Option<&[String]>) -> bool {
        !args.is_some_and(|a| self.headless(a))
    }

    fn connection(&self, program: &str) -> Result<Connection> {
        let Some(dir) = config_dir() else { return Ok(Connection::new(Now::Absent, Vec::new())) };
        let hooks_file = dir.join("hooks.json");
        let (hooks_held, hooks_entry) = (Entries::read(&hooks_file)?, hooks_entry(program));
        let hooks_now = entry_now(hooks_held.ours(NAME), &hooks_entry);

        let settings_file = settings_file().context("no home folder")?;
        let settings_held = Entries::read(&settings_file)?;
        let title_entry = title_entry(program);
        let other_title = settings_held.ours(TITLE).is_some_and(|v| !runs_dwa_hook(v));
        if other_title {
            return Ok(Connection {
                now: hooks_now,
                files: vec![(hooks_file, hooks_held.text(NAME, Some(&hooks_entry))?)],
                note: Some(TITLE_KEPT),
            });
        }
        let title_now = entry_now(settings_held.ours(TITLE), &title_entry);
        let now = match (&hooks_now, &title_now) {
            (Now::Same, Now::Same) => Now::Same,
            (Now::Missing, Now::Missing) => Now::Missing,
            _ => Now::Other,
        };
        let mut files = Vec::new();
        if hooks_now != Now::Same {
            files.push((hooks_file, hooks_held.text(NAME, Some(&hooks_entry))?));
        }
        if title_now != Now::Same {
            files.push((settings_file, settings_held.text(TITLE, Some(&title_entry))?));
        }
        Ok(Connection::new(now, files))
    }

    fn disconnect(&self) -> Result<Vec<PathBuf>> {
        let Some(hooks_file) = config_dir().map(|d| d.join("hooks.json")) else { return Ok(Vec::new()) };
        let hooks_held = Entries::read(&hooks_file)?;
        let settings_file = settings_file().context("no home folder")?;
        let settings_held = Entries::read(&settings_file)?;
        let mut from = Vec::new();
        if hooks_held.ours(NAME).is_some() {
            write(&hooks_file, hooks_held.text(NAME, None)?.as_bytes())?;
            from.push(hooks_file);
        }
        if settings_held.ours(TITLE).is_some_and(runs_dwa_hook) {
            write(&settings_file, settings_held.text(TITLE, None)?.as_bytes())?;
            from.push(settings_file);
        }
        Ok(from)
    }

    fn resume(&self) -> &'static str {
        "agy --conversation {id}"
    }
}

/// What tool a `step_update` event names, and what it is for if given.
fn step_tool(v: &Value) -> Option<String> {
    let step = ["step_update", "step", "data"].iter().map(|k| &v[*k]).find(|o| o.is_object()).unwrap_or(v);
    let name = text(step, "tool_name")?;
    let detail = ["description", "summary", "command", "CommandLine", "file_path", "Path", "AbsolutePath", "Query", "pattern"]
        .iter()
        .find_map(|k| text(step, k).or_else(|| text(&step["args"], k)).or_else(|| text(&step["tool_args"], k)).or_else(|| text(&step["input"], k)));
    Some(match detail {
        Some(what) => format!("{name}: {what}"),
        None => name.to_string(),
    })
}

/// From `agy usage --json`.
fn windows(usage: &Value) -> Vec<Window> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let of = |g: Value| {
        let pool = if g["name"].as_str()?.starts_with("Gemini") { GEMINI_POOL } else { CLAUDE_POOL };
        let one = |b: &Value| Some(Window { pool, used: percent(100.0 - b["remaining_fraction"].as_f64()? * 100.0) });
        Some(list(&g["buckets"]).iter().filter_map(one).collect::<Vec<_>>())
    };
    list(&usage["command"]["data"]["groups"]).into_iter().filter_map(of).flatten().collect()
}

/// A JSON object whose values are kept to the letter, in their order.
struct Entries(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Entries;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> std::result::Result<Entries, A::Error> {
                let mut out = Vec::new();
                while let Some(e) = m.next_entry()? {
                    out.push(e);
                }
                Ok(Entries(out))
            }
        }
        d.deserialize_map(V)
    }
}

impl Entries {
    fn read(file: &Path) -> Result<Entries> {
        let text = connect::read(file)?.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(Entries(Vec::new()));
        }
        serde_json::from_str(&text).with_context(|| format!("{} is not what agy reads, and stays as it is", file.display()))
    }

    fn ours(&self, key: &str) -> Option<&RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_ref())
    }

    /// The object with entry `key` as `with`, or without `key`.
    fn text(&self, key: &str, with: Option<&Value>) -> Result<String> {
        let mut lines = Vec::new();
        for (k, v) in self.0.iter().filter(|(k, _)| k != key) {
            lines.push(format!("  {}: {}", Value::from(k.as_str()), v.get()));
        }
        if let Some(v) = with {
            lines.push(format!("  {}: {}", Value::from(key), serde_json::to_string_pretty(v)?.replace('\n', "\n  ")));
        }
        Ok(if lines.is_empty() { "{}\n".into() } else { format!("{{\n{}\n}}\n", lines.join(",\n")) })
    }
}

/// `program` as a word of the shell agy hands a command to.
fn shell_word(program: &str) -> String {
    if program.chars().all(|c| c.is_ascii_alphanumeric() || "/:._-".contains(c)) {
        program.to_string()
    } else {
        format!("'{}'", program.replace('\'', r"'\''"))
    }
}

fn hooks_entry(program: &str) -> Value {
    let hook = |event: &str| json!([{"type": "command", "command": format!("{} hook --agent agy {event}", shell_word(program)), "timeout": 10}]);
    let mut entry: serde_json::Map<String, Value> = EVENTS.iter().map(|e| (e.to_string(), hook(e))).collect();
    entry.insert("PreToolUse".into(), json!([{"matcher": "run_command|invoke_subagent", "hooks": hook("PreToolUse")}]));
    Value::Object(entry)
}

fn title_entry(program: &str) -> Value {
    json!({
        "type": "command",
        "command": format!("{} hook --agent agy title", shell_word(program)),
        "enabled": true,
    })
}

fn runs_dwa_hook(raw: &RawValue) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw.get()) else { return false };
    let Some(cmd) = v["command"].as_str() else { return false };
    if crate::shell::runs_of(cmd, "dwa").iter().any(|args| args.first().is_some_and(|w| !w.open && w.text == "hook")) {
        return true;
    }
    let trimmed = cmd.trim_start();
    let first = trimmed.split_whitespace().next().unwrap_or("");
    let base = first.rsplit('/').next().unwrap_or("");
    base == "dwa" && trimmed[first.len()..].trim_start().starts_with("hook")
}

fn config_dir() -> Option<PathBuf> {
    home().map(|h| h.join(".gemini").join("config")).filter(|d| d.is_dir())
}

fn settings_file() -> Option<PathBuf> {
    home().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"))
}

fn entry_now(raw: Option<&RawValue>, expected: &Value) -> Now {
    match raw {
        None => Now::Missing,
        Some(v) if serde_json::from_str::<Value>(v.get()).is_ok_and(|v| v == *expected) => Now::Same,
        Some(_) => Now::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tighter_window_counts() {
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"remaining_fraction": 0.29}, {"remaining_fraction": 1}]},
            {"name": "Claude and GPT models", "buckets": []}]}}});
        let agy = windows(&usage);
        assert_eq!((left(&agy, CLAUDE_POOL), left(&agy, GEMINI_POOL)), (Left::Unknown, Left::Percent(29.0)));
    }

    #[test]
    fn what_others_wrote_stays_to_the_letter() {
        let was = r#"{"z": {"n": 1.50,   "a":[ ]}, "dwa": 1, "b": null}"#;
        let held: Entries = serde_json::from_str(was).unwrap();
        assert_eq!(held.text(NAME, None).unwrap(), "{\n  \"z\": {\"n\": 1.50,   \"a\":[ ]},\n  \"b\": null\n}\n");
        let with = held.text(NAME, Some(&hooks_entry("/x/dwa"))).unwrap();
        let again: Entries = serde_json::from_str(&with).unwrap();
        assert_eq!(again.text(NAME, Some(&hooks_entry("/x/dwa"))).unwrap(), with);
        assert!(serde_json::from_str::<Entries>("[]").is_err());
    }

    #[test]
    fn a_path_is_one_word() {
        assert_eq!(shell_word("/usr/bin/dwa"), "/usr/bin/dwa");
        assert_eq!(shell_word("/it's here/dwa"), r"'/it'\''s here/dwa'");
    }
}
