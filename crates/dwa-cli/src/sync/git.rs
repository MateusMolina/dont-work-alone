//! The system `git`, so the user's own credentials (SSH agent, credential helper) just work.
//! Every call has a timeout and never prompts: a sync runs in the background of the TUI.

use anyhow::{anyhow, bail, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LOCAL: Duration = Duration::from_secs(30);
const NETWORK: Duration = Duration::from_secs(60);

pub struct Git {
    dir: PathBuf,
    /// `GIT_SSH_COMMAND` for network calls: ssh in batch mode, unless the user configured ssh for git.
    ssh: Option<&'static str>,
}

pub struct Output {
    pub ok: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    /// What went wrong, in git's words: its first `fatal:`/`error:` line (the advice that
    /// follows is generic), else the last line.
    pub fn why(&self) -> String {
        let lines: Vec<&str> = self.stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let line = lines.iter().find(|l| l.starts_with("fatal:") || l.starts_with("error:")).or(lines.last()).copied().unwrap_or("failed");
        line.trim_start_matches("fatal:").trim_start_matches("error:").trim().to_string()
    }
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Git {
        let mut g = Git { dir: dir.into(), ssh: None };
        let configured = std::env::var_os("GIT_SSH_COMMAND").is_some()
            || std::env::var_os("GIT_SSH").is_some()
            || g.exec(&["config", "--get", "core.sshCommand"], LOCAL).is_ok_and(|o| o.ok);
        if !configured {
            g.ssh = Some("ssh -o BatchMode=yes");
        }
        g
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(&self.dir);
        // Never sign (a pinentry would hang), never convert line endings, no fsmonitor daemons.
        c.args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", "-c", "core.fsmonitor=false"]);
        c.args(args);
        c.env("GIT_TERMINAL_PROMPT", "0");
        if let Some(ssh) = self.ssh {
            c.env("GIT_SSH_COMMAND", ssh);
        }
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Runs git; `Err` only when it couldn't run or timed out.
    pub fn exec(&self, args: &[&str], timeout: Duration) -> Result<Output> {
        let mut child = self.command(args).spawn().map_err(|e| anyhow!("can't run git ({e}): is it installed?"))?;
        // Read both pipes on threads, so a large output (a database blob) can't fill a pipe and stall git.
        let mut out = child.stdout.take().expect("piped");
        let mut err = child.stderr.take().expect("piped");
        let out_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            b
        });
        let err_t = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if start.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                bail!("git {} timed out after {}s", args.first().unwrap_or(&""), timeout.as_secs());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Ok(Output { ok: status.success(), stdout: out_t.join().unwrap_or_default(), stderr: err_t.join().unwrap_or_default() })
    }

    /// A local command that must succeed; returns its trimmed stdout.
    pub fn run(&self, args: &[&str]) -> Result<String> {
        let o = self.exec(args, LOCAL)?;
        if !o.ok {
            bail!("git {}: {}", args.first().unwrap_or(&""), o.why());
        }
        Ok(o.text())
    }

    /// A network command (fetch, push); the caller decides what a failure means.
    pub fn net(&self, args: &[&str]) -> Result<Output> {
        self.exec(args, NETWORK)
    }

    /// `git rev-parse --verify` of a ref, or None if it doesn't exist.
    pub fn rev(&self, name: &str) -> Result<Option<String>> {
        let o = self.exec(&["rev-parse", "--verify", "-q", &format!("{name}^{{commit}}")], LOCAL)?;
        Ok(o.ok.then(|| o.text()).filter(|s| !s.is_empty()))
    }

    /// The bytes of `<commit>:<path>`, or None if the file isn't there.
    pub fn blob(&self, spec: &str) -> Result<Option<Vec<u8>>> {
        let o = self.exec(&["cat-file", "blob", spec], LOCAL)?;
        Ok(o.ok.then_some(o.stdout))
    }
}

/// `git clone`, attached to the terminal: the first contact with a server may need a yes
/// (an SSH host key), which is the user's to give.
pub fn clone(url: &str, into: &Path) -> Result<()> {
    let status = Command::new("git")
        .args(["clone", "--quiet", "--", url])
        .arg(into)
        .status()
        .map_err(|e| anyhow!("can't run git ({e}): is it installed?"))?;
    if !status.success() {
        bail!("git clone {url} failed (see above): check the URL, and that `git clone {url}` works from this shell");
    }
    Ok(())
}
