//! Where the state lives: `DWA_HOME` (a folder) > `data_dir` in this machine's config file >
//! the per-OS data folder.
//!
//! The config file sits outside the state (`dwa config` settings live inside `dwa.db`, so they
//! can't say where `dwa.db` is). A folder you chose is never created: when it's missing, the
//! drive holding it is probably unplugged, and a fresh empty database there would split your
//! history. With `DWA_HOME` set, dwa reads nothing outside that folder (@dwa/test-home).

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The config-file key for the data folder (`dwa config set data_dir <folder>`).
pub const DATA_DIR_KEY: &str = "data_dir";
/// Overrides the config file's location.
const CONFIG_ENV: &str = "DWA_CONFIG";
const CONFIG_FILE: &str = "dwa.conf";

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// `DWA_HOME`
    Home,
    /// `data_dir` in this config file
    Config(PathBuf),
    /// The per-OS data folder
    Default,
}

impl Source {
    pub fn describe(&self) -> String {
        match self {
            Source::Home => format!("from {}", crate::HOME_ENV),
            Source::Config(f) => format!("data_dir in {}", f.display()),
            Source::Default => "default".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    /// The state (`dwa.db`).
    pub db: PathBuf,
    pub source: Source,
}

impl Location {
    pub fn dir(&self) -> &Path {
        match self.db.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        }
    }

    /// A folder chosen in the config file must already exist; the others are created on first use.
    pub fn check(&self) -> Result<()> {
        if let Source::Config(file) = &self.source {
            let dir = self.dir();
            if !dir.is_dir() {
                bail!(
                    "data folder {} not found (data_dir in {}): is the drive plugged in?                      `dwa config unset data_dir` goes back to the default folder",
                    dir.display(),
                    file.display()
                );
            }
        }
        Ok(())
    }
}

/// `configured` is the `data_dir` value with the config file it came from.
fn resolve(home: Option<PathBuf>, configured: Option<(PathBuf, PathBuf)>, default_dir: PathBuf) -> Location {
    match (home, configured) {
        (Some(dir), _) => Location { db: dir.join("dwa.db"), source: Source::Home },
        (None, Some((dir, file))) => Location { db: dir.join("dwa.db"), source: Source::Config(file) },
        (None, None) => Location { db: default_dir.join("dwa.db"), source: Source::Default },
    }
}

fn project_dirs() -> Result<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", "dont-work-alone").context("can't find a home directory")
}

pub fn default_dir() -> Result<PathBuf> {
    Ok(project_dirs()?.data_dir().to_path_buf())
}

/// This machine's config file (`DWA_CONFIG` overrides it); with `DWA_HOME` set, in that folder.
pub fn config_file() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os(crate::HOME_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join(CONFIG_FILE));
    }
    if let Some(p) = std::env::var_os(CONFIG_ENV) {
        return Ok(PathBuf::from(p));
    }
    Ok(project_dirs()?.config_dir().join(CONFIG_FILE))
}

/// Where the state is, without checking that it's there.
pub fn location() -> Result<Location> {
    let home = std::env::var_os(crate::HOME_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    if home.is_some() {
        return Ok(resolve(home, None, PathBuf::new()));
    }
    let file = config_file()?;
    let configured = read_value(&file, DATA_DIR_KEY)?.map(|dir| (PathBuf::from(dir), file));
    Ok(resolve(None, configured, default_dir()?))
}

// The config file: `key = value` lines, `#` comments. Values are taken literally (no escapes),
// so Windows paths need no quoting; surrounding quotes are dropped.

fn parse_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    let v = v.trim();
    let v = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
    Some((k.trim(), v))
}

pub fn read_value(file: &Path, key: &str) -> Result<Option<String>> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    Ok(text.lines().filter_map(parse_line).find(|(k, _)| *k == key).map(|(_, v)| v.to_string()).filter(|v| !v.is_empty()))
}

/// Sets (or with `None` removes) `key`, keeping the file's other lines.
pub fn write_value(file: &Path, key: &str, value: Option<&str>) -> Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    let mut lines: Vec<String> =
        text.lines().filter(|l| parse_line(l).is_none_or(|(k, _)| k != key)).map(str::to_string).collect();
    if let Some(v) = value {
        lines.push(format!("{key} = {v}"));
    }
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    std::fs::write(file, out).with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dwa-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn home_wins_over_everything() {
        let cfg = Some((PathBuf::from("stick"), PathBuf::from("c/dwa.conf")));
        let l = resolve(Some("h".into()), cfg.clone(), "home".into());
        assert_eq!((l.db.clone(), l.source.clone()), ("h/dwa.db".into(), Source::Home));
        let l = resolve(None, cfg, "home".into());
        assert_eq!(l.db, PathBuf::from("stick/dwa.db"));
        assert_eq!(resolve(None, None, "home".into()).db, PathBuf::from("home/dwa.db"));
    }

    #[test]
    fn chosen_folders_must_exist() {
        let d = scratch("check");
        let gone = d.join("unplugged");
        assert!(resolve(None, None, gone.clone()).check().is_ok(), "the default folder is created later");
        assert!(resolve(Some(gone.clone()), None, d.clone()).check().is_ok(), "DWA_HOME is created later");
        let err = resolve(None, Some((gone.clone(), "c/dwa.conf".into())), d.clone()).check().unwrap_err();
        assert!(err.to_string().contains("plugged in"), "{err}");
        assert!(resolve(None, Some((d.clone(), "c/dwa.conf".into())), gone).check().is_ok());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn config_file_round_trip() {
        let d = scratch("conf");
        let f = d.join("sub").join("dwa.conf");
        assert_eq!(read_value(&f, DATA_DIR_KEY).unwrap(), None);
        write_value(&f, DATA_DIR_KEY, Some(r"D:\dwa")).unwrap();
        assert_eq!(read_value(&f, DATA_DIR_KEY).unwrap().as_deref(), Some(r"D:\dwa"));

        std::fs::write(&f, "# mine\nother = 1\ndata_dir = \"/Volumes/DWA/dwa\"\n").unwrap();
        assert_eq!(read_value(&f, DATA_DIR_KEY).unwrap().as_deref(), Some("/Volumes/DWA/dwa"));
        write_value(&f, DATA_DIR_KEY, Some("/elsewhere")).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# mine\nother = 1\ndata_dir = /elsewhere\n");
        write_value(&f, DATA_DIR_KEY, None).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# mine\nother = 1\n");
        assert_eq!(read_value(&f, DATA_DIR_KEY).unwrap(), None);
        let _ = std::fs::remove_dir_all(d);
    }
}
