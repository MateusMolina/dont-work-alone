//! A dwa reached through a window of another tmux, over ssh or on this machine, leaves the clock
//! to the dwa there and only tells it the repository of its current window. It does so by the
//! terminal: tmux keeps what an OSC 7 says as the path of the pane, and shows it nowhere.

use crate::place::Place;
use std::io::Write;

const SCHEME: &str = "dwa://";

/// What the inner dwa tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub machine: String,
    pub place: Place,
    /// Whether an agent works in that window, which starts the clock of the day.
    pub working: bool,
}

impl Told {
    pub fn path(&self) -> String {
        let (kind, of) = match (&self.place.project, &self.place.folder) {
            (Some(p), _) => ("project", p.as_str()),
            (None, f) => ("folder", f.as_deref().unwrap_or("/")),
        };
        let working = if self.working { "#working" } else { "" };
        format!("{SCHEME}{}/{kind}/{}{working}", coded(&self.machine), coded(of))
    }

    /// What the path of a pane says while `program` runs there: it stays when that has ended.
    pub fn read(path: &str, program: &str) -> Option<Told> {
        if !["ssh", "mosh", "tmux"].iter().any(|p| program.contains(p)) {
            return None;
        }
        let said = path.strip_prefix(SCHEME)?;
        let (said, working) = said.strip_suffix("#working").map_or((said, false), |s| (s, true));
        let mut parts = said.splitn(3, '/');
        let (machine, kind, of) = (plain(parts.next()?)?, parts.next()?, plain(parts.next()?)?);
        let place = match kind {
            "project" => Place { project: Some(of), ..Place::default() },
            "folder" => Place { folder: Some(of), ..Place::default() },
            _ => return None,
        };
        Some(Told { machine, place, working })
    }
}

/// Tells it to the terminals `ttys`; one that does not take it is left out.
pub fn tell(ttys: &[String], told: &Told) {
    for tty in ttys {
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(tty) {
            let _ = f.write_all(format!("\x1b]7;{}\x07", told.path()).as_bytes());
        }
    }
}

fn coded(s: &str) -> String {
    let code = |b: u8| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") };
    s.bytes().map(code).collect()
}

/// The other way round; nothing for what is no such code, or would write to the terminal.
fn plain(s: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
        } else {
            b
        });
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_told_is_read_again() {
        for place in [Place { project: Some("Me/shop api#1".into()), ..Place::default() }, Place { folder: Some("/home/é".into()), ..Place::default() }] {
            for working in [true, false] {
                let told = Told { machine: "my server".into(), place: place.clone(), working };
                assert_eq!(Told::read(&told.path(), "ssh"), Some(told.clone()));
                assert_eq!(Told::read(&told.path(), "zsh"), None, "it has ended");
            }
        }
        for bad in ["", "file:///x", "dwa://m", "dwa://m/project/", "dwa://m/other/x", "dwa://m/project/%1B%5D", "dwa://m/project/%é"] {
            assert_eq!(Told::read(bad, "ssh"), None, "{bad}");
        }
    }
}
