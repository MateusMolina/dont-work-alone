//! The sync engine: a git mirror of the databases next to the live ones.
//!
//! The mirror (`<data>/.sync`) is a clone of the user's repo, holding consistent snapshots of
//! `dwa.db`, `idle.db` and `tickets.db`, plus a `lease` file naming the machine with dwa open.
//! The live databases are never touched by git. `refs/dwa/base` is the commit whose data the
//! live databases last matched; every sync compares both sides against it:
//!
//! | local changed | remote changed | what happens                                      |
//! |---------------|----------------|---------------------------------------------------|
//! | no            | no             | nothing (the lease may still change)              |
//! | yes           | no             | snapshot, commit on top of the remote, push       |
//! | no            | yes            | the remote's data replaces the live data          |
//! | yes           | yes            | conflict: both kept, nothing overwritten          |
//!
//! "Changed" compares what the databases hold (see `db::content_hash`), not their bytes.
//! Commits always go on top of the freshly fetched remote head and are pushed without force,
//! so a commit that didn't get out is simply made again next time.

use super::{db, git::Git, lock};
use anyhow::{anyhow, bail, Result};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BRANCH: &str = "main";
const REMOTE: &str = "refs/remotes/origin/main";
const BASE: &str = "refs/dwa/base";
const LEASE: &str = "lease";

pub const BUSY: &str = "another dwa on this machine has the data open (another pane, or the keeper at work): \
                        quit it or wait a moment, then try again";

/// The machine that has dwa open, as recorded in the repo.
#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub machine: String,
    pub since: i64,
}

impl Lease {
    fn parse(text: &str) -> Option<Lease> {
        let (mut machine, mut since) = (String::new(), 0);
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            match k.trim() {
                "machine" => machine = v.trim().to_string(),
                "since" => since = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        (!machine.is_empty()).then_some(Lease { machine, since })
    }

    fn render(&self) -> String {
        format!("# The machine with dwa open (written by dwa sync).\nmachine = {}\nsince = {}\n", self.machine, self.since)
    }
}

/// What a sync does with the lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseMode {
    /// Take it, whoever holds it (after the user said yes).
    Claim,
    /// Keep it, or take it if it's free; stop if another machine holds it.
    Hold,
    /// Give it up.
    Release,
    /// Leave it alone; push nothing while another machine holds it.
    Ignore,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub sha: String,
    /// The machine that made it (from its message, `<machine>: <what>`).
    pub machine: String,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub remote: Commit,
    /// The remote's versions of the databases that differ, saved next to the live ones.
    pub saved: Vec<PathBuf>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// In step with the remote. `pushed`: a commit went out; `restored`: the remote's data came in.
    Synced { pushed: bool, restored: bool },
    /// Another machine holds the lease: nothing was pushed.
    Held { lease: Lease, local_changed: bool },
    /// The remote has newer data, and replacing the live data wasn't allowed (it's open).
    RemoteAhead { last: Commit },
    Conflict(Conflict),
    /// The remote couldn't be reached (or refused the push); git's reason.
    Offline(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    Local,
    Remote,
}

pub struct Status {
    pub url: Option<String>,
    pub base: Option<Commit>,
    pub remote: Option<Commit>,
    pub lease: Option<Lease>,
    pub local_changed: bool,
    pub remote_changed: bool,
    pub offline: Option<String>,
    pub conflict: Option<Conflict>,
}

/// The lease and the remote's last commit, or why the remote couldn't be reached.
pub type Peek = std::result::Result<(Option<Lease>, Option<Commit>), String>;

pub struct Syncer {
    git: Git,
    mirror: PathBuf,
    /// Name in the repo → the live database.
    files: Vec<(&'static str, PathBuf)>,
    pub machine: String,
    /// Content hash per blob id: a blob never changes.
    hashes: RefCell<BTreeMap<String, Option<u64>>>,
}

impl Syncer {
    pub fn new(mirror: PathBuf, files: Vec<(&'static str, PathBuf)>, machine: String) -> Syncer {
        Syncer { git: Git::new(&mirror), mirror, files, machine, hashes: RefCell::default() }
    }

    fn meta(&self, name: &str) -> PathBuf {
        self.mirror.join(".git").join(name)
    }

    pub fn data_lock(&self) -> PathBuf {
        self.meta("dwa-data.lock")
    }

    fn op_lock(&self) -> PathBuf {
        self.meta("dwa-op.lock")
    }

    fn conflict_file(&self) -> PathBuf {
        self.meta("dwa-conflict")
    }

    pub fn url(&self) -> Option<String> {
        self.git.run(&["remote", "get-url", "origin"]).ok()
    }

    fn fetch(&self) -> std::result::Result<(), String> {
        match self.git.net(&["fetch", "--quiet", "--prune", "origin"]) {
            Ok(o) if o.ok => Ok(()),
            Ok(o) => Err(o.why()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Pushes HEAD as the branch: Ok(false) if the remote moved meanwhile (sync again).
    fn push(&self) -> std::result::Result<bool, String> {
        match self.git.net(&["push", "--quiet", "origin", &format!("HEAD:refs/heads/{BRANCH}")]) {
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

    fn lease_at(&self, commit: Option<&str>) -> Result<Option<Lease>> {
        let Some(c) = commit else { return Ok(None) };
        Ok(self.git.blob(&format!("{c}:{LEASE}"))?.and_then(|b| Lease::parse(&String::from_utf8_lossy(&b))))
    }

    pub fn commit_info(&self, sha: &str) -> Result<Commit> {
        let out = self.git.run(&["log", "-1", "--format=%ct%x09%s", sha])?;
        let (at, subject) = out.split_once('\t').unwrap_or((out.as_str(), ""));
        let machine = subject.split_once(':').map(|(m, _)| m.trim().to_string()).unwrap_or_default();
        Ok(Commit { sha: sha.to_string(), machine, at: at.trim().parse().unwrap_or(0) })
    }

    /// The content hash of a blob, read through a temporary file.
    fn blob_hash(&self, sha: &str) -> Result<Option<u64>> {
        if let Some(h) = self.hashes.borrow().get(sha) {
            return Ok(*h);
        }
        let bytes = self.git.blob(sha)?.ok_or_else(|| anyhow!("blob {sha} is missing from the mirror"))?;
        let tmp = self.meta(&format!("dwa-blob-{sha}"));
        std::fs::write(&tmp, bytes)?;
        let h = db::content_hash(&tmp);
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", tmp.display()));
        }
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

    /// Whether the live data changed since the last sync (no network).
    pub fn local_changed(&self) -> Result<bool> {
        Ok(!self.differing(self.base()?.as_deref())?.is_empty())
    }

    /// The lease as of the last fetch (no network).
    pub fn cached_lease(&self) -> Result<Option<Lease>> {
        self.lease_at(self.remote()?.as_deref())
    }

    pub fn conflict(&self) -> Result<Option<Conflict>> {
        let Ok(text) = std::fs::read_to_string(self.conflict_file()) else { return Ok(None) };
        let mut c = Conflict { remote: Commit { sha: String::new(), machine: String::new(), at: 0 }, saved: vec![] };
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            match k.trim() {
                "remote" => c.remote.sha = v.to_string(),
                "machine" => c.remote.machine = v.to_string(),
                "at" => c.remote.at = v.parse().unwrap_or(0),
                "saved" => c.saved.push(PathBuf::from(v)),
                _ => {}
            }
        }
        Ok(Some(c))
    }

    /// Saves the remote's differing databases next to the live ones and remembers the conflict.
    fn record_conflict(&self, remote: &str, base: Option<&str>) -> Result<Conflict> {
        let info = self.commit_info(remote)?;
        let short = &remote[..7.min(remote.len())];
        let (theirs, ours) = (self.blobs(Some(remote))?, self.blobs(base)?);
        let mut saved = Vec::new();
        for (name, live) in &self.files {
            let Some(sha) = theirs.get(*name) else { continue };
            if ours.get(*name) == Some(sha) {
                continue;
            }
            let file = live.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
            let to = live.with_file_name(format!("{file}.remote-{short}"));
            std::fs::write(&to, self.git.blob(sha)?.unwrap_or_default())?;
            saved.push(to);
        }
        let mut text = format!("remote = {remote}\nmachine = {}\nat = {}\n", info.machine, info.at);
        for s in &saved {
            text.push_str(&format!("saved = {}\n", s.display()));
        }
        std::fs::write(self.conflict_file(), text)?;
        Ok(Conflict { remote: info, saved })
    }

    /// Replaces the live data with `commit`'s, for the databases that differ. Needs every other
    /// dwa process of this machine to have let go of the data.
    fn restore_from(&self, commit: &str) -> Result<()> {
        let _lock = lock::try_exclusive(&self.data_lock(), Duration::from_secs(5))?.ok_or_else(|| anyhow!(BUSY))?;
        let blobs = self.blobs(Some(commit))?;
        for (name, live) in &self.files {
            let Some(sha) = blobs.get(*name) else { continue };
            if self.blob_hash(sha)? == db::content_hash(live)? {
                continue;
            }
            let tmp = self.meta(&format!("dwa-restore-{name}"));
            std::fs::write(&tmp, self.git.blob(sha)?.unwrap_or_default())?;
            let r = db::restore(live, &tmp);
            let _ = std::fs::remove_file(&tmp);
            r?;
        }
        Ok(())
    }

    /// A commit on top of `parent` (the remote head, or nothing for an empty remote) with
    /// snapshots of `files` and the lease. None if that changes nothing.
    fn commit_on(&self, parent: Option<&str>, files: &[&'static str], lease: Option<&Lease>, what: &str) -> Result<Option<String>> {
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
        let lease_file = self.mirror.join(LEASE);
        match lease {
            Some(l) => std::fs::write(&lease_file, l.render())?,
            None => {
                let _ = std::fs::remove_file(&lease_file);
            }
        }
        self.git.run(&["add", "-A", "."])?;
        if self.git.exec(&["diff", "--cached", "--quiet"], Duration::from_secs(30))?.ok {
            return Ok(None);
        }
        let name = format!("user.name=dwa on {}", self.machine);
        let message = format!("{}: {what}", self.machine);
        self.git.run(&["-c", &name, "-c", "user.email=dwa@localhost", "commit", "-q", "--no-verify", "-m", &message])?;
        Ok(Some(self.git.run(&["rev-parse", "HEAD"])?))
    }

    /// The lease and the remote's last commit, fresh from the remote; Err(reason) when offline.
    pub fn peek(&self) -> Result<Peek> {
        let _op = lock::exclusive(&self.op_lock())?;
        if let Err(e) = self.fetch() {
            return Ok(Err(e));
        }
        let r = self.remote()?;
        Ok(Ok((self.lease_at(r.as_deref())?, r.map(|r| self.commit_info(&r)).transpose()?)))
    }

    /// One sync, the four cases of the module docs. `allow_restore`: the caller has no database
    /// open, so the remote's data may replace the live data.
    pub fn reconcile(&self, mode: LeaseMode, allow_restore: bool, now: i64) -> Result<Outcome> {
        let _op = lock::exclusive(&self.op_lock())?;
        if let Some(c) = self.conflict()? {
            return Ok(Outcome::Conflict(c));
        }
        for _ in 0..3 {
            if let Err(e) = self.fetch() {
                return Ok(Outcome::Offline(e));
            }
            let (remote, base) = (self.remote()?, self.base()?);
            if remote.is_none() && base.is_some() {
                bail!("the branch `{BRANCH}` is gone from the remote: `dwa sync off`, then `dwa sync init <url>` again");
            }
            let lease = self.lease_at(remote.as_deref())?;
            let changed = self.differing(base.as_deref())?;
            let remote_changed = self.blobs(remote.as_deref())? != self.blobs(base.as_deref())?;
            if !changed.is_empty() && remote_changed {
                let r = remote.as_deref().expect("a remote that changed exists");
                return Ok(Outcome::Conflict(self.record_conflict(r, base.as_deref())?));
            }
            let mine = lease.as_ref().filter(|l| l.machine == self.machine);
            if let Some(other) = lease.as_ref().filter(|l| l.machine != self.machine) {
                if mode != LeaseMode::Claim {
                    return Ok(Outcome::Held { lease: other.clone(), local_changed: !changed.is_empty() });
                }
            }
            let mut restored = false;
            if remote_changed {
                let r = remote.as_deref().expect("a remote that changed exists");
                if !allow_restore {
                    return Ok(Outcome::RemoteAhead { last: self.commit_info(r)? });
                }
                self.restore_from(r)?;
                self.set_base(r)?;
                restored = true;
            }
            let want = match mode {
                LeaseMode::Claim | LeaseMode::Hold => {
                    Some(mine.cloned().unwrap_or_else(|| Lease { machine: self.machine.clone(), since: now }))
                }
                LeaseMode::Release if mine.is_some() => None,
                LeaseMode::Release | LeaseMode::Ignore => lease.clone(),
            };
            let what = describe(!changed.is_empty(), lease.as_ref(), want.as_ref(), &self.machine);
            let commit = if changed.is_empty() && want == lease {
                None
            } else {
                self.commit_on(remote.as_deref(), &changed, want.as_ref(), &what)?
            };
            let Some(sha) = commit else {
                if let Some(r) = &remote {
                    self.set_base(r)?;
                }
                return Ok(Outcome::Synced { pushed: false, restored });
            };
            match self.push() {
                Ok(true) => {
                    self.pushed(&sha)?;
                    return Ok(Outcome::Synced { pushed: true, restored });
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
            let lease = self.lease_at(remote.as_deref())?;
            let files = self.differing(remote.as_deref())?;
            match self.commit_on(remote.as_deref(), &files, lease.as_ref(), "kept this machine's data")? {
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
            let _ = std::fs::remove_file(self.conflict_file());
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
        let mut backups = Vec::new();
        for name in self.differing(Some(&r))? {
            let live = self.live(name);
            let file = live.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
            let to = live.with_file_name(format!("{file}.local-{stamp}"));
            db::snapshot(live, &to)?;
            backups.push(to);
        }
        self.restore_from(&r)?;
        self.set_base(&r)?;
        let _ = std::fs::remove_file(self.conflict_file());
        Ok(backups)
    }

    /// Whether the remote holds a user database.
    pub fn remote_has_data(&self) -> Result<bool> {
        Ok(self.blobs(self.remote()?.as_deref())?.contains_key("dwa.db"))
    }

    pub fn status(&self) -> Result<Status> {
        let _op = lock::exclusive(&self.op_lock())?;
        let offline = self.fetch().err();
        let (remote, base) = (self.remote()?, self.base()?);
        Ok(Status {
            url: self.url(),
            base: base.as_deref().map(|b| self.commit_info(b)).transpose()?,
            remote: remote.as_deref().map(|r| self.commit_info(r)).transpose()?,
            lease: self.lease_at(remote.as_deref())?,
            local_changed: !self.differing(base.as_deref())?.is_empty(),
            remote_changed: self.blobs(remote.as_deref())? != self.blobs(base.as_deref())?,
            offline,
            conflict: self.conflict()?,
        })
    }
}

/// The commit message after `<machine>: `.
fn describe(data: bool, before: Option<&Lease>, after: Option<&Lease>, me: &str) -> String {
    let mut parts = Vec::new();
    if data {
        parts.push("changes".to_string());
    }
    match (before, after) {
        (b, Some(a)) if a.machine == me && b.is_none_or(|b| b.machine != me) => match b {
            Some(b) => parts.push(format!("took over from {}", b.machine)),
            None => parts.push("opened dwa".to_string()),
        },
        (Some(b), None) if b.machine == me => parts.push("closed dwa".to_string()),
        _ => {}
    }
    if parts.is_empty() {
        parts.push("sync".to_string());
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::process::Command;

    struct Machine {
        dir: PathBuf,
        s: Syncer,
    }

    impl Machine {
        fn db(&self) -> PathBuf {
            self.dir.join("dwa.db")
        }

        fn add(&self, v: &str) {
            let c = Connection::open(self.db()).unwrap();
            let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).unwrap();
            c.execute_batch("CREATE TABLE IF NOT EXISTS domain (v TEXT)").unwrap();
            c.execute("INSERT INTO domain (v) VALUES (?1)", [v]).unwrap();
        }

        fn rows(&self) -> Vec<String> {
            let c = Connection::open(self.db()).unwrap();
            let mut st = c.prepare("SELECT v FROM domain ORDER BY rowid").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        }
    }

    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("dwa-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let remote = root.join("remote.git");
        let ok = Command::new("git").args(["init", "-q", "--bare", "-b", "main"]).arg(&remote).status().unwrap().success();
        assert!(ok);
        (root, remote)
    }

    fn machine(root: &Path, remote: &Path, name: &str) -> Machine {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mirror = dir.join(".sync");
        let ok = Command::new("git").args(["clone", "-q"]).arg(remote).arg(&mirror).output().unwrap().status.success();
        assert!(ok);
        let files = vec![("dwa.db", dir.join("dwa.db")), ("idle.db", dir.join("idle.db")), ("tickets.db", dir.join("tickets.db"))];
        Machine { s: Syncer::new(mirror, files, name.to_string()), dir }
    }

    fn synced(pushed: bool, restored: bool) -> Outcome {
        Outcome::Synced { pushed, restored }
    }

    #[test]
    fn two_machines_hand_the_data_over() {
        let (root, remote) = setup("handover");
        let a = machine(&root, &remote, "laptop");
        a.add("work");
        assert_eq!(a.s.reconcile(LeaseMode::Ignore, false, 100).unwrap(), synced(true, false));
        assert_eq!(a.s.reconcile(LeaseMode::Ignore, false, 100).unwrap(), synced(false, false), "nothing new");

        // A new machine adopts the remote's data.
        let b = machine(&root, &remote, "desktop");
        assert!(b.s.remote_has_data().is_ok());
        assert!(b.s.take_remote("x").unwrap().is_empty(), "nothing local to back up");
        assert_eq!(b.rows(), ["work"]);

        // The laptop opens dwa and works: the lease is its.
        a.add("guitar");
        assert_eq!(a.s.reconcile(LeaseMode::Hold, false, 200).unwrap(), synced(true, false));
        assert_eq!(a.s.cached_lease().unwrap(), Some(Lease { machine: "laptop".into(), since: 200 }));

        // The desktop finds it open on the laptop; taking over brings the data in.
        let held = b.s.reconcile(LeaseMode::Hold, true, 300).unwrap();
        assert_eq!(held, Outcome::Held { lease: Lease { machine: "laptop".into(), since: 200 }, local_changed: false });
        assert_eq!(b.s.reconcile(LeaseMode::Claim, true, 300).unwrap(), synced(true, true));
        assert_eq!(b.rows(), ["work", "guitar"]);

        // The laptop, left open, notices.
        match a.s.reconcile(LeaseMode::Hold, false, 400).unwrap() {
            Outcome::Held { lease, local_changed: false } => assert_eq!(lease.machine, "desktop"),
            o => panic!("{o:?}"),
        }

        // The desktop closes dwa: the lease is free, and the laptop may sync again.
        b.add("chess");
        assert_eq!(b.s.reconcile(LeaseMode::Release, false, 500).unwrap(), synced(true, false));
        assert_eq!(b.s.cached_lease().unwrap(), None);
        match a.s.reconcile(LeaseMode::Hold, false, 600).unwrap() {
            Outcome::RemoteAhead { last } => assert_eq!(last.machine, "desktop"),
            o => panic!("{o:?}"),
        }
        assert_eq!(a.s.reconcile(LeaseMode::Hold, true, 600).unwrap(), synced(true, true));
        assert_eq!(a.rows(), ["work", "guitar", "chess"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn both_sides_changed_keeps_both() {
        let (root, remote) = setup("conflict");
        let a = machine(&root, &remote, "laptop");
        a.add("work");
        a.s.reconcile(LeaseMode::Ignore, false, 100).unwrap();
        let b = machine(&root, &remote, "desktop");
        b.s.take_remote("x").unwrap();

        // Offline on the laptop, the desktop works and pushes; then the laptop works too.
        b.add("desktop-only");
        assert_eq!(b.s.reconcile(LeaseMode::Ignore, false, 200).unwrap(), synced(true, false));
        a.add("laptop-only");
        let c = match a.s.reconcile(LeaseMode::Hold, false, 300).unwrap() {
            Outcome::Conflict(c) => c,
            o => panic!("{o:?}"),
        };
        assert_eq!(c.remote.machine, "desktop");
        assert_eq!(c.saved.len(), 1);
        assert!(c.saved[0].file_name().unwrap().to_string_lossy().starts_with("dwa.db.remote-"));
        // Stays a conflict until resolved; nothing was overwritten.
        assert!(matches!(a.s.reconcile(LeaseMode::Ignore, false, 301).unwrap(), Outcome::Conflict(_)));
        assert_eq!(a.rows(), ["work", "laptop-only"]);

        a.s.take_local().unwrap();
        assert_eq!(a.s.conflict().unwrap(), None);
        assert_eq!(a.s.reconcile(LeaseMode::Ignore, false, 400).unwrap(), synced(false, false));
        // The desktop gets the laptop's version.
        assert_eq!(b.s.reconcile(LeaseMode::Ignore, true, 500).unwrap(), synced(false, true));
        assert_eq!(b.rows(), ["work", "laptop-only"]);

        // Or the other way round: keep the remote's, with a backup of the local data.
        b.add("b2");
        b.s.reconcile(LeaseMode::Ignore, false, 600).unwrap();
        a.add("a2");
        assert!(matches!(a.s.reconcile(LeaseMode::Ignore, false, 700).unwrap(), Outcome::Conflict(_)));
        let backups = a.s.take_remote("stamp").unwrap();
        assert_eq!(backups, [a.dir.join("dwa.db.local-stamp")]);
        assert_eq!(a.rows(), ["work", "laptop-only", "b2"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lease_messages() {
        let l = |m: &str| Lease { machine: m.into(), since: 1 };
        assert_eq!(describe(true, None, Some(&l("a")), "a"), "changes, opened dwa");
        assert_eq!(describe(false, Some(&l("b")), Some(&l("a")), "a"), "took over from b");
        assert_eq!(describe(false, Some(&l("a")), None, "a"), "closed dwa");
        assert_eq!(describe(true, Some(&l("a")), Some(&l("a")), "a"), "changes");
        assert_eq!(Lease::parse(&l("x y").render()), Some(l("x y")));
        assert_eq!(Lease::parse("machine = \n"), None);
    }
}
