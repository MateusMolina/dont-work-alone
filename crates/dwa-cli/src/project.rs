//! The folder project of the working directory (@project/folder-project, @project/project-name).

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The project of the innermost git repository holding `dir`: named after its remote
/// `origin`, or after its root folder when it has none. `None` outside any repository.
pub fn of_dir(dir: &Path) -> Option<String> {
    let root = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(&root);
    if let Some(name) = git(root, &["config", "--get", "remote.origin.url"]).and_then(|u| dwa_core::project::name_from_url(&u)) {
        return Some(name);
    }
    root.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// The project of the working directory.
pub fn current() -> Option<String> {
    of_dir(&std::env::current_dir().ok()?)
}

/// The project given, or without one (or an empty one) the working directory's
/// (@project/start-project, @project/project-domain-set, @project/project-show).
pub fn given_or_current(given: Option<String>) -> Option<String> {
    given.filter(|p| !p.trim().is_empty()).or_else(current)
}
