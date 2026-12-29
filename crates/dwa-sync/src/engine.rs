//! The sync engine: a git mirror of the database next to the live one.
//!
//! The mirror (`<data>/.sync`) is a clone of the user's repo holding consistent snapshots of
//! `dwa.db`. Git never touches the live database. `refs/dwa/base` is the commit whose data
//! this machine last brought in or sent: the base of the merge.
//!
//! A sync: fetch; when the remote's data differs from the base's, merge the
//! remote's edits into the live database (`merge`) and take the remote as the base; then,
//! when the live data differs from the base, snapshot it in a commit on top of the remote and
//! push it, without force. A push the remote refuses because it moved means fetching and
//! merging again; a commit that didn't get out is made again by the next sync.

use crate::git::{self, Git};
use crate::merge::{self, Report};
use crate::{db, lock, seen, State};
use anyhow::{anyhow, bail, Result};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BRANCH: &str = "main";
const REMOTE: &str = "refs/remotes/origin/main";
const BASE: &str = "refs/dwa/base";
/// Network calls: long enough for a slow push of a big database...
const NETWORK: Duration = Duration::from_secs(60);
/// ...and for a command about to write short: offline, it goes on.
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
    /// them.
    Held { merged: Option<Report> },
}

/// Why changes stay on this machine.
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
    state: State,
    net: Duration,
    /// Whether it may send a newer format than the remote's.
    new_format: bool,
    /// Content hash per blob id: a blob never changes.
    hashes: RefCell<BTreeMap<String, Option<u64>>>,
}

impl Syncer {
    pub fn new(mirror: PathBuf, files: Vec<(&'static str, PathBuf)>, machine: String, state: State) -> Syncer {
        Syncer { git: Git::new(&mirror), mirror, files, machine, state, net: NETWORK, new_format: false, hashes: RefCell::default() }
    }

    /// With a short network timeout, for a command that waits on it.
    pub fn quick(mut self) -> Syncer {
        self.net = QUICK;
        self
    }

    /// Lets it send a format newer than the remote's, when `yes`.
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
        let h = db::content_hash(&tmp, &self.state);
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
            let Some(h) = db::content_hash(live, &self.state)? else { continue };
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

    /// Merges `remote`'s data into the live databases, against `base`'s.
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
            let done = merge::merge(live, b.as_deref(), &r, &self.state);
            remove_db(&r);
            if let Some(b) = &b {
                remove_db(b);
            }
            report.add(done?);
        }
        Ok(report)
    }

    /// A commit on top of `parent` (the remote head, or nothing for an empty remote) with
    /// snapshots of `files`. None if that changes nothing.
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
            db::snapshot_to_send(self.live(name), &self.mirror.join(name), self.state.own_table)?;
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

    /// One sync: bring the remote's edits in, then send this machine's data.
    pub fn sync(&self) -> Result<Outcome> {
        self.run(false)
    }

    /// The one that sends what is left; without anything left it does not ask the remote.
    pub fn last_sync(&self) -> Result<Outcome> {
        self.run(true)
    }

    fn run(&self, last: bool) -> Result<Outcome> {
        let _op = lock::exclusive(&self.op_lock())?;
        if last && self.base().is_ok_and(|b| b.is_some()) && self.local_changed().is_ok_and(|changed| !changed) {
            seen::nothing_left(&self.mirror);
            return Ok(Outcome::Synced { pushed: false, merged: None });
        }
        let began = seen::began(&self.mirror, last);
        let done = self.exchange();
        let why = match &done {
            Ok(Outcome::Synced { .. }) => None,
            Ok(Outcome::Offline(why)) => Some(git::in_short(why)),
            Ok(Outcome::Held { .. }) => Some("changes here are not sent".to_string()),
            Err(e) => Some(format!("{e:#}")),
        };
        seen::ended(&self.mirror, began, last, why);
        done
    }

    fn exchange(&self) -> Result<Outcome> {
        for (_, live) in &self.files {
            db::drop_others(live, self.state.own_table, &self.machine)?;
        }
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
            if changed.is_empty() {
                return Ok(Outcome::Synced { pushed: false, merged });
            }
            if self.held(remote.as_deref())? {
                return Ok(Outcome::Held { merged });
            }
            let Some(sha) = self.commit_on(remote.as_deref(), &changed, "changes")? else {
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
            let known = merge::known(&tmp, &self.state);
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
            if self.blob_hash(sha)? == db::content_hash(live, &self.state)? {
                continue;
            }
            let tmp = self.blob_file(sha, &format!("dwa-restore-{name}"))?;
            let done = db::restore(live, &tmp, self.state.own_table);
            remove_db(&tmp);
            done?;
        }
        self.set_base(&r)?;
        Ok(backups)
    }

    /// Whether the remote holds a database, and whether that has a record.
    pub fn remote_data(&self) -> Result<(bool, bool)> {
        let Some(sha) = self.blobs(self.remote()?.as_deref())?.get("dwa.db").cloned() else { return Ok((false, false)) };
        let tmp = self.blob_file(&sha, "dwa-remote-check.db")?;
        let records = db::has_records(&tmp, &self.state);
        remove_db(&tmp);
        Ok((true, records?))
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

    fn test_state() -> State {
        State {
            version: 9,
            first: 9,
            own_table: Some("agent"),
            moments: &[("stretch", "seen_at")],
            record_tables: &["stretch", "run"],
            open: |p| {
                if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(d)?;
                }
                let c = Connection::open(p)?;
                let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
                let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                if v < 9 {
                    c.execute_batch(
                        "CREATE TABLE IF NOT EXISTS stretch (id TEXT PRIMARY KEY, machine TEXT NOT NULL, repository TEXT, folder TEXT, agent TEXT, started_at INTEGER NOT NULL, ended_at INTEGER, seen_at INTEGER NOT NULL);
                         CREATE TABLE IF NOT EXISTS agent (id TEXT PRIMARY KEY, kind TEXT NOT NULL, repository TEXT, folder TEXT, branch TEXT, machine TEXT NOT NULL, state TEXT NOT NULL, since INTEGER NOT NULL, opened_at INTEGER NOT NULL);
                         PRAGMA user_version = 9;",
                    )?;
                }
                Ok(())
            },
        }
    }

    impl Machine {
        pub fn db(&self) -> PathBuf {
            self.dir.join("dwa.db")
        }

        pub fn sql(&self, sql: &str) {
            (test_state().open)(&self.db()).unwrap();
            Connection::open(self.db()).unwrap().execute_batch(sql).unwrap();
        }

        /// The records it has, by table and id.
        pub fn holds(&self) -> Vec<String> {
            let c = Connection::open(self.db()).unwrap();
            let mut st = c.prepare("SELECT 'agent ' || id AS what FROM agent UNION SELECT 'stretch ' || id FROM stretch ORDER BY what").unwrap();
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
        Machine { s: Syncer::new(mirror, files, name.to_string(), test_state()), dir }
    }

    fn pushed(o: Outcome) -> Option<Report> {
        match o {
            Outcome::Synced { pushed: true, merged } => merged,
            o => panic!("{o:?}"),
        }
    }

    /// A stretch of the clock on machine `m`, from minute `from` to minute `to`.
    fn time(m: &str, from: i64, to: i64) -> String {
        format!("INSERT INTO stretch VALUES ('{m}{from}', '{m}', 'shop', NULL, NULL, {}, {}, {});", from * 60, to * 60, to * 60)
    }

    fn two(name: &str) -> (PathBuf, PathBuf, Machine, Machine) {
        let (root, remote) = setup(name);
        let a = machine(&root, &remote, "laptop");
        a.sql(&time("laptop", 0, 10));
        pushed(a.s.sync().unwrap());
        let b = machine(&root, &remote, "desktop");
        b.s.take_remote("x").unwrap();
        (root, remote, a, b)
    }

    #[test]
    fn writes_on_two_machines_merge_without_a_conflict() {
        let (root, _, a, b) = two("merge");
        a.sql(&time("laptop", 20, 30));
        pushed(a.s.sync().unwrap());
        b.sql(&time("desktop", 40, 50));
        let report = pushed(b.s.sync().unwrap()).expect("the laptop's came in");
        assert_eq!(report, Report { applied: 1, clashes: 0 });
        assert_eq!(a.s.sync().unwrap(), Outcome::Synced { pushed: false, merged: Some(Report { applied: 1, clashes: 0 }) });
        for m in [&a, &b] {
            assert_eq!(m.holds(), ["stretch desktop40", "stretch laptop0", "stretch laptop20"], "{}", m.s.machine);
        }
        assert!(!a.s.local_changed().unwrap() && !b.s.local_changed().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Machines that hold the same send nothing any more.
    fn settled(a: &Machine, b: &Machine) {
        for m in [a, b, a, b] {
            match m.s.sync().unwrap() {
                Outcome::Synced { pushed, merged } => assert!(!pushed && merged.is_none_or(|r| r.applied == 0), "{}", m.s.machine),
                o => panic!("{o:?}"),
            }
        }
    }

    #[test]
    fn a_record_that_changes_goes_out_once() {
        let (root, _, a, b) = two("settle");
        a.sql(&time("laptop", 20, 30));
        a.s.sync().unwrap();
        b.s.sync().unwrap();
        b.sql("UPDATE stretch SET ended_at = ended_at + 60 WHERE id = 'laptop0';");
        b.sql(&time("desktop", 40, 50));
        a.sql(&time("laptop", 60, 70));
        a.s.sync().unwrap();
        b.s.sync().unwrap();
        a.s.sync().unwrap();
        settled(&a, &b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rule_sync_what_agents_do_stays_on_their_machine() {
        let (root, remote, a, b) = two("agents");
        let agent = |id: &str, of: &str| format!("INSERT INTO agent (id, kind, machine, state, since, opened_at) VALUES ('{id}', 'claude', '{of}', 'working', 250, 250);");
        a.sql(&agent("x", "laptop"));
        assert_eq!(a.s.sync().unwrap(), Outcome::Synced { pushed: false, merged: None }, "an agent is nothing to send");
        assert!(!a.s.local_changed().unwrap());
        // What an older dwa brought in goes, and what it still sends does not come in.
        a.sql(&agent("old", "desktop"));
        b.sql(&agent("y", "desktop"));
        b.sql(&time("desktop", 40, 50));
        db::snapshot(&b.db(), &b.s.mirror.join("dwa.db")).unwrap();
        b.s.git.run(&["add", "-A", "."]).unwrap();
        b.s.git.run(&["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-q", "-m", "desktop: older"]).unwrap();
        assert!(b.s.push().unwrap());
        a.s.sync().unwrap();
        assert_eq!(a.holds(), ["agent x", "stretch desktop40", "stretch laptop0"]);
        // The next one that goes out holds none, and takes none from the other.
        a.sql(&time("laptop", 60, 70));
        pushed(a.s.sync().unwrap());
        let blob = a.s.blobs(a.s.remote().unwrap().as_deref()).unwrap()["dwa.db"].clone();
        let sent = a.s.blob_file(&blob, "sent.db").unwrap();
        assert_eq!(Connection::open(&sent).unwrap().query_row("SELECT count(*) FROM agent", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        b.s.sync().unwrap();
        assert_eq!(b.holds(), ["agent y", "stretch desktop40", "stretch laptop0", "stretch laptop60"]);
        settled(&a, &b);
        // Taking all of the repo leaves the agents too.
        let c = machine(&root, &remote, "third");
        c.sql(&agent("z", "third"));
        c.s.take_remote("x").unwrap();
        assert_eq!(c.holds(), ["agent z", "stretch desktop40", "stretch laptop0", "stretch laptop60"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_sync_leaves_word_of_how_it_went() {
        use crate::seen::{read, Went};
        let (root, remote, a, _) = two("seen");
        let well = read(&a.s.mirror).unwrap();
        assert!(well.went == Went::Well && well.well_at > 0);
        std::fs::rename(&remote, root.join("gone.git")).unwrap();
        a.s.sync().unwrap();
        let badly = read(&a.s.mirror).unwrap();
        assert!(matches!(&badly.went, Went::Badly(why) if why != "offline"), "{badly:?}");
        assert_eq!(badly.well_at, well.well_at, "when it last went well stays");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rule_sync_the_last_one_asks_nothing_when_all_was_sent() {
        use crate::seen::{read, Went};
        let (root, remote, a, _) = two("nothing");
        let before = read(&a.s.mirror).unwrap();
        let gone = root.join("gone.git");
        std::fs::rename(&remote, &gone).unwrap();
        assert_eq!(a.s.last_sync().unwrap(), Outcome::Synced { pushed: false, merged: None });
        let after = read(&a.s.mirror).unwrap();
        // Not by when it began: the wall clock may be set back meanwhile.
        assert!(!before.last && after.last && after.went == Went::Well, "{before:?} {after:?}");
        assert_eq!(after.well_at, before.well_at, "it did not sync");
        a.sql(&time("laptop", 20, 30));
        assert!(matches!(a.s.last_sync().unwrap(), Outcome::Offline(_)), "with something left it does");
        std::fs::rename(&gone, &remote).unwrap();
        assert!(matches!(a.s.last_sync().unwrap(), Outcome::Synced { pushed: true, .. }));
        let _ = std::fs::remove_dir_all(root);
    }

    /// ::sync: the laptop is offline for an hour of work, and there is half an hour on the desktop.
    #[test]
    fn rule_sync_offline_time_adds_up() {
        let (root, remote, a, b) = two("offline");
        let gone = root.join("gone.git");
        std::fs::rename(&remote, &gone).unwrap();
        a.sql(&time("laptop", 60, 120));
        assert!(matches!(a.s.sync().unwrap(), Outcome::Offline(_)));
        assert!(a.s.local_changed().unwrap());
        std::fs::rename(&gone, &remote).unwrap();
        b.sql(&time("desktop", 130, 160));
        pushed(b.s.sync().unwrap());
        pushed(a.s.sync().unwrap());
        b.s.sync().unwrap();
        for m in [&a, &b] {
            assert_eq!(m.holds(), ["stretch desktop130", "stretch laptop0", "stretch laptop60"]);
        }
        settled(&a, &b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_new_format_goes_out_only_when_asked() {
        let (root, _, a, b) = two("held");
        // As a dwa of a later release leaves it: the desktop is ahead of what the repo holds.
        a.sql("PRAGMA user_version = 8;");
        a.s.commit_on(a.s.remote().unwrap().as_deref(), &["dwa.db"], "older").unwrap();
        assert!(a.s.push().unwrap());
        b.sql(&time("desktop", 20, 30));
        assert!(matches!(b.s.sync().unwrap(), Outcome::Held { .. }));
        let b = Machine { s: b.s.new_format(true), dir: b.dir };
        pushed(b.s.sync().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }
}
