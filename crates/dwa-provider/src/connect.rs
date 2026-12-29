//! What `dwa setup` finds and writes, for a provider or for tmux.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The name of dwa among what others wrote.
pub(crate) const NAME: &str = "dwa";

/// How things stand with a connection.
#[derive(Debug, PartialEq)]
pub enum Now {
    /// What it connects to is not there.
    Absent,
    Missing,
    /// There, but not what this dwa writes.
    Other,
    Same,
    /// The plugin from a marketplace does its work, and is removed with this command.
    OldPlugin(String),
}

/// The connection of one kind of agent, or of tmux.
pub struct Connection {
    pub now: Now,
    /// Every file it takes, with all it must hold.
    pub files: Vec<(PathBuf, String)>,
    /// Any note to tell the person alongside the connection's status.
    pub note: Option<&'static str>,
}

impl Connection {
    pub fn new(now: Now, files: Vec<(PathBuf, String)>) -> Connection {
        Connection { now, files, note: None }
    }
}

/// The folder of the person, where the agents look for it too: by the environment first.
pub fn home() -> Option<PathBuf> {
    crate::env("HOME").map(PathBuf::from).or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
}

pub fn read(file: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

/// Writes a file whole or not at all, through a link to where it is.
pub fn write(file: &Path, text: &[u8]) -> Result<()> {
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
