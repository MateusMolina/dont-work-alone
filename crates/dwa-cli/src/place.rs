//! Where a session works: its folder, its folder project and its git branch
//! (@project/start-folder, @project/start-project, @project/start-branch,
//! @project/project-name, @session/parent-defaults).

use crate::Svc;
use anyhow::{bail, Context, Result};
use dwa_core::model::Id;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What a command that starts a session resolved for its folder, project and branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub folder: Option<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
}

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

/// An existing folder as an absolute path, resolved relative to the working directory
/// (@project/start-folder).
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

/// The project of the innermost git repository holding `dir`: named after its remote
/// `origin`, or after its root folder when it has none. `None` outside any repository
/// (@project/folder-project, @project/project-name).
pub fn project_of(dir: &Path) -> Option<String> {
    let root = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(&root);
    if let Some(name) = git(root, &["config", "--get", "remote.origin.url"]).and_then(|u| dwa_core::project::name_from_url(&u)) {
        return Some(name);
    }
    root.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// The git branch checked out in `dir`, or `None` outside a git repository or on detached HEAD
/// (@project/start-branch).
pub fn branch_of(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
}

/// The project of the working directory.
pub fn current_project() -> Option<String> {
    project_of(&std::env::current_dir().ok()?)
}

/// The project given, or without one (or an empty one) the working directory's
/// (@project/project-domain-set, @project/project-show).
pub fn given_or_current_project(given: Option<String>) -> Option<String> {
    given.filter(|p| !p.trim().is_empty()).or_else(current_project)
}

/// Resolves the folder, project and branch for a command that starts a session.
///
/// - With `--folder`: that folder (must exist), `--project` or its folder project, its branch.
/// - Without `--folder` and with `--parent`: the parent's folder (or cwd if it has none),
///   `--project` or the parent's project (@session/parent-defaults), and that folder's branch.
/// - Otherwise: cwd, `--project` or cwd's folder project, cwd's branch.
pub fn resolve(svc: &Svc, parent_id: Option<Id>, folder: Option<String>, project: Option<String>) -> Result<Place> {
    let parent = parent_id.map(|id| svc.session(id)).transpose()?;
    let given_project = project.filter(|p| !p.trim().is_empty());
    match folder {
        Some(f) => {
            let path = existing_folder(&f)?;
            let project = given_project.or_else(|| project_of(&path));
            let branch = branch_of(&path);
            Ok(Place { folder: Some(clean(path)), project, branch })
        }
        None => {
            if let Some(p) = parent {
                let folder = match p.folder {
                    Some(f) => Some(f),
                    None => Some(cwd_string()?),
                };
                let project = given_project.or(p.project);
                let branch = folder.as_deref().and_then(|f| branch_of(Path::new(f)));
                Ok(Place { folder, project, branch })
            } else {
                let path = cwd()?;
                let project = given_project.or_else(|| project_of(&path));
                let branch = branch_of(&path);
                Ok(Place { folder: Some(clean(path)), project, branch })
            }
        }
    }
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
