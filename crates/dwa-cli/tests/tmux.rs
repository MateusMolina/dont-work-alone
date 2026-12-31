//! What dwa does to a real tmux: each test has a server of its own, and a second one whose window
//! is the terminal that shows it. Where there is no tmux they say so and pass, but in CI they fail.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const DWA: &str = env!("CARGO_BIN_EXE_dwa");

struct Server {
    name: String,
    root: PathBuf,
    env: Vec<(&'static str, &'static str)>,
}

impl Server {
    /// A program `name` that does nothing for a minute, and the file it makes once it runs. A script,
    /// for a copy of `sleep` does not run where that is one program with all others of coreutils.
    fn stand_in(&self, name: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let (file, started) = (self.root.join(name), self.root.join(format!("{name}.started")));
        std::fs::write(&file, format!("#!/usr/bin/env python3\nimport time\nopen({started:?}, 'w').close()\ntime.sleep(60)\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        (file, started)
    }

    fn new(name: &str) -> Option<Server> {
        if !Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) {
            assert!(std::env::var_os("CI").is_none(), "no tmux in CI: nothing would be tried");
            eprintln!("no tmux here: not tried");
            return None;
        }
        let name = format!("dwa-test-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(&name);
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["home", "claude", "work"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let line = format!("set -s focus-events on\nset -g default-shell /bin/sh\nrun-shell -b '{DWA} sidebar auto'\n");
        std::fs::write(root.join("tmux.conf"), line).unwrap();
        // Input just now, whether the screen of this machine is locked or not.
        std::fs::create_dir_all(root.join("home/.sidebar")).unwrap();
        std::fs::write(root.join("home/.sidebar/idle"), "0").unwrap();
        Some(Server { name, root, env: Vec::new() })
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy();
            if ["DWA_", "CLAUDE", "TMUX", "SSH_"].iter().any(|p| k.starts_with(p)) {
                c.env_remove(&*k);
            }
        }
        c.env("DWA_HOME", self.root.join("home")).env("CLAUDE_CONFIG_DIR", self.root.join("claude")).current_dir(self.root.join("work"));
        c.envs(self.env.iter().copied());
        c
    }

    fn run(&self, socket: &str, args: &[&str]) -> String {
        let o: Output = self.command("tmux").args(["-L", socket, "-f"]).arg(self.root.join(if socket == self.name { "tmux.conf" } else { "none" })).args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim_end().to_string()
    }

    fn tmux(&self, args: &[&str]) -> String {
        self.run(&self.name, args)
    }

    fn outer(&self) -> String {
        format!("{}-outer", self.name)
    }

    /// A server that was just ended refuses it until it is gone.
    fn start(&self) {
        let mut new = self.command("tmux");
        new.args(["-L", &self.name, "-f"]).arg(self.root.join("tmux.conf")).args(["new-session", "-d", "-s", "work", "-x", "160", "-y", "40"]);
        let new = std::cell::RefCell::new(new);
        self.until("tmux starts", || new.borrow_mut().output().is_ok_and(|o| o.status.success()));
    }

    /// A terminal that shows it.
    fn attach(&self) {
        std::fs::write(self.root.join("none"), "").unwrap();
        let show = format!("env -u TMUX tmux -L {} attach", self.name);
        self.run(&self.outer(), &["new-session", "-d", "-x", "160", "-y", "40", &show]);
        self.until("a terminal shows it", || !self.tmux(&["list-clients"]).is_empty());
    }

    /// A second terminal, that shows the session `session`.
    fn attach_to(&self, session: &str) {
        std::fs::write(self.root.join("none"), "").unwrap();
        let show = format!("env -u TMUX tmux -L {} attach -t {session}", self.name);
        self.run(&format!("{}2", self.outer()), &["new-session", "-d", "-x", "160", "-y", "40", &show]);
        self.until("a second terminal shows it", || self.tmux(&["list-clients"]).lines().count() == 2);
    }

    /// Two terminals that show the windows 0 and 1 of two grouped sessions, with a third window:
    /// their names, and the ids of the windows.
    fn two(&self) -> (Vec<String>, Vec<String>) {
        self.start();
        self.tmux(&["new-window", "-d", "-t", "work"]);
        self.tmux(&["new-window", "-d", "-t", "work"]);
        self.attach();
        self.tmux(&["new-session", "-d", "-t", "work", "-s", "other"]);
        self.until("a sidebar in each window", || self.sidebar().len() == 6);
        self.attach_to("other");
        self.tmux(&["select-window", "-t", "other:1"]);
        let clients = self.tmux(&["list-clients", "-F", "#{client_session} #{client_name}"]);
        let name = |session: &str| clients.lines().find_map(|l| l.strip_prefix(session)?.strip_prefix(' ')).unwrap().to_string();
        let windows = self.tmux(&["list-windows", "-t", "work", "-F", "#{window_id}"]);
        (vec![name("work"), name("other")], windows.lines().map(str::to_string).collect())
    }

    /// The session and the window each terminal shows.
    fn shown(&self, clients: &[String]) -> Vec<String> {
        let all = self.tmux(&["list-clients", "-F", "#{client_name} #{client_session} #{window_id}"]);
        clients.iter().filter_map(|c| all.lines().find_map(|l| l.strip_prefix(c.as_str())?.strip_prefix(' '))).map(str::to_string).collect()
    }

    /// A key typed in the terminal `n`, which counts as used then, a second apart.
    fn used(&self, n: usize) {
        let outer = if n == 0 { self.outer() } else { format!("{}2", self.outer()) };
        self.run(&outer, &["send-keys", "C-l"]);
        std::thread::sleep(Duration::from_secs(2));
    }

    fn detach(&self) {
        self.run(&self.outer(), &["kill-server"]);
        self.run(&format!("{}2", self.outer()), &["kill-server"]);
    }

    /// The widths of the panes of the sidebar.
    fn sidebar(&self) -> Vec<String> {
        let all = self.tmux(&["list-panes", "-a", "-F", "#{@dwa-sidebar-pane} #{pane_width}"]);
        all.lines().filter_map(|l| l.strip_prefix("1 ")).map(str::to_string).collect()
    }

    /// `q` at the sidebar, and once more at its screen.
    fn quit(&self) {
        self.key("q");
        self.until("the screen of q", || self.run(&self.outer(), &["capture-pane", "-p"]).contains("5 min more"));
        assert!(!self.sidebar().is_empty(), "one q quits nothing");
        self.run(&self.outer(), &["send-keys", "q"]);
    }

    /// A key typed at the sidebar, not in the instant in which its pane gets another size: that one
    /// can be lost, or come with the next.
    fn key(&self, key: &str) {
        std::thread::sleep(Duration::from_millis(300));
        let all = self.tmux(&["list-panes", "-a", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
        let id = all.lines().find_map(|l| l.strip_prefix("1 ")).expect("a sidebar").to_string();
        self.tmux(&["send-keys", "-t", &id, key]);
    }

    fn dwa(&self, args: &[&str]) -> Output {
        self.command(DWA).args(args).output().unwrap()
    }

    /// An agent in the first pane, that does not say when it ends.
    fn agent(&self) {
        self.inside(&["agent", "waiting", "--id", "a", "--open"]);
        let all = self.tmux(&["list-panes", "-a", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
        let pane = all.lines().find_map(|l| l.strip_prefix(' ')).expect("a pane").to_string();
        self.tmux(&["set-option", "-p", "-t", &pane, "@dwa-agent-session", "a"]);
        assert_eq!(self.agents(), 1);
        // Until dwa has seen it there.
        std::thread::sleep(Duration::from_secs(3));
    }

    fn agents(&self) -> usize {
        self.status()["agents"].as_array().map_or(99, Vec::len)
    }

    /// As from a pane of it.
    fn inside(&self, args: &[&str]) -> Output {
        let at = self.tmux(&["display-message", "-p", "-t", "work", "#{socket_path},#{pid},0"]);
        let all = self.tmux(&["list-panes", "-a", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
        let pane = all.lines().find_map(|l| l.strip_prefix(' ')).expect("a pane").to_string();
        self.command(DWA).env("TMUX", at).env("TMUX_PANE", pane).args(args).output().unwrap()
    }

    fn status(&self) -> Value {
        serde_json::from_slice(&self.dwa(&["status", "--json"]).stdout).unwrap_or(Value::Null)
    }

    fn runs(&self) -> bool {
        self.status()["clock"]["running"] == true
    }

    #[track_caller]
    fn until(&self, what: &str, is: impl Fn() -> bool) {
        let start = Instant::now();
        while !is() {
            if start.elapsed() >= Duration::from_secs(20) {
                let screen = if self.tmux(&["list-clients"]).is_empty() { String::new() } else { self.run(&self.outer(), &["capture-pane", "-p"]) };
                panic!("not in time: {what}\n{}\n{screen}", self.tmux(&["list-panes", "-a"]));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.detach();
        self.tmux(&["kill-server"]);
        // dwa outlives tmux by some seconds, to stop the clock; it needs its folder until then.
        std::thread::sleep(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn rule_start_with_tmux_and_no_agent_and_leave_the_clock_stops() {
    let Some(s) = Server::new("start") else { return };
    s.start();
    s.until("the sidebar without an agent", || s.sidebar() == ["30"]);
    s.attach();
    s.until("the clock runs", || s.runs());
    s.detach();
    s.until("detached it stands still", || !s.runs());
    s.attach();
    s.until("attached it runs again", || s.runs());
    s.agent();
    s.tmux(&["kill-server"]);
    s.until("with tmux the clock and the agent end", || !s.runs() && s.agents() == 0);
}

#[test]
fn rule_leave_a_tmux_started_again_at_once_does_not_keep_the_old_agents() {
    let Some(s) = Server::new("again") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar().len() == 1);
    s.agent();
    s.tmux(&["kill-server"]);
    s.start();
    s.until("the agent ended", || s.agents() == 0);
    s.attach();
    s.until("the new one counts", || s.runs());
}

#[test]
fn rule_leave_agents_end_with_tmux_after_quitting_too() {
    let Some(s) = Server::new("quit-end") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar().len() == 1);
    s.agent();
    s.key("q");
    s.until("it is gone", || s.sidebar().is_empty());
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(s.agents(), 1, "quitting closes none");
    s.tmux(&["kill-server"]);
    s.until("the agent ended", || s.agents() == 0);
}

#[test]
fn rule_quit_leaves_nothing_until_dwa() {
    let Some(s) = Server::new("quit") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar().len() == 1);
    s.attach();
    s.until("the clock runs", || s.runs());
    s.key("q");
    s.until("the screen", || s.run(&s.outer(), &["capture-pane", "-p"]).contains("5 min more"));
    s.run(&s.outer(), &["send-keys", "Escape"]);
    s.until("Esc takes it back", || !s.run(&s.outer(), &["capture-pane", "-p"]).contains("5 min more"));
    assert!(s.sidebar().len() == 1 && s.runs());
    s.quit();
    s.until("no pane, and the clock stands still", || s.sidebar().is_empty() && !s.runs());
    assert!(!s.tmux(&["show-hooks", "-g"]).contains("dwa") && !s.tmux(&["show-hooks", "-gw"]).contains("dwa"));
    assert!(!s.tmux(&["list-keys"]).contains("dwa"));
    s.inside(&["sidebar", "auto"]);
    s.tmux(&["new-window", "-d"]);
    std::thread::sleep(Duration::from_secs(2));
    assert!(s.sidebar().is_empty() && !s.runs(), "an agent that opens does not bring it back");
    s.inside(&[]);
    s.until("dwa does", || s.sidebar().len() == 2 && s.runs());
}

#[test]
fn rule_sync_once_when_quitting() {
    let Some(s) = Server::new("once") else { return };
    let remote = s.root.join("remote.git");
    let remote = remote.to_str().unwrap();
    assert!(s.command("git").args(["init", "-q", "--bare", "-b", "main", remote]).status().unwrap().success());
    assert!(s.dwa(&["sync", "init", remote]).status.success());
    let seen = || std::fs::read_to_string(s.root.join("home/.sync/.git/dwa-seen")).unwrap_or_default();
    let commits = || String::from_utf8_lossy(&s.command("git").args(["-C", remote, "rev-list", "--count", "main"]).output().unwrap().stdout).trim().parse::<u32>().unwrap_or(0);
    let screen = || s.run(&s.outer(), &["capture-pane", "-p"]);
    s.start();
    s.attach();
    s.until("the clock runs", || s.runs());
    // Until the stretch that began was sent.
    std::thread::sleep(Duration::from_secs(11));
    s.key("q");
    s.until("the screen of q", || screen().contains("5 min more"));
    let (before, sent) = (seen(), commits());
    assert!(before.contains("well") && sent > 0, "{before}");
    // A change that would go out within 8 seconds.
    assert!(s.dwa(&["agent", "waiting", "--id", "b", "--open"]).status.success());
    std::thread::sleep(Duration::from_secs(11));
    assert_eq!((seen(), commits()), (before, sent), "none begins while it asks");
    s.run(&s.outer(), &["send-keys", "q"]);
    s.until("the last one sent it", || seen().contains("last") && seen().contains("well"));
    assert_eq!(commits(), sent + 1);
}

/// Every turn fails here, on an agent that cannot be read, and drops what counts with its sync.
#[test]
fn rule_sync_when_quitting_after_a_turn_that_failed() {
    let Some(s) = Server::new("failed") else { return };
    let remote = s.root.join("remote.git");
    let remote = remote.to_str().unwrap();
    assert!(s.command("git").args(["init", "-q", "--bare", "-b", "main", remote]).status().unwrap().success());
    assert!(s.dwa(&["sync", "init", remote]).status.success());
    let seen = || std::fs::read_to_string(s.root.join("home/.sync/.git/dwa-seen")).unwrap_or_default();
    let screen = || s.run(&s.outer(), &["capture-pane", "-p"]);
    s.start();
    s.attach();
    s.until("the sidebar", || s.sidebar().len() == 1);
    for state in ["done", "closed"] {
        assert!(s.dwa(&["agent", state, "--id", "b", "--open"]).status.success());
    }
    let db = rusqlite::Connection::open(s.root.join("home/dwa.db")).unwrap();
    assert_eq!(db.execute("UPDATE agent SET since = 'x' WHERE id = 'b'", []).unwrap(), 1);
    let pane = s.tmux(&["list-panes", "-a", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let pane = pane.lines().find_map(|l| l.strip_prefix(' ')).expect("a pane").to_string();
    s.tmux(&["set-option", "-p", "-t", &pane, "@dwa-agent-session", "b"]);
    // Until a turn failed, and what it dropped has sent its own.
    std::thread::sleep(Duration::from_secs(4));
    let before = seen();
    s.quit();
    s.until("the last one, and the screen closes by itself", || seen() != before && s.sidebar().is_empty() && !screen().contains("dwa is off"));
    assert!(seen().contains("last") && seen().contains("well"), "{}", seen());
}

#[test]
fn rule_quit_five_minutes_more_and_who_waits() {
    let Some(s) = Server::new("asks") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar().len() == 1);
    s.attach();
    s.agent();
    let screen = || s.run(&s.outer(), &["capture-pane", "-p"]);
    let press = |key: &str| drop(s.run(&s.outer(), &["send-keys", key]));
    let more = || s.tmux(&["show-options", "-sqv", "@dwa-sidebar-more"]);
    s.key("q");
    s.until("it asks", || screen().contains("An agent waits for you"));
    press("Escape");
    s.until("it stays", || !screen().contains("An agent waits"));
    assert!(s.sidebar().len() == 1 && s.runs() && more().is_empty());
    s.key("q");
    s.until("it asks again", || screen().contains("An agent waits for you"));
    press("+");
    s.until("5 minutes more", || !more().is_empty());
    // Those of an earlier `+` count no more.
    s.inside(&["sidebar", "goodbye", "--again", "1"]);
    assert!(!screen().contains("An agent waits") && s.sidebar().len() == 1);
    // The minutes are over.
    let again = || drop(s.tmux(&["run-shell", "-b", &format!("DWA_HOME={} {DWA} sidebar goodbye --again {}", s.root.join("home").display(), more())]));
    // Another popup is in the way: it comes after it.
    s.tmux(&["run-shell", "-b", &format!("tmux -L {} display-popup -E 'echo in the way; sleep 3'", s.name)]);
    s.until("a popup", || screen().contains("in the way"));
    again();
    std::thread::sleep(Duration::from_secs(1));
    assert!(!screen().contains("An agent waits") && !more().is_empty());
    s.until("it asks by itself", || screen().contains("An agent waits for you"));
    // Keys count once none came for a moment.
    std::thread::sleep(Duration::from_millis(1700));
    // To close the terminal is no answer.
    s.detach();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(s.sidebar().len(), 1);
    s.attach();
    s.until("the clock runs again", || s.runs());
    s.key("q");
    s.until("it asks", || screen().contains("An agent waits for you"));
    press("q");
    s.until("it is off, and the screen closes by itself", || s.sidebar().is_empty() && !s.runs() && !screen().contains("5 min more") && !screen().contains("dwa is off"));
    assert_eq!(s.agents(), 1, "quitting closes none");
}

#[test]
fn rule_break_typing_does_not_end_it_and_a_key_pressed_again_and_again_does() {
    let Some(s) = Server::new("break") else { return };
    assert!(s.dwa(&["config", "set", "circle-length", "1"]).status.success());
    // Almost a circle, up to now.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let db = rusqlite::Connection::open(s.root.join("home/dwa.db")).unwrap();
    db.execute("INSERT INTO stretch VALUES ('s', 'm', 'me/web', NULL, NULL, ?1, ?2, ?2)", [now - 55, now]).unwrap();
    drop(db);
    let screen = || s.run(&s.outer(), &["capture-pane", "-p"]);
    let press = |key: &str| {
        s.run(&s.outer(), &["send-keys", key]);
        std::thread::sleep(Duration::from_millis(200));
    };
    s.start();
    s.attach();
    s.until("the screen of the break", || screen().contains("left of 10 min"));
    for _ in 0..8 {
        press("a");
        press("Space");
    }
    assert!(screen().contains("left of 10 min") && screen().contains("once you stop typing"), "{}", screen());
    for _ in 0..4 {
        press("Space");
    }
    s.until("it is over", || s.status()["break"].is_null() && !screen().contains("left of 10 min"));
}

#[test]
fn rule_close_x_wraps_up_all_that_runs_in_the_window() {
    let Some(s) = Server::new("close") else { return };
    s.start();
    s.attach();
    s.until("a sidebar", || s.sidebar().len() == 1);
    // Says that it was asked to end, and takes a moment for it.
    let polite = |name: &str| {
        let (file, out) = (s.root.join(format!("{name}.py")), s.root.join(format!("{name}.ended")));
        let code = format!("import signal, sys, time\ndef end(*_):\n    time.sleep(.5); open({out:?}, 'w').close(); sys.exit()\nsignal.signal(signal.SIGTERM, end)\nwhile True: time.sleep(.1)\n");
        std::fs::write(&file, code).unwrap();
        (format!("python3 {}", file.display()), out)
    };
    let ((one, one_ended), (two, two_ended)) = (polite("one"), polite("two"));
    let window = s.tmux(&["new-window", "-d", "-P", "-F", "#{window_id}", "-t", "work"]);
    s.until("a sidebar there too", || s.sidebar().len() == 2);
    let first = s.tmux(&["list-panes", "-t", &window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let first = first.lines().find_map(|l| l.strip_prefix(' ')).unwrap().to_string();
    let second = s.tmux(&["split-window", "-d", "-P", "-F", "#{pane_id}", "-t", &first]);
    s.tmux(&["send-keys", "-t", &first, &one, "Enter"]);
    s.tmux(&["send-keys", "-t", &second, &two, "Enter"]);
    let runs = |pane: &str| s.tmux(&["display-message", "-p", "-t", pane, "#{pane_current_command}"]).to_lowercase().contains("python");
    s.until("both run", || runs(&first) && runs(&second));
    std::thread::sleep(Duration::from_millis(500));
    // Suspended, it still ends.
    s.tmux(&["send-keys", "-t", &second, "C-z"]);
    s.until("one is suspended", || !runs(&second));
    let there = || s.tmux(&["list-windows", "-t", "work", "-F", "#{window_id}"]).contains(&window);
    s.tmux(&["select-window", "-t", &window]);
    let bar = s.tmux(&["list-panes", "-t", &window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let bar = bar.lines().find_map(|l| l.strip_prefix("1 ")).unwrap().to_string();
    s.tmux(&["select-pane", "-t", &bar]);
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("it says what runs", || s.tmux(&["capture-pane", "-p", "-t", &bar]).contains("again closes it"));
    std::thread::sleep(Duration::from_secs(1));
    assert!(there() && !one_ended.exists(), "one x closes nothing");
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("the window closes", || !there());
    assert!(one_ended.exists() && two_ended.exists(), "both ended by themselves");
}

#[test]
fn rule_close_what_is_suspended_beside_a_done_agent_asks_first() {
    let Some(s) = Server::new("close-beside") else { return };
    s.start();
    s.attach();
    s.until("a sidebar", || s.sidebar().len() == 1);
    s.agent();
    s.inside(&["agent", "done", "--id", "a"]);
    let window = s.tmux(&["display-message", "-p", "-t", "work", "#{window_id}"]);
    s.tmux(&["new-window", "-d", "-t", "work"]);
    let panes = s.tmux(&["list-panes", "-t", &window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let pane = |of: &str| panes.lines().find_map(|l| l.strip_prefix(of)).unwrap().to_string();
    let (main, bar) = (pane(" "), pane("1 "));
    let (file, ended) = (s.root.join("notes.py"), s.root.join("notes.ended"));
    std::fs::write(&file, format!("import signal, sys, time\ndef end(*_):\n    open({ended:?}, 'w').close(); sys.exit()\nsignal.signal(signal.SIGTERM, end)\nwhile True: time.sleep(.1)\n")).unwrap();
    s.tmux(&["send-keys", "-t", &main, &format!("python3 {}", file.display()), "Enter"]);
    let runs = |what: &str| s.tmux(&["display-message", "-p", "-t", &main, "#{pane_current_command}"]).to_lowercase().contains(what);
    s.until("it runs", || runs("python"));
    std::thread::sleep(Duration::from_millis(500));
    s.tmux(&["send-keys", "-t", &main, "C-z"]);
    s.until("it is suspended", || !runs("python"));
    let (claude, started) = s.stand_in("claude-in-front");
    s.tmux(&["send-keys", "-t", &main, &claude.display().to_string(), "Enter"]);
    s.until("the agent is in front", || started.exists());
    let there = || s.tmux(&["list-windows", "-t", "work", "-F", "#{window_id}"]).contains(&window);
    s.tmux(&["select-pane", "-t", &bar]);
    std::thread::sleep(Duration::from_secs(1));
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("it says what would be lost", || s.tmux(&["capture-pane", "-p", "-t", &bar]).split_whitespace().collect::<Vec<_>>().join(" ").contains("runs in it"));
    assert!(there() && !ended.exists());
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("the window closes", || !there());
    assert!(ended.exists(), "it was asked to end");
}

#[test]
fn rule_close_closes_nothing_when_one_agent_there_cannot_be_ended() {
    let Some(s) = Server::new("close-two") else { return };
    s.start();
    s.attach();
    s.until("a sidebar", || s.sidebar().len() == 1);
    s.agent();
    let window = s.tmux(&["display-message", "-p", "-t", "work", "#{window_id}"]);
    s.tmux(&["new-window", "-d", "-t", "work"]);
    // The second agent is marked in this window, and Claude Code runs it elsewhere.
    let second = s.tmux(&["split-window", "-d", "-P", "-F", "#{pane_id}", "-t", &window]);
    s.inside(&["agent", "waiting", "--id", "b", "--open"]);
    s.tmux(&["set-option", "-p", "-t", &second, "@dwa-agent-session", "b"]);
    // By its name a claude: dwa, which waits for its input until the test ends.
    let claude = s.root.join("claude-elsewhere");
    std::fs::copy(env!("CARGO_BIN_EXE_dwa"), &claude).unwrap();
    let mut elsewhere = Command::new(&claude).args(["hook", "Stop"]).env("DWA_HOME", s.root.join("elsewhere")).stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::fs::create_dir_all(s.root.join("claude/sessions")).unwrap();
    std::fs::write(s.root.join("claude/sessions/1.json"), format!(r#"{{"sessionId":"b","pid":{}}}"#, elsewhere.id())).unwrap();
    // The pane first in the list got the mark of whichever opened last.
    let first = s.tmux(&["list-panes", "-t", &window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let first = first.lines().filter_map(|l| l.strip_prefix(' ')).find(|p| *p != second).unwrap().to_string();
    s.tmux(&["set-option", "-p", "-t", &first, "@dwa-agent-session", "a"]);
    let bar = s.tmux(&["list-panes", "-t", &window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let bar = bar.lines().find_map(|l| l.strip_prefix("1 ")).unwrap().to_string();
    let says = |what: &str| s.tmux(&["capture-pane", "-p", "-t", &bar]).split_whitespace().collect::<Vec<_>>().join(" ").contains(what);
    s.tmux(&["select-pane", "-t", &bar]);
    std::thread::sleep(Duration::from_secs(1));
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("it names the other", || says("another agent runs in it"));
    s.tmux(&["send-keys", "-t", &bar, "x"]);
    s.until("it says why not", || says("close it where it runs"));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(s.agents(), 2, "neither is closed");
    assert!(s.tmux(&["list-windows", "-t", "work", "-F", "#{window_id}"]).contains(&window));
    assert!(elsewhere.try_wait().unwrap().is_none(), "it ran all the time");
    let _ = elsewhere.kill();
    let _ = elsewhere.wait();
}

#[test]
fn rule_thin_stays_when_tmux_starts_anew() {
    let Some(s) = Server::new("thin") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    s.key("a");
    s.until("thin", || s.sidebar() == ["3"]);
    assert!(s.runs(), "the clock goes on");
    s.quit();
    s.until("nothing", || s.sidebar().is_empty());
    s.inside(&[]);
    s.until("thin after quitting", || s.sidebar() == ["3"] && s.runs());
    s.tmux(&["kill-server"]);
    s.until("it stands still", || !s.runs());
    std::thread::sleep(Duration::from_secs(4));
    s.start();
    s.until("thin again", || s.sidebar() == ["3"]);
    s.key("a");
    s.until("wide", || s.sidebar() == ["30"]);
}

#[test]
fn rule_thin_a_narrow_window_leaves_the_others_wide() {
    let Some(s) = Server::new("narrow") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.tmux(&["resize-window", "-t", "work", "-x", "90"]);
    s.until("thin there", || s.sidebar() == ["3"]);
    s.key("t");
    std::thread::sleep(Duration::from_secs(1));
    s.tmux(&["resize-window", "-t", "work", "-x", "160"]);
    s.until("wide with room again", || s.sidebar() == ["30"]);
}

#[test]
fn rule_one_clock_none_in_a_tmux_reached_over_ssh() {
    let Some(mut s) = Server::new("ssh") else { return };
    s.env = vec![("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22")];
    s.start();
    std::thread::sleep(Duration::from_secs(2));
    assert!(s.sidebar().is_empty());
    let said = s.inside(&[]);
    assert!(!said.status.success() && String::from_utf8_lossy(&said.stderr).contains("over ssh"));
    assert!(s.sidebar().is_empty());
}

/// Of two terminals, the one used last is `last`; the other one is where it is done.
fn only_the_terminal_of_the_choice_changes(name: &str, last: usize, go: bool) {
    let Some(s) = Server::new(name) else { return };
    let (clients, windows) = s.two();
    let (chosen, target) = (1 - last, &windows[2]);
    let before = s.shown(&clients);
    assert_eq!(before, [format!("work {}", windows[0]), format!("other {}", windows[1])]);
    s.used(chosen);
    s.used(last);
    let panes = |window: &str, flag: &str| {
        let all = s.tmux(&["list-panes", "-t", window, "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
        all.lines().find_map(|l| l.strip_prefix(flag)).unwrap().to_string()
    };
    if go {
        // An agent in the third window, that dwa runs `go` for from the window of the terminal.
        let (here, agent) = (panes(&windows[chosen], " "), panes(target, " "));
        let at = s.tmux(&["display-message", "-p", "-t", "work", "#{socket_path},#{pid},0"]);
        let dwa = |pane: &str, args: &[&str]| s.command(DWA).env("TMUX", &at).env("TMUX_PANE", pane).args(args).output().unwrap();
        assert!(dwa(&agent, &["agent", "waiting", "--id", "a", "--open"]).status.success());
        assert!(dwa(&here, &["go", "a"]).status.success());
        assert_eq!(s.tmux(&["display-message", "-p", "-t", target, "#{pane_id}"]), agent, "the pane of the agent is the active one");
    } else {
        let sidebar = panes(&windows[chosen], "1 ");
        // The person is at the sidebar, and chooses from the top, whatever line it began at.
        s.tmux(&["select-pane", "-t", &sidebar]);
        std::thread::sleep(Duration::from_secs(1));
        for key in ["Up", "Up", "Up", "Down", "Down"] {
            s.tmux(&["send-keys", "-t", &sidebar, key]);
            std::thread::sleep(Duration::from_millis(200));
        }
        s.tmux(&["send-keys", "-t", &sidebar, "Enter"]);
    }
    let mut now = before.clone();
    now[chosen] = format!("{} {target}", ["work", "other"][chosen]);
    s.until("the terminal of the choice changes", || s.shown(&clients)[chosen] == now[chosen]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(s.shown(&clients), now, "and the other one does not");
}

#[test]
fn rule_windows_a_window_chosen_in_one_terminal_changes_only_it_whichever_was_used_last() {
    only_the_terminal_of_the_choice_changes("choose0", 0, false);
    only_the_terminal_of_the_choice_changes("choose1", 1, false);
}

#[test]
fn rule_windows_going_to_an_agent_changes_only_the_terminal_that_asks_whichever_was_used_last() {
    only_the_terminal_of_the_choice_changes("go0", 0, true);
    only_the_terminal_of_the_choice_changes("go1", 1, true);
}

#[test]
fn rule_session_hides_the_sidebar_in_one_session() {
    let Some(s) = Server::new("session") else { return };
    let out = s.dwa(&["sidebar", "session"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("not in tmux"));

    s.start();
    s.tmux(&["new-session", "-d", "-s", "other", "-x", "160", "-y", "40"]);
    s.until("both sessions have a sidebar", || s.sidebar() == ["30", "30"]);

    let has_bar = |session: &str| {
        s.tmux(&["list-panes", "-t", session, "-F", "#{@dwa-sidebar-pane}"]).lines().any(|l| l == "1")
    };
    let width_of = |session: &str| -> String {
        s.tmux(&["list-panes", "-t", session, "-F", "#{@dwa-sidebar-pane} #{pane_width}"])
            .lines()
            .find_map(|l| l.strip_prefix(' '))
            .unwrap_or_default()
            .to_string()
    };
    let in_session = |session: &str, args: &[&str]| {
        let at = s.tmux(&["display-message", "-p", "-t", session, "#{socket_path},#{pid},0"]);
        let pane = s
            .tmux(&["list-panes", "-t", session, "-F", "#{@dwa-sidebar-pane} #{pane_id}"])
            .lines()
            .find_map(|l| l.strip_prefix(' '))
            .expect("a pane in session")
            .to_string();
        s.command(DWA).env("TMUX", at).env("TMUX_PANE", pane).args(args).output().unwrap()
    };

    // Hide in `work`: only `work` loses it and gets its layout back.
    assert!(in_session("work", &["sidebar", "session"]).status.success());
    s.until("work loses its sidebar", || !has_bar("work") && has_bar("other"));
    assert_eq!(width_of("work"), "160");

    // A new window in `work` gets none either.
    s.tmux(&["new-window", "-d", "-t", "work"]);
    std::thread::sleep(Duration::from_secs(1));
    assert!(!has_bar("work"));

    // The clock counts on while `work` is hidden.
    s.attach();
    s.until("the clock runs while hidden", || s.runs());

    // Thin/wide on the other session does not bring it back to `work`.
    s.key("a");
    s.until("other is thin", || s.sidebar() == ["3"]);
    assert!(!has_bar("work"));
    s.key("a");
    s.until("other is wide", || s.sidebar() == ["30"]);
    assert!(!has_bar("work"));

    // Show `work` again (with `off` idempotent first, then toggle).
    assert!(in_session("work", &["sidebar", "session", "off"]).status.success());
    assert!(!has_bar("work"));
    assert!(in_session("work", &["sidebar", "session"]).status.success());
    s.until("work gets its sidebars back", || s.sidebar() == ["30", "30", "30"]);
    assert!(in_session("work", &["sidebar", "session", "on"]).status.success());

    // Grouped sessions: a shared window keeps the sidebar while one unmarked session shows it.
    assert!(in_session("work", &["sidebar", "session", "off"]).status.success());
    s.until("work is hidden again", || !has_bar("work") && has_bar("other"));
    s.tmux(&["new-session", "-d", "-t", "work", "-s", "grouped"]);
    s.until("grouped unmarked session keeps sidebar", || has_bar("work") && has_bar("grouped") && has_bar("other"));

    // No terminal shows `grouped`, so it is marked by hand.
    s.tmux(&["set-option", "-t", "grouped", "@dwa-sidebar-hidden", "1"]);
    assert!(in_session("other", &["sidebar", "place"]).status.success());
    s.until("all sharing sessions hidden removes sidebar", || !has_bar("work") && !has_bar("grouped") && has_bar("other"));

    // After `q`, no `@dwa-sidebar-hidden` mark is left on any session.
    s.quit();
    s.until("nothing left", || s.sidebar().is_empty());
    let marks = s.tmux(&["list-sessions", "-F", "#{@dwa-sidebar-hidden}"]);
    assert!(marks.lines().all(|l| l.is_empty()), "marks left: {marks:?}");
}

#[test]
fn rule_session_is_that_of_the_terminal_it_is_run_in() {
    let Some(s) = Server::new("hide-here") else { return };
    let (_, windows) = s.two();
    s.used(1);
    s.used(0);
    let all = s.tmux(&["list-panes", "-t", &windows[1], "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let pane = all.lines().find_map(|l| l.strip_prefix(' ')).unwrap();
    let at = s.tmux(&["display-message", "-p", "-t", "work", "#{socket_path},#{pid},0"]);
    assert!(s.command(DWA).env("TMUX", at).env("TMUX_PANE", pane).args(["sidebar", "session", "off"]).output().unwrap().status.success());
    // The one used last is `work`, but window 1 is on the terminal of `other`.
    assert_eq!(s.tmux(&["list-sessions", "-F", "#{session_name}#{@dwa-sidebar-hidden}"]), "other1\nwork");
    s.tmux(&["kill-session", "-t", "other"]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(s.sidebar(), ["30", "30", "30"], "`work` keeps it when the other is closed");
}

#[test]
fn changing_pane_does_not_lay_out_again() {
    let Some(s) = Server::new("focus") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    let other = s.tmux(&["split-window", "-v", "-t", "%0", "-P", "-F", "#{pane_id}"]);
    assert!(!other.is_empty());
    std::thread::sleep(Duration::from_secs(1));
    s.tmux(&["set-hook", "-g", "window-layout-changed[9999]", "set-option -g @test-laid-out 1"]);
    s.tmux(&["select-pane", "-t", "%0"]);
    std::thread::sleep(Duration::from_millis(500));
    s.tmux(&["select-pane", "-t", &other]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(s.tmux(&["show-option", "-gqv", "@test-laid-out"]), "");
}

#[test]
fn floating_pane_stays_when_the_sidebar_comes_goes_and_gets_thin() {
    let Some(s) = Server::new("floating") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    let float = s.tmux(&["new-pane", "-d", "-P", "-F", "#{pane_id}"]);
    if float.is_empty() {
        eprintln!("no new-pane here: not tried");
        return;
    }
    let pos = || s.tmux(&["display-message", "-p", "-t", &float, "#{pane_width}x#{pane_height} #{pane_left},#{pane_top}"]);
    let initial = pos();
    s.key("a");
    s.until("thin", || s.sidebar() == ["3"]);
    assert_eq!(pos(), initial);
    s.key("a");
    s.until("wide", || s.sidebar() == ["30"]);
    assert_eq!(pos(), initial);
    s.attach();
    s.until("it draws", || s.runs());
    s.quit();
    s.until("nothing", || s.sidebar().is_empty());
    assert_eq!(pos(), initial);
    s.inside(&[]);
    s.until("the sidebar comes", || s.sidebar() == ["30"]);
    assert_eq!(pos(), initial);
}

/// The sidebar floats in a window 160 columns wide, with a terminal that shows it; none where tmux
/// has no floating panes.
fn floating(name: &str) -> Option<Server> {
    let s = Server::new(name)?;
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    let floats = !s.tmux(&["display-message", "-p", "-t", "work", "#{pane_floating_flag}"]).is_empty();
    s.key("f");
    if floats {
        s.until("it floats", || s.float().is_some());
        return Some(s);
    }
    // ::float, without floating panes.
    s.until("it says why", || s.run(&s.outer(), &["capture-pane", "-p"]).contains("no floating panes"));
    assert_eq!(s.sidebar(), ["30"]);
    None
}

impl Server {
    /// Left, top, right, bottom of the floating sidebar in the window looked at: the columns and lines
    /// outside its border.
    fn float(&self) -> Option<[i32; 4]> {
        let all = self.tmux(&["list-panes", "-t", "work", "-F", "#{@dwa-sidebar-pane}#{pane_floating_flag} #{pane_left} #{pane_top} #{pane_width} #{pane_height} #{window_width} #{window_height}"]);
        let n: Vec<i32> = all.lines().find_map(|l| l.strip_prefix("11 "))?.split(' ').map(|n| n.parse().unwrap()).collect();
        Some([n[0] - 1, n[1] - 1, n[4] - n[0] - n[2] - 1, n[5] - n[1] - n[3] - 1])
    }

    /// The widths of the panes that are not the sidebar, and which is active; of the window looked at.
    fn others(&self) -> Vec<String> {
        let all = self.tmux(&["list-panes", "-t", "work", "-F", "#{@dwa-sidebar-pane} #{pane_width}#{?pane_active,*,}"]);
        all.lines().filter_map(|l| l.strip_prefix(' ')).map(str::to_string).collect()
    }

    fn move_float(&self, x: &str, y: &str) {
        let id = self.tmux(&["display-message", "-p", "-t", "work", "#{P:#{?#{@dwa-sidebar-pane},#{pane_id},}}"]);
        self.tmux(&["move-pane", "-t", &id, "-X", x, "-Y", y]);
    }

    fn type_keys(&self, keys: &[&str]) {
        self.run(&self.outer(), &[&["send-keys"], keys].concat());
    }
}

#[test]
fn rule_float_over_the_panes_which_have_all_the_room() {
    let Some(s) = floating("float") else { return };
    s.until("the shell has it all", || s.others() == ["160*"] && s.sidebar() == ["30"]);
    let [_, top, right, bottom] = s.float().unwrap();
    assert_eq!((top, right), (0, 0));
    assert!(bottom > 10, "as tall as what it shows: {bottom}");
    s.key("a");
    s.until("thin at the right edge", || s.sidebar() == ["3"] && s.float().is_some_and(|f| f[2] == 0));
    assert_eq!(s.others(), ["160*"]);
    s.key("a");
    s.until("wide", || s.sidebar() == ["30"]);
    std::thread::sleep(Duration::from_secs(1));
    let before = s.float().unwrap()[3];
    s.key("t");
    s.until("taller while it asks", || s.float().unwrap()[3] == before - 3);
    s.key("Escape");
    s.until("and not after", || s.float().unwrap()[3] == before);
    s.tmux(&["resize-window", "-t", "work", "-x", "80"]);
    s.until("a narrow window", || s.others()[0].starts_with("80"));
    assert_eq!(s.sidebar(), ["30"]);
    s.tmux(&["resize-window", "-t", "work", "-x", "160"]);
    s.key("f");
    s.until("beside", || s.float().is_none() && s.sidebar() == ["30"] && s.others()[0].starts_with("129"));
    s.key("f");
    s.until("floating", || s.float().is_some());
    s.quit();
    s.until("nothing", || s.sidebar().is_empty() && s.others() == ["160*"]);
}

#[test]
fn rule_float_where_the_person_put_it_in_every_window_and_after_a_restart() {
    let Some(s) = floating("spot") else { return };
    s.tmux(&["new-window", "-d", "-t", "work"]);
    s.until("in both", || s.sidebar().len() == 2);
    s.until("as tall as what it shows", || s.float().is_some_and(|f| f[3] > 25));
    std::thread::sleep(Duration::from_secs(1));
    let [left, top, _, bottom] = s.float().unwrap();
    s.move_float(&(left - 1).to_string(), &(top + bottom).to_string());
    s.until("moved", || s.float().is_some_and(|f| f[2..] == [1, 0]));
    // Nothing else happens in tmux: it notices by itself.
    let kept = s.root.join("home/.sidebar/spot");
    s.until("noticed", || std::fs::read_to_string(&kept).is_ok_and(|k| k.starts_with("right bottom 1 0 ")));
    s.tmux(&["select-window", "-t", "work:1"]);
    s.until("there in the other window", || s.float().is_some_and(|f| f[2..] == [1, 0]));
    s.tmux(&["resize-window", "-t", "work:1", "-x", "320", "-y", "80"]);
    s.until("in a larger one", || s.float().is_some_and(|f| f[0] > 200 && f[2..] == [1, 0]));
    s.tmux(&["resize-window", "-t", "work:1", "-x", "20", "-y", "8"]);
    s.until("with no room for it", || s.float().is_some_and(|f| f == [0; 4]));
    s.tmux(&["kill-server"]);
    s.until("it stands still", || !s.runs());
    std::thread::sleep(Duration::from_secs(4));
    s.start();
    s.until("there again", || s.float().is_some_and(|f| f[2..] == [1, 0]));
}

#[test]
fn rule_float_goes_with_the_last_pane_of_its_window() {
    let Some(s) = floating("last") else { return };
    s.tmux(&["new-window", "-t", "work"]);
    s.until("in both", || s.sidebar().len() == 2);
    s.type_keys(&["exit", "Enter"]);
    s.until("the window is gone", || s.tmux(&["list-windows", "-t", "work"]).lines().count() == 1);
    assert_eq!(s.others(), ["160*"]);
}

fn there_and_back(s: &Server) {
    s.tmux(&["split-window", "-h", "-t", "work"]);
    let right = s.tmux(&["display-message", "-p", "-t", "work", "#{pane_id}"]);
    let active = |what: &str| s.tmux(&["display-message", "-p", "-t", "work", what]);
    let there = || active("#{@dwa-sidebar-pane}") == "1";
    s.until("the sidebar knows of it", || s.tmux(&["list-panes", "-t", "work", "-F", "#{@dwa-sidebar-others}"]).contains('2'));
    s.type_keys(&["C-b", "a"]);
    s.until("at the sidebar", there);
    s.type_keys(&["C-b", "a"]);
    s.until("back", || active("#{pane_id}") == right);
    for back in [&["Escape"][..], &["C-b", "a"]] {
        s.tmux(&["split-window", "-t", &right]);
        let gone = active("#{pane_id}");
        s.type_keys(&["C-b", "a"]);
        s.until("at the sidebar", there);
        s.tmux(&["kill-pane", "-t", &gone]);
        std::thread::sleep(Duration::from_secs(1));
        if !there() {
            s.type_keys(&["C-b", "a"]);
            s.until("at the sidebar again", there);
        }
        s.type_keys(back);
        s.until("at another pane, when that one is gone", || !there());
    }
}

#[test]
fn rule_go_there_and_back() {
    let Some(s) = Server::new("go") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    there_and_back(&s);
}

#[test]
fn rule_go_there_and_back_while_it_floats() {
    let Some(s) = floating("gofloat") else { return };
    there_and_back(&s);
}

fn window_chosen(s: &Server) {
    s.tmux(&["split-window", "-h", "-t", "work"]);
    s.tmux(&["split-window", "-t", "work"]);
    // Neither the first nor the last of the panes.
    let panes = s.tmux(&["list-panes", "-t", "work", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let mine = panes.lines().filter_map(|l| l.strip_prefix(' ')).nth(1).unwrap().to_string();
    s.tmux(&["select-pane", "-t", &mine]);
    let active = |what: &str| s.tmux(&["display-message", "-p", "-t", "work", what]);
    let there = || active("#{@dwa-sidebar-pane}") == "1";
    s.type_keys(&["C-b", "a"]);
    s.until("at the sidebar", there);
    s.type_keys(&["C-b", "0"]);
    s.until("in the window, where one was", || active("#{pane_id}") == mine);
    // Chosen from another window, too.
    s.type_keys(&["C-b", "a"]);
    s.until("at the sidebar again", there);
    s.tmux(&["new-window", "-t", "work"]);
    s.until("a sidebar there too", || s.sidebar().len() == 2);
    s.type_keys(&["C-b", "0"]);
    s.until("not at its sidebar", || active("#{window_index} #{pane_id}") == format!("0 {mine}"));
    // Where no sidebar is active, nothing else is.
    s.type_keys(&["C-b", "0"]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(active("#{pane_id}"), mine);
}

#[test]
fn rule_go_a_window_chosen_is_gone_to_and_not_its_sidebar() {
    let Some(s) = Server::new("chosen") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    window_chosen(&s);
    s.quit();
    s.until("off", || s.sidebar().is_empty());
    assert!(!s.tmux(&["show-hooks", "-g"]).contains("dwa"), "nothing of it is left");
}

#[test]
fn rule_go_a_window_chosen_is_gone_to_while_it_floats() {
    let Some(s) = floating("chosenfloat") else { return };
    window_chosen(&s);
}

#[test]
fn rule_go_a_window_chosen_in_any_way_and_with_any_setup() {
    let Some(s) = Server::new("anyway") else { return };
    let conf = std::fs::read_to_string(s.root.join("tmux.conf")).unwrap();
    let own = "set -g prefix C-x\nset -g base-index 5\nset -g pane-base-index 3\nset -g mouse on\nset -g status-left ''\nset -g mode-keys vi\n\
        bind -n M-w select-window -t :=5\nset-hook -g after-select-window 'set -g @mine 1'\nset-hook -g client-session-changed[3] 'set -g @mine 1'\n";
    std::fs::write(s.root.join("tmux.conf"), format!("{own}{conf}")).unwrap();
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    s.tmux(&["split-window", "-h", "-t", "work"]);
    s.tmux(&["split-window", "-t", "work"]);
    let panes = s.tmux(&["list-panes", "-t", "work:5", "-F", "#{@dwa-sidebar-pane} #{pane_id}"]);
    let mine = panes.lines().filter_map(|l| l.strip_prefix(' ')).nth(1).unwrap().to_string();
    let bar = panes.lines().find_map(|l| l.strip_prefix("1 ")).unwrap().to_string();
    s.tmux(&["new-window", "-d", "-t", "work"]);
    s.tmux(&["new-session", "-d", "-s", "zother", "-x", "160", "-y", "40"]);
    s.until("a sidebar in each", || s.sidebar().len() == 3);
    let shown = || s.tmux(&["list-clients", "-F", "#{session_name}:#{window_index} #{pane_id}"]);
    let click = "\u{1b}[<0;2;40M\u{1b}[<0;2;40m";
    // What is typed, from which window of which session.
    let ways: [(&str, &str, &[&str]); 9] = [
        ("its number", "work:5", &["C-x", "5"]),
        ("a key of their own", "work:5", &["M-w"]),
        ("a click on its name", "work:5", &[click]),
        ("the list of windows", "work:5", &["C-x", "w", "Enter"]),
        ("its number, from another", "work:6", &["C-x", "5"]),
        ("the next one", "work:6", &["C-x", "n"]),
        ("the one before", "work:6", &["C-x", "p"]),
        ("a click, from another", "work:6", &[click]),
        ("another session", "zother:5", &["C-x", "("]),
    ];
    for (way, from, keys) in ways {
        s.tmux(&["select-window", "-t", "work:5"]);
        s.tmux(&["select-pane", "-t", &mine]);
        if from.starts_with("work") {
            s.tmux(&["select-window", "-t", from]);
        }
        s.tmux(&["switch-client", "-t", from]);
        std::thread::sleep(Duration::from_millis(300));
        s.tmux(&["select-pane", "-t", &bar]);
        s.until("the sidebar is active", || s.tmux(&["display-message", "-p", "-t", &bar, "#{pane_active}"]) == "1");
        for key in keys {
            let args = if key.starts_with('\u{1b}') { vec!["send-keys", "-l", key] } else { vec!["send-keys", key] };
            s.run(&s.outer(), &args);
            std::thread::sleep(Duration::from_millis(200));
        }
        s.until(way, || shown() == format!("work:5 {mine}"));
    }
    assert_eq!(s.tmux(&["show-option", "-gqv", "@mine"]), "1", "their hooks run");
    s.quit();
    s.until("off", || s.sidebar().is_empty());
    let left = s.tmux(&["show-hooks", "-g"]);
    assert!(!left.contains("dwa") && left.contains("@mine"), "only theirs are left: {left}");
}

#[test]
fn rule_go_a_new_dwa_sets_its_key_in_a_tmux_that_runs() {
    let Some(s) = Server::new("newkey") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar() == ["30"]);
    s.attach();
    s.until("it draws", || s.runs());
    let hooked = || s.tmux(&["show-hooks", "-g", "after-select-window"]).contains("pane_last");
    // As an older one left it.
    s.tmux(&["bind-key", "-T", "prefix", "a", "display-message", "@dwa-sidebar-pane"]);
    s.tmux(&["set-hook", "-gu", "after-select-window[7078]"]);
    assert!(!hooked());
    std::fs::write(s.root.join("home/.sidebar/renewed"), "another").unwrap();
    s.until("its own again", hooked);
    s.until("the key", || s.tmux(&["list-keys", "-T", "prefix"]).lines().any(|l| l.contains(" a ") && l.contains("pane_last")));
}

#[test]
fn rule_float_settles_whatever_the_borders_are_and_a_resize_is_no_move() {
    let Some(s) = floating("settles") else { return };
    std::thread::sleep(Duration::from_secs(2));
    let kept = s.root.join("home/.sidebar/spot");
    s.tmux(&["set-hook", "-g", "window-layout-changed[1]", "set-option -ga @test-laid-out x"]);
    s.tmux(&["resize-window", "-t", "work", "-x", "100", ";", "resize-window", "-t", "work", "-x", "160"]);
    s.until("back at the edge", || s.float().is_some_and(|f| f[2] == 0));
    for (option, value) in [("pane-border-lines", "none"), ("pane-border-status", "top")] {
        s.tmux(&["set-option", "-g", option, value]);
        s.key("a");
        s.until("thin", || s.sidebar() == ["3"]);
        s.key("a");
        s.until("wide", || s.sidebar() == ["30"]);
        std::thread::sleep(Duration::from_secs(1));
        s.tmux(&["set-option", "-g", "@test-laid-out", ""]);
        std::thread::sleep(Duration::from_secs(5));
        let times = s.tmux(&["show-option", "-gqv", "@test-laid-out"]).len();
        assert!(times <= 1, "{option}: laid out {times} times");
        assert_eq!(s.float().map(|f| f[2]), Some(0));
    }
    assert!(!kept.exists(), "nobody moved it");
}

#[test]
fn rule_float_moved_thin_it_has_its_width_when_wide() {
    let Some(s) = floating("moved-thin") else { return };
    s.key("a");
    s.until("thin", || s.sidebar() == ["3"]);
    std::thread::sleep(Duration::from_secs(1));
    s.move_float("20", "3");
    s.key("a");
    s.until("wide, where it was put", || s.sidebar() == ["30"] && s.float().is_some_and(|f| f[..2] == [20, 3]));
}

#[test]
fn rule_float_is_dragged_to_where_the_person_lets_go() {
    let Some(s) = floating("drag") else { return };
    s.tmux(&["set-option", "-g", "mouse", "on"]);
    std::thread::sleep(Duration::from_secs(1));
    let mouse = |what: &str, x: i32, y: i32, end: &str| s.run(&s.outer(), &["send-keys", "-l", &format!("\u{1b}[<{what};{x};{y}{end}")]);
    mouse("0", 140, 1, "M");
    for step in 1..=30 {
        mouse("32", 140 - 2 * step, 1 + step / 6, "M");
        // It gets another height meanwhile.
        if step == 10 {
            s.tmux(&["split-window", "-d", "-t", "work"]);
            s.tmux(&["new-window", "-d", "-t", "work"]);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    mouse("0", 80, 6, "m");
    s.until("where it was let go", || s.float().is_some_and(|f| f[..2] == [68, 5]));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(s.float().map(|f| [f[0], f[1]]), Some([68, 5]));
}
