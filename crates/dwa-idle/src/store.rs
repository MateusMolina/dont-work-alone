//! The world's own store (`idle.db`), apart from user data and tickets, and the `Game` facade.

use crate::keeper::{genesis_message, tend_message, KeeperRequest, KeeperResult, TendContext};
use crate::tend::{TendInputs, TendReason};
use crate::sim::{EventKind, GameEvent, Outcome, State, Ts};
use crate::spec::{Spawn, WorldSpec};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE version (
    id        INTEGER PRIMARY KEY,
    at        INTEGER NOT NULL,
    author    TEXT NOT NULL,
    note      TEXT NOT NULL,
    spec      TEXT NOT NULL,
    snapshot  TEXT NOT NULL
);
CREATE TABLE control (
    id        INTEGER PRIMARY KEY,
    at        INTEGER NOT NULL,
    key       TEXT NOT NULL
);
CREATE TABLE suggestion (
    id        INTEGER PRIMARY KEY,
    at        INTEGER NOT NULL,
    text      TEXT NOT NULL,
    version   INTEGER
);
CREATE TABLE setting (
    key       TEXT PRIMARY KEY,
    value     TEXT NOT NULL
);
"#];

pub type Result<T> = std::result::Result<T, String>;

fn e(err: impl std::fmt::Display) -> String {
    format!("idle store: {err}")
}

#[derive(Clone, Debug)]
pub struct Version {
    pub id: i64,
    pub at: Ts,
    pub author: String,
    pub note: String,
    pub spec: WorldSpec,
    pub snapshot: State,
}

/// A keeper whose heartbeat is older than this (seconds) is taken for dead.
pub const KEEPER_TIMEOUT: Ts = 60;

/// The keeper at work, as the background process reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeeperStatus {
    /// `building a garden`, `tending the world`.
    pub task: String,
    /// `writing the world · 8.1k chars`.
    pub stage: String,
    pub started: Ts,
}

#[derive(Clone, Debug)]
pub struct World {
    pub version: Version,
    /// The state now.
    pub state: State,
}

impl World {
    pub fn spec(&self) -> &WorldSpec {
        &self.version.spec
    }
}

pub struct Game {
    conn: Connection,
    location: String,
}

impl Game {
    pub fn open(path: &Path) -> Result<Game> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(e)?;
        }
        Self::init(Connection::open(path).map_err(e)?, path.display().to_string())
    }

    pub fn open_in_memory() -> Result<Game> {
        Self::init(Connection::open_in_memory().map_err(e)?, ":memory:".into())
    }

    fn init(conn: Connection, location: String) -> Result<Game> {
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).map_err(e)?;
        let version: usize = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(e)?;
        for (i, m) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.unchecked_transaction().map_err(e)?;
            tx.execute_batch(m).map_err(e)?;
            tx.pragma_update(None, "user_version", i + 1).map_err(e)?;
            tx.commit().map_err(e)?;
        }
        Ok(Game { conn, location })
    }

    pub fn location(&self) -> &str {
        &self.location
    }

    // ------------------------------------------------------------ settings

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0)).optional().map_err(e)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(e)?;
        Ok(())
    }

    /// Whether the keeper tends the world after every report (default: yes).
    pub fn keeper_auto(&self) -> bool {
        self.setting("keeper").ok().flatten().as_deref() != Some("off")
    }

    // ------------------------------------------------------------ versions

    fn version_row(r: &rusqlite::Row) -> rusqlite::Result<(i64, Ts, String, String, String, String)> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
    }

    fn to_version(row: (i64, Ts, String, String, String, String)) -> Result<Version> {
        Ok(Version {
            id: row.0,
            at: row.1,
            author: row.2,
            note: row.3,
            spec: Self::stored_spec(&row.4)?,
            snapshot: serde_json::from_str(&row.5).map_err(e)?,
        })
    }

    /// A spec as any earlier version stored it. Fields since removed are dropped, so old worlds
    /// still load: `background` (ASCII rows, replaced by `backgrounds` tiles).
    fn stored_spec(json: &str) -> Result<WorldSpec> {
        let mut v: serde_json::Value = serde_json::from_str(json).map_err(e)?;
        if let Some(o) = v.as_object_mut() {
            o.remove("background");
        }
        serde_json::from_value(v).map_err(e)
    }

    pub fn latest(&self) -> Result<Option<Version>> {
        let row = self
            .conn
            .query_row("SELECT id, at, author, note, spec, snapshot FROM version ORDER BY id DESC LIMIT 1", [], Self::version_row)
            .optional()
            .map_err(e)?;
        row.map(Self::to_version).transpose()
    }

    fn version(&self, id: i64) -> Result<Option<Version>> {
        let row = self
            .conn
            .query_row("SELECT id, at, author, note, spec, snapshot FROM version WHERE id = ?1", [id], Self::version_row)
            .optional()
            .map_err(e)?;
        row.map(Self::to_version).transpose()
    }

    /// (id, at, author, note), newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<(i64, Ts, String, String)>> {
        let mut stmt = self.conn.prepare("SELECT id, at, author, note FROM version ORDER BY id DESC LIMIT ?1").map_err(e)?;
        let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    fn controls_since(&self, since: Ts) -> Result<Vec<GameEvent>> {
        let mut stmt = self.conn.prepare("SELECT at, key FROM control WHERE at > ?1 ORDER BY at, id").map_err(e)?;
        let rows = stmt
            .query_map([since], |r| Ok(GameEvent { at: r.get(0)?, kind: EventKind::Control { key: r.get(1)? } }))
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    /// The world now: the latest version's snapshot folded with activity and control
    /// presses since then. `activity` may contain older events; they are skipped.
    pub fn world(&self, activity: &[GameEvent], now: Ts) -> Result<Option<World>> {
        let Some(v) = self.latest()? else { return Ok(None) };
        let mut events: Vec<GameEvent> = activity.iter().filter(|a| a.at > v.at && a.at <= now).cloned().collect();
        events.extend(self.controls_since(v.at)?.into_iter().filter(|c| c.at <= now));
        // Stable: activity before controls at the same second.
        events.sort_by_key(|ev| (ev.at, matches!(ev.kind, EventKind::Control { .. })));
        let mut state = v.snapshot.clone().fold(&v.spec, &events);
        state.prune(&v.spec, now);
        Ok(Some(World { version: v, state }))
    }

    /// Installs a spec as the new version: genesis if there is no world, otherwise the
    /// current state carried over.
    pub fn install(&self, spec: WorldSpec, author: &str, note: &str, spawn_now: &[Spawn], activity: &[GameEvent], now: Ts) -> Result<Version> {
        let state = match self.world(activity, now)? {
            Some(w) => w.state.migrate(&spec),
            None => State::genesis(&spec, now, now as u64),
        };
        self.save(spec, author, note, spawn_now, state, now)
    }

    /// Starts a fresh world from `spec`, replacing the current one (which stays in history).
    pub fn genesis(&self, spec: WorldSpec, author: &str, note: &str, now: Ts) -> Result<Version> {
        let state = State::genesis(&spec, now, now as u64);
        self.save(spec, author, note, &[], state, now)
    }

    fn save(&self, spec: WorldSpec, author: &str, note: &str, spawn_now: &[Spawn], mut state: State, now: Ts) -> Result<Version> {
        spec.validate().map_err(|errs| errs.join("; "))?;
        for s in spawn_now {
            state.spawn(&spec, s, now);
        }
        self.conn
            .execute(
                "INSERT INTO version (at, author, note, spec, snapshot) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![now, author, note, serde_json::to_string(&spec).map_err(e)?, serde_json::to_string(&state).map_err(e)?],
            )
            .map_err(e)?;
        let id = self.conn.last_insert_rowid();
        self.version(id)?.ok_or_else(|| e("version vanished"))
    }

    /// Goes back to the previous version's spec (the state carries over).
    pub fn undo(&self, activity: &[GameEvent], now: Ts) -> Result<Version> {
        let hist = self.history(2)?;
        if hist.len() < 2 {
            return Err("nothing to undo".into());
        }
        let prev = self.version(hist[1].0)?.ok_or_else(|| e("missing version"))?;
        self.install(prev.spec, "user", &format!("undo to version {}", prev.id), &[], activity, now)
    }

    // ------------------------------------------------------------ controls & suggestions

    /// Uses a control if it can be used now.
    pub fn press(&self, key: &str, activity: &[GameEvent], now: Ts) -> Result<Outcome> {
        let Some(w) = self.world(activity, now)? else { return Ok(Outcome::Denied("no world yet".into())) };
        let out = w.state.can_press(w.spec(), key, now);
        if let Outcome::Done(_) = out {
            self.conn.execute("INSERT INTO control (at, key) VALUES (?1, ?2)", params![now, key]).map_err(e)?;
        }
        Ok(out)
    }

    pub fn control_counts(&self, since: Ts) -> Result<Vec<(String, u32)>> {
        let mut stmt =
            self.conn.prepare("SELECT key, COUNT(*) FROM control WHERE at >= ?1 GROUP BY key ORDER BY 2 DESC").map_err(e)?;
        let rows = stmt.query_map([since], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    pub fn suggest(&self, text: &str, now: Ts) -> Result<i64> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty suggestion".into());
        }
        self.conn.execute("INSERT INTO suggestion (at, text) VALUES (?1, ?2)", params![now, text]).map_err(e)?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn pending_suggestions(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare("SELECT id, text FROM suggestion WHERE version IS NULL ORDER BY id").map_err(e)?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    // ------------------------------------------------------------ keeper

    pub fn genesis_request(&self, theme: &str, now: Ts) -> KeeperRequest {
        KeeperRequest { message: genesis_message(theme), current: None, now }
    }

    /// The tending request (`reason`: why now, told to the keeper), or None if there is no
    /// world yet. Remembers how many goals were reached when the keeper looked.
    pub fn tend_request(&self, activity: &[GameEvent], recent: &str, reason: &TendReason, now: Ts) -> Result<Option<KeeperRequest>> {
        let Some(w) = self.world(activity, now)? else { return Ok(None) };
        self.set_setting("keeper_goals", &w.state.goals.to_string())?;
        let used = self.control_counts(now - 7 * 86_400)?;
        let used = if used.is_empty() {
            "none".to_string()
        } else {
            used.iter().map(|(k, n)| format!("{k} x{n}")).collect::<Vec<_>>().join(", ")
        };
        let history: Vec<String> =
            self.history(6)?.into_iter().map(|(id, _, author, note)| format!("v{id} ({author}): {note}")).collect();
        let suggestions = self.pending_suggestions()?;
        let ctx = TendContext { why: reason.instruction(), recent, controls_used: &used, suggestions: &suggestions, history: &history };
        let message = tend_message(w.spec(), &w.state, now, &ctx);
        Ok(Some(KeeperRequest { message, current: Some((w.version.spec.clone(), w.state.clone())), now }))
    }

    /// When the keeper last ran (genesis or tending); before any run, when the world began.
    pub fn last_tend(&self) -> Result<Option<Ts>> {
        if let Some(t) = self.setting("keeper_last_run")?.and_then(|v| v.parse().ok()) {
            return Ok(Some(t));
        }
        Ok(self.latest()?.map(|v| v.at))
    }

    /// Whether the keeper should tend `world` now on its own, and why (see [`crate::tend::due`]).
    /// `fu_since_last`: focus units since [`Game::last_tend`].
    pub fn tend_due(&self, world: &World, fu_since_last: usize, now: Ts) -> Result<Option<TendReason>> {
        let inputs = TendInputs {
            pending_suggestions: self.pending_suggestions()?.len(),
            since_last: self.last_tend()?.map(|t| now - t),
            goals_total: world.spec().goals.len(),
            goals_reached: world.state.goals,
            goals_at_last: self.setting("keeper_goals")?.and_then(|v| v.parse().ok()),
            fu_since_last,
        };
        Ok(crate::tend::due(&inputs))
    }

    /// Marks the keeper as busy with `task` (`building a garden`). Returns false if another
    /// keeper is at work (its heartbeat is fresh); a keeper that died stops beating and is
    /// replaced.
    pub fn claim_keeper(&self, task: &str, now: Ts) -> Result<bool> {
        if self.keeper_status(now)?.is_some() {
            return Ok(false);
        }
        self.conn.execute("DELETE FROM setting WHERE key = 'keeper_error'", []).map_err(e)?;
        self.set_setting("keeper_running", &now.to_string())?;
        self.set_setting("keeper_last_run", &now.to_string())?;
        self.set_setting("keeper_task", task)?;
        self.keeper_stage("starting", now)?;
        Ok(true)
    }

    /// Where the keeper is (`writing the world · 8.1k chars`); also a heartbeat.
    pub fn keeper_stage(&self, stage: &str, now: Ts) -> Result<()> {
        self.set_setting("keeper_stage", stage)?;
        self.keeper_beat(now)
    }

    /// The running keeper is alive (beats every few seconds, whatever it is doing).
    pub fn keeper_beat(&self, now: Ts) -> Result<()> {
        self.set_setting("keeper_beat", &now.to_string())
    }

    /// The keeper at work, if any: alive means it beat in the last [`KEEPER_TIMEOUT`] seconds.
    pub fn keeper_status(&self, now: Ts) -> Result<Option<KeeperStatus>> {
        let num = |k: &str| -> Result<Option<Ts>> { Ok(self.setting(k)?.and_then(|v| v.parse::<Ts>().ok())) };
        let (Some(started), Some(beat)) = (num("keeper_running")?, num("keeper_beat")?) else { return Ok(None) };
        if now - beat >= KEEPER_TIMEOUT {
            return Ok(None);
        }
        Ok(Some(KeeperStatus {
            task: self.setting("keeper_task")?.unwrap_or_else(|| "at work".into()),
            stage: self.setting("keeper_stage")?.unwrap_or_default(),
            started,
        }))
    }

    /// A keeper that stopped beating without finishing (its process died).
    pub fn keeper_died(&self, now: Ts) -> Result<bool> {
        Ok(self.setting("keeper_running")?.is_some() && self.keeper_status(now)?.is_none())
    }

    /// Releases the keeper and records how it went (shown to the user).
    pub fn release_keeper(&self, outcome: std::result::Result<&str, &str>) -> Result<()> {
        for k in ["keeper_running", "keeper_task", "keeper_stage", "keeper_beat"] {
            self.conn.execute("DELETE FROM setting WHERE key = ?1", [k]).map_err(e)?;
        }
        match outcome {
            Ok(note) => {
                self.set_setting("keeper_last", note)?;
                self.conn.execute("DELETE FROM setting WHERE key = 'keeper_error'", []).map_err(e)?;
            }
            Err(err) => self.set_setting("keeper_error", err)?,
        }
        Ok(())
    }

    /// Whether a keeper is at work right now.
    pub fn keeper_busy(&self, now: Ts) -> bool {
        self.keeper_status(now).ok().flatten().is_some()
    }

    /// Installs what the keeper made and marks the suggestions it addressed.
    /// Genesis results (no current world in the request) start a fresh world.
    pub fn apply_keeper(&self, r: &KeeperResult, activity: &[GameEvent], now: Ts) -> Result<Version> {
        let v = if r.genesis {
            self.genesis(r.spec.clone(), "keeper", &r.note, now)?
        } else {
            self.install(r.spec.clone(), "keeper", &r.note, &r.spawn_now, activity, now)?
        };
        for id in &r.addressed {
            self.conn.execute("UPDATE suggestion SET version = ?2 WHERE id = ?1 AND version IS NULL", params![id, v.id]).map_err(e)?;
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seeds::aquarium;
    use crate::tend::TendReason;

    #[test]
    fn worlds_stored_with_removed_fields_still_load() {
        let g = Game::open_in_memory().unwrap();
        let v = g.install(aquarium(), "app", "x", &[], &[], 1_000).unwrap();
        let mut old = serde_json::to_value(&v.spec).unwrap();
        old.as_object_mut().unwrap().insert("background".into(), serde_json::json!(["~~~~"]));
        g.conn.execute("UPDATE version SET spec = ?1 WHERE id = ?2", params![old.to_string(), v.id]).unwrap();
        assert_eq!(g.latest().unwrap().unwrap().spec, v.spec);
    }

    fn fu(at: Ts) -> GameEvent {
        GameEvent { at, kind: EventKind::FuCompleted { domain: "work".into(), minutes: 45 } }
    }

    #[test]
    fn the_keeper_reports_where_it_is_while_it_beats() {
        let g = Game::open_in_memory().unwrap();
        assert!(g.keeper_status(0).unwrap().is_none());
        assert!(g.claim_keeper("building a garden", 100).unwrap());
        assert!(!g.claim_keeper("tending the world", 130).unwrap(), "one keeper at a time");
        g.keeper_stage("writing the world · 2.0k chars", 150).unwrap();
        let s = g.keeper_status(160).unwrap().unwrap();
        assert_eq!((s.task.as_str(), s.stage.as_str(), s.started), ("building a garden", "writing the world · 2.0k chars", 100));
        // A long run is fine as long as it beats...
        g.keeper_beat(1_000).unwrap();
        assert!(g.keeper_busy(1_050));
        // ...and one that stopped beating died: another may start.
        assert!(!g.keeper_busy(1_000 + KEEPER_TIMEOUT));
        assert!(g.keeper_died(1_000 + KEEPER_TIMEOUT).unwrap());
        assert!(g.claim_keeper("tending the world", 1_100).unwrap());
        g.release_keeper(Err("rejected 3 times")).unwrap();
        assert!(g.keeper_status(1_101).unwrap().is_none() && !g.keeper_died(1_101).unwrap());
        assert_eq!(g.setting("keeper_error").unwrap().as_deref(), Some("rejected 3 times"));
    }

    #[test]
    fn genesis_fold_controls_and_undo() {
        let g = Game::open_in_memory().unwrap();
        assert!(g.world(&[], 100).unwrap().is_none());
        let v1 = g.install(aquarium(), "app", "offline aquarium", &[], &[], 100).unwrap();
        assert_eq!(v1.snapshot.count("fish"), 3);

        // Focus earns pearls; controls spend them.
        let activity = vec![fu(200), fu(300)];
        let w = g.world(&activity, 400).unwrap().unwrap();
        assert_eq!(w.state.vars["pearls"], 2);
        assert!(matches!(g.press("p", &activity, 500).unwrap(), Outcome::Done(_)));
        let w = g.world(&activity, 600).unwrap().unwrap();
        assert_eq!(w.state.vars["pearls"], 0);
        assert_eq!(w.state.count("weed"), 4);
        assert!(matches!(g.press("p", &activity, 700).unwrap(), Outcome::Denied(m) if m.contains("needs 3 pearls")), "the second weed costs more");

        // Feed has a cooldown.
        assert!(matches!(g.press("f", &activity, 800).unwrap(), Outcome::Done(_)));
        assert!(matches!(g.press("f", &activity, 810).unwrap(), Outcome::Denied(m) if m.contains("ready in")));

        // A new version carries the state over; undo goes back to the previous spec.
        let mut spec2 = aquarium();
        spec2.name = "Bigger aquarium".into();
        spec2.vars.insert("shells".into(), 5);
        let v2 = g.install(spec2, "keeper", "added shells", &[Spawn { kind: "crab".into(), at: None, count: 1 }], &activity, 900).unwrap();
        assert_eq!(v2.snapshot.vars["shells"], 5);
        assert_eq!(v2.snapshot.count("weed"), 4);
        assert_eq!(v2.snapshot.count("crab"), 1);
        let v3 = g.undo(&activity, 1000).unwrap();
        assert_eq!(v3.spec.name, "Aquarium");
        assert!(!v3.snapshot.vars.contains_key("shells"));
        assert_eq!(g.history(10).unwrap().len(), 3);
    }

    #[test]
    fn suggestions_are_marked_when_addressed() {
        let g = Game::open_in_memory().unwrap();
        g.install(aquarium(), "app", "x", &[], &[], 100).unwrap();
        let id = g.suggest("a turtle please", 150).unwrap();
        let w = g.world(&[], 200).unwrap().unwrap();
        let reason = g.tend_due(&w, 0, 200).unwrap().unwrap();
        assert_eq!(reason, TendReason::Suggestions(1), "a suggestion doesn't wait");
        let req = g.tend_request(&[], "2 FU today", &reason, 200).unwrap().unwrap();
        assert!(req.message.contains("Why now: you left 1 suggestion(s)"));
        assert!(req.message.contains("id 1: a turtle please"));
        assert!(req.message.contains("><>") || req.message.contains("<><"), "the keeper sees a rendered frame");
        let result = crate::keeper::KeeperResult {
            spec: aquarium(),
            note: "n".into(),
            spawn_now: vec![],
            addressed: vec![id],
            tickets: vec![],
            attempts: 1,
            conversation: "c".into(),
            dry_run: Default::default(),
            genesis: false,
            changes: 0,
        };
        g.apply_keeper(&result, &[], 300).unwrap();
        assert!(g.pending_suggestions().unwrap().is_empty());
    }

    #[test]
    fn the_keeper_tends_with_a_reason_and_a_gap() {
        let g = Game::open_in_memory().unwrap();
        g.install(aquarium(), "app", "x", &[], &[], 1_000).unwrap();
        assert_eq!(g.last_tend().unwrap(), Some(1_000), "the world's beginning, before any run");
        let w = |at| g.world(&[], at).unwrap().unwrap();
        // Right after, nothing: the gap. Later, with plenty of focus, the rhythm.
        assert_eq!(g.tend_due(&w(2_000), 9, 2_000).unwrap(), None);
        let later = 1_000 + crate::tend::MIN_GAP;
        assert_eq!(g.tend_due(&w(later), 2, later).unwrap(), None, "a little focus: the goals carry it");
        assert_eq!(g.tend_due(&w(later), 9, later).unwrap(), Some(TendReason::Rhythm(9)));
        // A run resets the gap and remembers the goals reached.
        assert!(g.claim_keeper("tending", later).unwrap());
        g.tend_request(&[], "", &TendReason::Rhythm(9), later).unwrap();
        g.release_keeper(Ok("done")).unwrap();
        assert_eq!(g.last_tend().unwrap(), Some(later));
        assert_eq!(g.tend_due(&w(later + 60), 9, later + 60).unwrap(), None);
        g.set_setting("keeper_goals", "0").unwrap();
        let mut world = w(later * 2);
        world.state.goals = 2;
        assert_eq!(g.tend_due(&world, 0, later * 2).unwrap(), Some(TendReason::GoalReached(2)));
        world.state.goals = 5;
        assert_eq!(g.tend_due(&world, 0, later * 2).unwrap(), Some(TendReason::LadderLow(2)));
    }
}
