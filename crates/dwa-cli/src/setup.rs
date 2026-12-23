//! `dwa setup`: what makes the agents of this machine run `dwa hook` (spec/setup.medl,
//! @setup/setup-machine). What it writes comes out of this program, so the two agree.

use crate::{mux, paths, sync, update};
use anyhow::{anyhow, bail, Context, Result};
use dwa_core::service::keys;
use serde::de::{MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

const PLUGIN: &str = include_str!("../../../claude/.claude-plugin/plugin.json");
const HOOKS: &str = include_str!("../../../claude/hooks/hooks.json");
/// The name of the plugin, and of the entry among the hooks of agy.
const NAME: &str = "dwa";
const TITLE: &str = "title";
const AGY_EVENTS: [&str; 3] = ["SessionStart", "PreInvocation", "Stop"];
const TITLE_KEPT: &str = "settings.json already has a title command, so dwa will not show when agy waits for a permission";

#[derive(clap::Args)]
pub struct Setup {
    /// Go on without asking
    #[arg(long, short)]
    yes: bool,
    /// Take the hooks away again; what dwa recorded stays
    #[arg(long, conflicts_with = "check")]
    remove: bool,
    /// Say whether the hooks are there and as this dwa writes them, and change nothing
    #[arg(long)]
    check: bool,
}

/// The folder of the person, where the agents look for it too: by the environment first.
pub fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    mux::env_nonempty(var).map(PathBuf::from).or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
}

fn program() -> Result<String> {
    let exe = update::exe()?;
    exe.to_str().map(str::to_string).ok_or_else(|| anyhow!("the path of this program, {}, is not text", exe.display()))
}

/// How things stand with the connection of one agent kind.
#[derive(Debug, PartialEq)]
enum Now {
    /// Its configuration folder is not there.
    NoAgent,
    Missing,
    /// There, but not what this dwa writes.
    Other,
    Same,
    /// The plugin from a marketplace does its work, and is removed with this command.
    OldPlugin(String),
}

/// The connection of one agent kind (@setup/connection).
struct Connection {
    kind: &'static str,
    now: Now,
    /// Every file it takes, with all it must hold.
    files: Vec<(PathBuf, String)>,
    /// Any note to tell the person alongside the connection's status.
    note: Option<&'static str>,
}

fn read(file: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

/// Writes a file whole or not at all, through a link to where it is.
fn write(file: &Path, text: &[u8]) -> Result<()> {
    let to = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let dir = to.parent().unwrap_or(Path::new("."));
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let part = dir.join(format!(".{name}.dwa-{}", std::process::id()));
    let done = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&part, text)).and_then(|_| {
        if let Ok(m) = std::fs::metadata(&to) {
            std::fs::set_permissions(&part, m.permissions())?;
        }
        std::fs::rename(&part, &to)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.with_context(|| format!("writing {}", file.display()))
}

// ------------------------------------------------------------------ Claude Code

fn claude_dir() -> Option<PathBuf> {
    mux::env_nonempty("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(home()?.join(".claude")))
}

/// The hooks of the plugin in `claude/`, run by `program` and by no shell (@setup/setup-program).
fn claude_files(dir: &Path, program: &str) -> Result<Vec<(PathBuf, String)>> {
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
/// (@setup/setup-old-plugin).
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

fn claude(program: &str) -> Result<Connection> {
    let kind = keys::CLAUDE;
    let Some(dir) = claude_dir().filter(|d| d.is_dir()) else { return Ok(Connection { kind, now: Now::NoAgent, files: Vec::new(), note: None }) };
    let files = claude_files(&dir, program)?;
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
    Ok(Connection { kind, now, files, note: None })
}

// ------------------------------------------------------------------ agy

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
        let text = read(file)?.unwrap_or_default();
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

/// `program` as a word of the shell agy hands a command to: `sh`, or `cmd.exe` on Windows.
fn shell_word(program: &str) -> String {
    if program.chars().all(|c| c.is_ascii_alphanumeric() || "/\\:._-".contains(c)) {
        program.to_string()
    } else if cfg!(windows) {
        format!("\"{program}\"")
    } else {
        format!("'{}'", program.replace('\'', r"'\''"))
    }
}

fn agy_entry(program: &str) -> Value {
    let hook = |event: &str| json!([{"type": "command", "command": format!("{} hook --agent agy {event}", shell_word(program)), "timeout": 10}]);
    Value::Object(AGY_EVENTS.iter().map(|e| (e.to_string(), hook(e))).collect())
}

fn agy_title_entry(program: &str) -> Value {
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
    let base = first.rsplit(['/', '\\']).next().unwrap_or("");
    let name = base.strip_suffix(".exe").unwrap_or(base);
    name == "dwa" && trimmed[first.len()..].trim_start().starts_with("hook")
}

fn agy_dir() -> Option<PathBuf> {
    home().map(|h| h.join(".gemini").join("config")).filter(|d| d.is_dir())
}

fn agy_settings_file() -> Option<PathBuf> {
    home().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"))
}

fn entry_now(raw: Option<&RawValue>, expected: &Value) -> Now {
    match raw {
        None => Now::Missing,
        Some(v) if serde_json::from_str::<Value>(v.get()).is_ok_and(|v| v == *expected) => Now::Same,
        Some(_) => Now::Other,
    }
}

fn agy(program: &str) -> Result<Connection> {
    let kind = keys::AGY;
    let Some(dir) = agy_dir() else { return Ok(Connection { kind, now: Now::NoAgent, files: Vec::new(), note: None }) };
    let hooks_file = dir.join("hooks.json");
    let (hooks_held, hooks_entry) = (Entries::read(&hooks_file)?, agy_entry(program));
    let hooks_now = entry_now(hooks_held.ours(NAME), &hooks_entry);

    let settings_file = agy_settings_file().context("no home folder")?;
    let settings_held = Entries::read(&settings_file)?;
    let title_entry = agy_title_entry(program);
    let other_title = settings_held.ours(TITLE).is_some_and(|v| !runs_dwa_hook(v));
    if other_title {
        return Ok(Connection {
            kind,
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
    Ok(Connection { kind, now, files, note: None })
}

// ------------------------------------------------------------------ the command

fn connections() -> Result<Vec<(&'static str, Result<Connection>)>> {
    let program = program()?;
    Ok(vec![(keys::CLAUDE, claude(&program)), (keys::AGY, agy(&program))])
}

fn put(c: &Connection) -> Result<()> {
    c.files.iter().try_for_each(|(f, text)| write(f, text.as_bytes()))
}

/// Writes again each connection that is there (@setup/update-after); what fails is left for
/// `dwa setup --check` to say.
pub fn refresh() -> Result<()> {
    for (_, c) in connections()? {
        if let Ok(c) = c {
            if c.now == Now::Other {
                put(&c)?;
            }
        }
    }
    Ok(())
}

pub fn command(s: Setup) -> Result<()> {
    if s.check {
        return check();
    }
    if s.remove {
        return remove();
    }
    let mut failed = 0;
    let mut todo = Vec::new();
    for (kind, c) in connections()? {
        match c {
            Err(e) => {
                failed += 1;
                eprintln!("{kind}: {e:#}");
            }
            Ok(c) => {
                if let Some(note) = c.note {
                    println!("{kind}: {note}");
                }
                match &c.now {
                    Now::NoAgent => println!("{kind}: not on this machine"),
                    Now::Same => println!("{kind}: connected already"),
                    Now::OldPlugin(remove) => println!("{kind}: not connected, since the plugin from the marketplace does the same: `{remove}`, then `dwa setup`"),
                    Now::Missing | Now::Other => todo.push(c),
                }
            }
        }
    }
    if !todo.is_empty() {
        if !s.yes {
            println!("dwa will write, so that these agents report to it:");
            todo.iter().flat_map(|c| &c.files).for_each(|(f, _)| println!("  {}", f.display()));
            print!("Go on? [y/N] ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                bail!("nothing was written (`dwa setup --yes` does not ask)");
            }
        }
        for c in &todo {
            match put(c) {
                Ok(()) => c.files.iter().for_each(|(f, _)| println!("{}: wrote {}", c.kind, f.display())),
                Err(e) => {
                    failed += 1;
                    eprintln!("{}: {e:#}", c.kind);
                }
            }
        }
        println!("agents you open from now on report to dwa");
    }
    if !sync::enabled(&paths::location()?) {
        println!("to share your sessions between machines: `dwa sync init <url>`, with a private git repository");
    }
    if failed > 0 {
        bail!("not every agent is connected");
    }
    Ok(())
}

/// @setup/setup-status
fn check() -> Result<()> {
    let mut wrong = false;
    for (kind, c) in connections()? {
        let mut note = None;
        let says = match c {
            Ok(c) => {
                note = c.note;
                match c.now {
                    Now::NoAgent => "not on this machine".to_string(),
                    Now::Missing => "not connected (`dwa setup`)".to_string(),
                    Now::Same => "connected".to_string(),
                    Now::OldPlugin(remove) => format!("connected by the plugin from the marketplace (`{remove}`, then `dwa setup`)"),
                    Now::Other => {
                        wrong = true;
                        "connected, but not as this dwa does it (`dwa setup`)".to_string()
                    }
                }
            }
            Err(e) => {
                wrong = true;
                format!("{e:#}")
            }
        };
        println!("{kind}: {says}");
        if let Some(note) = note {
            println!("{kind}: {note}");
        }
    }
    if wrong {
        bail!("a connection is not the one this dwa writes");
    }
    Ok(())
}

/// @setup/setup-remove
fn remove() -> Result<()> {
    let mut failed = false;
    let mut of = |kind: &str, done: Result<Option<PathBuf>>| match done {
        Ok(Some(at)) => println!("{kind}: removed from {}", at.display()),
        Ok(None) => println!("{kind}: not connected"),
        Err(e) => {
            failed = true;
            eprintln!("{kind}: {e:#}");
        }
    };
    of(keys::CLAUDE, remove_claude());
    of(keys::AGY, remove_agy());
    if failed {
        bail!("not every connection is removed");
    }
    Ok(())
}

fn remove_claude() -> Result<Option<PathBuf>> {
    let Some(dir) = claude_dir() else { return Ok(None) };
    let folder = dir.join("skills").join(NAME);
    let files = claude_files(&dir, "")?;
    let plugin: Option<Value> = read(&files[0].0)?.and_then(|t| serde_json::from_str(&t).ok());
    if plugin.is_none_or(|p| p["name"] != NAME) {
        return Ok(None);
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
    Ok(Some(folder))
}

fn remove_agy() -> Result<Option<PathBuf>> {
    let Some(hooks_file) = agy_dir().map(|d| d.join("hooks.json")) else { return Ok(None) };
    let hooks_held = Entries::read(&hooks_file)?;
    let settings_file = agy_settings_file().context("no home folder")?;
    let settings_held = Entries::read(&settings_file)?;
    let had_hooks = hooks_held.ours(NAME).is_some();
    let had_title = settings_held.ours(TITLE).is_some_and(runs_dwa_hook);
    if !had_hooks && !had_title {
        return Ok(None);
    }
    if had_hooks {
        write(&hooks_file, hooks_held.text(NAME, None)?.as_bytes())?;
    }
    if had_title {
        write(&settings_file, settings_held.text(TITLE, None)?.as_bytes())?;
    }
    Ok(Some(if had_hooks { hooks_file } else { settings_file }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hooks_of_claude_run_without_a_shell() {
        let files = claude_files(Path::new("/c"), "/x y/dwa").unwrap();
        assert!(files[0].0.ends_with("skills/dwa/.claude-plugin/plugin.json"));
        let hooks: Value = serde_json::from_str(&files[1].1).unwrap();
        for event in ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Stop", "SubagentStop", "SessionEnd"] {
            let hook = &hooks["hooks"][event][0]["hooks"][0];
            assert_eq!((&hook["command"], &hook["args"]), (&json!("/x y/dwa"), &json!(["hook", event])));
        }
        assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], "Agent|Task|Bash");
    }

    #[test]
    fn what_others_wrote_stays_to_the_letter() {
        let was = r#"{"z": {"n": 1.50,   "a":[ ]}, "dwa": 1, "b": null}"#;
        let held: Entries = serde_json::from_str(was).unwrap();
        assert_eq!(held.text(NAME, None).unwrap(), "{\n  \"z\": {\"n\": 1.50,   \"a\":[ ]},\n  \"b\": null\n}\n");
        let with = held.text(NAME, Some(&agy_entry("/x/dwa"))).unwrap();
        let again: Entries = serde_json::from_str(&with).unwrap();
        assert_eq!(again.text(NAME, Some(&agy_entry("/x/dwa"))).unwrap(), with);
        assert!(serde_json::from_str::<Entries>("[]").is_err());
    }

    #[test]
    #[cfg(not(windows))]
    fn a_path_is_one_word() {
        assert_eq!(shell_word("/usr/bin/dwa"), "/usr/bin/dwa");
        assert_eq!(shell_word("/it's here/dwa"), r"'/it'\''s here/dwa'");
    }
}
