//! The programs that agents run in: Claude Code and agy. All that differs between them is here,
//! behind one trait, and the rest of dwa never asks which one it has.

mod agy;
pub mod ask;
mod claude;
pub mod connect;
pub mod shell;

use anyhow::Result;
use connect::Connection;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// All of them. The first is the one meant where none is named (see `unnamed`).
pub static ALL: [&dyn Provider; 2] = [&claude::Claude, &agy::Agy];

pub fn named(name: &str) -> Option<&'static dyn Provider> {
    ALL.into_iter().find(|p| p.name() == name)
}

/// The one meant where none is named, as an older dwa wrote it, or by one it does not know.
pub fn unnamed() -> &'static dyn Provider {
    ALL[0]
}

/// The name of each, put in the place of `{}`, for a person to choose from.
pub fn choice(of: &str) -> String {
    ALL.map(|p| of.replace("{}", p.name())).join(" or ")
}

/// A program that agents run in. What one lacks, it says by the default here.
pub trait Provider: Sync {
    /// Of its program, of the kind of its agents, and in the models file.
    fn name(&self) -> &'static str;

    // -------------------------------------------------------------- a subagent of `dwa run`

    /// Whether its program, started with these arguments, answers one prompt and ends.
    fn headless(&self, args: &[String]) -> bool {
        headless(args)
    }

    /// The arguments with which it runs as a subagent, taking messages on standard input and
    /// printing JSON lines.
    fn arguments<'a>(&self, task: &Task<'a>) -> Vec<&'a str>;

    /// Formats a message for the subagent's standard input (one JSON line, without newline).
    fn message(&self, text: &str) -> String;

    /// When a running subagent sees a message sent to it with `dwa tell`.
    fn tells(&self) -> Tells;

    /// What one line of the subagent's standard output says.
    fn stream(&self, line: &str) -> Vec<Stream>;

    /// The id of a conversation that is about to begin, for a program that lets its caller choose it:
    /// a subagent that is stopped before it says its own can then go on. None for one that does not.
    fn new_conversation(&self) -> Option<String> {
        None
    }

    /// What the transcript of `conversation` says it used, the messages `not` left out, and which
    /// messages it has; for a subagent that ends without saying. None where that cannot be read.
    fn spent(&self, _conversation: &str, _not: &HashSet<String>) -> Option<(Used, HashSet<String>)> {
        None
    }

    /// What it printed until its end says.
    fn told(&self, said: &[u8]) -> Told {
        let text = String::from_utf8_lossy(said);
        let results: Vec<Told> = text
            .lines()
            .flat_map(|l| self.stream(l))
            .filter_map(|s| match s {
                Stream::Result(t) => Some(t),
                _ => None,
            })
            .collect();
        Told::combine(results, said)
    }

    // -------------------------------------------------------------- its models and pools

    /// Whether it is taken when another has only a little more left.
    fn preferred(&self) -> bool {
        false
    }

    /// The models it offers, when it says.
    fn offers(&self) -> Option<Vec<String>> {
        None
    }

    /// A model without its reasoning effort, for one that offers each with several.
    fn family<'a>(&self, model: &'a str) -> &'a str {
        model
    }

    /// The quotas it draws on.
    fn pools(&self) -> &'static [&'static str];

    /// What is left of each of them. It asks the program, without running a model.
    fn left(&self) -> Vec<(&'static str, Left)>;

    // -------------------------------------------------------------- its hooks

    /// What its hook `event` says with `input`, if that is of use.
    fn event(&self, event: &str, input: &Value) -> Option<Event>;

    /// What a tool call, as the hook before it is told, may start.
    fn call<'a>(&self, input: &'a Value) -> Option<Call<'a>>;

    /// Whether the person is asked when the hook before a tool call says so.
    fn asks(&self, _input: &Value) -> bool {
        true
    }

    /// What the hook before a tool call prints for `verdict`.
    fn answer(&self, verdict: &Verdict) -> String;

    /// What its hook `event` prints when there is nothing to say.
    fn nothing(&self, _event: &str) -> Option<&'static str> {
        None
    }

    /// What a subagent that it started itself used, from what the hook at its end is told.
    fn used(&self, _input: &Value) -> Option<Used> {
        None
    }

    /// Whether no hook says that its program ends: dwa then looks for the process.
    fn ends_unsaid(&self) -> bool {
        false
    }

    /// Whether the person opened the agent that runs this hook, not a program: one that a program
    /// runs is part of the work of whoever started it. `args` are those of its process, for one
    /// with `ends_unsaid`.
    fn by_person(&self, args: Option<&[String]>) -> bool;

    // -------------------------------------------------------------- `dwa setup`

    /// How its hooks stand, and what they have to be to run `program`.
    fn connection(&self, program: &str) -> Result<Connection>;

    /// Takes away what `connection` wrote: from where.
    fn disconnect(&self) -> Result<Vec<PathBuf>>;

    // -------------------------------------------------------------- its conversations

    /// The command that opens it for the person to talk to, before what it is told first.
    fn talks(&self) -> &'static str;

    /// The command that resumes the conversation `{id}`.
    fn resume(&self) -> &'static str;

    /// The conversation that runs this command, when its environment says.
    fn own_session(&self) -> Option<String> {
        None
    }

    /// What it records of the conversations that run, or did when they crashed.
    fn sessions(&self) -> Vec<Session> {
        Vec::new()
    }

    /// The command that shows the conversations that run in the background.
    fn shows_background(&self) -> Option<&'static str> {
        None
    }
}

/// What a subagent is started on.
pub struct Task<'a> {
    pub model: &'a str,
    /// A folder it may write to beside its own.
    pub also: &'a str,
    /// The one it goes on with, if any.
    pub conversation: Option<&'a str>,
    /// Without such a one: the id that the new one gets, from `new_conversation`.
    pub new: Option<&'a str>,
}

/// When a subagent sees a message sent to it while it works (`dwa tell`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tells {
    /// Taken in during the present turn; one result covers all of it.
    During,
    /// Waits until the present turn ends, and starts a turn of its own.
    AfterTurn,
}

/// One line of what a subagent prints while it works.
#[derive(Debug, PartialEq)]
pub enum Stream {
    /// Its conversation id, before its result arrives.
    Conversation(String),
    /// A tool it is using, as a short description.
    Tool(String),
    /// A turn ended.
    Result(Told),
}

/// How a subagent of `dwa run` ended, as its program says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ending {
    pub conversation: Option<String>,
    /// Without what was read from the cache.
    pub tokens: Option<i64>,
    /// Whether those are of the whole conversation, with what earlier runs of it used.
    pub whole: bool,
    /// It did not finish its work, which says nothing about its model.
    pub failed: bool,
}

/// What a subagent says at its end.
#[derive(Debug, Default, PartialEq)]
pub struct Told {
    /// Its answer, or all it printed when that holds none.
    pub answer: String,
    /// What it wanted to do and was not allowed.
    pub denied: Vec<String>,
    pub end: Ending,
}

impl Told {
    /// Combines the results of one or more turns of a run, in order.
    pub fn combine(results: Vec<Told>, fallback: &[u8]) -> Told {
        if results.is_empty() {
            return Told::unread(fallback);
        }
        let whole = results.iter().any(|r| r.end.whole);
        let tokens = if whole {
            results.iter().rev().find_map(|r| r.end.tokens)
        } else {
            let parts: Vec<i64> = results.iter().filter_map(|r| r.end.tokens).collect();
            (!parts.is_empty()).then(|| parts.iter().sum())
        };
        let conversation = results.iter().rev().find_map(|r| r.end.conversation.clone());
        let failed = results.iter().any(|r| r.end.failed);
        let answer = results.iter().map(|r| r.answer.as_str()).filter(|a| !a.is_empty()).collect::<Vec<_>>().join("\n\n");
        let denied = results.into_iter().flat_map(|r| r.denied).collect();
        Told { answer, denied, end: Ending { conversation, tokens, whole, failed } }
    }

    /// Of a program that did not print what it should.
    fn unread(said: &[u8]) -> Told {
        let end = Ending { failed: true, ..Ending::default() };
        Told { answer: String::from_utf8_lossy(said).trim().into(), end, ..Told::default() }
    }

    /// From the result `v`, by the names of its answer, its conversation and what was denied.
    fn of(v: &Value, [answer, conversation, denied]: [&str; 3], action: fn(&Value) -> String) -> Told {
        let answer = v[answer].as_str().map(str::trim).filter(|a| !a.is_empty());
        let usage = &v["usage"];
        let total = usage["total_tokens"].as_i64();
        Told {
            answer: answer.map_or_else(|| v.to_string(), str::to_string),
            end: Ending {
                conversation: v[conversation].as_str().map(str::to_string),
                tokens: total.or_else(|| new_tokens(usage)),
                // One that sums it up does so over all turns of the conversation.
                whole: total.is_some(),
                failed: v["is_error"] == true || answer.is_none(),
            },
            denied: v[denied].as_array().into_iter().flatten().map(|d| line(&action(d))).collect(),
        }
    }
}

/// Input, output and cache writes. Cache reads, the same context read again at each step, would
/// drown the rest.
fn new_tokens(usage: &Value) -> Option<i64> {
    let parts: Vec<i64> = ["input_tokens", "output_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| usage[k].as_i64()).collect();
    (!parts.is_empty()).then(|| parts.iter().sum())
}

/// `text` in one line, not too long.
fn line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 200 { line.chars().take(200).chain(['…']).collect() } else { line }
}

/// What is left of a pool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Left {
    /// Percent, of its tighter window.
    Percent(f64),
    Unknown,
    /// The program that draws on it is not on this machine.
    Absent,
}

/// What a hook says.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// A tool is about to be used: `Provider::call` says what that starts.
    Tool,
    Agent(Doing),
    /// The agent `by` started the subagent `id` itself, or that ended. `kind` is its type, for one
    /// that has types.
    Subagent { by: String, id: String, kind: Option<String>, ended: bool },
    /// Whether the agent `id` waits for a permission; and if not, whether it does nothing.
    Permission { id: String, pending: bool, idle: bool },
}

/// What the agent `id` does.
#[derive(Debug, PartialEq)]
pub struct Doing {
    pub id: String,
    pub step: Step,
    pub cwd: Option<String>,
    /// Its conversation was cleared: it goes on with the same work, under a new id.
    pub cleared: bool,
    /// It runs no subagent any more.
    pub alone: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Opened,
    /// It was given something to do.
    Began,
    /// It used a tool.
    Used,
    /// It waits for a permission.
    Asked,
    /// It ended a turn, and goes on.
    GoesOn,
    Stopped,
    Closed,
}

/// What a tool call may start.
#[derive(Debug, PartialEq)]
pub enum Call<'a> {
    /// So many subagents, by the tool of the program: `kind` is their type, for one that has types,
    /// and `given` what the agent wrote.
    Subagents { many: usize, kind: Option<&'a str>, given: &'a Value },
    /// What this shell command runs.
    Shell(&'a str),
}

/// What is said to a start without a route.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Refuse(String),
    /// Its program asks the person, and nobody else lets it through.
    Ask(String),
}

/// What a subagent used.
#[derive(Debug, Default, PartialEq)]
pub struct Used {
    /// Of its last message.
    pub model: Option<String>,
    /// As `new_tokens` counts them.
    pub tokens: i64,
}

/// What a program records of a conversation that runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub pid: Option<u32>,
    /// When it started, to tell the latest.
    pub started: Option<u64>,
    /// Without a terminal of the person's.
    pub background: bool,
    /// What it goes by in the background.
    pub job: Option<String>,
    /// The job it went on as in the background.
    pub parked: Option<String>,
}

/// The session in which the conversation `id` went on in the background. Others that its program
/// shows are none of its own. A program that crashed left its record behind: the latest one counts.
pub fn continued(all: &[Session], id: &str) -> Option<String> {
    let own = all.iter().filter(|s| s.id == id).max_by_key(|s| s.started)?;
    let job = own.parked.as_ref()?;
    all.iter().find(|s| s.background && s.job.as_ref() == Some(job)).map(|s| s.id.clone())
}

/// The first words of a program after which no prompt comes.
const OTHER: [&str; 20] = [
    "acp", "agent", "agents", "agentview", "auth", "changelog", "config", "conversations", "doctor", "help", "install", "login", "logout", "mcp", "models", "plugin", "plugins",
    "setup-token", "update", "usage",
];

/// `Provider::headless`, whose options are the same in both.
fn headless(args: &[String]) -> bool {
    let own: Vec<&String> = args.iter().take_while(|a| *a != "--").collect();
    if own.first().is_some_and(|a| OTHER.contains(&a.as_str())) || own.iter().any(|a| ["--help", "-h", "--version"].contains(&a.as_str())) {
        return false;
    }
    let mut args = own.into_iter();
    while let Some(a) = args.next() {
        let name = a.trim_start_matches('-').split('=').next().unwrap_or_default();
        match name {
            _ if !a.starts_with('-') => {}
            "p" | "print" | "prompt" => return true,
            // Joined, as Claude Code takes them: `-cp`.
            _ if !a.starts_with("--") && a.len() <= 4 && a.contains('p') && name.chars().all(|c| "cpr".contains(c)) => return true,
            // The next one is a prompt of the person's, whatever it starts with.
            "i" | "prompt-interactive" if !a.contains('=') => drop(args.next()),
            _ => {}
        }
    }
    false
}

/// The text at `key`, unless that is blank.
fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input[key].as_str().map(str::trim).filter(|v| !v.is_empty())
}

/// The variable `name` of the environment, unless it is blank.
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_is_found_by_its_name() {
        assert_eq!(ALL.map(|p| p.name()), ["claude", "agy"]);
        assert!(ALL.iter().all(|p| named(p.name()).is_some_and(|n| n.name() == p.name())) && named("x").is_none());
        assert_eq!((unnamed().name(), choice("{}:<model>").as_str()), ("claude", "claude:<model> or agy:<model>"));
    }

    #[test]
    fn what_claude_and_agy_say_at_their_end() {
        let of = |name: &str, v: Value| named(name).unwrap().told(v.to_string().as_bytes());
        let claude = of("claude", json!({"result": "done", "session_id": "c1", "is_error": false,
            "usage": {"input_tokens": 2, "output_tokens": 30, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 9000},
            "permission_denials": [{"tool_name": "Bash", "tool_use_id": "t", "tool_input": {"command": "git push\n origin x"}}]}));
        let end = |c: &str, tokens: i64, whole: bool| Ending { conversation: Some(c.into()), tokens: Some(tokens), whole, failed: false };
        assert_eq!(claude, Told { answer: "done".into(), denied: vec!["Bash: git push origin x".into()], end: end("c1", 132, false) });
        let agy = of("agy", json!({"event": "result", "result": {"response": "done\n", "conversation_id": "c2", "status": "SUCCESS", "usage": {"total_tokens": 41200}, "denied_actions": ["command(git push)"]}}));
        assert_eq!(agy, Told { answer: "done".into(), denied: vec!["command(git push)".into()], end: end("c2", 41200, true) });
        let two_turns = format!(
            "{}\n{}\n",
            json!({"event": "result", "result": {"response": "first", "conversation_id": "c2", "status": "SUCCESS", "usage": {"total_tokens": 41000}}}),
            json!({"event": "result", "result": {"response": "second", "conversation_id": "c2", "status": "SUCCESS", "usage": {"total_tokens": 60000}}}),
        );
        let combined = named("agy").unwrap().told(two_turns.as_bytes());
        assert_eq!(combined, Told { answer: "first\n\nsecond".into(), denied: Vec::new(), end: end("c2", 60000, true) });
        assert!(of("agy", json!({"response": "", "status": "SUCCESS"})).end.failed, "agy says so also when it did nothing");
        let limit = of("claude", json!({"type": "result", "result": "Usage limit reached", "is_error": true}));
        assert!(limit.end.failed && limit.answer == "Usage limit reached");
        assert_eq!(of("claude", json!([{"type": "system"}, {"type": "result", "result": "done"}])).answer, "done");
        for p in ALL {
            let none = p.told(b"no JSON\n");
            assert!(none.end.failed && none.answer == "no JSON");
        }
    }

    #[test]
    fn both_are_asked_alike() {
        let of = |name: &str, conversation: Option<&str>, new: Option<&str>| named(name).unwrap().arguments(&Task { model: "m", also: "/x", conversation, new }).join(" ");
        assert_eq!(of("claude", Some("c1"), None), "-p --input-format stream-json --output-format stream-json --verbose --model m --permission-mode auto --add-dir /x --resume c1");
        assert_eq!(of("claude", None, Some("u1")), "-p --input-format stream-json --output-format stream-json --verbose --model m --permission-mode auto --add-dir /x --session-id u1");
        assert_eq!(of("agy", None, None), "--print= --input-format stream-json --output-format stream-json --model m --mode auto --add-dir /x");
        assert_eq!(named("claude").unwrap().message("hi"), r#"{"message":{"content":"hi","role":"user"},"type":"user"}"#);
        assert_eq!(named("agy").unwrap().message("hi"), r#"{"event":"user","message":{"content":"hi"}}"#);
        assert_eq!((named("claude").unwrap().tells(), named("agy").unwrap().tells()), (Tells::During, Tells::AfterTurn));
    }

    #[test]
    fn stream_reports_tool_use_for_claude_and_agy() {
        let claude = named("claude").unwrap();
        let line = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "thinking"},
            {"type": "tool_use", "name": "Read", "input": {"file_path": "src/main.rs"}},
            {"type": "tool_use", "name": "Bash", "input": {"command": "cargo test\n--locked"}}
        ]}}).to_string();
        assert_eq!(claude.stream(&line), vec![Stream::Tool("Read: src/main.rs".into()), Stream::Tool("Bash: cargo test\n--locked".into())]);

        let agy = named("agy").unwrap();
        // As a real one says it.
        let step = |state: &str| json!({"event": "step_update", "step_update": {"conversation_id": "c", "step_index": 2, "state": state, "step_type": "tool", "tool_name": "run_command",
            "tool_info": {"name": "run_command", "parameters": {"CommandLine": "sleep 8"}}}}).to_string();
        assert_eq!(agy.stream(&step("ACTIVE")), vec![Stream::Conversation("c".into()), Stream::Tool("run_command: sleep 8".into())]);
        assert_eq!(agy.stream(&step("DONE")), vec![Stream::Conversation("c".into())], "once for each");
    }

    #[test]
    fn one_that_answers_one_prompt() {
        let of = |args: &[&str]| headless(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        for args in [&["-p", "hi"][..], &["--model", "m", "--print", "hi"], &["--prompt=hi"], &["-p=hi"]] {
            assert!(of(args), "{args:?}");
        }
        for args in [&[][..], &["-i", "hi"], &["-i", "-p is a flag"], &["-i", "--print"], &["--print-timeout", "5s"], &["-c"], &["p"]] {
            assert!(!of(args), "{args:?}");
        }
    }
}
