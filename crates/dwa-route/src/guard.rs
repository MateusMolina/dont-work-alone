//! Recognition of subagent starts without a route.

use crate::route as rules;
use dwa_provider::{shell, Call, Provider, Verdict, ALL};
use serde_json::Value;

/// What an agent writes with a start that is to have no route.
const NO_ROUTE: &str = "no route:";
/// The same of `dwa run`.
const OPTION: &str = "--no-route";

/// How a tool call starts a subagent past `dwa route`.
#[derive(Debug, PartialEq)]
enum Start {
    /// With the tool of the program, or by `dwa run --no-route`, and why, if it says so.
    Tool(Option<String>),
    Run(Option<String>),
    /// By a shell command, such as `claude -p`.
    Shell,
    /// More than one that the person should let through.
    Several,
}

/// What follows `NO_ROUTE` in one of the texts in `v`.
fn why(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let (_, why) = s.split_once(NO_ROUTE)?;
            Some(why.lines().next().unwrap_or_default().trim().to_string()).filter(|w| !w.is_empty())
        }
        Value::Array(of) => of.iter().find_map(why),
        Value::Object(of) => of.values().find_map(why),
        _ => None,
    }
}

fn in_shell(command: &str) -> Option<Start> {
    // Every shell command comes by here: most are settled by this.
    if !ALL.iter().map(|p| p.name()).chain([OPTION]).any(|w| command.contains(w)) {
        return None;
    }
    let runs = |program: &str| shell::runs_of(command, program).into_iter().map(|words| words.into_iter().map(|w| w.text).collect::<Vec<_>>());
    if ALL.iter().any(|p| runs(p.name()).any(|args| p.headless(&args))) {
        return Some(Start::Shell);
    }
    let mut unrouted = runs("dwa").filter(|args| args.first().is_some_and(|a| a == "run")).filter_map(|args| {
        let at = args.iter().position(|a| a.split('=').next() == Some(OPTION))?;
        let why = args[at].split_once('=').map(|(_, w)| w.to_string()).or_else(|| args.get(at + 1).cloned());
        Some(Start::Run(why.filter(|w| !w.trim().is_empty())))
    });
    let first = unrouted.next()?;
    Some(if unrouted.next().is_some() { Start::Several } else { first })
}

/// The start in a call of the tools of `p`; `free` says which types of subagent need no route.
fn start(p: &dyn Provider, input: &Value, free: &dyn Fn(&str) -> bool) -> Option<Start> {
    match p.call(input)? {
        Call::Subagents { kind: Some(kind), .. } if free(kind) => None,
        Call::Subagents { many, given, .. } => {
            let why = why(given);
            Some(if why.is_some() && many > 1 { Start::Several } else { Start::Tool(why) })
        }
        Call::Shell(command) => in_shell(command),
    }
}

fn verdict(start: Start, asks: bool) -> Verdict {
    let because = match &start {
        Start::Tool(why) | Start::Run(why) => why.as_deref(),
        Start::Shell | Start::Several => None,
    };
    if start == Start::Several && asks {
        return Verdict::Refuse("Start them one at a time, each with its own reason: the person decides on each.".into());
    }
    if let Some(why) = because.filter(|_| asks) {
        return Verdict::Ask(format!("dwa: this starts a subagent without a route, on a model and a quota that dwa did not choose. The agent says why: {why}"));
    }
    let kinds: Vec<&str> = rules::KINDS.iter().map(|(k, _)| *k).collect();
    let mut said = format!(
        "This starts a subagent without a route. Run `dwa route <answer> --kind <kind>` first, and start it as that says, with `dwa run`. <answer> is the first of these that is true of the task:\n{}<kind> is one of {}.",
        rules::meanings(&rules::ANSWERS),
        kinds.join(", ")
    );
    if asks {
        let [first, others @ ..] = ALL.map(|p| p.name());
        said.push_str(&format!("\nOnly if no route fits: `dwa run {first}:<model> brief.md {OPTION} \"<why>\"`"));
        others.iter().for_each(|p| said.push_str(&format!(", or {p}:<model>")));
        if matches!(start, Start::Tool(_)) {
            said.push_str(&format!(", or this tool with `{NO_ROUTE} <why>` in the description"));
        }
        said.push_str(". The person is then asked, and decides.");
    }
    Verdict::Refuse(said)
}

/// What `p` is to say to a tool call, if anything.
pub fn check(p: &dyn Provider, input: &Value, inside_subagent: bool, free: &dyn Fn(&str) -> bool) -> Option<Verdict> {
    start(p, input, free).map(|s| verdict(s, !inside_subagent && p.asks(input)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_start_in_a_shell_command() {
        for c in ["claude -cp more", "tmux new-window -d 'claude -p hi'", "tmux split-window agy -p hi", "agy -p hi", "/x/bin/agy --print hi", "cd x && env A=1 timeout -k 5 600 agy -p \"$(cat brief.md)\" --model m", "bash -lc 'claude -p hi'",
                  "echo $(agy --prompt=hi)", "agy -p more --conversation c-1", "claude -p hi # no route: x", "dwa run r b.md & claude -p hi"] {
            assert_eq!(in_shell(c), Some(Start::Shell), "{c}");
        }
        for c in ["claude mcp add db -- docker run -p 5432:5432 img", "claude mcp add x -p y", "claude -p --help", "claude -- -p", "tmux new-window -n claude 'claude \"plan\"'", "echo 'agy -p hi'", "agy usage --json", "agy -i hi", "grep -rn \"claude -p\" . | head", "ls ~/.claude", "cat > n.md <<'EOF'\nagy -p is run\nEOF",
                  "claude --version", "claude 'plan it with me'", "dwa run k3f9x2ab brief.md", "dwa route settled # --no-route"] {
            assert_eq!(in_shell(c), None, "{c}");
        }
        for (c, why) in [("dwa run claude:opus b.md --no-route 'it needs a browser'", Some("it needs a browser")), ("/x/dwa run --no-route=browser agy:m b.md", Some("browser")),
                         ("dwa run claude:opus b.md --no-route", None), ("dwa run claude:opus b.md --no-route ''", None)] {
            assert_eq!(in_shell(c), Some(Start::Run(why.map(str::to_string))), "{c}");
        }
    }

    #[test]
    fn rule_ask_a_yes_is_for_one_start() {
        let two = in_shell("dwa run claude:opus a.md --no-route x; dwa run claude:opus b.md --no-route y").unwrap();
        assert!(matches!(verdict(two, true), Verdict::Refuse(why) if why.contains("one at a time")));
        let agy = |n: usize| json!({"toolCall": {"name": "invoke_subagent", "args": {"Subagents": vec![json!({"Role": "no route: x"}); n]}}});
        let start = |input: &Value| start(dwa_provider::named("agy").unwrap(), input, &|_| false);
        assert_eq!((start(&agy(1)), start(&agy(2))), (Some(Start::Tool(Some("x".into()))), Some(Start::Several)));
    }
}
