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
        // No test asks the person's own agents.
        m.script("agy", "exit 1");
        m.script("claude", "exit 1");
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

    /// The sockets of a run: beside the state, or in the folder for temporary files where that path is too long for one.
    fn sockets(&self, run: &str) -> Vec<PathBuf> {
        let list = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
        let named = |p: &Path, with: &str| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(with));
        let short = list(&std::env::temp_dir()).into_iter().filter(|p| named(p, "dwa-tell-"));
        short.chain([self.root.join("home/tell")]).flat_map(|d| list(&d)).filter(|p| named(p, &format!("{run}."))).collect()
    }

    fn text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }

    /// A program on the PATH.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let p = self.file(&format!("bin/{name}"), &format!("#!/bin/sh\n{body}\n"));
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        p
    }

    fn command(&self, program: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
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
            .envs(env.iter().copied());
        c
    }

    fn exec(&self, program: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Said {
        let mut child = self.command(program, args, env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        // One that reads nothing may have ended before.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let o = child.wait_with_output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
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
    /// Turns routing on.
    fn routes(&self) {
        self.dwa(&["config", "set", "route", "on"]).has(&["route = on"]);
    }

    fn route(&self, args: &[&str]) -> Said {
        self.exec(Path::new(DWA), &[&["route"], args].concat(), "", &[("CLAUDE_CODE_SESSION_ID", "a")])
    }

    /// What dwa says when an agent calls a tool: `None`, or its decision and why. Each of the tools
    /// is given as Claude Code has it, and as agy does.
    fn asks(&self, agy: bool, tool: &str, text: &str, env: &[(&str, &str)], mode: &str) -> Option<(String, String)> {
        let input = match (agy, tool) {
            (true, "Bash") => json!({"conversationId": "a", "toolCall": {"id": "u", "name": "run_command", "args": {"CommandLine": text}}}),
            (true, "Agent") => json!({"conversationId": "a", "toolCall": {"id": "u", "name": "invoke_subagent", "args": {"Subagents": [{"Role": text, "Prompt": "P"}]}}}),
            (false, "Bash") => json!({"session_id": "a", "permission_mode": mode, "tool_name": "Bash", "tool_input": {"command": text}}),
            _ => json!({"session_id": "a", "permission_mode": mode, "tool_name": tool, "tool_input": {"description": text, "prompt": "P", "model": "sonnet"}}),
        };
        let args: &[&str] = if agy { &["hook", "--agent", "agy", "PreToolUse"] } else { &["hook", "PreToolUse"] };
        let said = self.exec(Path::new(DWA), args, &input.to_string(), env);
        assert!(said.ok && said.err.is_empty(), "{}", said.err);
        if said.out.is_empty() || said.out == "{}\n" {
            return None;
        }
        let v: Value = serde_json::from_str(&said.out).unwrap();
        let of = &v["hookSpecificOutput"];
        let text = |v: &Value| v.as_str().unwrap().to_string();
        Some(if agy { (text(&v["decision"]), text(&v["reason"])) } else { (text(&of["permissionDecision"]), text(&of["permissionDecisionReason"])) })
    }

    /// `dwa run`, as the agent `a` runs it, with a brief.
    fn gives(&self, args: &[&str]) -> Said {
        let brief = self.file("brief.md", "- write the tests").to_str().unwrap().to_string();
        self.exec(Path::new(DWA), &[&["run", args[0], &brief], &args[1..]].concat(), "", &[("CLAUDE_CODE_SESSION_ID", "a")])
    }

    /// How many subagents of `a` work, and what `a` does.
    fn at_work(&self) -> (i64, String) {
        let a = &self.json(&["status", "--json"])["agents"][0];
        (a["subagents"].as_i64().unwrap(), a["state"].as_str().unwrap().to_string())
    }

    #[track_caller]
    fn until(&self, what: &str, is: impl Fn() -> bool) {
        let since = std::time::Instant::now();
        while !is() {
            assert!(since.elapsed().as_secs() < 20, "not in 20 seconds: {what}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The hook of a subagent that Claude Code itself runs for `a`.
    fn subagent(&self, event: &str, id: &str, kind: &str, tokens: i64) {
        let line = |id: &str, out: i64| {
            json!({"type": "assistant", "message": {"id": id, "model": "claude-sonnet-5-6", "usage":
                {"input_tokens": 10, "output_tokens": out - 100, "cache_creation_input_tokens": 90, "cache_read_input_tokens": 50000}}})
            .to_string()
        };
        let at = self.file(&format!("t/subagents/agent-{id}.jsonl"), &line("m", tokens));
        let input = json!({"session_id": "a", "agent_id": id, "agent_type": kind, "transcript_path": self.root.join("t.jsonl"), "agent_transcript_path": at});
        self.hook(event, input).silent();
    }

    /// Claude Code with that much left of its plan, in percent, and as it says so: only when it is asked.
    fn left(&self, percent: f64) {
        let limits = json!({"five_hour": {"utilization": 0, "utilization_precise": 100.0 - percent}, "seven_day": {"utilization": 0}});
        let said = json!({"type": "control_response", "response": {"subtype": "success", "response": {"rate_limits": limits}}});
        self.script("claude", &format!("case \"$* $(cat)\" in\n*disableAllHooks*get_usage*) echo '{{\"type\":\"system\"}}'; echo '{said}' ;;\n*) exit 1 ;;\nesac"));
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
fn rule_settings_and_scripts_an_empty_day() {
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

#[test]
fn rule_data_a_chosen_folder_that_is_not_there_is_never_made() {
    let m = Machine::new("drive");
    let gone = m.root.join("drive/dwa");
    let conf = m.file("dwa.conf", &format!("data_dir = {}\n", gone.display()));
    let env = [("DWA_HOME", ""), ("DWA_CONFIG", conf.to_str().unwrap())];
    m.exec(Path::new(DWA), &["status"], "", &env).fails().has(&[gone.to_str().unwrap(), "is the drive plugged in?"]);
    assert!(!m.root.join("drive").exists());
    std::fs::create_dir_all(&gone).unwrap();
    m.exec(Path::new(DWA), &["target", "3"], "", &env).has(&["3 circles"]);
    assert!(gone.join("dwa.db").exists());
}

// ------------------------------------------------------------------ hooks

#[test]
fn rule_hooks_a_state_that_cannot_be_read_stops_no_agent() {
    let m = Machine::new("broken");
    m.dwa(&["target", "3"]);
    let db = m.dwa(&["where"]).out.lines().next().unwrap().trim_start_matches("state").trim().split(" (").next().unwrap().to_string();
    for beside in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{db}{beside}"));
    }
    std::fs::write(&db, "no database at all, but long enough to be looked at as if it were one").unwrap();
    m.dwa(&["status"]).fails();
    for event in ["UserPromptSubmit", "PreToolUse", "Stop"] {
        m.hook(event, json!({"session_id": "a", "cwd": m.root.join("_"), "tool_name": "Read", "tool_input": {}})).silent();
    }
}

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
fn rule_hooks_one_fails_in_silence_and_leaves_agents_of_programs_alone() {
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
const AGY: &str = r#"h() { printf '{"conversationId":"%s","rootConversationId":"%s","fullyIdle":%s}' "$2" "${ROOT:-$2}" "${3:-false}" | "$DWA" hook --agent agy "$1"; }
t() { printf '{"conversation_id":"%s","agent_state":"%s","tool_confirmation_pending":%s}' "$1" "$2" "$3" | "$DWA" hook --agent agy title; }
s() { "$DWA" status --json | grep -o '"state":"[a-z]*"'; }
eval "$DO""#;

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
    // One that it started itself, which the person let through.
    assert_eq!(does(&[], "h PreInvocation c1; h Stop c1 true; ROOT=c1 h PreInvocation c2; s; ROOT=c1 h Stop c2 true; s"), format!("{}{}{{}}\n{}", "{}\n".repeat(3), state("working"), state("done")));
    let two = does(&[], "h PreInvocation c1; h SessionStart c2; \"$DWA\" status --json");
    assert!(two.contains("\"id\":\"c2\"") && !two.contains("\"id\":\"c1\""), "another conversation takes the place of the first: {two}");
    for bad in ["not json", "{}"] {
        assert_eq!(m.exec(Path::new(DWA), &["hook", "--agent", "agy", "PreInvocation"], bad, &[]).out, "{}\n");
        m.exec(Path::new(DWA), &["hook", "--agent", "agy", "title"], bad, &[]).silent();
    }
}

// ------------------------------------------------------------------ routing

#[test]
fn rule_route_an_answer_has_a_model() {
    let mut m = Machine::new("route");
    m.route(&["meaning", "--kind", "write"]).has(&["yourself", "left: claude"]).lacks(&["run "]);
    m.route(&["small", "--kind", "fix"]).has(&["yourself"]);
    assert_eq!(m.json(&["runs", "--json"]), json!([]));
    let judged = m.route(&["judgment", "--kind", "build"]).has(&["opus tier", "dwa run ", "dwa tell ", "brief.md", "brief:", "200 words", "a git worktree of its own", "ok|fixed|redone"]).run();
    m.now = "2026-12-03T09:02:00Z".into();
    m.route(&["settled", "--kind", "build", "--reading", "151"]).has(&["sonnet tier", "haiku subagent return the excerpts"]);
    m.route(&["settled", "--kind", "build", "--reading", "150"]).lacks(&["excerpts that matter"]);
    m.route(&["mechanical", "--kind", "research", "--reading", "900"]).has(&["haiku tier: haiku on claude"]).lacks(&["excerpts that matter", "dwa outcome"]);
    assert_eq!(
        m.json(&["runs", "--json"])[0],
        json!({"id": judged, "at": "2026-12-03T09:00:00+00:00", "by": "a", "kind": "build", "answer": "judgment", "tier": "opus", "model": "opus",
               "runner": "claude", "agents": 0, "tokens": null, "minutes": null, "outcome": null})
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
fn rule_route_ten_good_results_in_a_row_go_a_model_down() {
    let m = Machine::new("tiers");
    for _ in 0..10 {
        let run = m.route(&["judgment", "--kind", "fix"]).has(&["opus tier"]).run();
        m.dwa(&["outcome", &run, "ok"]).has(&[&run]);
    }
    let run = m.route(&["judgment", "--kind", "fix"]).has(&["sonnet tier, not opus"]).run();
    m.route(&["judgment", "--kind", "review"]).has(&["opus tier"]);
    m.dwa(&["outcome", &run, "redone"]);
    m.route(&["judgment", "--kind", "fix"]).has(&["opus tier"]);
}

/// What claude and agy say at their end.
const ENDS: [(&str, &str); 2] = [
    ("claude", r#"{"type": "result", "result": "done", "session_id": "c1", "usage": {"input_tokens": 1000, "output_tokens": 40000, "cache_read_input_tokens": 900000}}"#),
    ("agy", r#"{"event": "result", "result": {"response": "done", "conversation_id": "c1", "status": "SUCCESS", "usage": {"total_tokens": 41000}}}"#),
];

/// A program that keeps what it was started with and its first stdin line, and says `says`.
fn speaks(m: &Machine, program: &str, says: &str) {
    m.script(
        program,
        &format!("case \"$1\" in\nusage|models) exit 1 ;;\nesac\necho \"$DWA_RUN $@\" > \"$(dirname \"$0\")/args\"\nIFS= read -r first; printf '%s' \"$first\" > \"$(dirname \"$0\")/stdin\"\necho '{says}'"),
    );
}

/// Its models file gives everything to this program.
fn only(m: &Machine, program: &str) {
    let tier = |t: &str| format!("{t} = [{{ runner = \"{program}\", model = \"m\", pool = \"claude\" }}]\n");
    m.file("home/models.toml", &["haiku", "sonnet", "opus"].map(tier).concat());
}

#[test]
fn rule_run_claude_and_agy_alike_are_recorded_and_can_go_on() {
    for (program, says) in ENDS {
        let m = Machine::new(&format!("run-{program}"));
        only(&m, program);
        speaks(&m, program, says);
        let args = || m.text("bin/args").unwrap();
        let first = m.route(&["settled", "--kind", "build"]).run();
        assert_eq!(m.gives(&[&first]).out, "done\n");
        let start = if program == "claude" {
            format!("{first} -p --input-format stream-json --output-format stream-json --verbose --model m ")
        } else {
            format!("{first} --print= --input-format stream-json --output-format stream-json --model m ")
        };
        assert!(args().starts_with(&start) && args().contains(" auto --add-dir "), "{}", args());
        let first_in: Value = serde_json::from_str(&m.text("bin/stdin").unwrap()).unwrap();
        assert!(first_in["message"]["content"].as_str().unwrap().contains(&format!("[run {first}] - write the tests")), "{first_in}");
        let next = m.route(&["warm", "--kind", "fix", "--run", &first]).has(&["dwa run ", &format!("of run {first} goes on")]).run();
        // agy says what the whole conversation used, claude what is new.
        let so_far = |n: i64| if program == "agy" { says.replace("41000", &(41000 * n).to_string()) } else { says.to_string() };
        speaks(&m, program, &so_far(2));
        m.gives(&[&next]);
        assert!(args().trim_end().ends_with(" c1"), "{}", args());
        // A swarm is one run.
        speaks(&m, program, &so_far(3));
        m.gives(&[&next]);
        let runs = m.json(&["runs", "--json"]);
        let of = |i: usize| (runs[i]["runner"].clone(), runs[i]["agents"].clone(), runs[i]["tokens"].clone(), runs[i]["minutes"].clone());
        assert_eq!((of(0), of(1)), ((json!(program), json!(1), json!(41000), json!(0)), (json!(program), json!(2), json!(82000), json!(0))));
        m.route(&["warm", "--kind", "fix", "--run", &m.route(&["settled", "--kind", "fix"]).run()]).fails().has(&["another answer than warm"]);
    }
}

#[test]
fn rule_run_a_route_holds_for_15_minutes() {
    let mut m = Machine::new("old");
    speaks(&m, "claude", ENDS[0].1);
    let run = m.route(&["settled", "--kind", "fix"]).run();
    // From the latest start.
    m.now = "2026-12-03T09:15:00Z".into();
    assert!(m.gives(&[&run]).ok);
    m.now = "2026-12-03T09:30:00Z".into();
    assert!(m.gives(&[&run]).ok);
    m.now = "2026-12-03T09:50:00Z".into();
    std::fs::remove_file(m.root.join("bin/args")).unwrap();
    m.gives(&[&run]).fails().has(&["too old", "route the task again"]);
    m.gives(&["nosuch"]).fails().has(&["nosuch"]);
    assert_eq!(m.text("bin/args"), None, "nothing started");
    m.file("empty.md", " \n");
    m.dwa(&["run", &run, m.root.join("empty.md").to_str().unwrap()]).fails().has(&["empty"]);
}

#[test]
fn rule_run_one_that_fails_says_so_and_proves_nothing() {
    let m = Machine::new("fails");
    for (body, says) in [("echo '{\"is_error\": true, \"result\": \"limit reached\"}'; exit 1", "limit reached"), ("echo '{\"result\": \"\"}'", "no answer"), ("kill -9 $$", "it failed")] {
        m.script("claude", body);
        let run = m.route(&["mechanical", "--kind", "run"]).run();
        m.gives(&[&run]).fails().has(&[says, "dwa: it failed"]);
        let runs = m.json(&["runs", "--json"]);
        assert_eq!(runs.as_array().unwrap().last().unwrap()["minutes"], Value::Null);
    }
    std::fs::remove_file(m.root.join("bin/claude")).unwrap();
    let run = m.route(&["mechanical", "--kind", "run"]).run();
    let brief = m.file("brief.md", "x");
    m.exec(Path::new(DWA), &["run", &run, brief.to_str().unwrap()], "", &[("PATH", "/nowhere")]).fails().has(&["starting claude"]);
}

#[test]
fn rule_run_one_that_did_its_work_after_a_failed_start_counts() {
    let m = Machine::new("again");
    m.script("claude", "echo '{\"is_error\": true, \"result\": \"limit reached\"}'; exit 1");
    let run = m.route(&["mechanical", "--kind", "run"]).run();
    m.gives(&[&run]).fails();
    m.script("claude", "echo '{\"result\": \"done\", \"session_id\": \"c\", \"usage\": {\"input_tokens\": 5, \"output_tokens\": 7}}'");
    m.gives(&[&run]).has(&["done"]);
    let runs = m.json(&["runs", "--json"]);
    let last = runs.as_array().unwrap().last().unwrap().clone();
    assert_eq!((&last["tokens"], last["minutes"].is_i64()), (&json!(12), true), "{last}");
}

#[test]
fn rule_run_its_answer_comes_when_it_ends_whatever_it_leaves() {
    let m = Machine::new("leaves");
    // First, for it asks claude what is left.
    let run = m.route(&["mechanical", "--kind", "run"]).run();
    // What it started holds its output open.
    m.script("claude", "sleep 30 & echo $! > \"$DWA_HOME/left\"; echo '{\"result\": \"done\"}'");
    let since = std::time::Instant::now();
    assert_eq!(m.gives(&[&run]).out, "done\n");
    assert!(since.elapsed().as_secs() < 10);
    assert!(m.json(&["runs", "--json"])[0]["minutes"].is_i64(), "it ended");
    let left = std::fs::read_to_string(m.root.join("home/left")).unwrap();
    let _ = Command::new("kill").arg(left.trim()).status();
}

#[test]
fn rule_run_its_answer_is_not_lost_with_the_record() {
    let m = Machine::new("record");
    // First, for it asks claude what is left.
    let run = m.route(&["mechanical", "--kind", "run"]).run();
    // The state cannot be written any more once it works.
    m.script("claude", "rm -f \"$DWA_HOME\"/dwa.db*; mkdir \"$DWA_HOME/dwa.db\"; echo '{\"result\": \"the answer\"}'");
    let brief = m.file("brief.md", "x");
    let said = m.exec(Path::new(DWA), &["run", &run, brief.to_str().unwrap()], "", &[]);
    assert!(said.out.contains("the answer"), "{} {}", said.out, said.err);
}

#[test]
fn rule_run_a_long_brief_is_read_by_the_subagent() {
    let m = Machine::new("long");
    // First, for it asks claude what is left.
    let run = m.route(&["mechanical", "--kind", "run"]).run();
    m.script("claude", "IFS= read -r line; printf '%s' \"$line\" > \"$DWA_HOME/prompt\"; echo '{\"type\": \"result\", \"result\": \"done\"}'");
    let brief = m.file("long.md", &"long ".repeat(50_000));
    m.exec(Path::new(DWA), &["run", &run, brief.to_str().unwrap()], "", &[("CLAUDE_CODE_SESSION_ID", "a")]).has(&["done"]);
    let prompt = std::fs::read_to_string(m.root.join("home/prompt")).unwrap();
    assert!(prompt.contains("Read the file /") && prompt.contains("long.md"), "{prompt:.200}");
}

#[test]
fn rule_tell_claude_takes_messages_during_the_work() {
    use std::os::unix::fs::PermissionsExt;
    let m = Machine::new("tell-claude");
    only(&m, "claude");
    let run = m.route(&["settled", "--kind", "fix"]).run();
    // Stays open until stdin closes, takes initial + 2 tells, emits one result over all of it.
    m.script(
        "claude",
        r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r m0
echo "$m0" > "$DWA_HOME/m0"
touch ../ready
IFS= read -r m1
IFS= read -r m2
echo "$m1" > "$DWA_HOME/m1"
echo "$m2" > "$DWA_HOME/m2"
echo '{"type":"result","result":"used first then second","session_id":"c1","usage":{"input_tokens":10,"output_tokens":20}}'
while IFS= read -r _; do :; done"#,
    );
    let brief = m.file("brief.md", "do it").to_str().unwrap().to_string();
    let child = m.command(Path::new(DWA), &["run", &run, &brief], &[]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    m.until("claude ready", || m.text("ready").is_some());

    // Socket dir and socket are readable by the user alone.
    let socks = m.sockets(&run);
    assert_eq!(socks.len(), 1);
    assert_eq!(std::fs::metadata(socks[0].parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&socks[0]).unwrap().permissions().mode() & 0o777, 0o600);

    m.dwa(&["tell", &run, "first secret-msg"]).has(&[&format!("told run {run}"), "seen during the work"]);
    m.dwa(&["tell", &run, "second secret-msg"]).has(&[&format!("told run {run}"), "seen during the work"]);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "used first then second\n");

    let m1: Value = serde_json::from_str(&std::fs::read_to_string(m.root.join("home/m1")).unwrap()).unwrap();
    let m2: Value = serde_json::from_str(&std::fs::read_to_string(m.root.join("home/m2")).unwrap()).unwrap();
    assert_eq!(m1, json!({"type": "user", "message": {"role": "user", "content": "first secret-msg"}}));
    assert_eq!(m2, json!({"type": "user", "message": {"role": "user", "content": "second secret-msg"}}));
    assert_eq!(m.json(&["runs", "--json"])[0]["tokens"], 30);

    // Carrier is gone and nothing of the message is stored in dwa's state.
    assert!(m.sockets(&run).is_empty());
    let db = std::fs::read(m.root.join("home/dwa.db")).unwrap();
    assert!(!db.windows(10).any(|w| w == b"secret-msg"), "message stored in db");
}

#[test]
fn rule_tell_agy_answers_in_a_turn_of_its_own() {
    let m = Machine::new("tell-agy");
    only(&m, "agy");
    let run = m.route(&["settled", "--kind", "fix"]).run();
    // Turn 1 emits result #1 while message #2 is queued; then turn 2 emits user_input + result #2.
    m.script(
        "agy",
        r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r m0
touch ../ready
IFS= read -r m1
echo "$m1" > "$DWA_HOME/m1"
echo '{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"part one","num_turns":1,"usage":{"total_tokens":41000},"denied_actions":["a"]}}'
echo '{"event":"step_update","step_update":{"state":"DONE","step_type":"user_input"}}'
echo '{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"part two","num_turns":2,"usage":{"total_tokens":60000},"denied_actions":["b"]}}'
while IFS= read -r _; do :; done"#,
    );
    let brief = m.file("brief.md", "do it").to_str().unwrap().to_string();
    let child = m.command(Path::new(DWA), &["run", &run, &brief], &[]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    m.until("agy ready", || m.text("ready").is_some());

    m.dwa(&["tell", &run, "also check y"]).has(&[&format!("told run {run}"), "seen after the present turn"]);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.starts_with("part one\n\npart two\n"), "{said}");
    assert!(said.contains("a; b"), "{said}");

    let m1: Value = serde_json::from_str(&std::fs::read_to_string(m.root.join("home/m1")).unwrap()).unwrap();
    assert_eq!(m1, json!({"event": "user", "message": {"content": "also check y"}}));
    assert_eq!(m.json(&["runs", "--json"])[0]["tokens"], 60000, "tokens counted once across turns");

    // Going on warm after a multi-turn agy run subtracts all earlier tokens.
    let next = m.route(&["warm", "--kind", "fix", "--run", &run]).run();
    speaks(&m, "agy", r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"part three","num_turns":3,"usage":{"total_tokens":75000}}}"#);
    assert_eq!(m.gives(&[&next]).out, "part three\n");
    assert_eq!(m.json(&["runs", "--json"])[1]["tokens"], 15000);
}

#[test]
fn rule_run_works_where_nothing_can_be_told() {
    let m = Machine::new("no-socket");
    speaks(&m, "claude", ENDS[0].1);
    let run = m.route(&["settled", "--kind", "fix"]).run();
    let db = m.dwa(&["where"]).out.lines().next().unwrap().trim_start_matches("state").trim().split(" (").next().unwrap().to_string();
    // In the place of the folder of its sockets.
    std::fs::write(Path::new(&db).with_file_name("tell"), "").unwrap();
    assert!(m.gives(&[&run]).ok);
}

#[test]
fn rule_tell_a_swarm_all_get_it() {
    let m = Machine::new("tell-swarm");
    only(&m, "claude");
    let run = m.route(&["settled", "--kind", "build"]).run();
    m.script(
        "claude",
        r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r _
touch "../ready-$$"
IFS= read -r msg
echo "$msg" > "../got-$$"
echo '{"type":"result","result":"ok","session_id":"c","usage":{"output_tokens":1}}'
while IFS= read -r _; do :; done"#,
    );
    let brief = m.file("brief.md", "work").to_str().unwrap().to_string();
    let children: Vec<_> = (0..3)
        .map(|_| m.command(Path::new(DWA), &["run", &run, &brief], &[]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap())
        .collect();
    m.until("all three ready", || {
        std::fs::read_dir(&m.root).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("ready-")).count() == 3
    });

    m.dwa(&["tell", &run, "all hear this"]).has(&[&format!("told 3 subagents of run {run}"), "seen during the work"]);
    for c in children {
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
    }
    let got: Vec<String> = std::fs::read_dir(&m.root)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("got-"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|g| g.contains("all hear this")), "{got:?}");
}

#[test]
fn rule_tell_ended_unknown_crashed_and_race_at_last_result() {
    let m = Machine::new("tell-edge");
    only(&m, "claude");
    m.dwa(&["tell", "nosuch", "hi"]).fails().has(&["dwa route warm --kind <kind> --run <id>"]);

    let run = m.route(&["settled", "--kind", "fix"]).run();
    m.dwa(&["tell", &run, "   "]).fails().has(&["empty"]);
    speaks(&m, "claude", ENDS[0].1);
    assert!(m.gives(&[&run]).ok);
    m.dwa(&["tell", &run, "late"]).fails().has(&[&format!("dwa route warm --kind fix --run {run}")]);

    // After a crash (SIGKILL), tell fails and removes the stale socket.
    let crashed = m.route(&["settled", "--kind", "fix"]).run();
    m.script("claude", "IFS= read -r _; touch ../up; exec sleep 30");
    let brief = m.file("brief.md", "x").to_str().unwrap().to_string();
    let mut child = m.command(Path::new(DWA), &["run", &crashed, &brief], &[]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    m.until("crashed run up", || m.text("up").is_some());
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(m.sockets(&crashed).len(), 1);
    m.dwa(&["tell", &crashed, "after crash"]).fails().has(&[&format!("dwa route warm --kind fix --run {crashed}")]);
    assert!(m.sockets(&crashed).is_empty(), "stale socket removed");

    // Race as the last result arrives: either answered or refused, never lost in silence.
    m.script(
        "claude",
        r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r _
sleep 0.05
echo '{"type":"result","result":"first","session_id":"c1","usage":{"output_tokens":1}}'
while IFS= read -r extra; do
  echo '{"type":"result","result":"answered-race","session_id":"c1","usage":{"output_tokens":1}}'
done"#,
    );
    let mut answered = 0;
    let mut refused = 0;
    for i in 0..8 {
        let r = m.route(&["mechanical", "--kind", "run"]).run();
        let c = m.command(Path::new(DWA), &["run", &r, &brief], &[]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(35 + (i % 4) * 15));
        let told = m.dwa(&["tell", &r, "race-msg"]);
        let out = c.wait_with_output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        if told.ok {
            assert!(text.contains("answered-race"), "tell succeeded but message was lost in silence: {text}");
            answered += 1;
        } else {
            assert!(told.err.contains(&format!("dwa route warm --kind run --run {r}")), "{}", told.err);
            refused += 1;
        }
    }
    assert!(answered + refused == 8);
}

#[test]
fn run_shows_tool_use_on_stderr_rate_limited_and_bounded() {
    let long = "x".repeat(180);
    let cases = [
        (
            "claude",
            format!(
                r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r _
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Bash","input":{{"command":"echo {long}\nline2"}}}}]}}}}'
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Read","input":{{"file_path":"skipped.rs"}}}}]}}}}'
sleep 1.1
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Edit","input":{{"file_path":"kept.rs"}}}}]}}}}'
printf '%s\n' '{{"type":"result","result":"done","session_id":"c1","usage":{{"output_tokens":5}}}}'"#
            ),
            "Bash: echo",
            "Edit: kept.rs",
        ),
        (
            "agy",
            format!(
                r#"case "$1" in usage|models) exit 1 ;; esac
IFS= read -r _
printf '%s\n' '{{"event":"step_update","step_update":{{"state":"DONE","step_type":"user_input"}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{{"parameters":{{"CommandLine":"echo {long}\nline2"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{{"parameters":{{"Path":"skipped.rs"}}}}}}}}'
sleep 1.1
printf '%s\n' '{{"event":"step_update","step_update":{{"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{{"parameters":{{"Path":"kept.rs"}}}}}}}}'
printf '%s\n' '{{"event":"result","result":{{"conversation_id":"c1","status":"SUCCESS","response":"done","usage":{{"total_tokens":5}}}}}}'"#
            ),
            "run_command: echo",
            "edit_file: kept.rs",
        ),
    ];
    for (program, body, first, second) in cases {
        let m = Machine::new(&format!("progress-{program}"));
        only(&m, program);
        let run = m.route(&["mechanical", "--kind", "run"]).run();
        m.script(program, &body);
        let said = m.gives(&[&run]);
        assert!(said.ok, "{}", said.err);
        assert_eq!(said.out, "done\n", "stdout stays the answer alone");
        let lines: Vec<&str> = said.err.lines().collect();
        assert_eq!(lines.len(), 2, "at most one line a second: {:?}", lines);
        assert!(lines.iter().all(|l| l.chars().count() <= 120), "{:?}", lines);
        assert!(lines[0].contains(first) && lines[0].ends_with('…'), "{}", lines[0]);
        assert!(lines[1].contains(second), "{}", lines[1]);
        assert!(!said.err.contains("skipped.rs"), "rate limit dropped rapid second tool: {}", said.err);
        let db = std::fs::read(m.root.join("home/dwa.db")).unwrap();
        assert!(!db.windows(7).any(|w| w == b"kept.rs"), "nothing stored in db");
    }
}

#[test]
fn rule_denied_the_agent_hears_what_its_subagent_was_not_allowed() {
    let m = Machine::new("denied");
    speaks(&m, "claude", r#"{"result": "done", "session_id": "c", "permission_denials": [{"tool_name": "Bash", "tool_input": {"command": "git push -u origin fix"}}]}"#);
    let run = m.route(&["settled", "--kind", "fix"]).run();
    m.gives(&[&run]).has(&["not allowed", "Bash: git push -u origin fix"]);
}

#[test]
fn rule_ask_without_a_route_only_the_person_lets_a_subagent_start() {
    let m = Machine::new("ask");
    m.routes();
    let what = |agy: bool, tool: &str, text: &str| m.asks(agy, tool, text, &[], "default");
    for (agy, ask) in [(false, "ask"), (true, "force_ask")] {
        let (said, why) = what(agy, "Agent", "Do it").unwrap();
        assert!(said == "deny" && ["dwa route <answer>", "an unknown cause found", "refactor", "no route: <why>"].iter().all(|w| why.contains(w)), "{why}");
        // Each time anew: dwa keeps nothing of a yes.
        for _ in 0..2 {
            let (said, why) = what(agy, "Agent", "no route: it needs a browser").unwrap();
            assert!(said == ask && why.contains("it needs a browser"), "{said} {why}");
        }
        // A route is for `dwa run` alone.
        m.route(&["settled", "--kind", "fix"]);
        assert_eq!(what(agy, "Agent", "Do it").unwrap().0, "deny");
        for c in ["claude -p hi --model sonnet", "agy -p hi", "agy -p hi # no route: x"] {
            assert_eq!(what(agy, "Bash", c).unwrap().0, "deny", "{c}");
        }
        assert_eq!(what(agy, "Bash", "dwa run claude:opus b.md --no-route 'it needs a browser'").unwrap().0, ask);
        assert_eq!(what(agy, "Bash", "dwa run claude:opus b.md --no-route").unwrap().0, "deny", "no reason");
        // Where nobody can answer it stays refused, and is not told of that way.
        for (tool, text) in [("Agent", "no route: x"), ("Bash", "dwa run claude:opus b.md --no-route x")] {
            let (said, why) = m.asks(agy, tool, text, &[("DWA_RUN", "r")], "default").unwrap();
            assert!(said == "deny" && !why.contains("person is then asked"));
        }
        for c in ["ls ~/.claude", "dwa run k3f9x2ab brief.md", "dwa route settled --kind fix"] {
            assert_eq!(what(agy, "Bash", c), None, "{c}");
        }
    }
    for mode in ["bypassPermissions", "dontAsk"] {
        assert_eq!(m.asks(false, "Agent", "no route: x", &[], mode).unwrap().0, "deny");
    }
    assert_eq!(m.asks(false, "Read", "x", &[], "default"), None);
    // It is refused too where the models file cannot be read.
    m.file("home/models.toml", "opus = 1");
    assert_eq!(what(false, "Agent", "Do it").unwrap().0, "deny");
    m.route(&["settled", "--kind", "fix"]).fails().has(&["models.toml"]);
    // Within a subagent `dwa run` refuses by itself.
    m.exec(Path::new(DWA), &["run", "claude:opus", m.file("b.md", "x").to_str().unwrap(), "--no-route", "x"], "", &[("DWA_RUN", "r")]).fails().has(&["nobody can ask"]);
}

#[test]
fn rule_switch_routing_is_off_until_the_person_turns_it_on() {
    let m = Machine::new("switch");
    m.hook("SessionStart", json!({"session_id": "a", "source": "startup"})).silent();
    m.hook("UserPromptSubmit", json!({"session_id": "a"})).silent();
    let starts = [("Agent", "Do it"), ("Agent", "no route: x"), ("Bash", "claude -p hi"), ("Bash", "dwa run claude:opus b.md --no-route x")];
    let refused = |env: &[(&str, &str)]| [false, true].iter().map(|agy| starts.iter().filter(|(tool, text)| m.asks(*agy, tool, text, env, "default").is_some()).count()).sum::<usize>();
    assert_eq!((refused(&[]), refused(&[("DWA_RUN", "r")])), (0, 0));
    m.hook("SubagentStart", json!({"session_id": "a", "agent_id": "s1", "agent_type": "general-purpose"})).silent();
    assert_eq!(m.json(&["runs", "--json"]).as_array().unwrap().len(), 1);
    m.route(&["settled", "--kind", "fix"]).has(&["dwa run "]);
    m.dwa(&["config", "set", "route", "maybe"]).fails();
    m.routes();
    assert_eq!(refused(&[]), 8);
    m.dwa(&["config", "set", "route", "off"]).has(&["route = off"]);
    assert_eq!(refused(&[]), 0);
}

#[test]
fn rule_switch_setup_asks_once() {
    for (answer, now) in [("y\n", "routing: on"), ("\n", "routing: off")] {
        let m = Machine::new(&format!("asks-{}", answer.trim()));
        m.dwa(&["setup", "--yes"]).lacks(&["routing"]);
        m.file("person/.claude/settings.json", "{}");
        // Not answered, by `--yes` or by an end of the input, is not chosen.
        m.dwa(&["setup", "--yes"]).has(&["claude: wrote", "routing: off"]).lacks(&["Turn routing on?"]);
        m.dwa(&["setup"]).has(&["Turn routing on? [y/N]", "routing: off"]);
        m.exec(Path::new(DWA), &["setup"], answer, &[]).has(&["Turn routing on? [y/N]", now]);
        m.dwa(&["setup"]).has(&[now]).lacks(&["[y/N]"]);
        m.dwa(&["setup", "--check"]).has(&[now]);
        assert_eq!(m.asks(false, "Agent", "Do it", &[], "default").is_some(), now.ends_with("on"));
    }
}

#[test]
fn rule_ask_one_that_stands_in_for_a_tool_needs_none() {
    let m = Machine::new("free");
    m.routes();
    let input = |kind: &str| json!({"session_id": "a", "tool_name": "Agent", "tool_input": {"description": "x", "subagent_type": kind}});
    m.hook("PreToolUse", input("web-fetch")).silent();
    m.hook("PreToolUse", input("Explore")).has(&["deny"]);
}

#[test]
fn rule_person_an_agent_to_talk_to_needs_no_route() {
    let m = Machine::new("person");
    m.routes();
    for agy in [false, true] {
        for c in ["tmux new-window 'claude \"plan the checkout with me\"'", "agy -i 'plan it with me'", "claude"] {
            assert_eq!(m.asks(agy, "Bash", c, &[], "default"), None, "{c}");
        }
    }
    // The first of the answers, so that it is not taken for work of a subagent; it has no kind, and asks no quota.
    let answers = m.route(&[]).fails().err;
    assert!(answers.lines().nth(1).is_some_and(|l| l.trim().starts_with("person")), "{answers}");
    m.route(&["person"]).has(&["tmux new-window", "claude", "agy -i", "tell the person the window"]).lacks(&["dwa run", "left:"]);
    assert_eq!(m.json(&["runs", "--json"]), json!([]));
}

#[test]
fn rule_windows_a_conversation_that_went_on_in_the_background_is_there_once() {
    let m = Machine::new("parked");
    for id in ["old", "new", "other"] {
        m.hook("UserPromptSubmit", json!({"session_id": id})).silent();
    }
    m.hook("Stop", json!({"session_id": "new"})).silent();
    let agents = || {
        let mut all: Vec<String> = m.json(&["status", "--json"])["agents"].as_array().unwrap().iter().map(|a| format!("{} {}", a["id"].as_str().unwrap(), a["state"].as_str().unwrap())).collect();
        all.sort();
        all
    };
    assert_eq!(agents(), ["new done", "old working", "other working"]);
    // It never said that it stopped.
    m.file("person/.claude/sessions/1.json", r#"{"pid":1,"sessionId":"old","kind":"interactive","parkedJobId":"j"}"#);
    m.file("person/.claude/sessions/2.json", r#"{"pid":2,"sessionId":"new","kind":"bg","jobId":"j"}"#);
    assert_eq!(agents(), ["new done", "other working"]);
}

#[test]
fn rule_subagents_all_that_run_count_for_the_agent_at_the_top() {
    let m = Machine::new("count");
    m.dwa(&["agent", "done", "--id", "a", "--open"]);
    assert_eq!(m.at_work(), (0, "done".into()));
    // Each works until its file is there; the first gives a part away.
    m.script("hold", "while [ ! -e \"$1\" ]; do sleep .05; done");
    let brief = m.file("brief.md", "x").to_str().unwrap().to_string();
    let first = m.route(&["settled", "--kind", "fix"]).run();
    m.script("agy", &format!("case \"$1\" in usage|models) exit 1 ;; esac\nhold ../agy; echo '{}'", ENDS[1].1));
    let gives_away = format!("DEEP=1; export DEEP\nrun=$(\"$DWA\" route mechanical --kind run | sed -n 's/^run \\([^:]*\\):.*/\\1/p')\n\"$DWA\" run \"$run\" '{brief}' > /dev/null\nhold ../claude");
    m.script("claude", &format!("if [ -n \"$DEEP\" ]; then hold ../deep; else\n{gives_away}\nfi\necho '{}'", ENDS[0].1));
    let start = |args: &[&str]| m.command(Path::new(DWA), args, &[("CLAUDE_CODE_SESSION_ID", "a")]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let mut one = start(&["run", &first, &brief]);
    let mut two = start(&["run", "agy:m", &brief, "--no-route", "it needs a browser"]);
    m.until("three work", || m.at_work() == (3, "working".into()));
    assert_eq!(m.agents().len(), 1, "none has a line of its own");
    m.file("deep", "");
    m.until("the one in the first ended", || m.at_work().0 == 2);
    // One that was killed cannot say so.
    two.kill().unwrap();
    two.wait().unwrap();
    assert_eq!(m.at_work(), (1, "working".into()));
    m.file("agy", "");
    m.file("claude", "");
    assert!(one.wait().unwrap().success());
    assert_eq!(m.at_work(), (0, "done".into()));
    let runs = m.json(&["runs", "--json"]);
    let by: Vec<&Value> = runs.as_array().unwrap().iter().map(|r| &r["by"]).collect();
    assert_eq!(by, [&json!("a"); 3]);
}

#[test]
fn rule_run_asked_to_end_it_ends_its_subagent() {
    let m = Machine::new("ends");
    m.dwa(&["agent", "done", "--id", "a", "--open"]);
    // First, for it asks claude what is left.
    let run = m.route(&["settled", "--kind", "fix"]).run();
    m.script("claude", "trap 'touch ../ended; exit 143' TERM\ntouch ../started\nwhile :; do sleep .05; done");
    let brief = m.file("brief.md", "x").to_str().unwrap().to_string();
    let mut child = m.command(Path::new(DWA), &["run", &run, &brief], &[]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    m.until("it works", || m.text("started").is_some());
    Command::new("kill").arg(child.id().to_string()).status().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(m.text("ended").is_some() && m.at_work().0 == 0);
}

#[test]
fn rule_run_one_that_was_stopped_goes_on_with_a_correction() {
    let m = Machine::new("goes-on");
    let run = m.route(&["settled", "--kind", "fix"]).run();
    // As claude does, it writes its transcript under the id it was given.
    let line = |id: &str, out: i64| json!({"type": "assistant", "message": {"id": id, "usage": {"input_tokens": 1, "output_tokens": out, "cache_read_input_tokens": 9000}}}).to_string();
    let takes = "while [ $# -gt 0 ]; do case \"$1\" in --session-id|--resume) flag=$1; id=$2 ;; esac; shift; done\n[ -n \"$id\" ] || exit 1\necho \"$flag $id\" >> ../args\nmkdir -p \"$HOME/.claude/projects/x\"\nto=\"$HOME/.claude/projects/x/$id.jsonl\"";
    let writes = |all: &[String]| all.iter().map(|l| format!("echo '{l}' >> \"$to\"")).collect::<Vec<_>>().join("\n");
    m.script("claude", &format!("{takes}\n{}\ntrap 'exit 143' TERM\ntouch ../started\nwhile :; do sleep .05; done", writes(&[line("a", 10)])));
    let brief = m.file("brief.md", "x").to_str().unwrap().to_string();
    let child = m.command(Path::new(DWA), &["run", &run, &brief], &[]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    m.until("it works", || m.text("started").is_some());
    // While it does, nobody else goes on with its conversation.
    let db = m.dwa(&["where"]).out.lines().next().unwrap().trim_start_matches("state").trim().split(" (").next().unwrap().to_string();
    let known = || rusqlite::Connection::open(&db).unwrap().query_row("SELECT count(agent) FROM run_agent", [], |r| r.get::<_, i64>(0)).unwrap();
    m.until("its conversation is known", || known() == 1);
    m.route(&["warm", "--kind", "fix", "--run", &run]).fails().has(&[&format!("run {run} still works")]);
    Command::new("kill").arg(child.id().to_string()).status().unwrap();
    let said = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(said.contains(&format!("dwa route warm --kind fix --run {run}\n")), "{said}");
    assert_eq!(m.json(&["runs", "--json"])[0]["tokens"], 11);

    // Stopped once more, by another way than being asked: it says nothing of how to go on.
    let next = m.route(&["warm", "--kind", "fix", "--run", &run]).run();
    m.script("claude", &format!("{takes}\n{}\nkill -9 $$", writes(&[line("b", 20)])));
    m.gives(&[&next]).fails().lacks(&["dwa route warm"]);
    assert_eq!(m.json(&["runs", "--json"])[1]["tokens"], 21);

    let last = m.route(&["warm", "--kind", "fix", "--run", &next]).run();
    m.script("claude", &format!("{takes}\necho '{{\"result\": \"done\", \"session_id\": \"'$id'\", \"usage\": {{\"output_tokens\": 5}}}}'"));
    m.gives(&[&last]).has(&["done"]);
    assert_eq!(m.json(&["runs", "--json"])[2]["tokens"], 5);
    let args = m.text("args").unwrap();
    let id = args.lines().next().unwrap().strip_prefix("--session-id ").unwrap_or_else(|| panic!("{args}"));
    assert_eq!(args, format!("--session-id {id}\n--resume {id}\n--resume {id}\n"));

    // `dwa run` itself killed: nothing says how it ended, and the conversation is known from its start.
    let cold = m.route(&["settled", "--kind", "fix"]).run();
    std::fs::remove_file(m.root.join("started")).unwrap();
    m.script("claude", &format!("{takes}\ntouch ../started\nexec sleep 5"));
    let mut child = m.command(Path::new(DWA), &["run", &cold, &brief], &[]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    m.until("it is recorded", || m.text("started").is_some() && m.text("args").is_some_and(|a| a.lines().count() == 4));
    std::thread::sleep(std::time::Duration::from_millis(500));
    child.kill().unwrap();
    child.wait().unwrap();
    m.route(&["warm", "--kind", "fix", "--run", &cold]).has(&["dwa run ", &format!("of run {cold} goes on")]);
}

#[test]
fn rule_subagents_one_that_the_person_let_through_counts_and_is_recorded() {
    let m = Machine::new("through");
    m.subagent("SubagentStart", "early", "Explore", 0);
    m.dwa(&["agent", "done", "--id", "a", "--open"]);
    assert_eq!(m.at_work().0, 0, "of an agent that dwa does not know");
    for id in ["x", "y", "x"] {
        m.subagent("SubagentStart", id, "Explore", 0);
    }
    // Those that stand in for a tool, and what Claude Code runs for itself, are none.
    m.subagent("SubagentStart", "z", "web-fetch", 0);
    m.subagent("SubagentStart", "z", "", 0);
    assert_eq!(m.at_work(), (2, "working".into()));
    m.subagent("SubagentStop", "x", "Explore", 700);
    assert_eq!(m.at_work().0, 1);
    // The person stopped the other: Claude Code only says that nothing runs.
    m.hook("Stop", json!({"session_id": "a", "background_tasks": [{"type": "subagent"}]})).silent();
    assert_eq!(m.at_work().0, 1);
    m.hook("Stop", json!({"session_id": "a", "background_tasks": []})).silent();
    assert_eq!(m.at_work(), (0, "done".into()));
    let runs = m.json(&["runs", "--json"]);
    assert_eq!((runs.as_array().unwrap().len(), &runs[0]["answer"], &runs[0]["model"], &runs[0]["tokens"]), (2, &json!("unrouted"), &json!("claude-sonnet-5-6"), &json!(700)));
    m.route(&["settled", "--kind", "fix"]).lacks(&["not judged yet"]);
}

#[test]
fn rule_runs_an_outcome_is_asked_for_once_and_nothing_is_lost() {
    let m = Machine::new("outcomes");
    speaks(&m, "claude", ENDS[0].1);
    let r = m.route(&["settled", "--kind", "build"]).run();
    let s = m.route(&["settled", "--kind", "build"]).lacks(&[&r]).run();
    m.gives(&[&r]);
    m.dwa(&["route", "settled", "--kind", "build"]).lacks(&[&r]); // of another
    m.route(&["settled", "--kind", "build"]).has(&[&format!("dwa outcome {r} ok|fixed|redone")]).lacks(&[&s]);
    m.route(&["settled", "--kind", "build"]).lacks(&[&r]);
    m.dwa(&["outcome", &r, "redone"]);
    m.dwa(&["outcome", &r, "ok"]);
    m.dwa(&["outcome", &r, "good"]).fails().has(&["redone"]);
    m.dwa(&["outcome", "nosuch", "ok"]).fails().has(&["nosuch"]);
    // Its agent closes: all of its runs stay, judged or not.
    m.hook("SessionEnd", json!({"session_id": "a"})).silent();
    let runs = m.json(&["runs", "--json"]);
    let outcomes: Vec<&Value> = runs.as_array().unwrap().iter().map(|r| &r["outcome"]).collect();
    assert_eq!(outcomes, [&json!("ok"), &Value::Null, &Value::Null, &Value::Null, &Value::Null]);
}

#[test]
fn rule_route_by_what_is_left_and_what_agy_offers() {
    let m = Machine::new("quota");
    m.route(&["settled", "--kind", "fix"]).has(&["left: claude not known", "agy-claude not known", "sonnet tier: "]).lacks(&["out of date"]);
    m.left(9.6);
    m.agy(0.9, "gemini-5-xenon-high gemini-5-xenon-low gemini-helium-low");
    let run = m
        .route(&["settled", "--kind", "fix"])
        .has(&["claude 10%", "agy-claude 90%", "dwa run ", ": fix, sonnet tier: claude-sonnet-5-5-medium on agy\n"])
        .has(&["tell the person", "agy offers gemini-5-xenon,", "agy no longer offers gemini-4-neon"])
        .lacks(&["offers gemini-helium"])
        .run();
    let runs = m.json(&["runs", "--json"]);
    assert_eq!((&runs[1]["runner"], &runs[1]["model"]), (&json!("agy"), &json!("claude-sonnet-5-5-medium")));
    speaks(&m, "agy", ENDS[1].1);
    m.gives(&[&run]);
    m.agy(0.14, "gemini-helium-low");
    m.route(&["warm", "--kind", "fix", "--run", &run]).has(&["too little is left of agy-claude"]).lacks(&["dwa run "]);
}

// ------------------------------------------------------------------ setup and updates

#[test]
fn rule_setup_connects_the_agents_that_are_there_and_leaves_the_rest() {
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
    m.exec(Path::new(DWA), &["setup"], "y\nn\n", &[]).has(&["claude: wrote", "agy: wrote"]);
    m.dwa(&["setup", "--check"]).has(&["claude: connected\n", "agy: connected"]);
    let hooks: Value = serde_json::from_str(&m.text(claude).unwrap()).unwrap();
    let end = &hooks["hooks"]["SessionEnd"][0]["hooks"][0];
    assert_eq!((end["args"].clone(), Path::new(end["command"].as_str().unwrap()).is_absolute()), (json!(["hook", "SessionEnd"]), true));
    assert!(m.text(agy).unwrap().contains("hook --agent agy PreInvocation") && m.text(title).unwrap().contains("hook --agent agy title"));
    m.dwa(&["setup"]).has(&["claude: connected already", "agy: connected already"]).lacks(&["[y/N]"]);
    m.dwa(&["setup", "--remove"]).has(&["claude: removed", "agy: removed"]);
    assert_eq!((m.text(claude), m.text("person/.claude/settings.json").as_deref()), (None, Some("{}")));
    assert_eq!(m.text(agy).as_deref(), Some("{\n  \"mine\": {\"Stop\":  [1.50]}\n}\n"));
    // ::start: the line for tmux goes below what is there, once, and one of the person's own stays.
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

#[test]
fn rule_update_replaces_the_program_only_by_a_right_one() {
    let m = Machine::new("update");
    // What GitHub serves without a login: where the latest release leads, and its files.
    let served = r#"cd "$(dirname "$0")/.."
for url; do [ "$to" = next ] && to=$url; [ "$url" = -o ] && to=next; done
at=https://github.com/MateusMolina/dont-work-alone/releases
case "$url" in
"$at/latest") printf %s "$at/tag/$(cat rel/tag)";;
"$at/download/$(cat rel/tag)/"*) cp "rel/${url##*/}" "$to";;
*) echo "curl: (22) 404" >&2; exit 22;;
esac"#;
    m.script("curl", served);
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
    m.script("curl", "echo 'curl: (6) Could not resolve host' >&2; exit 6");
    update().fails().has(&["Could not resolve host"]);
    m.script("curl", "printf https://github.com/MateusMolina/dont-work-alone/releases");
    update().fails().has(&["no version for a name"]);
    m.exec(&app, &["update"], "", &[("PATH", "/nowhere")]).fails().has(&["curl", "not on this machine"]);
    assert!(as_it_was());
    m.script("curl", served);
    put("99.1.0", "if [ \"$1\" = --version ]; then echo dwa 99.1.0; else echo \"$@\" >> \"$(dirname \"$0\")/ran\"; fi");
    update().has(&["to 99.1.0"]);
    assert_eq!((m.exec(&app, &["--version"], "", &[]).out.as_str(), m.text("apps/ran").as_deref()), ("dwa 99.1.0\n", Some("updated\n")));
    let mut there: Vec<_> = std::fs::read_dir(m.root.join("apps")).unwrap().map(|f| f.unwrap().file_name()).collect();
    there.sort();
    assert_eq!(there, [".dwa-update.lock", "dwa", "ran"], "nothing it needed on the way stays");
}

// ------------------------------------------------------------------ sync

#[test]
fn rule_sync_two_machines_share_all_but_the_agents() {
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
    assert_eq!(b.agents(), [""; 0], "agents stay on their machine");
    a.dwa(&["config", "set", "machine", "notebook"]);
    a.dwa(&["sync"]);
    assert_eq!(a.agents(), ["a working"], "whatever its name");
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
