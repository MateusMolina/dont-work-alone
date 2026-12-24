//! Storage port. `dwa-store` implements it with SQLite.
//!
//! It holds rows and decides nothing: the rules are in [`crate::service`]. Several processes
//! (the counter, the sidebar, agents' hooks) write the same store, so whatever reads before it
//! writes does both within [`Store::atomically`].

use crate::model::*;
use crate::time::Ts;
use crate::{Error, Result};

pub trait Store {
    /// Takes the write lock and starts a transaction: what is read from now on is still true
    /// when it is written.
    fn begin(&self) -> Result<()>;
    fn commit(&self) -> Result<()>;
    fn rollback(&self) -> Result<()>;

    /// Runs `f` in one transaction, which leaves no trace when `f` fails.
    fn atomically<T, E: From<Error>>(&self, f: impl FnOnce() -> std::result::Result<T, E>) -> std::result::Result<T, E>
    where
        Self: Sized,
    {
        self.begin()?;
        match f() {
            Ok(v) => {
                self.commit()?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.rollback();
                Err(e)
            }
        }
    }

    /// Those that had not ended by `from`, in the order they started.
    fn stretches_since(&self, from: Ts) -> Result<Vec<Stretch>>;
    /// Writes it over the one with its id, or adds it; so do the others.
    fn put_stretch(&self, s: &Stretch) -> Result<()>;
    fn remove_stretch(&self, id: &str) -> Result<()>;

    /// The break that started last.
    fn last_rest(&self) -> Result<Option<Rest>>;
    fn put_rest(&self, r: &Rest) -> Result<()>;

    fn agent(&self, id: &str) -> Result<Option<Agent>>;
    /// Those that are not closed, in the order they were opened.
    fn open_agents(&self) -> Result<Vec<Agent>>;
    fn put_agent(&self, a: &Agent) -> Result<()>;
    /// The agent `old` goes on under the id `new`, with its time and its runs.
    fn rename_agent(&self, old: &str, new: &str) -> Result<()>;

    /// The target set for the day `day` (`YYYY-MM-DD`) alone.
    fn day_target(&self, day: &str) -> Result<Option<u32>>;
    fn set_day_target(&self, day: &str, target: u32) -> Result<()>;

    /// Every run, in the order they were routed.
    fn runs(&self) -> Result<Vec<Run>>;
    fn put_run(&self, r: &Run) -> Result<()>;
    /// Every agent of a run, in the order they started.
    fn run_agents(&self) -> Result<Vec<RunAgent>>;
    /// Those that started after `since` and have not ended.
    fn run_agents_at_work(&self, since: Ts) -> Result<Vec<RunAgent>>;
    fn put_run_agent(&self, a: &RunAgent) -> Result<()>;

    fn setting(&self, key: &str) -> Result<Option<String>>;
    fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()>;

    /// The programs of agents that this machine recorded, the one seen last at the end.
    fn programs(&self) -> Result<Vec<Program>>;
    fn put_program(&self, p: &Program) -> Result<()>;
    fn remove_program(&self, agent: &str) -> Result<()>;
}
