//! Where an agent works or a window is: its folder, its repository and its git branch.

use anyhow::{bail, Context, Result};
use crate::Svc;
use dwa_core::model::{AgentState, Home};
use dwa_core::service::Opening;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Strips Windows' `\\?\` verbatim prefix from a normal drive path returned by `canonicalize`,
/// so paths match `current_dir()` and what people and scripts write.
fn clean(p: PathBuf) -> String {
    let s = p.to_string_lossy().into_owned();
    #[cfg(windows)]
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if !rest.starts_with(r"UNC\") {
            return rest.to_string();
        }
    }
    s
}

/// An existing folder as an absolute path, resolved relative to the working directory.
pub fn existing_folder(given: &str) -> Result<PathBuf> {
    if given.trim().is_empty() {
        bail!("folder '' does not exist");
    }
    let cwd = std::env::current_dir().context("reading the working directory")?;
    let raw = Path::new(given);
    let abs = if raw.is_absolute() { raw.to_path_buf() } else { cwd.join(raw) };
    if !abs.is_dir() {
        bail!("folder '{}' does not exist", abs.display());
    }
    std::fs::canonicalize(&abs).with_context(|| format!("resolving folder '{}'", abs.display()))
}

/// The working directory, canonicalized.
pub fn cwd() -> Result<PathBuf> {
    let d = std::env::current_dir().context("reading the working directory")?;
    Ok(std::fs::canonicalize(&d).unwrap_or(d))
}

pub fn cwd_string() -> Result<String> {
    Ok(clean(cwd()?))
}

/// The name of the innermost git repository holding `dir`: named after its remote
/// `origin`, or after its root folder when it has none. `None` outside any repository.
pub fn repository_of(dir: &Path) -> Option<String> {
    let root = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(&root);
    if let Some(name) = git(root, &["config", "--get", "remote.origin.url"]).and_then(|u| dwa_core::project::name_from_url(&u)) {
        return Some(name);
    }
    root.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// The git branch checked out in `dir`, or `None` outside a git repository or on detached HEAD.
pub fn branch_of(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
}

/// What is checked out in a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkout {
    /// The branch, or the commit without one.
    pub branch: String,
    /// The folder, when it is a linked worktree.
    pub worktree: Option<String>,
    /// Commits that are not pushed, and those of the remote that are not here, as far as the last
    /// fetch knows.
    pub ahead: u32,
    pub behind: u32,
}

pub fn checkout(dir: &Path) -> Option<Checkout> {
    let dirs = git(dir, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir", "--show-toplevel"])?;
    let [own, common, root] = dirs.lines().collect::<Vec<_>>()[..] else { return None };
    let branch = branch_of(dir).or_else(|| git(dir, &["rev-parse", "--short", "HEAD"]).map(|c| format!("commit {c}")))?;
    let worktree = Path::new(root).file_name().filter(|_| own != common).map(|f| f.to_string_lossy().into_owned());
    let count = |s: &str| s.parse().unwrap_or(0);
    let (ahead, behind) = match git(dir, &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]) {
        Some(n) => n.split_once('\t').map_or((0, 0), |(a, b)| (count(a), count(b))),
        // A branch that was never pushed: what no branch of a remote has, if anything ever came from one.
        None if git(dir, &["for-each-ref", "--count=1", "refs/remotes"]).is_some() => {
            (git(dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).map_or(0, |n| count(&n)), 0)
        }
        None => (0, 0),
    };
    Some(Checkout { branch, worktree, ahead, behind })
}

/// Where an agent is that reports from `folder`, or from the working directory.
fn opening(folder: Option<String>) -> Result<Opening> {
    let path = match folder {
        Some(f) => existing_folder(&f)?,
        None => cwd()?,
    };
    Ok(Opening { repository: repository_of(&path), branch: branch_of(&path), folder: Some(clean(path)), machine: crate::sync::machine() })
}

/// The same, when the agent `id` opens with its report: dwa does not know it, or as closed.
pub fn opening_of(svc: &Svc, id: &str, folder: Option<String>) -> Result<Option<Opening>> {
    let there = svc.agent(id)?.is_some_and(|a| a.state != AgentState::Closed);
    if there { Ok(None) } else { opening(folder).map(Some) }
}

/// What the time in a window belongs to whose folder is `folder`.
pub fn home(folder: &str) -> Home {
    let path = existing_folder(folder).unwrap_or_else(|_| folder.into());
    Home::of(repository_of(&path), Some(clean(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_folder_rejects_missing_and_resolves_relative() {
        let root = std::env::temp_dir().join(format!("dwa-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(existing_folder("").is_err());
        assert!(existing_folder(&root.join("nope").to_string_lossy()).is_err());
        let resolved = existing_folder(&sub.to_string_lossy()).unwrap();
        assert!(resolved.is_absolute());
        assert!(!clean(resolved).starts_with(r"\\?\"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn branch_reads_unborn_named_branch_and_none_on_detached() {
        let root = std::env::temp_dir().join(format!("dwa-branch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let plain = root.join("plain");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(branch_of(&plain), None);
        assert!(Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(&repo).status().unwrap().success());
        assert_eq!(branch_of(&repo).as_deref(), Some("main"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
