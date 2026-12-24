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

/// The name of the innermost git repository holding `dir`: named after its remote `origin`, or
/// when it has none, the path of its main folder, so that two never are one. `None` outside any.
pub fn repository_of(dir: &Path) -> Option<String> {
    let root = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(&root);
    if let Some(name) = git(root, &["config", "--get", "remote.origin.url"]).and_then(|u| dwa_core::project::name_from_url(&u)) {
        return Some(name);
    }
    let common = git(root, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let main = Path::new(&common);
    Some(clean(if main.ends_with(".git") { main.parent()? } else { main }.to_path_buf()))
}

/// The git branch checked out in `dir`, or `None` outside a git repository or on detached HEAD.
pub fn branch_of(dir: &Path) -> Option<String> {
    // Not `--short`, which says `heads/main` when a tag has that name too.
    git(dir, &["symbolic-ref", "-q", "HEAD"])?.strip_prefix("refs/heads/").map(str::to_string)
}

/// What is checked out in a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkout {
    /// The branch, or the commit without one.
    pub branch: String,
    /// Whether that is the main branch of the repository.
    pub main: bool,
    /// The folder, when it is a linked worktree.
    pub worktree: Option<String>,
    /// The path of the folder it is checked out in.
    pub root: String,
    /// Commits that are not pushed, and those of the remote that are not here, as far as the last
    /// fetch knows.
    pub ahead: u32,
    pub behind: u32,
}

impl Checkout {
    /// What is known of an agent on another machine: the branch it opened with.
    pub fn opened_with(branch: &str) -> Checkout {
        Checkout { branch: branch.into(), main: usual_main(branch), ..Checkout::default() }
    }

    /// Whether there is nothing special about it: the main branch, in the main folder, as the remote has it.
    pub fn plain(&self) -> bool {
        self.main && self.worktree.is_none() && self.ahead == 0 && self.behind == 0
    }
}

fn usual_main(branch: &str) -> bool {
    matches!(branch, "main" | "master")
}

/// What is checked out in `dir`, or `None` outside a git repository and before a first commit on no branch.
pub fn checkout(dir: &Path) -> Option<Checkout> {
    let dirs = git(dir, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir", "--show-toplevel"])?;
    let [own, common, root] = dirs.lines().collect::<Vec<_>>()[..] else { return None };
    let branch = branch_of(dir).or_else(|| git(dir, &["rev-parse", "--short", "HEAD"]).map(|c| format!("commit {c}")))?;
    let worktree = Path::new(root).file_name().filter(|_| own != common).map(|f| f.to_string_lossy().into_owned());
    let count = |s: &str| s.parse().unwrap_or(0);
    // Pushed is what any branch of a remote has: that a branch follows is often `origin/main`, which has not
    // what was pushed to a branch of its own. Without a remote there is nothing to push to.
    let remote = git(dir, &["for-each-ref", "--count=1", "refs/remotes"]).is_some();
    let ahead = if remote { git(dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]) } else { None };
    let behind = git(dir, &["rev-list", "--count", "HEAD..@{upstream}"]);
    let [ahead, behind] = [ahead, behind].map(|n| n.map_or(0, |n| count(&n)));
    // The one a clone has checked out first, where git knows it.
    let main = match git(dir, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]) {
        Some(head) => head.strip_prefix("refs/remotes/origin/") == Some(&branch),
        None => usual_main(&branch),
    };
    Some(Checkout { branch, main, worktree, root: root.into(), ahead, behind })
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
    fn repository_two_of_one_name_without_a_remote_are_two() {
        let root = std::env::temp_dir().join(format!("dwa-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let run = |dir: &str, args: &[&str]| assert!(Command::new("git").arg("-C").arg(root.join(dir)).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap().status.success(), "{args:?}");
        for dir in ["a/web", "b/web", "shop", "other"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            run(dir, &["init", "-q"]);
        }
        let of = |dir: &str| repository_of(&root.join(dir)).unwrap();
        assert_ne!(of("a/web"), of("b/web"));
        assert!(of("a/web").ends_with("a/web"));
        run("a/web", &["commit", "-q", "--allow-empty", "-m", "1"]);
        run("a/web", &["worktree", "add", "-q", "../fix"]);
        assert_eq!(of("a/fix"), of("a/web"), "a worktree is of its repository");
        for dir in ["shop", "other"] {
            run(dir, &["remote", "add", "origin", "https://example.com/alice/shop-web.git"]);
        }
        assert_eq!((of("shop"), of("other")), ("alice/shop-web".into(), "alice/shop-web".into()), "clones are one");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_is_checked_out() {
        let root = std::env::temp_dir().join(format!("dwa-checkout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plain")).unwrap();
        let run = |dir: &str, args: &[&str]| {
            let set = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
            assert!(Command::new("git").arg("-C").arg(root.join(dir)).args(set).args(args).output().unwrap().status.success(), "{args:?}");
        };
        let commit = |dir: &str, what: &str| run(dir, &["commit", "-q", "--allow-empty", "-m", what]);
        let at = |dir: &str| checkout(&root.join(dir)).map(|c| Checkout { root: String::new(), ..c });
        let is = |branch: &str, main, worktree: Option<&str>, ahead, behind| Some(Checkout { branch: branch.into(), main, worktree: worktree.map(str::to_string), root: String::new(), ahead, behind });
        assert_eq!(at("plain"), None);
        run("", &["init", "-q", "-b", "main", "own"]);
        assert_eq!(at("own"), is("main", true, None, 0, 0), "before the first commit");
        commit("own", "1");
        assert_eq!(at("own"), is("main", true, None, 0, 0), "without a remote nothing counts as not pushed");
        // The main branch is the one the remote has as such, whatever its name.
        run("own", &["branch", "-m", "trunk"]);
        run("", &["clone", "-q", "own", "clone"]);
        assert!(at("clone").unwrap().plain());
        commit("own", "2");
        commit("clone", "3");
        commit("clone", "4");
        assert_eq!(at("clone"), is("trunk", true, None, 2, 0), "as far as the last fetch knows");
        run("clone", &["fetch", "-q"]);
        assert_eq!(at("clone"), is("trunk", true, None, 2, 1));
        // A branch that was never pushed, in a worktree.
        run("clone", &["worktree", "add", "-q", "-b", "fix", "../tree", "origin/trunk", "--no-track"]);
        assert_eq!(at("tree"), is("fix", false, Some("tree"), 0, 0));
        commit("tree", "5");
        std::fs::create_dir_all(root.join("tree/sub")).unwrap();
        assert_eq!(at("tree/sub"), is("fix", false, Some("tree"), 1, 0));
        // It follows the main branch, and is pushed to one of its own.
        run("tree", &["branch", "-q", "--set-upstream-to", "origin/trunk"]);
        run("tree", &["push", "-q", "origin", "fix"]);
        assert_eq!(at("tree"), is("fix", false, Some("tree"), 0, 0));
        run("clone", &["tag", "trunk"]);
        assert_eq!(at("clone"), is("trunk", true, None, 2, 1), "a tag of the same name");
        run("tree", &["checkout", "-q", "--detach"]);
        assert!(at("tree").unwrap().branch.starts_with("commit "));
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
