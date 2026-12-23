//! The sync engine (spec/sync.medl): a git mirror of the database next to the live one.
//!
//! The mirror (`<data>/.sync`) is a clone of the user's repo holding consistent snapshots of
//! `dwa.db`. Git never touches the live database. `refs/dwa/base` is the commit whose data
//! this machine last brought in or sent: the base of the merge (@sync/base).
//!
//! A sync (@sync/sync): fetch; when the remote's data differs from the base's, merge the
//! remote's edits into the live database (`merge`) and take the remote as the base; then,
//! when the live data differs from the base, snapshot it in a commit on top of the remote and
//! push it, without force. A push the remote refuses because it moved means fetching and
//! merging again; a commit that didn't get out is made again by the next sync.
//!
//! No machine holds the data: the `lease` file earlier versions kept is removed.

use super::merge::{self, Report};
use super::{db, git::Git, lock};
use anyhow::{anyhow, bail, Result};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BRANCH: &str = "main";
const REMOTE: &str = "refs/remotes/origin/main";
const BASE: &str = "refs/dwa/base";
/// What earlier versions named the machine with dwa open in; removed when found.
const OLD_LEASE: &str = "lease";
/// Network calls: long enough for a slow push of a big database...
const NETWORK: Duration = Duration::from_secs(60);
/// ...and for a command about to write (@sync/sync-before-write), short: offline, it goes on.
const QUICK: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub sha: String,
    /// The machine that made it (from its message, `<machine>: <what>`).
    pub machine: String,
    pub at: i64,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Both hold the same data. `pushed`: a commit went out; `merged`: what the remote's edits did here.
    Synced { pushed: bool, merged: Option<Report> },
    /// The remote couldn't be reached (or refused the push); git's reason.
    Offline(String),
    /// The remote's edits came in, and this machine's stay here: an older dwa could not read
    /// them (@sync/sync-unreleased).
    Held { merged: Option<Report> },
}

/// Why changes stay on this machine (@sync/sync-unreleased).
pub const HELD: &str = "changes here are not sent: this dwa was built from source, and those of a release could not \
                        read its format (`dwa sync --new-format` sends them)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    Local,
    Remote,
}

pub struct Status {
    pub url: Option<String>,
    pub base: Option<Commit>,
    pub remote: Option<Commit>,
    pub local_changed: bool,
    pub held: bool,
    pub remote_changed: bool,
    pub offline: Option<String>,
}

pub struct Syncer {
    git: Git,
    mirror: PathBuf,
    /// Name in the repo → the live database.
    files: Vec<(&'static str, PathBuf)>,
    pub machine: String,
    net: Duration,
    /// Whether it may send a newer format than the remote's.
    new_format: bool,
    /// Content hash per blob id: a blob never changes.
    hashes: RefCell<BTreeMap<String, Option<u64>>>,
}

impl Syncer {
    pub fn new(mirror: PathBuf, files: Vec<(&'static str, PathBuf)>, machine: String) -> Syncer {
        Syncer { git: Git::new(&mirror), mirror, files, machine, net: NETWORK, new_format: false, hashes: RefCell::default() }
    }

    /// With a short network timeout, for a command that waits on it.
    pub fn quick(mut self) -> Syncer {
        self.net = QUICK;
        self
    }

    /// Lets it send a format newer than the remote's, when `yes` (@sync/sync-unreleased).
    pub fn new_format(mut self, yes: bool) -> Syncer {
        self.new_format = yes;
        self
    }

    /// Whether `remote` holds a state in an older format than the live one, which is not to change.
    fn held(&self, remote: Option<&str>) -> Result<bool> {
        if self.new_format {
            return Ok(false);
        }
        for (name, sha) in self.blobs(remote)? {
            let live = self.live(&name);
            if live.exists() {
                let tmp = self.blob_file(&sha, &format!("dwa-format-{name}"))?;
                let theirs = merge::version(&tmp);
                remove_db(&tmp);
                if merge::version(live)? > theirs? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn meta(&self, name: &str) -> PathBuf {
        self.mirror.join(".git").join(name)
    }

    fn op_lock(&self) -> PathBuf {
        self.meta("dwa-op.lock")
    }

    pub fn url(&self) -> Option<String> {
        self.git.run(&["remote", "get-url", "origin"]).ok()
    }

    fn fetch(&self) -> std::result::Result<(), String> {
        match self.git.exec(&["fetch", "--quiet", "--prune", "origin"], self.net) {
            Ok(o) if o.ok => Ok(()),
            Ok(o) => Err(o.why()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Pushes HEAD as the branch: Ok(false) if the remote moved meanwhile (sync again).
    fn push(&self) -> std::result::Result<bool, String> {
        match self.git.exec(&["push", "--quiet", "origin", &format!("HEAD:refs/heads/{BRANCH}")], self.net) {
            Ok(o) if o.ok => Ok(true),
            Ok(o) if ["rejected", "non-fast-forward", "fetch first"].iter().any(|s| o.stderr.contains(s)) => Ok(false),
            Ok(o) => Err(o.why()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn pushed(&self, sha: &str) -> Result<()> {
        self.set_base(sha)?;
        self.git.run(&["update-ref", REMOTE, sha])?;
        Ok(())
    }

    fn base(&self) -> Result<Option<String>> {
        self.git.rev(BASE)
    }

    fn remote(&self) -> Result<Option<String>> {
        self.git.rev(REMOTE)
    }

    fn set_base(&self, sha: &str) -> Result<()> {
        self.git.run(&["update-ref", BASE, sha]).map(|_| ())
    }

    fn live(&self, name: &str) -> &Path {
        &self.files.iter().find(|(n, _)| *n == name).expect("a synced file").1
    }

    /// The blob of each synced file in `commit`.
    fn blobs(&self, commit: Option<&str>) -> Result<BTreeMap<String, String>> {
        let Some(c) = commit else { return Ok(BTreeMap::new()) };
        let mut args = vec!["ls-tree", c, "--"];
        args.extend(self.files.iter().map(|(n, _)| *n));
        let out = self.git.run(&args)?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let (meta, name) = l.split_once('\t')?;
                Some((name.to_string(), meta.split_whitespace().nth(2)?.to_string()))
            })
            .collect())
    }

    fn has_old_lease(&self, commit: Option<&str>) -> Result<bool> {
        let Some(c) = commit else { return Ok(false) };
        Ok(self.git.exec(&["cat-file", "-e", &format!("{c}:{OLD_LEASE}")], Duration::from_secs(30))?.ok)
    }

    pub fn commit_info(&self, sha: &str) -> Result<Commit> {
        let out = self.git.run(&["log", "-1", "--format=%ct%x09%s", sha])?;
        let (at, subject) = out.split_once('\t').unwrap_or((out.as_str(), ""));
        let machine = subject.split_once(':').map(|(m, _)| m.trim().to_string()).unwrap_or_default();
        Ok(Commit { sha: sha.to_string(), machine, at: at.trim().parse().unwrap_or(0) })
    }

    /// Writes a blob to a file of the mirror's `.git`, for SQLite to read.
    fn blob_file(&self, sha: &str, name: &str) -> Result<PathBuf> {
        let bytes = self.git.blob(sha)?.ok_or_else(|| anyhow!("blob {sha} is missing from the mirror"))?;
        let tmp = self.meta(name);
        remove_db(&tmp);
        std::fs::write(&tmp, bytes)?;
        Ok(tmp)
    }

    /// The content hash of a blob, read through a temporary file.
    fn blob_hash(&self, sha: &str) -> Result<Option<u64>> {
        if let Some(h) = self.hashes.borrow().get(sha) {
            return Ok(*h);
        }
        let tmp = self.blob_file(sha, &format!("dwa-blob-{sha}"))?;
        let h = db::content_hash(&tmp);
        remove_db(&tmp);
        let h = h?;
        self.hashes.borrow_mut().insert(sha.to_string(), h);
        Ok(h)
    }

    /// The live databases whose data differs from `commit`'s. A missing live database is
    /// never a change: sync doesn't delete data.
    fn differing(&self, commit: Option<&str>) -> Result<Vec<&'static str>> {
        let blobs = self.blobs(commit)?;
        let mut out = Vec::new();
        for (name, live) in &self.files {
            let Some(h) = db::content_hash(live)? else { continue };
            let theirs = match blobs.get(*name) {
                Some(sha) => self.blob_hash(sha)?,
                None => None,
            };
            if theirs != Some(h) {
                out.push(*name);
            }
        }
        Ok(out)
    }

    /// Whether the live data changed since the base: changes not sent yet (no network).
    pub fn local_changed(&self) -> Result<bool> {
        Ok(!self.differing(self.base()?.as_deref())?.is_empty())
    }

    /// Merges `remote`'s data into the live databases, against `base`'s (@sync/merge).
    fn merge_from(&self, remote: &str, base: Option<&str>) -> Result<Report> {
        let (theirs, ours) = (self.blobs(Some(remote))?, self.blobs(base)?);
        let mut report = Report::default();
        for (name, live) in &self.files {
            let Some(sha) = theirs.get(*name) else { continue };
            if ours.get(*name) == Some(sha) {
                continue;
            }
            let r = self.blob_file(sha, &format!("dwa-merge-remote-{name}"))?;
            let b = ours.get(*name).map(|b| self.blob_file(b, &format!("dwa-merge-base-{name}"))).transpose()?;
            let done = merge::merge(live, b.as_deref(), &r);
            remove_db(&r);
            if let Some(b) = &b {
                remove_db(b);
            }
            report.add(done?);
        }
        Ok(report)
    }

    /// A commit on top of `parent` (the remote head, or nothing for an empty remote) with
    /// snapshots of `files`, and without the old lease file. None if that changes nothing.
    fn commit_on(&self, parent: Option<&str>, files: &[&'static str], what: &str) -> Result<Option<String>> {
        match parent {
            Some(p) => {
                self.git.run(&["checkout", "-q", "-f", "-B", BRANCH, p])?;
            }
            None => {
                // An empty remote: start the branch afresh (dropping an earlier commit that never got out).
                self.git.run(&["symbolic-ref", "HEAD", &format!("refs/heads/{BRANCH}")])?;
                let _ = self.git.run(&["update-ref", "-d", &format!("refs/heads/{BRANCH}")]);
                self.git.run(&["rm", "-r", "-q", "--cached", "--ignore-unmatch", "."])?;
            }
        }
        self.git.run(&["clean", "-f", "-d", "-q"])?;
        for name in files {
            db::snapshot(self.live(name), &self.mirror.join(name))?;
        }
        let _ = std::fs::remove_file(self.mirror.join(OLD_LEASE));
        self.git.run(&["add", "-A", "."])?;
        if self.git.exec(&["diff", "--cached", "--quiet"], Duration::from_secs(30))?.ok {
            return Ok(None);
        }
        let name = format!("user.name=dwa on {}", self.machine);
        let message = format!("{}: {what}", self.machine);
        self.git.run(&["-c", &name, "-c", "user.email=dwa@localhost", "commit", "-q", "--no-verify", "-m", &message])?;
        Ok(Some(self.git.run(&["rev-parse", "HEAD"])?))
    }

    /// One sync (@sync/sync): bring the remote's edits in, then send this machine's data.
    pub fn sync(&self) -> Result<Outcome> {
        let _op = lock::exclusive(&self.op_lock())?;
        // A conflict recorded by an earlier version: a merge settles it now.
        let _ = std::fs::remove_file(self.meta("dwa-conflict"));
        let mut merged: Option<Report> = None;
        for _ in 0..3 {
            if let Err(e) = self.fetch() {
                return Ok(Outcome::Offline(e));
            }
            let (remote, base) = (self.remote()?, self.base()?);
            if remote.is_none() && base.is_some() {
                bail!("the branch `{BRANCH}` is gone from the remote: `dwa sync off`, then `dwa sync init <url>` again");
            }
            if let Some(r) = remote.as_deref() {
                if self.blobs(Some(r))? != self.blobs(base.as_deref())? {
                    let report = self.merge_from(r, base.as_deref())?;
                    merged.get_or_insert_with(Report::default).add(report);
                }
                self.set_base(r)?;
            }
            let changed = self.differing(remote.as_deref())?;
            if changed.is_empty() && !self.has_old_lease(remote.as_deref())? {
                return Ok(Outcome::Synced { pushed: false, merged });
            }
            if !changed.is_empty() && self.held(remote.as_deref())? {
                return Ok(Outcome::Held { merged });
            }
            let what = if changed.is_empty() { "sync" } else { "changes" };
            let Some(sha) = self.commit_on(remote.as_deref(), &changed, what)? else {
                return Ok(Outcome::Synced { pushed: false, merged });
            };
            match self.push() {
                Ok(true) => {
                    self.pushed(&sha)?;
                    return Ok(Outcome::Synced { pushed: true, merged });
                }
                Ok(false) => continue,
                Err(e) => return Ok(Outcome::Offline(e)),
            }
        }
        bail!("the remote kept changing while syncing: try again")
    }

    /// Makes the live data the remote's latest, whatever the remote holds (it stays in history).
    pub fn take_local(&self) -> Result<()> {
        let _op = lock::exclusive(&self.op_lock())?;
        for _ in 0..3 {
            self.fetch().map_err(|e| anyhow!("can't reach the remote: {e}"))?;
            let remote = self.remote()?;
            let files = self.differing(remote.as_deref())?;
            if !files.is_empty() && self.held(remote.as_deref())? {
                bail!("{HELD}");
            }
            match self.commit_on(remote.as_deref(), &files, "kept this machine's data")? {
                None => {
                    if let Some(r) = &remote {
                        self.set_base(r)?;
                    }
                }
                Some(sha) => match self.push() {
                    Ok(true) => self.pushed(&sha)?,
                    Ok(false) => continue,
                    Err(e) => bail!("push failed: {e}"),
                },
            }
            return Ok(());
        }
        bail!("the remote kept changing: try again")
    }

    /// Replaces the live data with the remote's, after backing it up next to itself
    /// (`dwa.db.local-<time>`). Returns the backups.
    pub fn take_remote(&self, stamp: &str) -> Result<Vec<PathBuf>> {
        let _op = lock::exclusive(&self.op_lock())?;
        self.fetch().map_err(|e| anyhow!("can't reach the remote: {e}"))?;
        let Some(r) = self.remote()? else { bail!("the remote has no data yet") };
        for sha in self.blobs(Some(&r))?.values() {
            let tmp = self.blob_file(sha, "dwa-restore-check")?;
            let known = merge::known(&tmp);
            remove_db(&tmp);
            known?;
        }
        let mut backups = Vec::new();
        for name in self.differing(Some(&r))? {
            let live = self.live(name);
            let file = live.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
            let to = live.with_file_name(format!("{file}.local-{stamp}"));
            db::snapshot(live, &to)?;
            backups.push(to);
        }
        let blobs = self.blobs(Some(&r))?;
        for (name, live) in &self.files {
            let Some(sha) = blobs.get(*name) else { continue };
            if self.blob_hash(sha)? == db::content_hash(live)? {
                continue;
            }
            let tmp = self.blob_file(sha, &format!("dwa-restore-{name}"))?;
            let done = db::restore(live, &tmp);
            remove_db(&tmp);
            done?;
        }
        self.set_base(&r)?;
        Ok(backups)
    }

    /// Whether the remote holds a database, and whether that has a session.
    pub fn remote_data(&self) -> Result<(bool, bool)> {
        let Some(sha) = self.blobs(self.remote()?.as_deref())?.get("dwa.db").cloned() else { return Ok((false, false)) };
        let tmp = self.blob_file(&sha, "dwa-remote-check.db")?;
        let sessions = db::has_rows(&tmp, "session");
        remove_db(&tmp);
        Ok((true, sessions?))
    }

    pub fn status(&self) -> Result<Status> {
        let _op = lock::exclusive(&self.op_lock())?;
        let offline = self.fetch().err();
        let (remote, base) = (self.remote()?, self.base()?);
        let local_changed = !self.differing(base.as_deref())?.is_empty();
        Ok(Status {
            url: self.url(),
            base: base.as_deref().map(|b| self.commit_info(b)).transpose()?,
            remote: remote.as_deref().map(|r| self.commit_info(r)).transpose()?,
            local_changed,
            held: local_changed && self.held(remote.as_deref())?,
            remote_changed: self.blobs(remote.as_deref())? != self.blobs(base.as_deref())?,
            offline,
        })
    }
}

/// Removes a database file and what SQLite may have left beside it.
fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::process::Command;

    pub struct Machine {
        pub dir: PathBuf,
        pub s: Syncer,
    }

    impl Machine {
        pub fn db(&self) -> PathBuf {
            self.dir.join("dwa.db")
        }

        pub fn sql(&self, sql: &str) {
            drop(dwa_store::SqliteStore::open(&self.db()).unwrap());
            Connection::open(self.db()).unwrap().execute_batch(sql).unwrap();
        }

        pub fn goals(&self) -> Vec<String> {
            let c = Connection::open(self.db()).unwrap();
            let mut st = c.prepare("SELECT id || ' ' || goal FROM session ORDER BY id").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        }
    }

    pub fn setup(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("dwa-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let remote = root.join("remote.git");
        let ok = Command::new("git").args(["init", "-q", "--bare", "-b", "main"]).arg(&remote).status().unwrap().success();
        assert!(ok);
        (root, remote)
    }

    pub fn machine(root: &Path, remote: &Path, name: &str) -> Machine {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mirror = dir.join(".sync");
        let ok = Command::new("git").args(["clone", "-q"]).arg(remote).arg(&mirror).output().unwrap().status.success();
        assert!(ok);
        let files = vec![("dwa.db", dir.join("dwa.db"))];
        Machine { s: Syncer::new(mirror, files, name.to_string()), dir }
    }

    fn pushed(o: Outcome) -> Option<Report> {
        match o {
            Outcome::Synced { pushed: true, merged } => merged,
            o => panic!("{o:?}"),
        }
    }

    const S: &str = "INSERT INTO session (goal, started_at) VALUES";

    #[test]
    fn writes_on_two_machines_merge_without_a_conflict() {
        let (root, remote) = setup("merge");
        let a = machine(&root, &remote, "laptop");
        a.sql(&format!("{S} ('one', 100);"));
        pushed(a.s.sync().unwrap());
        let b = machine(&root, &remote, "desktop");
        b.s.take_remote("x").unwrap();

        // The laptop works and pushes; the desktop, not synced since, records an agent state.
        a.sql("UPDATE session SET result = 'done', ended_at = 200;");
        pushed(a.s.sync().unwrap());
        b.sql("INSERT INTO agent_session (id, kind, state, since, machine) VALUES ('x', 'claude', 'waiting', 250, 'desktop');");
        let report = pushed(b.s.sync().unwrap()).expect("the laptop's edit came in");
        assert_eq!((report.applied, report.clashes), (1, 0));
        assert_eq!(a.s.sync().unwrap(), Outcome::Synced { pushed: false, merged: Some(Report { applied: 1, ..Report::default() }) });
        for m in [&a, &b] {
            let c = Connection::open(m.db()).unwrap();
            let (result, agents): (String, i64) =
                c.query_row("SELECT (SELECT result FROM session), (SELECT count(*) FROM agent_session)", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert_eq!((result.as_str(), agents), ("done", 1), "{}", m.s.machine);
        }
        assert!(!a.s.local_changed().unwrap() && !b.s.local_changed().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sessions_started_on_both_keep_the_repos_ids() {
        let (root, remote) = setup("ids");
        let a = machine(&root, &remote, "laptop");
        a.sql(&format!("{S} ('one', 100);"));
        pushed(a.s.sync().unwrap());
        let b = machine(&root, &remote, "desktop");
        b.s.take_remote("x").unwrap();
        a.sql(&format!("UPDATE session SET ended_at = 150; {S} ('laptop two', 200);"));
        pushed(a.s.sync().unwrap());
        b.sql(&format!("{S} ('desktop two', 300);"));
        let report = pushed(b.s.sync().unwrap()).unwrap();
        assert_eq!(report.moved, [(2, 3)]);
        assert_eq!(b.goals(), ["1 one", "2 laptop two", "3 desktop two"]);
        a.s.sync().unwrap();
        assert_eq!(a.goals(), b.goals());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn offline_changes_go_out_with_the_next_sync() {
        let (root, remote) = setup("offline");
        let a = machine(&root, &remote, "laptop");
        a.sql(&format!("{S} ('one', 100);"));
        pushed(a.s.sync().unwrap());
        let gone = root.join("gone.git");
        std::fs::rename(&remote, &gone).unwrap();
        a.sql(&format!("{S} ('two', 200);"));
        assert!(matches!(a.s.sync().unwrap(), Outcome::Offline(_)));
        assert!(a.s.local_changed().unwrap());
        std::fs::rename(&gone, &remote).unwrap();
        pushed(a.s.sync().unwrap());
        assert!(!a.s.local_changed().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_old_lease_and_conflict_are_dropped() {
        let (root, remote) = setup("lease");
        let a = machine(&root, &remote, "laptop");
        a.sql(&format!("{S} ('one', 100);"));
        pushed(a.s.sync().unwrap());
        // As an earlier version left it: a lease in the repo, a conflict recorded here.
        std::fs::write(a.s.mirror.join(OLD_LEASE), "machine = laptop\nsince = 1\n").unwrap();
        a.s.git.run(&["add", OLD_LEASE]).unwrap();
        a.s.git.run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "laptop: opened dwa"]).unwrap();
        a.s.git.run(&["push", "-q", "origin", "HEAD:main"]).unwrap();
        std::fs::write(a.s.meta("dwa-conflict"), "remote = x\n").unwrap();
        pushed(a.s.sync().unwrap());
        let r = a.s.remote().unwrap();
        assert!(!a.s.has_old_lease(r.as_deref()).unwrap());
        assert!(!a.s.meta("dwa-conflict").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
