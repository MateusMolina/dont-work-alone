//! `dwa update`: this program replaced by that of the latest release, by hand or by itself, and what follows.

use dwa_provider::ask::{ask, Answer};
use crate::sidebar::{self, notice};
use crate::{cmd, paths, setup, sync};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// `on` (unless set) or `off`, kept in this machine's config file.
pub const AUTO_KEY: &str = "auto-update";
/// The digests of a release: a line `<sha-256>  <file>` for each program.
const SUMS: &str = "SHA256SUMS";
/// How long a new program may take to print its version.
const FIRST_RUN: Duration = Duration::from_secs(30);

/// Whether this program was taken from a release: the workflow that makes one builds it with
/// `DWA_RELEASE` set (.github/workflows/release.yml). A debug build, which is never released,
/// takes it from its environment too, for the tests.
pub fn released() -> bool {
    option_env!("DWA_RELEASE").is_some() || cfg!(debug_assertions) && std::env::var_os("DWA_RELEASE").is_some()
}

/// The path of this program as it was when it started: some systems name another once the file
/// is replaced.
pub fn exe() -> Result<PathBuf> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok()).clone().context("finding the path of this program")
}

fn repository() -> &'static str {
    env!("CARGO_PKG_REPOSITORY").trim_end_matches('/')
}

/// The name of the program for this platform in a release, such as `dwa-macos-aarch64`.
fn asset() -> String {
    format!("dwa-{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn numbers(version: &str) -> Option<Vec<u64>> {
    version.trim().trim_start_matches('v').split('.').map(|n| n.parse().ok()).collect()
}

fn newer(a: &str, than: &str) -> bool {
    matches!((numbers(a), numbers(than)), (Some(a), Some(b)) if a > b)
}

// ------------------------------------------------------------------ the update

/// Runs `curl` for what is at `url`, and returns what it prints: it is on most machines, knows
/// their proxies and certificates, and a public release needs no login.
fn curl(args: &[&str], url: &str) -> Result<String> {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--proto", "=https", "--connect-timeout", "20", "--max-time", "600"]).args(args).arg(url);
    let out = match c.stdin(Stdio::null()).output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("dwa reaches its releases with the program `curl`, which is not on this machine")
        }
        Err(e) => return Err(e).context("running `curl`"),
    };
    if !out.status.success() {
        bail!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The tag of the latest release: its page is where `releases/latest` leads. One marked as a
/// pre-release is never that.
fn latest() -> Result<String> {
    let page = curl(&["--head", "-o", "/dev/null", "-w", "%{url_effective}"], &format!("{}/releases/latest", repository()))?;
    match page.trim().rsplit_once("/releases/tag/") {
        Some((_, tag)) if numbers(tag).is_some() => Ok(tag.to_string()),
        _ => bail!("the latest release has no version for a name: '{}'", page.trim()),
    }
}

/// The version the program at `path` prints, when it runs.
fn version_of(path: &Path) -> Option<String> {
    match ask(&path.to_string_lossy(), &["--version"], FIRST_RUN) {
        Answer::Said(out) => out.trim().strip_prefix("dwa ").map(str::to_string),
        _ => None,
    }
}

/// A folder that is removed when dropped, beside the program, so that a file of it can take the
/// program's place in one step.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The version it is now, when it was replaced.
fn update() -> Result<Option<String>> {
    let program = std::fs::canonicalize(exe()?).context("finding this program")?;
    let dir = program.parent().context("finding the folder of this program")?.to_path_buf();
    let lock = dir.join(".dwa-update.lock");
    let Some(_lock) = dwa_sync::lock::try_exclusive(&lock) else { bail!("another update runs, or {} cannot be written", dir.display()) };
    // Another dwa may have replaced it since this one started.
    let now = version_of(&program).unwrap_or_else(|| VERSION.to_string());
    let tag = latest()?;
    if !newer(&tag, &now) {
        return Ok(None);
    }
    let version = tag.trim_start_matches('v');
    let asset = asset();
    let folder = Folder(dir.join(format!(".dwa-update-{}", std::process::id())));
    std::fs::create_dir_all(&folder.0).with_context(|| format!("writing to {}", dir.display()))?;
    let take = |file: &str| -> Result<PathBuf> {
        let to = folder.0.join(file);
        curl(&["-o", &to.to_string_lossy()], &format!("{}/releases/download/{tag}/{file}", repository()))?;
        Ok(to)
    };
    let sums = std::fs::read_to_string(take(SUMS)?)?;
    let new = take(&asset).with_context(|| format!("taking the program for this platform ({asset}) from the release {tag}"))?;
    let bytes = std::fs::read(&new)?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let meant = sums.lines().filter_map(|l| l.split_once(char::is_whitespace)).find(|(_, f)| f.trim().trim_start_matches('*') == asset);
    if !meant.is_some_and(|(d, _)| d.eq_ignore_ascii_case(&digest)) {
        bail!("what was downloaded is not the program of the release {tag}: its digest differs. Nothing was changed");
    }
    let permissions = std::fs::metadata(&program)?.permissions();
    std::fs::set_permissions(&new, permissions)?;
    if version_of(&new).as_deref() != Some(version) {
        bail!("the program of the release {tag} does not run here. Nothing was changed");
    }
    std::fs::rename(&new, &program).with_context(|| format!("replacing {}", program.display()))?;
    Ok(Some(version.to_string()))
}

/// `dwa update`
pub fn command(background: bool) -> Result<()> {
    let done = update();
    if let Ok(Some(_)) = &done {
        // The new program knows what it writes.
        let _ = Command::new(exe()?).arg("updated").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    if background {
        return Ok(());
    }
    match done? {
        Some(v) => println!("updated dwa {VERSION} to {v}"),
        None => println!("dwa {VERSION} is no older than the latest release"),
    }
    Ok(())
}

/// `dwa updated`, which the program an update replaced runs.
pub fn updated() -> Result<()> {
    if sidebar::watched() {
        notice::add(&format!("dwa is now {VERSION}"));
    }
    sidebar::renew()?;
    setup::refresh()
}

// ------------------------------------------------------------------ by itself

/// Why dwa looks for a release by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It does so each day.
    Day,
    /// The sync repository holds the state of a newer dwa.
    Newer,
}

fn auto() -> bool {
    released() && paths::config_file().and_then(|f| paths::read_value(&f, AUTO_KEY)).is_ok_and(|v| v.as_deref() != Some("off"))
}

/// Looks for a release in the background when it is time to; nothing waits for it, or fails
/// because of it.
pub fn look(why: Why) {
    let _ = (|| -> Result<()> {
        if !auto() {
            return Ok(());
        }
        let loc = paths::location()?;
        loc.check()?;
        let dir = loc.dir().join(".update");
        let (file, every) = match why {
            Why::Day => (dir.join("day"), 24 * 60 * 60),
            Why::Newer => (dir.join("newer"), 60 * 60),
        };
        let now = crate::clock()?.now();
        let last: Option<i64> = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok());
        if last.is_some_and(|t| (0..every).contains(&(now - t))) {
            return Ok(());
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, now.to_string())?;
        sync::spawn_detached(&["update", "--background"])
    })();
}

/// `dwa config get|set|unset auto-update`
pub fn auto_config(c: cmd::ConfigCmd) -> Result<()> {
    let file = paths::config_file()?;
    match c {
        cmd::ConfigCmd::Get { .. } => {}
        cmd::ConfigCmd::Set { value, .. } => match value.trim() {
            v @ ("on" | "off") => paths::write_value(&file, AUTO_KEY, Some(v))?,
            v => bail!("{AUTO_KEY} is `on` or `off`, not '{v}'"),
        },
        cmd::ConfigCmd::Unset { .. } => paths::write_value(&file, AUTO_KEY, None)?,
    }
    let value = paths::read_value(&file, AUTO_KEY)?.unwrap_or_else(|| "on".into());
    let but = if released() { "" } else { " (this dwa was built from source, and does not update by itself)" };
    println!("{value}{but}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_version_is_newer() {
        for (a, b) in [("v0.2.0", "0.1.9"), ("0.10.0", "0.9.0"), ("1.0.0", "0.99.99")] {
            assert!(newer(a, b) && !newer(b, a), "{a} {b}");
        }
        assert!(!newer("v0.1.0", "0.1.0") && !newer("nightly", "0.1.0") && !newer("", "0.1.0"));
        assert!(numbers(VERSION).is_some());
    }

    #[test]
    fn this_build_is_none_of_a_release() {
        assert!(!released());
        assert_eq!(repository(), "https://github.com/MateusMolina/dont-work-alone");
    }
}
