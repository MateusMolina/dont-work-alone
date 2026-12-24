//! The program as agents, tmux and a shell run it: what its hooks do, who a task is given to,
//! what `dwa setup` and `dwa update` write, and two machines that sync.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DWA: &str = env!("CARGO_BIN_EXE_dwa");

/// A machine of its own below a folder that goes away with it.
struct Machine {
    root: PathBuf,
    /// The present.
    now: String,
    env: Vec<(String, String)>,
}

struct Said {
    ok: bool,
    out: String,
    err: String,
}

impl Said {
    #[track_caller]
    fn has(self, what: &[&str]) -> Said {
        for w in what {
            assert!(self.out.contains(w) || self.err.contains(w), "no '{w}' in:\n{}{}", self.out, self.err);
        }
        self
    }
    #[track_caller]
    fn lacks(self, what: &[&str]) -> Said {
        for w in what {
            assert!(!self.out.contains(w), "'{w}' in:\n{}", self.out);
        }
        self
    }
    #[track_caller]
    fn fails(self) -> Said {
        assert!(!self.ok, "it did not fail:\n{}", self.out);
        self
    }
    #[track_caller]
    fn silent(self) {
        assert!(self.ok && self.out.is_empty() && self.err.is_empty(), "it said:\n{}{}", self.out, self.err);
    }
    /// The run id that `dwa route` gave.
    #[track_caller]
    fn run(&self) -> String {
        let line = self.out.lines().find_map(|l| l.strip_prefix("run ")).unwrap_or_else(|| panic!("no run in:\n{}{}", self.out, self.err));
        line.split(':').next().unwrap().to_string()
    }
}

impl Machine {
    fn new(name: &str) -> Machine {
        let root = std::env::temp_dir().join(format!("dwa-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("person")).unwrap();
        std::fs::create_dir_all(root.join("_")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let m = Machine { root, now: "2026-12-03T09:00:00Z".into(), env: Vec::new() };
        // No test asks the person's own agy.
        m.script("agy", "exit 1");
        // Nor their tmux.
        m.script("tmux", "exit 1");
        m
    }

    fn file(&self, path: &str, text: &str) -> PathBuf {
        let p = self.root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }

    /// A program on the PATH, where there are scripts.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let p = self.file(&format!("bin/{name}"), &format!("#!/bin/sh\n{body}\n"));
        #[cfg(unix)]
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        p
    }

    fn exec(&self, program: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Said {
        let mut path = vec![self.root.join("bin")];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let mut c = Command::new(program);
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy();
            if ["DWA_", "CLAUDE", "TMUX", "XDG_"].iter().any(|p| k.starts_with(p)) {
                c.env_remove(&*k);
            }
        }
        c.args(args)
            .current_dir(self.root.join("_"))
            .env("DWA_HOME", self.root.join("home"))
            .env("DWA", DWA)
            .env("DWA_NOW", &self.now)
            .env("HOME", self.root.join("person"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        // One that reads nothing may have ended before.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let o = child.wait_with_output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace("\r\n", "\n");
        Said { ok: o.status.success(), out: text(o.stdout), err: text(o.stderr) }
    }

    fn dwa(&self, args: &[&str]) -> Said {
        self.exec(Path::new(DWA), args, "", &[])
    }

    #[track_caller]
    fn json(&self, args: &[&str]) -> Value {
        let said = self.dwa(args);
        serde_json::from_str(&said.out).unwrap_or_else(|_| panic!("no JSON:\n{}{}", said.out, said.err))
    }

    fn hook(&self, event: &str, input: Value) -> Said {
        self.exec(Path::new(DWA), &["hook", event], &input.to_string(), &[])
    }

    /// What the agents do, by their ids.
    fn agents(&self) -> Vec<String> {
        let st = self.json(&["status", "--json"]);
        let one = |a: &Value| format!("{} {}", a["id"].as_str().unwrap(), a["state"].as_str().unwrap());
        st["agents"].as_array().unwrap().iter().map(one).collect()
    }

    /// `dwa route`, as the agent `a` runs it.
    fn route(&self, args: &[&str]) -> Said {
        self.exec(Path::new(DWA), &[&["route"], args].concat(), "", &[("CLAUDE_CODE_SESSION_ID", "a")])
    }

    /// The agent `a` calls a tool; whether it may.
    #[track_caller]
    fn may(&self, id: &str, tool: &str, input: Value) -> bool {
        self.may_with(json!({"session_id": "a", "tool_name": tool, "tool_use_id": id, "tool_input": input}))
    }

    #[track_caller]
    fn may_with(&self, input: Value) -> bool {
        let said = self.hook("PreToolUse", input);
        assert!(said.ok && said.err.is_empty(), "{}", said.err);
        if said.out.is_empty() {
            return true;
        }
        let v: Value = serde_json::from_str(&said.out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        false
    }

    /// The Agent tool, with a description.
    #[track_caller]
    fn starts(&self, id: &str, text: &str, model: &str) -> bool {
        self.may(id, "Agent", json!({"description": text, "prompt": "P", "model": model}))
    }

    /// The subagent that the call `start` began finishes, with these messages: id, output tokens.
    fn finishes(&self, agent: &str, start: &str, messages: &[(&str, i64)]) {
        let line = |(id, out): &(&str, i64)| {
            json!({"type": "assistant", "message": {"id": id, "model": "claude-sonnet-5-6", "usage":
                {"input_tokens": 10, "output_tokens": out, "cache_creation_input_tokens": 90, "cache_read_input_tokens": 50000}}})
            .to_string()
        };
        let text: Vec<String> = messages.iter().map(line).collect();
        let at = self.file(&format!("t/subagents/agent-{agent}.jsonl"), &text.join("\n"));
        self.file(&format!("t/subagents/agent-{agent}.meta.json"), &json!({"agentType": "general-purpose", "toolUseId": start}).to_string());
        let input = json!({"session_id": "a", "agent_id": agent, "agent_type": "general-purpose",
                           "transcript_path": self.root.join("t.jsonl"), "agent_transcript_path": at});
        self.hook("SubagentStop", input).silent();
    }

    /// What is left of Claude's plan, in percent.
    fn left(&self, percent: i64) {
        let f = self.file("status.json", &json!({"rate_limits": {"five_hour": {"used_percentage": 100 - percent}, "seven_day": {"used_percentage": 0}}}).to_string());
        // By the clock of the test, it was written just now.
        assert!(self.dwa(&["config", "set", "claude-status", f.to_str().unwrap()]).ok);
    }

    /// agy with that much left for its Claude models, and none for its own.
    fn agy(&self, left: f64, models: &str) {
        let usage = json!({"command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"remaining_fraction": 0.1}]},
            {"name": "Claude and GPT models", "buckets": [{"remaining_fraction": left}]}]}}});
        let models: String = models.split_whitespace().map(|m| format!("{m}\\tModel\\n")).collect();
        self.script("agy", &format!("case \"$1\" in\nusage) echo '{usage}' ;;\nmodels) printf '{models}' ;;\n*) exit 1 ;;\nesac"));
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// ------------------------------------------------------------------ commands

#[test]
fn an_empty_day_and_the_settings() {
    let m = Machine::new("settings");
    let day = json!({"clock": {"seconds": 0, "of": 2700, "running": false}, "break": null,
                     "day": {"seconds": 0, "circles": 0, "target": 8}, "agents": []});
    assert_eq!(m.json(&["status", "--json"]), day);
    m.dwa(&["target", "3", "--today"]).has(&["3 circles today"]);
    m.dwa(&["config", "set", "circle-length", "50"]).has(&["circle-length = 50"]);
    let st = m.json(&["status", "--json"]);
    assert_eq!((&st["day"]["target"], &st["clock"]["of"]), (&json!(3), &json!(3000)));
    m.dwa(&["status"]).has(&["00:00 / 50 · standing still · 0/3"]);
    m.dwa(&["config", "set", "show-git", "off"]).has(&["show-git = off"]);
    m.dwa(&["config", "unset", "circle-length"]).has(&["45 (default)"]);
    for bad in [["config", "set", "circle-length", "0"], ["config", "set", "day-start", "24"], ["config", "set", "break-length", "x"], ["config", "set", "show-git", "1"], ["config", "set", "goal", "1"]] {
        m.dwa(&bad).fails();
    }
    m.dwa(&["target", "many"]).fails();
    m.dwa(&["config", "get"]).has(&["circle-length", "break-length", "day-start", "claude --resume {id}"]);
    m.dwa(&["where"]).has(&["dwa.db", "dwa sync init"]);
    // The target of a day is that day's.
    let tomorrow = Machine { now: "2026-12-04T09:00:00Z".into(), root: m.root.clone(), env: Vec::new() };
    assert_eq!(tomorrow.json(&["status", "--json"])["day"]["target"], 8);
    std::mem::forget(tomorrow);
    m.exec(Path::new(DWA), &["target", "3"], "", &[("DWA_NOW", "half past nine")]).fails();
}

// ------------------------------------------------------------------ hooks

#[test]
fn an_agent_says_what_it_does() {
    let m = Machine::new("hooks");
    let of = |id: &str| json!({"session_id": id, "cwd": m.root.join("_")});
    m.hook("SessionStart", of("a")).silent();
    let a = m.json(&["status", "--json"])["agents"][0].clone();
    assert_eq!((&a["kind"], &a["state"], &a["repository"]), (&json!("claude"), &json!("done"), &Value::Null));
    for (event, state) in [("UserPromptSubmit", "working"), ("PermissionRequest", "waiting"), ("PostToolUse", "working"), ("Stop", "done")] {
        m.hook(event, of("a")).silent();
        assert_eq!(m.agents(), [format!("a {state}")]);
    }
    // These open none.
    for event in ["PostToolUse", "PermissionRequest", "Stop", "SessionEnd", "Unheard"] {
        m.hook(event, of("x")).silent();
    }
    m.hook("SessionEnd", of("a")).silent();
    m.hook("Stop", of("a")).silent();
    assert_eq!(m.agents(), [""; 0], "what comes late does not open it again");
    m.hook("UserPromptSubmit", of("a")).silent();
    assert_eq!(m.agents(), ["a working"]);
    m.dwa(&["agent", "waiting", "--id", "z", "--open", "--agent", "other"]);
    assert_eq!(m.agents(), ["a working", "z waiting"]);
    m.dwa(&["status"]).has(&["1 waits for you"]);
    m.dwa(&["go", "nosuch"]).fails().has(&["no agent 'nosuch'"]);
}

#[test]
fn a_hook_fails_in_silence_and_leaves_agents_of_programs_alone() {
    let m = Machine::new("silence");
    let here = json!({"session_id": "a", "cwd": m.root.join("_")}).to_string();
    let hook = |stdin: &str, env: &[(&str, &str)]| m.exec(Path::new(DWA), &["hook", "UserPromptSubmit"], stdin, env);
    hook("not json", &[]).silent();
    hook("", &[]).silent();
    hook("{}", &[]).silent();
    hook(&json!({"session_id": "a", "cwd": "/no/such/folder"}).to_string(), &[]).silent();
    hook(&here, &[("DWA_NOW", "garbage")]).silent();
    for entry in ["sdk-py", "sdk-cli", ""] {
        hook(&here, &[("CLAUDE_CODE_ENTRYPOINT", entry)]).silent();
    }
    m.dwa(&["hook"]).silent();
    assert_eq!(m.agents(), [""; 0]);
    hook(&here, &[("CLAUDE_CODE_ENTRYPOINT", "cli"), ("TMUX", "/no/server,1,0"), ("TMUX_PANE", "%0")]).silent();
    assert_eq!(m.agents(), ["a working"]);
    // Clearing closes nothing where the pane links the new conversation to the old.
    let clear = json!({"session_id": "a", "reason": "clear"}).to_string();
    let end = |env: &[(&str, &str)]| m.exec(Path::new(DWA), &["hook", "SessionEnd"], &clear, env).silent();
    end(&[("TMUX_PANE", "%999")]);
    assert_eq!(m.agents(), ["a working"]);
    end(&[]);
    assert_eq!(m.agents(), [""; 0]);
}

/// Within agy: `h <event> <conversation> [<fully idle>]` and `t <conversation> <state> <pending>`
/// run its hook and its title command as agy does.
#[cfg(unix)]
const AGY: &str = r#"h() { printf '{"conversationId":"%s","rootConversationId":"%s","fullyIdle":%s}' "$2" "${ROOT:-$2}" "${3:-false}" | "$DWA" hook --agent agy "$1"; }
t() { printf '{"conversation_id":"%s","agent_state":"%s","tool_confirmation_pending":%s}' "$1" "$2" "$3" | "$DWA" hook --agent agy title; }
s() { "$DWA" status --json | grep -o '"state":"[a-z]*"'; }
eval "$DO""#;

#[cfg(unix)]
#[test]
fn agy_says_less_and_is_understood() {
    let m = Machine::new("agy");
    let agy = m.script("agy", AGY);
    let does = |args: &[&str], what: &str| {
        let said = m.exec(&agy, args, "", &[("DO", what)]);
        assert_eq!(said.err, "");
        said.out
    };
    let state = |s: &str| format!("\"state\":\"{s}\"\n");
    assert_eq!(does(&["-i", "-p is a flag"], "h SessionStart c1; h PreInvocation c1; s"), format!("{{}}\n{{}}\n{}", state("working")));
    // Its program ended without a word.
    assert_eq!(m.agents(), [""; 0]);
    for args in [&["--model", "m", "-p", "hi"][..], &["--print", "hi"], &["--prompt=hi"]] {
        assert_eq!(does(args, "h SessionStart c1; s"), "{}\n", "a program runs it");
    }
    assert_eq!(does(&[], "ROOT=c0 h PreInvocation c1; s"), "{}\n", "a subagent");
    assert_eq!(does(&[], "h PreInvocation c1; h Stop c1; s; h Stop c1 true; s"), format!("{{}}\n{{}}\n{}{{}}\n{}", state("working"), state("done")));
    assert_eq!(does(&[], "h PreInvocation c1; t c1 tool_use true; s; t c1 working false; s; t c1 tool_use true; t c1 idle false; s; t c1 tool_use true; s"),
        ["{}\n", &state("waiting"), &state("working"), &state("done"), &state("done")].concat());
    let two = does(&[], "h PreInvocation c1; h SessionStart c2; \"$DWA\" status --json");
    assert!(two.contains("\"id\":\"c2\"") && !two.contains("\"id\":\"c1\""), "another conversation takes the place of the first: {two}");
    for bad in ["not json", "{}"] {
        assert_eq!(m.exec(Path::new(DWA), &["hook", "--agent", "agy", "PreInvocation"], bad, &[]).out, "{}\n");
        m.exec(Path::new(DWA), &["hook", "--agent", "agy", "title"], bad, &[]).silent();
    }
}

// ------------------------------------------------------------------ routing

#[test]
fn r_route_an_answer_has_a_model() {
    let mut m = Machine::new("route");
    m.route(&["meaning", "--kind", "write"]).has(&["yourself", "left: claude"]).lacks(&["run "]);
    m.route(&["small", "--kind", "fix"]).has(&["yourself"]);
    assert_eq!(m.json(&["runs", "--json"]), json!([]));
    let judged = m.route(&["judgment", "--kind", "build"]).has(&["on opus", "the Agent tool", "model \"opus\"", "brief:", "200 words", "ok|fixed|redone"]).run();
    m.now = "2026-12-03T09:02:00Z".into();
    m.route(&["settled", "--kind", "build", "--reading", "151"]).has(&["model \"sonnet\"", "haiku agent return the excerpts"]);
    m.route(&["settled", "--kind", "build", "--reading", "150"]).lacks(&["excerpts that matter"]);
    m.route(&["mechanical", "--kind", "research", "--reading", "900"]).has(&["model \"haiku\""]).lacks(&["excerpts that matter", "dwa outcome"]);
    assert_eq!(
        m.json(&["runs", "--json"])[0],
        json!({"id": judged, "at": "2026-12-03T09:00:00+00:00", "by": "a", "kind": "build", "answer": "judgment", "tier": "opus", "model": "opus",
               "runner": "agent", "agents": 0, "tokens": null, "minutes": null, "outcome": null})
    );
    m.dwa(&["runs"]).has(&["build", "opus", "1 run, 0 agents"]);
    m.route(&[]).fails().has(&["carries the person's meaning", "settled"]);
    m.route(&["hard", "--kind", "fix"]).fails().has(&["judgment", "anything else"]);
    m.route(&["settled"]).fails().has(&["make something new", "carry out and report"]);
    m.route(&["settled", "--kind", "unfold"]).fails().has(&["make something new"]);
    m.route(&["warm", "--kind", "fix"]).fails().has(&["--run"]);
    m.route(&["warm", "--kind", "fix", "--run", "nosuch"]).fails().has(&["nosuch"]);
}

/// Ten fine ones in a row make the next a model cheaper, a bad one after that takes it back.
#[test]
fn r_route_ten_good_results_in_a_row_go_a_model_down() {
    let m = Machine::new("tiers");
    for _ in 0..10 {
        let run = m.route(&["judgment", "--kind", "fix"]).has(&["on opus"]).run();
        m.dwa(&["outcome", &run, "ok"]).has(&[&run]);
    }
    let run = m.route(&["judgment", "--kind", "fix"]).has(&["on sonnet, not opus"]).run();
    m.route(&["judgment", "--kind", "review"]).has(&["on opus"]);
    m.dwa(&["outcome", &run, "redone"]);
    m.route(&["judgment", "--kind", "fix"]).has(&["on opus"]);
}

#[test]
fn r_route_an_agent_starts_only_as_routed() {
    let mut m = Machine::new("starts");
    let at = |m: &mut Machine, t: &str| m.now = format!("2026-12-03T{t}Z");
    m.hook("PreToolUse", json!({"session_id": "a", "tool_name": "Agent", "tool_use_id": "u1", "tool_input": {"description": "Do it", "model": "sonnet"}}))
        .has(&["dwa route <answer> --kind <kind>", "an unknown cause found", "refactor"]);
    assert!(m.may("u2", "Agent", json!({"description": "x", "subagent_type": "web-fetch"})));
    let run = m.route(&["settled", "--kind", "fix"]).run();
    assert!(m.starts("u3", "Do it", "sonnet"));
    assert!(!m.starts("u4", "Do it", "opus"));
    assert!(!m.may("u5", "Agent", json!({"description": "names no model"})));
    assert!(m.may("u6", "Agent", json!({"description": "x", "subagent_type": "fork"})));
    assert!(!m.may("u7", "Bash", json!({"command": "agy -p hi --model claude-sonnet-5-5-medium"})), "of another program");
    assert!(!m.may_with(json!({"session_id": "b", "tool_name": "Agent", "tool_use_id": "u8", "tool_input": {"model": "sonnet"}})), "of another agent");
    // It holds for 15 minutes after the latest start.
    at(&mut m, "09:15:00");
    assert!(m.starts("u9", "Do it", "sonnet"));
    at(&mut m, "09:30:00");
    assert!(m.starts("u10", "Do it", "sonnet"));
    at(&mut m, "09:45:01");
    assert!(!m.starts("u11", "Do it", "sonnet"));
    let runs = m.json(&["runs", "--json"]);
    assert_eq!((&runs[0]["id"], &runs[0]["agents"]), (&json!(run), &json!(4)));
    // Nothing else is its business, and what it cannot read it lets through.
    assert!(m.may("u12", "Read", json!({"file_path": "x"})));
    for c in ["echo 'agy -p hi'", "agy usage --json", "grep -rn \"agy -p\" . | head", "ls", "cat > n.md <<'EOF'\nagy -p is run\nEOF", "agy -p more --conversation c-1"] {
        assert!(m.may("p", "Bash", json!({"command": c})), "{c}");
    }
    for c in ["agy -p hi", "/x/bin/agy --print hi", "cd x && env A=1 timeout -k 5 600 agy -p \"$(cat brief.md)\" --model m", "bash -lc 'agy -p hi'", "echo $(agy --prompt=hi)"] {
        assert!(!m.may("f", "Bash", json!({"command": c})), "{c}");
    }
    m.file("home/models.toml", "opus = 1");
    assert!(m.starts("u13", "Do it", "sonnet"));
    m.route(&["settled", "--kind", "fix"]).fails().has(&["models.toml"]);
}

#[test]
fn r_runs_a_swarm_is_one_run_and_what_is_named_counts_where_it_is_named() {
    let mut m = Machine::new("swarm");
    let one = m.route(&["settled", "--kind", "fix"]).run();
    m.now = "2026-12-03T09:01:00Z".into();
    let two = m.route(&["settled", "--kind", "build"]).run();
    for i in 0..5 {
        assert!(m.starts(&format!("u{i}"), &format!("{one} part {i}"), "sonnet"));
    }
    assert!(m.starts("v1", "the latest of its model", "sonnet"));
    m.finishes("g0", "u0", &[("m", 900)]);
    // Started by the subagent of the first run.
    let nested = json!({"session_id": "a", "agent_id": "g0", "transcript_path": m.root.join("t.jsonl"), "tool_name": "Agent", "tool_use_id": "n1",
                        "tool_input": {"description": "nested", "model": "sonnet"}});
    assert!(m.may_with(nested));
    m.now = "2026-12-03T09:25:00Z".into();
    for i in 1..5 {
        m.finishes(&format!("g{i}"), &format!("u{i}"), &[("m", 900)]);
    }
    assert_eq!(m.json(&["runs", "--json"])[0]["tokens"], Value::Null, "one has not finished");
    m.finishes("g9", "n1", &[("m", 900)]);
    let runs = m.json(&["runs", "--json"]);
    let of = |i: usize| (runs[i]["id"].clone(), runs[i]["agents"].clone(), runs[i]["tokens"].clone(), runs[i]["minutes"].clone());
    assert_eq!(of(0), (json!(one), json!(6), json!(6000), json!(24)));
    assert_eq!(of(1), (json!(two), json!(1), Value::Null, Value::Null));
    assert_eq!(runs[0]["model"], "claude-sonnet-5-6");
}

#[test]
fn r_runs_an_outcome_is_asked_for_once_and_nothing_is_lost() {
    let m = Machine::new("outcomes");
    let r = m.route(&["settled", "--kind", "build"]).run();
    assert!(m.starts("u1", &r, "sonnet"));
    let s = m.route(&["settled", "--kind", "build"]).lacks(&[&r]).run();
    m.finishes("g", "u1", &[("m", 1)]);
    m.dwa(&["route", "settled", "--kind", "build"]).lacks(&[&r]); // of another
    m.route(&["settled", "--kind", "build"]).has(&[&format!("dwa outcome {r} ok|fixed|redone")]).lacks(&[&s]);
    m.route(&["settled", "--kind", "build"]).lacks(&[&r]);
    m.dwa(&["outcome", &r, "redone"]);
    m.dwa(&["outcome", &r, "ok"]);
    m.dwa(&["outcome", &r, "good"]).fails().has(&["redone"]);
    m.dwa(&["outcome", &r, "ok", "--tokens", "5"]).fails().has(&["measured"]);
    m.dwa(&["outcome", "nosuch", "ok"]).fails().has(&["nosuch"]);
    // Its agent closes: all of its runs stay, judged or not.
    m.hook("SessionEnd", json!({"session_id": "a"})).silent();
    let runs = m.json(&["runs", "--json"]);
    let outcomes: Vec<&Value> = runs.as_array().unwrap().iter().map(|r| &r["outcome"]).collect();
    assert_eq!(outcomes, [&json!("ok"), &Value::Null, &Value::Null, &Value::Null, &Value::Null]);
}

#[test]
fn an_agent_that_goes_on_counts_only_what_it_adds() {
    let mut m = Machine::new("warm");
    let r = m.route(&["settled", "--kind", "build"]).run();
    assert!(m.starts("u1", &r, "sonnet"));
    m.now = "2026-12-03T09:10:00Z".into();
    m.finishes("g", "u1", &[("m1", 5), ("m1", 100), ("m2", 200)]);
    let of = |i: usize, m: &Machine| {
        let runs = m.json(&["runs", "--json"]);
        (runs[i]["agents"].clone(), runs[i]["tokens"].clone(), runs[i]["minutes"].clone())
    };
    assert_eq!(of(0, &m), (json!(1), json!(500), json!(10)));
    m.now = "2026-12-03T09:20:00Z".into();
    m.route(&["warm", "--kind", "fix", "--run", &r]).has(&["SendMessage", &r]);
    m.now = "2026-12-03T09:23:00Z".into();
    m.finishes("g", "u1", &[("m1", 100), ("m2", 200), ("m3", 650)]);
    assert_eq!((of(0, &m), of(1, &m)), ((json!(1), json!(500), json!(10)), (json!(1), json!(750), json!(3))));
}

#[cfg(unix)]
#[test]
fn r_route_by_what_is_left_and_what_agy_offers() {
    let mut m = Machine::new("quota");
    // The file with Claude's is as old as it is by the clock of the machine.
    m.now = Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%SZ"]).output().map(|o| String::from_utf8(o.stdout).unwrap().trim().to_string()).unwrap();
    m.route(&["settled", "--kind", "fix"]).has(&["agy-claude not known", "model \"sonnet\""]).lacks(&["out of date"]);
    m.left(10);
    m.agy(0.9, "gemini-5-xenon-high gemini-5-xenon-low gemini-helium-low");
    let run = m
        .route(&["settled", "--kind", "fix"])
        .has(&["claude 10%", "agy-claude 90%", "agy -p", "--model claude-sonnet-5-5-medium", "denied_actions", "--add-dir \"$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || pwd)\""])
        .has(&["tell the person", "agy offers gemini-5-xenon,", "agy no longer offers gemini-4-neon"])
        .lacks(&["offers gemini-helium"])
        .run();
    assert!(m.may("s1", "Bash", json!({"command": format!("nohup agy -p \"[run {run}] $(cat brief.md)\" --model claude-sonnet-5-5-medium &")})));
    assert!(m.may("s2", "Bash", json!({"command": "agy -p a --model claude-sonnet-5-5-medium & agy -p b --model claude-sonnet-5-5-medium & wait"})));
    assert!(!m.may("s3", "Bash", json!({"command": "agy -p a --model claude-sonnet-5-5-medium & agy -p b --model other & wait"})));
    m.dwa(&["outcome", &run, "fixed", "--tokens", "85000"]);
    let runs = m.json(&["runs", "--json"]);
    assert_eq!((&runs[1]["agents"], &runs[1]["tokens"], &runs[1]["outcome"]), (&json!(3), &json!(85000), &json!("fixed")));
    m.route(&["warm", "--kind", "fix", "--run", &run]).has(&["--conversation <id>"]);
    m.agy(0.14, "gemini-helium-low");
    m.route(&["warm", "--kind", "fix", "--run", &run]).has(&["route the task again"]).lacks(&["continue the"]);
}

// ------------------------------------------------------------------ setup and updates

#[cfg(unix)]
#[test]
fn setup_connects_the_agents_that_are_there_and_leaves_the_rest() {
    let m = Machine::new("setup");
    let (claude, agy) = ("person/.claude/skills/dwa/hooks/hooks.json", "person/.gemini/config/hooks.json");
    let title = "person/.gemini/antigravity-cli/settings.json";
    m.dwa(&["setup", "--yes"]).has(&["claude: not on this machine", "agy: not on this machine", "dwa sync init"]);
    assert_eq!(m.text(claude), None);
    m.file("person/.claude/settings.json", "{}");
    m.file(agy, "{\"mine\": {\"Stop\":  [1.50]}}");
    m.dwa(&["setup", "--check"]).has(&["claude: not connected", "agy: not connected"]);
    // It writes nothing until the person agrees.
    m.exec(Path::new(DWA), &["setup"], "n\n", &[]).fails().has(&["skills/dwa/hooks/hooks.json", "[y/N]"]);
    assert_eq!(m.text(claude), None);
    m.exec(Path::new(DWA), &["setup"], "y\n", &[]).has(&["claude: wrote", "agy: wrote"]);
    m.dwa(&["setup", "--check"]).has(&["claude: connected\n", "agy: connected"]);
    let hooks: Value = serde_json::from_str(&m.text(claude).unwrap()).unwrap();
    let end = &hooks["hooks"]["SessionEnd"][0]["hooks"][0];
    assert_eq!((end["args"].clone(), Path::new(end["command"].as_str().unwrap()).is_absolute()), (json!(["hook", "SessionEnd"]), true));
    assert!(m.text(agy).unwrap().contains("hook --agent agy PreInvocation") && m.text(title).unwrap().contains("hook --agent agy title"));
    m.dwa(&["setup"]).has(&["claude: connected already", "agy: connected already"]).lacks(&["[y/N]"]);
    m.dwa(&["setup", "--remove"]).has(&["claude: removed", "agy: removed"]);
    assert_eq!((m.text(claude), m.text("person/.claude/settings.json").as_deref()), (None, Some("{}")));
    assert_eq!(m.text(agy).as_deref(), Some("{\n  \"mine\": {\"Stop\":  [1.50]}\n}\n"));
    // r-start: the line for tmux goes below what is there, once, and one of the person's own stays.
    let conf = "person/.tmux.conf";
    m.file(conf, "set -g mouse on");
    m.dwa(&["setup", "--yes"]).has(&["tmux: wrote"]);
    let with = m.text(conf).unwrap();
    assert!(with.starts_with("set -g mouse on\n#") && with.trim_end().ends_with("|| true'") && with.contains("dwa sidebar auto"), "{with}");
    m.dwa(&["setup", "--yes"]).has(&["tmux: connected already"]);
    assert_eq!(m.text(conf).unwrap(), with);
    m.dwa(&["setup", "--remove"]).has(&["tmux: removed"]);
    assert_eq!(m.text(conf).as_deref(), Some("set -g mouse on\n"));
    let own = "run-shell -b '/opt/dwa sidebar auto'\n";
    m.file(conf, own);
    m.dwa(&["setup", "--yes"]).has(&["tmux: connected already"]);
    m.dwa(&["setup", "--remove"]).has(&["tmux: not connected"]);
    assert_eq!(m.text(conf).as_deref(), Some(own));
    // Another title command stays, and one it cannot read is left as it is.
    let theirs = "{\"title\": {\"type\": \"command\", \"command\": \"my-title\", \"enabled\": true}}";
    m.file(title, theirs);
    m.dwa(&["setup", "--yes"]).has(&["will not show when agy waits for a permission"]);
    assert_eq!(m.text(title).as_deref(), Some(theirs));
    m.file(agy, "{ // mine\n}");
    m.dwa(&["setup", "--yes"]).fails().has(&["hooks.json"]);
    assert_eq!(m.text(agy).as_deref(), Some("{ // mine\n}"));
}

#[cfg(unix)]
#[test]
fn an_update_replaces_the_program_only_by_a_right_one() {
    let m = Machine::new("update");
    m.script("gh", "cd \"$(dirname \"$0\")/..\"\ncase \"$1 $2\" in\n'release view') cat rel/tag;;\n'release download') for d; do :; done; cp rel/dwa-* rel/SHA256SUMS \"$d\";;\nesac");
    // release <version> <what its program does>
    let release = m.script(
        "release",
        "cd \"$(dirname \"$0\")/..\"\nmkdir -p rel apps\n[ -e apps/dwa ] || cp \"$DWA\" apps/dwa\nos=$(uname -s | sed 's/Darwin/macos/;s/Linux/linux/')\narch=$(uname -m | sed 's/arm64/aarch64/')\nf=dwa-$os-$arch\necho \"v$1\" > rel/tag\nprintf '#!/bin/sh\\n%s\\n' \"$2\" > rel/$f\n(cd rel && shasum -a 256 $f > SHA256SUMS)",
    );
    let app = m.root.join("apps/dwa");
    let put = |v: &str, does: &str| assert!(m.exec(&release, &[v, does], "", &[]).ok);
    let update = || m.exec(&app, &["update"], "", &[]);
    let as_it_was = || std::fs::read(&app).unwrap() == std::fs::read(DWA).unwrap();
    put("0.0.1", "echo dwa 0.0.1");
    update().has(&["no older than the latest"]);
    put("99.1.0", "echo dwa 99.0.0");
    update().fails().has(&["does not run"]);
    put("99.1.0", "echo dwa 99.1.0; exit 1");
    update().fails().has(&["does not run"]);
    put("99.1.0", "echo dwa 99.1.0");
    m.file("rel/SHA256SUMS", "");
    update().fails().has(&["digest"]);
    m.script("gh", "exit 4");
    update().fails().has(&["gh auth login"]);
    m.exec(&app, &["update"], "", &[("PATH", "/nowhere")]).fails().has(&["gh", "not on this machine"]);
    assert!(as_it_was());
    m.script("gh", "cd \"$(dirname \"$0\")/..\"\ncase \"$1 $2\" in\n'release view') cat rel/tag;;\n'release download') for d; do :; done; cp rel/dwa-* rel/SHA256SUMS \"$d\";;\nesac");
    put("99.1.0", "if [ \"$1\" = --version ]; then echo dwa 99.1.0; else echo \"$@\" >> \"$(dirname \"$0\")/ran\"; fi");
    update().has(&["to 99.1.0"]);
    assert_eq!((m.exec(&app, &["--version"], "", &[]).out.as_str(), m.text("apps/ran").as_deref()), ("dwa 99.1.0\n", Some("updated\n")));
    let mut there: Vec<_> = std::fs::read_dir(m.root.join("apps")).unwrap().map(|f| f.unwrap().file_name()).collect();
    there.sort();
    assert_eq!(there, [".dwa-update.lock", "dwa", "ran"], "nothing it needed on the way stays");
}

// ------------------------------------------------------------------ sync

#[test]
fn two_machines_share_all_of_it() {
    let (a, mut b) = (Machine::new("laptop"), Machine::new("desktop"));
    let remote = a.root.join("remote.git");
    let remote = remote.to_str().unwrap();
    assert!(Command::new("git").args(["init", "-q", "--bare", "-b", "main", remote]).status().unwrap().success());
    a.dwa(&["config", "set", "machine", "laptop"]);
    b.dwa(&["config", "set", "machine", "desktop"]);
    a.hook("UserPromptSubmit", json!({"session_id": "a", "cwd": a.root.join("_")})).silent();
    let run = a.route(&["settled", "--kind", "fix"]).run();
    a.dwa(&["sync"]).fails().has(&["dwa sync init"]);
    a.dwa(&["sync", "init", "/no/such/repo.git"]).fails();
    a.dwa(&["sync", "init", remote]).has(&["pushed this machine's data"]);
    a.dwa(&["sync", "init", remote]).fails().has(&["already set up"]);
    b.dwa(&["sync", "init", remote]).has(&["brought in your data"]);
    assert_eq!(b.agents(), ["a working"]);
    b.dwa(&["go", "a"]).fails().has(&["runs on laptop"]);
    // A command that writes brings in what the other did and sends its own.
    b.dwa(&["outcome", &run, "ok"]);
    a.dwa(&["target", "5"]);
    assert_eq!(a.json(&["runs", "--json"])[0]["outcome"], "ok");
    b.now = "2026-12-03T09:05:00Z".into();
    b.route(&["settled", "--kind", "build"]);
    b.dwa(&["sync"]).has(&["brought in the repo's changes and sent this machine's"]);
    a.dwa(&["sync"]).has(&["brought in the repo's changes"]);
    for m in [&a, &b] {
        assert_eq!(m.json(&["runs", "--json"]).as_array().unwrap().len(), 2);
        assert_eq!(m.json(&["status", "--json"])["day"]["target"], 5);
        m.dwa(&["sync", "status"]).has(&["all sent", "in step"]);
    }
    let c = Machine::new("third");
    c.dwa(&["target", "2"]);
    c.route(&["settled", "--kind", "fix"]);
    c.dwa(&["sync", "init", remote]).fails().has(&["--keep remote"]);
    c.dwa(&["sync", "init", remote, "--keep", "remote"]).has(&["backed up as"]);
    assert_eq!(c.json(&["runs", "--json"]).as_array().unwrap().len(), 2);
    c.dwa(&["sync", "off"]).has(&["sync is off"]);
}
