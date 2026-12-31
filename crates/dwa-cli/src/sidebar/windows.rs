//! In WSL Windows knows when the last input was, and whether the screen is locked. Its own
//! PowerShell is asked, by one that runs on, for each start takes a while. All of it happens in
//! threads of its own: what is asked here never waits, and whatever goes wrong only means that it
//! is not known, never that the person is away.

use super::away::Signs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// It is read from the standard input: no policy for script files is in the way, and no quoting.
const SCRIPT: &str = include_str!("idle.ps1");
const POWERSHELL: &str = "Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

struct Times {
    /// The first word may take long, where an antivirus looks at it first.
    first: Duration,
    /// It speaks every 2 seconds: after this long without a word what it said is not known any more.
    fresh: Duration,
    /// ...and after this long it is ended.
    silent: Duration,
    /// Tried again after this long, when no way worked.
    again: Duration,
    /// It ends when nobody asked for this long.
    asked: Duration,
}

const TIMES: Times = Times {
    first: Duration::from_secs(30),
    fresh: Duration::from_secs(10),
    silent: Duration::from_secs(20),
    again: Duration::from_secs(600),
    asked: Duration::from_secs(60),
};

#[derive(Clone, Debug, PartialEq)]
enum Said {
    Signs(Signs, Instant),
    /// Why it is not known.
    No(String),
}

struct Shared {
    asked: Instant,
    said: Option<Said>,
    /// Its thread ended.
    over: bool,
}

type Helper = Arc<Mutex<Shared>>;

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this Linux runs in WSL.
pub fn wsl() -> bool {
    static WSL: OnceLock<bool> = OnceLock::new();
    *WSL.get_or_init(|| {
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        // One may build a kernel of another name.
        kernel.to_lowercase().contains("microsoft") || std::env::var_os("WSL_DISTRO_NAME").is_some() || Path::new("/run/WSL").exists()
    })
}

fn helper() -> Helper {
    static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
    let mut helper = held(&HELPER);
    if let Some(h) = helper.as_ref() {
        let mut s = held(h);
        s.asked = Instant::now();
        if !s.over {
            drop(s);
            return h.clone();
        }
    }
    helper.insert(start(powershell, sockets, TIMES)).clone()
}

/// What Windows said last; none while that is not known.
pub fn signs() -> Option<Signs> {
    known(&held(&helper()), TIMES.fresh)
}

fn known(s: &Shared, fresh: Duration) -> Option<Signs> {
    match &s.said {
        Some(Said::Signs(signs, at)) if at.elapsed() < fresh => Some(Signs { idle: signs.idle + at.elapsed().as_secs() as i64, ..*signs }),
        _ => None,
    }
}

/// Whether Windows says it, or why not: waits for its first word.
pub fn check() -> Result<(), String> {
    let since = Instant::now();
    while since.elapsed() < TIMES.first {
        match held(&helper()).said.clone() {
            Some(Said::Signs(..)) => return Ok(()),
            Some(Said::No(why)) => return Err(why),
            None => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("PowerShell does not answer".into())
}

// ------------------------------------------------------------------ the one that asks

enum End {
    Unasked,
    /// Another try would come to the same.
    Refused(String),
    Failed(String),
}

fn start(find: fn() -> Option<PathBuf>, sockets: fn() -> Vec<PathBuf>, times: Times) -> Helper {
    let shared = Arc::new(Mutex::new(Shared { asked: Instant::now(), said: None, over: false }));
    let s = shared.clone();
    std::thread::spawn(move || {
        while attempt(&s, find, sockets, &times) {}
        held(&s).over = true;
    });
    shared
}

/// Tries each way once, then waits; whether to go on.
fn attempt(shared: &Helper, find: fn() -> Option<PathBuf>, sockets: fn() -> Vec<PathBuf>, times: &Times) -> bool {
    let mut why = "PowerShell of Windows was not found".to_string();
    let mut refused = false;
    if let Some(program) = find() {
        // The socket to Windows in the environment is of the terminal that started tmux, which may
        // be long gone.
        for socket in std::iter::once(None).chain(sockets().into_iter().map(Some)) {
            match run(shared, &program, socket.as_deref(), times) {
                End::Unasked => return false,
                End::Refused(w) => {
                    (why, refused) = (w, true);
                    break;
                }
                End::Failed(w) => why = w,
            }
        }
    }
    held(shared).said = Some(Said::No(why));
    let since = Instant::now();
    // After a refusal the thread only stays to say why.
    while refused || since.elapsed() < times.again {
        if held(shared).asked.elapsed() >= times.asked {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200).min(times.again));
    }
    true
}

/// Ended with whatever follows it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(shared: &Helper, program: &Path, socket: Option<&Path>, times: &Times) -> End {
    let mut c = Command::new(program);
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "-"]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // A folder that Windows has too.
    if let Some(dir) = program.parent() {
        c.current_dir(dir);
    }
    if let Some(s) = socket {
        c.env("WSL_INTEROP", s);
    }
    let mut child = match c.spawn() {
        Ok(child) => Running(child),
        Err(e) => return End::Failed(format!("PowerShell of Windows does not start: {e}")),
    };
    let (stdin, stdout) = (child.0.stdin.take(), child.0.stdout.take());
    // Closed after it: PowerShell ends once the script did.
    if stdin.is_none_or(|mut i| i.write_all(SCRIPT.as_bytes()).is_err()) {
        return End::Failed("PowerShell of Windows ends at once".into());
    }
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout.expect("a pipe")).split(b'\n').map_while(Result::ok) {
            if tx.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                return;
            }
        }
    });
    listen(shared, &lines, times)
}

fn listen(shared: &Helper, lines: &Receiver<String>, times: &Times) -> End {
    let (mut heard, mut wait) = (Instant::now(), times.first);
    loop {
        let Some(left) = wait.checked_sub(heard.elapsed()) else { return End::Failed("PowerShell of Windows does not answer".into()) };
        let Ok(line) = lines.recv_timeout(left) else {
            let why = if heard.elapsed() >= wait { "does not answer" } else { "ended" };
            return End::Failed(format!("PowerShell of Windows {why}"));
        };
        // Whatever else is said, as by a profile or a policy, is nothing.
        match said(&line) {
            Some(Said::No(why)) => return End::Refused(why),
            Some(signs) => {
                (heard, wait) = (Instant::now(), times.silent);
                let mut s = held(shared);
                s.said = Some(signs);
                if s.asked.elapsed() >= times.asked {
                    return End::Unasked;
                }
            }
            None => {}
        }
    }
}

/// `dwa <seconds since the last input> <1 when locked>`, or `dwa no <why>`.
fn said(line: &str) -> Option<Said> {
    let what = line.trim().strip_prefix("dwa ")?;
    if let Some(why) = what.strip_prefix("no ") {
        return Some(Said::No(why.into()));
    }
    let (idle, locked) = what.split_once(' ')?;
    let locked = match locked {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let idle = idle.parse().ok().filter(|i| *i >= 0)?;
    Some(Said::Signs(Signs { idle, locked, untold: false }, Instant::now()))
}

// ------------------------------------------------------------------ where it is

fn powershell() -> Option<PathBuf> {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let on_path = std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("powershell.exe")).collect::<Vec<_>>();
    drives(&mounts).into_iter().map(|d| d.join(POWERSHELL)).chain(on_path).find(|p| p.is_file())
}

/// Where the drives of Windows are, C: first: `wsl.conf` may put them anywhere.
fn drives(mounts: &str) -> Vec<PathBuf> {
    let mut found: Vec<(bool, PathBuf)> = mounts
        .lines()
        .filter_map(|l| {
            let mut words = l.split(' ');
            let (source, at, kind, options) = (words.next()?, words.next()?, words.next()?, words.next()?);
            let drive = kind == "drvfs" || (["9p", "virtiofs"].contains(&kind) && (options.contains("aname=drvfs") || source.contains("drvfs") || source.as_bytes().get(1) == Some(&b':')));
            drive.then(|| (!source.to_uppercase().starts_with("C:"), PathBuf::from(unescape(at))))
        })
        .collect();
    found.sort_by_key(|(other, _)| *other);
    found.into_iter().map(|(_, at)| at).collect()
}

/// `/proc/mounts` writes a space as `\040`.
fn unescape(at: &str) -> String {
    [("\\040", " "), ("\\011", "\t"), ("\\012", "\n"), ("\\134", "\\")].iter().fold(at.to_string(), |s, (from, to)| s.replace(from, to))
}

/// The sockets to Windows that are there: the one of WSL itself, then the latest of terminals.
fn sockets() -> Vec<PathBuf> {
    let own = PathBuf::from("/run/WSL/1_interop");
    let mut others: Vec<_> = std::fs::read_dir("/run/WSL")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| *p != own && p.to_string_lossy().ends_with("_interop"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    others.sort();
    let others = others.into_iter().rev().map(|(_, p)| p).take(3);
    Some(own.clone()).filter(|p| p.exists()).into_iter().chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const QUICK: Times = Times {
        first: Duration::from_millis(1500),
        fresh: Duration::from_millis(600),
        silent: Duration::from_millis(900),
        again: Duration::from_millis(200),
        asked: Duration::from_secs(20),
    };

    /// A stand-in for PowerShell in a folder of its own, which reads the script as that does.
    fn stand_in(name: &str, does: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwa-windows-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("powershell.exe");
        std::fs::write(&p, format!("#!/bin/sh\necho x >> starts\n{does}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn starts(p: &Path) -> usize {
        std::fs::read_to_string(p.with_file_name("starts")).unwrap_or_default().lines().count()
    }

    fn until(what: &str, is: impl Fn() -> bool) {
        let since = Instant::now();
        while !is() {
            assert!(since.elapsed() < Duration::from_secs(15), "never: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn why(h: &Helper) -> Option<String> {
        match &held(h).said {
            Some(Said::No(why)) => Some(why.clone()),
            _ => None,
        }
    }

    fn idle(h: &Helper) -> Option<i64> {
        known(&held(h), QUICK.fresh).map(|s| s.idle)
    }

    /// `start` with a stand-in named `$name`.
    macro_rules! helper {
        ($name:literal, $does:expr, $times:expr) => {{
            let p = stand_in($name, $does);
            fn find() -> Option<PathBuf> {
                Some(std::env::temp_dir().join(format!("dwa-windows-{}-{}", $name, std::process::id())).join("powershell.exe"))
            }
            (start(find, Vec::new, $times), p)
        }};
    }

    #[test]
    fn it_says_when_the_last_input_was() {
        let (h, p) = helper!("says", "cat > script; echo 'a banner'; while :; do printf 'dwa 301 1\\r\\n'; sleep 0.1; done", QUICK);
        until("a word", || idle(&h).is_some());
        assert_eq!(known(&held(&h), QUICK.fresh), Some(Signs { idle: 301, locked: true, untold: false }));
        assert_eq!(std::fs::read_to_string(p.with_file_name("script")).unwrap(), SCRIPT);
        assert_eq!(starts(&p), 1);
    }

    #[test]
    fn only_what_it_says_in_full_counts() {
        for line in ["", "dwa", "dwa 12", "dwa x 0", "dwa -4 0", "dwa 12 2", "dwa 12 0 0", "400 1", "#< CLIXML"] {
            assert_eq!(said(line), None, "{line}");
        }
        assert_eq!(said("dwa no a policy\r"), Some(Said::No("a policy".into())));
    }

    #[test]
    fn one_that_hangs_leaves_it_unknown_and_is_started_anew() {
        let (h, p) = helper!("hangs", "cat > script; echo 'dwa 400 1'; exec sleep 30", QUICK);
        until("a word", || idle(&h).is_some());
        until("what it said grows old", || idle(&h).is_none());
        until("another", || starts(&p) > 1);
    }

    #[test]
    fn one_that_never_speaks_or_ends_at_once_leaves_it_unknown() {
        let (h, _) = helper!("mute", "exec sleep 30", QUICK);
        let (gone, p) = helper!("ends", "exit 1", QUICK);
        until("why", || why(&h).is_some_and(|w| w.contains("does not answer")) && why(&gone).is_some_and(|w| w.contains("end")));
        assert_eq!((idle(&h), idle(&gone)), (None, None));
        until("another try", || starts(&p) > 1);
    }

    #[test]
    fn one_that_is_refused_says_why_and_is_not_started_again() {
        let (h, p) = helper!("refused", "cat > script; echo 'dwa no a policy'", QUICK);
        until("why", || why(&h).as_deref() == Some("a policy"));
        std::thread::sleep(QUICK.again * 5);
        assert_eq!((starts(&p), idle(&h)), (1, None));
    }

    #[test]
    fn one_that_was_refused_is_not_started_again_when_nobody_asks() {
        let (h, p) = helper!("left", "cat > script; echo 'dwa no a policy'", Times { asked: Duration::from_millis(500), ..QUICK });
        until("the end", || held(&h).over);
        assert_eq!(starts(&p), 1);
    }

    #[test]
    fn it_ends_when_nobody_asks() {
        let (h, p) = helper!("unasked", "cat > script; echo $$ > pid; while :; do echo 'dwa 1 0'; sleep 0.1; done", Times { asked: Duration::from_millis(500), ..QUICK });
        until("the end", || held(&h).over);
        let pid = std::fs::read_to_string(p.with_file_name("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists());
    }

    #[test]
    fn a_dead_socket_to_windows_is_passed_over() {
        stand_in("socket", "cat > script; [ \"$WSL_INTEROP\" = /good ] || exit 1; while :; do echo 'dwa 7 0'; sleep 0.1; done");
        fn find() -> Option<PathBuf> {
            Some(std::env::temp_dir().join(format!("dwa-windows-socket-{}", std::process::id())).join("powershell.exe"))
        }
        let h = start(find, || vec!["/bad".into(), "/good".into()], QUICK);
        until("a word", || idle(&h) == Some(7));
    }

    #[test]
    fn without_powershell_it_is_unknown() {
        let h = start(|| None, Vec::new, QUICK);
        until("why", || why(&h).is_some_and(|w| w.contains("not found")));
        assert_eq!(idle(&h), None);
    }

    #[test]
    fn the_drives_are_where_the_mounts_say() {
        let mounts = "drivers /usr/lib/wsl/drivers 9p ro,aname=drivers;fmask=222 0 0\n\
                      D:\\134 /win/d 9p rw,aname=drvfs;path=D:\\ 0 0\n\
                      C:\\134 /my\\040win/c 9p rw,aname=drvfs;path=C:\\;uid=1000 0 0\n\
                      /dev/sdc / ext4 rw 0 0\n";
        assert_eq!(drives(mounts), [Path::new("/my win/c"), Path::new("/win/d")]);
        assert_eq!(drives("C: /mnt/c drvfs rw,noatime 0 0\n"), [Path::new("/mnt/c")], "WSL 1");
        assert_eq!(drives("drvfsa /mnt/c virtiofs rw 0 0\n"), [Path::new("/mnt/c")]);
    }

    #[test]
    fn windows_answers_in_wsl() {
        // Not on a machine without a desktop, as in CI, nor in a container on WSL.
        if !wsl() || powershell().is_none() {
            eprintln!("no Windows here: not tried");
            return;
        }
        match check() {
            Ok(()) => assert!(signs().is_some_and(|s| s.idle >= 0 && !s.untold)),
            Err(why) => eprintln!("Windows does not say: {why}"),
        }
    }
}
