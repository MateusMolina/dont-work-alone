//! Claude Code.

use crate::ask::{ask_with, left, percent, Answer, Window, WAITS};
use crate::connect::{home, read, Connection, Now, NAME};
use crate::{env, new_tokens, text, Call, Doing, Event, Left, Provider, Session, Step, Stream, Task, Tells, Told, Used, Verdict};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const PROGRAM: &str = "claude";
const POOL: &str = "claude";
const PLUGIN: &str = include_str!("../../../claude/.claude-plugin/plugin.json");
const HOOKS: &str = include_str!("../../../claude/hooks/hooks.json");

/// How it is asked for what is left, by what its SDK uses: no model runs, no session is kept, and
/// the person's hooks and servers stay out of it.
const USAGE_ARGS: [&str; 10] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--settings",
    "{\"disableAllHooks\":true}",
];
const USAGE_ASKED: &str = "{\"type\":\"control_request\",\"request_id\":\"dwa\",\"request\":{\"subtype\":\"get_usage\",\"skip_behaviors\":true}}\n";

pub struct Claude;

impl Provider for Claude {
    fn name(&self) -> &'static str {
        PROGRAM
    }

    fn arguments<'a>(&self, task: &Task<'a>) -> Vec<&'a str> {
        let mut args = vec![
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            task.model,
            "--permission-mode",
            "auto",
            "--add-dir",
            task.also,
        ];
        args.extend(task.conversation.iter().flat_map(|c| ["--resume", c]));
        // Not with `--resume`, which it takes only for a copy of the conversation.
        args.extend(task.new.iter().filter(|_| task.conversation.is_none()).flat_map(|c| ["--session-id", c]));
        args
    }

    fn message(&self, text: &str) -> String {
        json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
    }

    fn tells(&self) -> Tells {
        Tells::During
    }

    fn stream(&self, line: &str) -> Vec<Stream> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        match v {
            Value::Array(all) => all.iter().flat_map(stream_value).collect(),
            v => stream_value(&v),
        }
    }

    fn new_conversation(&self) -> Option<String> {
        Some(uuid())
    }

    /// `projects/<folder>/<id>.jsonl`, one of its undocumented files.
    fn spent(&self, conversation: &str, not: &HashSet<String>) -> Option<(Used, HashSet<String>)> {
        let name = format!("{conversation}.jsonl");
        let mut projects = std::fs::read_dir(folder()?.join("projects")).ok()?.flatten().map(|p| p.path().join(&name));
        used(&projects.find(|t| t.is_file())?, not).ok()
    }

    fn preferred(&self) -> bool {
        true
    }

    fn pools(&self) -> &'static [&'static str] {
        &[POOL]
    }

    fn left(&self) -> Vec<(&'static str, Left)> {
        let windows = match ask_with(PROGRAM, &USAGE_ARGS, Some(USAGE_ASKED), WAITS) {
            Answer::Said(said) => windows(&said),
            _ => Vec::new(),
        };
        vec![(POOL, left(&windows, POOL))]
    }

    fn event(&self, event: &str, input: &Value) -> Option<Event> {
        let step = match event {
            "PreToolUse" => return Some(Event::Tool),
            // It also runs agents for features of its own, without a type.
            "SubagentStart" | "SubagentStop" => {
                let (by, id, kind) = (text(input, "session_id")?, text(input, "agent_id")?, text(input, "agent_type")?);
                return Some(Event::Subagent { by: by.into(), id: id.into(), kind: Some(kind.into()), ended: event == "SubagentStop" });
            }
            "SessionStart" => Step::Opened,
            "UserPromptSubmit" => Step::Began,
            "PostToolUse" => Step::Used,
            "PermissionRequest" => Step::Asked,
            "Stop" => Step::Stopped,
            "SessionEnd" => Step::Closed,
            _ => return None,
        };
        Some(Event::Agent(Doing {
            id: text(input, "session_id")?.into(),
            step,
            cwd: text(input, "cwd").map(str::to_string),
            cleared: matches!((step, text(input, "source"), text(input, "reason")), (Step::Opened, Some("clear"), _) | (Step::Closed, _, Some("clear"))),
            alone: step == Step::Closed || step == Step::Stopped && none_left(input),
        }))
    }

    fn call<'a>(&self, input: &'a Value) -> Option<Call<'a>> {
        let given = &input["tool_input"];
        match input["tool_name"].as_str()? {
            "Agent" | "Task" => Some(Call::Subagents { many: 1, kind: Some(given["subagent_type"].as_str().unwrap_or_default().trim()), given }),
            "Bash" | "Monitor" => Some(Call::Shell(given["command"].as_str()?)),
            _ => None,
        }
    }

    /// Set to never ask, it may take a question for a yes.
    fn asks(&self, input: &Value) -> bool {
        !matches!(input["permission_mode"].as_str(), Some("bypassPermissions" | "dontAsk"))
    }

    /// This goes before what the person allowed for good.
    fn answer(&self, verdict: &Verdict) -> String {
        let (decision, reason) = match verdict {
            Verdict::Refuse(why) => ("deny", why),
            Verdict::Ask(why) => ("ask", why),
        };
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": decision, "permissionDecisionReason": reason}}).to_string()
    }

    fn used(&self, input: &Value) -> Option<Used> {
        // The transcript of a fork starts with that of its agent, which is not its own work.
        let main = text(input, "transcript_path").filter(|_| text(input, "agent_type") == Some("fork"));
        let not = main.and_then(|p| used(Path::new(p), &HashSet::new()).ok()).map(|(_, messages)| messages).unwrap_or_default();
        used(Path::new(text(input, "agent_transcript_path")?), &not).ok().map(|(used, _)| used)
    }

    fn by_person(&self, _args: Option<&[String]>) -> bool {
        std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_none_or(|v| v == "cli")
    }

    fn connection(&self, program: &str) -> Result<Connection> {
        let Some(dir) = folder().filter(|d| d.is_dir()) else { return Ok(Connection::new(Now::Absent, Vec::new())) };
        let files = plugin_files(&dir, program)?;
        let folder = dir.join("skills").join(NAME);
        let held: Vec<Option<String>> = files.iter().map(|(f, _)| read(f)).collect::<Result<_>>()?;
        let ours = |t: &String| serde_json::from_str::<Value>(t).is_ok_and(|v| v["name"] == NAME);
        let now = if let Some(remove) = old_plugin(&dir)? {
            Now::OldPlugin(remove)
        } else if held.iter().zip(&files).all(|(h, (_, t))| h.as_ref() == Some(t)) {
            Now::Same
        } else if held.iter().any(Option::is_some) {
            if !held[0].as_ref().is_none_or(ours) {
                bail!("{} is a plugin of another program", folder.display());
            }
            Now::Other
        } else if folder.exists() && std::fs::read_dir(&folder).is_ok_and(|mut d| d.next().is_some()) {
            bail!("{} holds something else", folder.display());
        } else {
            Now::Missing
        };
        Ok(Connection::new(now, files))
    }

    fn disconnect(&self) -> Result<Vec<PathBuf>> {
        let Some(dir) = folder() else { return Ok(Vec::new()) };
        let folder = dir.join("skills").join(NAME);
        let files = plugin_files(&dir, "")?;
        let plugin: Option<Value> = read(&files[0].0)?.and_then(|t| serde_json::from_str(&t).ok());
        if plugin.is_none_or(|p| p["name"] != NAME) {
            return Ok(Vec::new());
        }
        for (f, _) in &files {
            match std::fs::remove_file(f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("removing {}", f.display())),
                _ => {}
            }
            // Only when nothing else is in it.
            let _ = f.parent().map(std::fs::remove_dir);
        }
        let _ = std::fs::remove_dir(&folder);
        Ok(vec![folder])
    }

    fn talks(&self) -> &'static str {
        "claude"
    }

    fn resume(&self) -> &'static str {
        "claude --resume {id}"
    }

    fn own_session(&self) -> Option<String> {
        env("CLAUDE_CODE_SESSION_ID")
    }

    /// `sessions/<pid>.json`, one for each of its running programs. It does not document these files.
    fn sessions(&self) -> Vec<Session> {
        folder().map(|d| recorded(&d.join("sessions"))).unwrap_or_default()
    }

    fn shows_background(&self) -> Option<&'static str> {
        Some("claude agents")
    }
}

/// A random UUID (version 4).
fn uuid() -> String {
    let random = || std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), 0u8);
    let n = (u128::from(random()) << 64 | u128::from(random())) & !(0xf << 76) & !(0x3 << 62) | 0x4 << 76 | 0x2 << 62;
    let h = format!("{n:032x}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// Where its result has the answer, the conversation and what was denied.
const RESULT: [&str; 3] = ["result", "session_id", "permission_denials"];

fn stream_value(v: &Value) -> Vec<Stream> {
    match v["type"].as_str() {
        Some("result") => vec![Stream::Result(Told::of(v, RESULT, denied))],
        Some("system") => text(v, "session_id").map(|id| Stream::Conversation(id.into())).into_iter().collect(),
        Some("assistant") => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_use")
            .filter_map(tool_use)
            .map(Stream::Tool)
            .collect(),
        None if v["result"].is_string() || v["is_error"].is_boolean() => vec![Stream::Result(Told::of(v, RESULT, denied))],
        _ => Vec::new(),
    }
}

fn tool_use(block: &Value) -> Option<String> {
    let name = text(block, "name")?;
    let input = &block["input"];
    let what = ["command", "file_path", "path", "pattern", "query", "url", "description"].iter().find_map(|k| text(input, k));
    Some(match what {
        Some(what) => format!("{name}: {what}"),
        None => name.to_string(),
    })
}

/// What was denied: the tool, and what it was for.
fn denied(v: &Value) -> String {
    let input = &v["tool_input"];
    let what = ["command", "file_path", "url"].iter().find_map(|k| input[k].as_str()).map(str::to_string);
    v["tool_name"].as_str().map_or_else(|| v.to_string(), |tool| format!("{tool}: {}", what.unwrap_or_else(|| input.to_string())))
}

/// From what it answers to `USAGE_ASKED`.
fn windows(said: &str) -> Vec<Window> {
    let mut lines = said.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let Some(answer) = lines.find(|v| v["type"] == "control_response") else { return Vec::new() };
    let limits = &answer["response"]["response"]["rate_limits"];
    let one = |name: &str| {
        let w = &limits[name];
        let used = w["utilization_precise"].as_f64().or(w["utilization"].as_f64())?;
        Some(Window { pool: POOL, used: percent(used) })
    };
    ["five_hour", "seven_day"].into_iter().filter_map(one).collect()
}

/// Whether it runs no subagent any more at the end of an answer; it says what runs.
fn none_left(input: &Value) -> bool {
    input["background_tasks"].as_array().is_some_and(|all| !all.iter().any(|t| matches!(t["type"].as_str(), Some("subagent" | "teammate" | "workflow"))))
}

/// Sums a transcript, the messages `not` left out, and says which it has. A message takes several
/// lines, each with its usage so far: the last counts.
fn used(transcript: &Path, not: &HashSet<String>) -> Result<(Used, HashSet<String>)> {
    let file = std::fs::File::open(transcript).with_context(|| format!("reading {}", transcript.display()))?;
    let mut by: HashMap<String, i64> = HashMap::new();
    let mut model = None;
    for line in BufReader::new(file).split(b'\n') {
        let line = line?;
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        let m = &v["message"];
        let (Some("assistant"), Some(id)) = (v["type"].as_str(), m["id"].as_str()) else { continue };
        if !m["usage"].is_object() || not.contains(id) {
            continue;
        }
        by.insert(id.to_string(), new_tokens(&m["usage"]).unwrap_or_default());
        // Its own messages, such as of an error, name a model in brackets.
        if let Some(name) = m["model"].as_str().filter(|m| !m.starts_with('<')) {
            model = Some(name.to_string());
        }
    }
    Ok((Used { tokens: by.values().sum(), model }, by.into_keys().collect()))
}

fn recorded(dir: &Path) -> Vec<Session> {
    let Ok(files) = std::fs::read_dir(dir) else { return Vec::new() };
    let json = files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "json"));
    json.filter_map(|p| session(&serde_json::from_slice(&std::fs::read(p).ok()?).ok()?)).collect()
}

fn session(v: &Value) -> Option<Session> {
    Some(Session {
        id: v["sessionId"].as_str()?.into(),
        pid: v["pid"].as_u64().and_then(|p| p.try_into().ok()),
        started: v["startedAt"].as_u64(),
        background: v["kind"] == "bg",
        job: v["jobId"].as_str().map(str::to_string),
        parked: v["parkedJobId"].as_str().map(str::to_string),
    })
}

fn folder() -> Option<PathBuf> {
    env("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(home()?.join(".claude")))
}

/// The hooks of the plugin in `claude/`, run by `program` and by no shell.
fn plugin_files(dir: &Path, program: &str) -> Result<Vec<(PathBuf, String)>> {
    let mut plugin: Value = serde_json::from_str(PLUGIN)?;
    plugin["version"] = env!("CARGO_PKG_VERSION").into();
    let mut hooks: Value = serde_json::from_str(HOOKS)?;
    for (event, groups) in hooks["hooks"].as_object_mut().context("no hooks")? {
        for hook in groups.as_array_mut().into_iter().flatten().flat_map(|g| g["hooks"].as_array_mut()).flatten() {
            hook["command"] = program.into();
            hook["args"] = json!(["hook", event]);
        }
    }
    let dir = dir.join("skills").join(NAME);
    let text = |v: &Value| Ok::<_, serde_json::Error>(serde_json::to_string_pretty(v)? + "\n");
    Ok(vec![(dir.join(".claude-plugin").join("plugin.json"), text(&plugin)?), (dir.join("hooks").join("hooks.json"), text(&hooks)?)])
}

/// The command that removes the plugin `dwa` of a marketplace, when it is installed
fn old_plugin(dir: &Path) -> Result<Option<String>> {
    let file = dir.join("plugins").join("installed_plugins.json");
    let Some(text) = read(&file)?.filter(|t| !t.trim().is_empty()) else { return Ok(None) };
    let v: Value = serde_json::from_str(&text).with_context(|| format!("reading {}", file.display()))?;
    let found = v["plugins"].as_object().into_iter().flatten().find(|(name, _)| name.starts_with("dwa@"));
    Ok(found.map(|(name, at)| {
        let scope = at[0]["scope"].as_str().filter(|s| *s != "user").map(|s| format!(" --scope {s}")).unwrap_or_default();
        format!("claude plugin uninstall {name}{scope}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::continued;

    #[test]
    fn a_new_conversation_has_a_uuid_of_its_own() {
        let id = uuid();
        assert_eq!(id.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(id.as_bytes()[14] == b'4' && b"89ab".contains(&id.as_bytes()[19]), "{id}");
        assert_ne!(id, uuid());
    }

    #[test]
    fn the_tighter_window_counts() {
        let claude = |limits: Value| {
            let said = json!({"type": "control_response", "response": {"subtype": "success", "response": {"rate_limits": limits}}});
            left(&windows(&format!("{{\"type\":\"system\"}}\nnot json\n{said}\n")), POOL)
        };
        assert_eq!(claude(json!({"five_hour": {"utilization": 71, "utilization_precise": 70.6}, "seven_day": {"utilization": 38.5}})), Left::Percent(29.4));
        assert_eq!(claude(json!({"five_hour": null, "seven_day": {"utilization": 100}})), Left::Percent(0.0));
        assert_eq!(claude(Value::Null), Left::Unknown);
        let refused = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"error\":\"Unsupported\"}}";
        assert_eq!(windows(refused), Vec::new());
    }

    #[test]
    fn nothing_is_left_when_it_says_so() {
        assert!(none_left(&json!({"background_tasks": [{"type": "shell"}]})));
        assert!(!none_left(&json!({"background_tasks": [{"type": "subagent"}]})));
        assert!(!none_left(&json!({})), "an older one does not say");
    }

    #[test]
    fn a_transcript_counts_each_message_once() {
        let file = std::env::temp_dir().join(format!("dwa-transcript-{}.jsonl", std::process::id()));
        let line = |id: &str, model: &str, out: i64| {
            json!({"type": "assistant", "message": {"id": id, "model": model, "usage":
                {"input_tokens": 2, "output_tokens": out, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 9000}}})
            .to_string()
        };
        let text = [line("a", "m1", 1), "{\"type\":\"user\"}".into(), line("a", "m1", 10), line("b", "m2", 5), line("c", "<synthetic>", 0), "not json".into()];
        std::fs::write(&file, text.join("\n")).unwrap();
        let u = used(&file, &HashSet::new()).unwrap().0;
        assert_eq!((u.tokens, u.model.as_deref()), (112 + 107 + 102, Some("m2")));
        assert_eq!(used(&file, &HashSet::from(["a".to_string()])).unwrap().0.tokens, 107 + 102);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn finds_the_processes_recorded_for_a_conversation() {
        let dir = std::env::temp_dir().join(format!("dwa-running-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [
            ("12.json", r#"{"pid":12,"sessionId":"a"}"#),
            ("7.json", r#"{"pid":7,"sessionId":"a","kind":"bg"}"#),
            ("8.json", r#"{"pid":8,"sessionId":"b"}"#),
            ("9.json", "not json"),
            ("7.x.key", r#"{"pid":1,"sessionId":"a"}"#),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let mut found: Vec<_> = recorded(&dir).into_iter().filter(|s| s.id == "a").map(|s| (s.pid, s.background)).collect();
        found.sort_unstable();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [(Some(7), true), (Some(12), false)]);
        assert!(recorded(&dir).is_empty(), "no folder");
    }

    #[test]
    fn rule_focus_a_pane_keeps_its_own_conversation_and_takes_no_other() {
        let of = |all: &[Value]| all.iter().filter_map(session).collect::<Vec<_>>();
        let went_on = json!({"sessionId": "b-1", "jobId": "b", "kind": "bg", "unwatched": true});
        let all = of(&[
            json!({"sessionId": "a", "kind": "interactive", "parkedJobId": "b"}),
            went_on.clone(),
            json!({"sessionId": "c-1", "jobId": "c", "kind": "bg", "cwd": "/x"}),
            json!({"sessionId": "d", "kind": "interactive"}),
        ]);
        assert_eq!(continued(&all, "a").as_deref(), Some("b-1"));
        assert_eq!(continued(&all, "d"), None);
        // It crashed, and was resumed since.
        let resumed = of(&[json!({"sessionId": "a", "startedAt": 2}), json!({"sessionId": "a", "startedAt": 1, "parkedJobId": "b"}), went_on]);
        assert_eq!(continued(&resumed, "a"), None);
    }

    #[test]
    fn the_hooks_of_claude_run_without_a_shell() {
        let files = plugin_files(Path::new("/c"), "/x y/dwa").unwrap();
        assert!(files[0].0.ends_with("skills/dwa/.claude-plugin/plugin.json"));
        let hooks: Value = serde_json::from_str(&files[1].1).unwrap();
        for event in ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Stop", "SubagentStop", "SessionEnd"] {
            let hook = &hooks["hooks"][event][0]["hooks"][0];
            assert_eq!((&hook["command"], &hook["args"]), (&json!("/x y/dwa"), &json!(["hook", event])));
        }
        assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], "Agent|Task|Bash|Monitor");
    }
}
