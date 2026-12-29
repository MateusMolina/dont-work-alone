//! How the last sync went, or that one goes on: a small file in the mirror that each sync writes,
//! whichever process runs it, for the sidebar and the screen of `q`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// One that says nothing for this long was cut off.
const CUT_OFF: i64 = 180_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Went {
    GoesOn,
    Well,
    Badly(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub went: Went,
    /// When it began, in milliseconds.
    pub began: i64,
    /// When one last went well, in seconds; 0 when none did.
    pub well_at: i64,
    /// Whether it sends what is left, of a dwa that quits or whose tmux ended.
    pub last: bool,
}

pub fn millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn file(mirror: &Path) -> PathBuf {
    mirror.join(".git").join("dwa-seen")
}

fn write(mirror: &Path, s: &Seen) {
    let went = match &s.went {
        Went::GoesOn => "on".to_string(),
        Went::Well => "well".into(),
        Went::Badly(why) => format!("badly {}", why.replace('\n', " ")),
    };
    // Whoever reads meanwhile sees the one before or this one, never half of it.
    let new = file(mirror).with_extension("new");
    let _ = std::fs::write(&new, format!("{}\n{}\n{went}\n{}\n", s.began, s.well_at, if s.last { "last" } else { "" })).and_then(|_| std::fs::rename(&new, file(mirror)));
}

pub fn read(mirror: &Path) -> Option<Seen> {
    let text = std::fs::read_to_string(file(mirror)).ok()?;
    let mut lines = text.lines();
    let (began, well_at) = (lines.next()?.parse().ok()?, lines.next()?.parse().ok()?);
    let went = match lines.next()? {
        "on" if millis() - began > CUT_OFF => Went::Badly("it was cut off".into()),
        "on" => Went::GoesOn,
        "well" => Went::Well,
        other => Went::Badly(other.strip_prefix("badly ").unwrap_or(other).into()),
    };
    Some(Seen { went, began, well_at, last: lines.next() == Some("last") })
}

pub fn began(mirror: &Path, last: bool) -> i64 {
    let now = millis();
    write(mirror, &Seen { went: Went::GoesOn, began: now, well_at: read(mirror).map_or(0, |s| s.well_at), last });
    now
}

/// The last one had nothing to send, and did not sync.
pub fn nothing_left(mirror: &Path) {
    write(mirror, &Seen { went: Went::Well, began: millis(), well_at: read(mirror).map_or(0, |s| s.well_at), last: true });
}

pub fn ended(mirror: &Path, began: i64, last: bool, why: Option<String>) {
    let well_at = if why.is_none() { millis() / 1000 } else { read(mirror).map_or(0, |s| s.well_at) };
    write(mirror, &Seen { went: why.map_or(Went::Well, Went::Badly), began, well_at, last });
}
