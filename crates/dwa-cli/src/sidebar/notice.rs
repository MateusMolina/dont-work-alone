//! What the sidebar has to tell that did not come of a key in it, such as where a copy of the
//! state is (@setup/state-backup): kept in a file until a key is pressed in one of its panes.

use super::tmux::dir;
use std::io::Write;
use std::path::PathBuf;

fn file() -> Option<PathBuf> {
    dir().ok().map(|d| d.join("notices"))
}

pub fn add(text: &str) {
    // The unit tests have no state of their own for it.
    if cfg!(test) {
        return;
    }
    let open = |f: PathBuf| std::fs::OpenOptions::new().create(true).append(true).open(f).ok();
    if let Some(mut f) = file().and_then(open) {
        let _ = writeln!(f, "{text}");
    }
}

pub fn read() -> Option<String> {
    let text = std::fs::read_to_string(file()?).ok()?;
    Some(text.trim().replace('\n', "; ")).filter(|t| !t.is_empty())
}

pub fn clear() {
    let _ = file().map(std::fs::remove_file);
}
