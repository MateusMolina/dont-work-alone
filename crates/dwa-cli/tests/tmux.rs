//! What dwa does to a real tmux: each test has a server of its own, and a second one whose window
//! is the terminal that shows it. Where there is no tmux they say so and pass.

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
    fn new(name: &str) -> Option<Server> {
        if !Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success()) {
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

    fn detach(&self) {
        self.run(&self.outer(), &["kill-server"]);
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

    /// A key typed at the sidebar.
    fn key(&self, key: &str) {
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
fn r_start_with_tmux_and_no_agent_and_r_leave_the_clock_stops() {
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
fn r_leave_a_tmux_started_again_at_once_does_not_keep_the_old_agents() {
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
fn r_leave_agents_end_with_tmux_after_quitting_too() {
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
fn r_leave_a_finished_agent_in_the_background_is_closed() {
    let Some(s) = Server::new("behind") else { return };
    s.start();
    s.until("the sidebar", || s.sidebar().len() == 1);
    s.attach();
    s.until("the clock runs", || s.runs());
    let says = |state: &str, id: &str| assert!(s.dwa(&["agent", state, "--id", id, "--open"]).status.success());
    let open = || {
        let mut ids: Vec<String> = s.status()["agents"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    // In a window, though done.
    s.agent();
    s.inside(&["agent", "done", "--id", "a"]);
    for (state, id) in [("done", "b"), ("working", "c"), ("waiting", "d")] {
        says(state, id);
    }
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(open(), ["a", "b", "c", "d"], "none is closed while dwa is on");
    s.quit();
    s.until("the finished one is closed", || open() == ["a", "c", "d"]);
    says("done", "b");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(open(), ["a", "b", "c", "d"], "it is back when it goes on");
    s.tmux(&["kill-server"]);
    s.until("with tmux too, and that of the window", || open() == ["c", "d"]);
}

#[test]
fn r_quit_leaves_nothing_until_dwa() {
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
fn r_sync_once_when_quitting() {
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

#[test]
fn r_quit_five_minutes_more_and_who_waits() {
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
fn r_thin_stays_when_tmux_starts_anew() {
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
fn r_thin_a_narrow_window_leaves_the_others_wide() {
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
fn r_one_clock_none_in_a_tmux_reached_over_ssh() {
    let Some(mut s) = Server::new("ssh") else { return };
    s.env = vec![("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22")];
    s.start();
    std::thread::sleep(Duration::from_secs(2));
    assert!(s.sidebar().is_empty());
    let said = s.inside(&[]);
    assert!(!said.status.success() && String::from_utf8_lossy(&said.stderr).contains("over ssh"));
    assert!(s.sidebar().is_empty());
}
