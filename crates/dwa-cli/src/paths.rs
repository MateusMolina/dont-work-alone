//! Where the data lives. `dwa.db`, `idle.db` and `tickets.db` share one data folder:
//! `DWA_DB` (a file) > `data_dir` in this machine's config file > the per-OS data folder.
//!
//! The config file sits outside the data (`dwa config` settings live inside `dwa.db`, so they
//! can't say where `dwa.db` is). A folder you chose is never created: when it's missing, the
//! drive holding it is probably unplugged, and a fresh empty database there would split your history.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The config-file key for the data folder (`dwa config set data_dir <folder>`).
pub const DATA_DIR_KEY: &str = "data_dir";
/// Overrides the config file's location.
const CONFIG_ENV: &str = "DWA_CONFIG";
const CONFIG_FILE: &str = "dwa.conf";

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// `DWA_DB`
    Env,
    /// `data_dir` in this config file
    Config(PathBuf),
    /// The per-OS data folder
    Default,
}

impl Source {
    pub fn describe(&self) -> String {
        match self {
            Source::Env => "from DWA_DB".into(),
            Source::Config(f) => format!("data_dir in {}", f.display()),
            Source::Default => "default".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    /// The user data (`dwa.db`, or `dwa-test.db` in test mode).
    pub db: PathBuf,
    pub source: Source,
    test: bool,
}

impl Location {
    pub fn dir(&self) -> &Path {
        match self.db.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        }
    }

    pub fn idle(&self) -> PathBuf {
        self.dir().join(if self.test { "idle-test.db" } else { "idle.db" })
    }

    /// What the background keeper wrote last time it ran (its errors, a panic).
    pub fn keeper_log(&self) -> PathBuf {
        self.dir().join(if self.test { "keeper-test.log" } else { "keeper.log" })
    }

    /// Same name in test mode: test feedback is real feedback.
    pub fn tickets(&self) -> PathBuf {
        self.dir().join("tickets.db")
    }

    /// A folder you chose must already exist; the default one is created on first use.
    pub fn check(&self) -> Result<()> {
        let dir = self.dir();
        if self.source == Source::Default || dir.is_dir() {
            return Ok(());
        }
        match &self.source {
            Source::Config(file) => bail!(
                "data folder {} not found (data_dir in {}): is the drive plugged in? \
                 `dwa config unset data_dir` goes back to the default folder",
                dir.display(),
                file.display()
            ),
            _ => bail!("data folder {} not found (from DWA_DB): is the drive plugged in?", dir.display()),
        }
    }
}

/// `dwa.db` -> `dwa-test.db`, `x/mine.sqlite` -> `x/mine-test.sqlite`.
fn test_name(db: &Path) -> PathBuf {
    let stem = db.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "dwa".into());
    let name = match db.extension() {
        Some(ext) => format!("{stem}-test.{}", ext.to_string_lossy()),
        None => format!("{stem}-test"),
    };
    db.with_file_name(name)
}

/// `configured` is the `data_dir` value with the config file it came from.
fn resolve(env_db: Option<PathBuf>, configured: Option<(PathBuf, PathBuf)>, default_dir: PathBuf, test: bool) -> Location {
    let (db, source) = match (env_db, configured) {
        (Some(db), _) => (db, Source::Env),
        (None, Some((dir, file))) => (dir.join("dwa.db"), Source::Config(file)),
        (None, None) => (default_dir.join("dwa.db"), Source::Default),
    };
    let db = if test { test_name(&db) } else { db };
    Location { db, source, test }
}

fn project_dirs() -> Result<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", "dont-work-alone").context("can't find a home directory")
}

pub fn default_dir() -> Result<PathBuf> {
    Ok(project_dirs()?.data_dir().to_path_buf())
}

/// This machine's config file (`DWA_CONFIG` overrides it).
pub fn config_file() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(CONFIG_ENV) {
        return Ok(PathBuf::from(p));
    }
    Ok(project_dirs()?.config_dir().join(CONFIG_FILE))
}

/// Where the data is, without checking that it's there.
pub fn location() -> Result<Location> {
    let env_db = std::env::var_os("DWA_DB").filter(|v| !v.is_empty()).map(PathBuf::from);
    let configured = if env_db.is_some() {
        None
    } else {
        let file = config_file()?;
        read_value(&file, DATA_DIR_KEY)?.map(|dir| (PathBuf::from(dir), file))
    };
    Ok(resolve(env_db, configured, default_dir()?, crate::test_mode()))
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
    fn default_location_and_test_names() {
        let l = resolve(None, None, PathBuf::from("home"), false);
        assert_eq!((l.db.clone(), l.idle(), l.tickets()), ("home/dwa.db".into(), "home/idle.db".into(), "home/tickets.db".into()));
        assert_eq!(l.keeper_log(), PathBuf::from("home/keeper.log"));
        let t = resolve(None, None, PathBuf::from("home"), true);
        assert_eq!((t.db.clone(), t.idle(), t.tickets()), ("home/dwa-test.db".into(), "home/idle-test.db".into(), "home/tickets.db".into()));
        assert_eq!(t.keeper_log(), PathBuf::from("home/keeper-test.log"));
    }

    #[test]
    fn data_dir_moves_everything() {
        let conf = PathBuf::from("c/dwa.conf");
        let l = resolve(None, Some(("stick/dwa".into(), conf.clone())), "home".into(), false);
        assert_eq!(l.db, PathBuf::from("stick/dwa/dwa.db"));
        assert_eq!(l.idle(), PathBuf::from("stick/dwa/idle.db"));
        assert_eq!(l.tickets(), PathBuf::from("stick/dwa/tickets.db"));
        assert_eq!(l.source, Source::Config(conf));
    }

    #[test]
    fn env_wins_and_test_mode_keeps_real_data_apart() {
        let cfg = Some((PathBuf::from("stick"), PathBuf::from("c/dwa.conf")));
        let l = resolve(Some("x/mine.db".into()), cfg.clone(), "home".into(), false);
        assert_eq!((l.db.clone(), l.source.clone()), ("x/mine.db".into(), Source::Env));
        let t = resolve(Some("x/mine.db".into()), cfg, "home".into(), true);
        assert_eq!(t.db, PathBuf::from("x/mine-test.db"));
        assert_eq!(t.idle(), PathBuf::from("x/idle-test.db"));
        assert_eq!(resolve(Some("bare".into()), None, "home".into(), true).db, PathBuf::from("bare-test"));
        assert_eq!(resolve(Some("rel.db".into()), None, "home".into(), false).dir(), Path::new("."));
    }

    #[test]
    fn chosen_folders_must_exist() {
        let d = scratch("check");
        let gone = d.join("unplugged");
        assert!(resolve(None, None, gone.clone(), false).check().is_ok(), "the default folder is created later");
        let err = resolve(None, Some((gone.clone(), "c/dwa.conf".into())), d.clone(), false).check().unwrap_err();
        assert!(err.to_string().contains("plugged in"), "{err}");
        assert!(resolve(Some(gone.join("dwa.db")), None, d.clone(), false).check().is_err());
        assert!(resolve(None, Some((d.clone(), "c/dwa.conf".into())), gone, false).check().is_ok());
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
