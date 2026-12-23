//! What git says of the folders of the windows, asked beside the drawing: in a large repository or
//! on a slow disk it takes its time, and the keys do not wait for it.

use super::SLOW;
use crate::place::{checkout, Checkout};
use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// How long the first drawing waits, so that the lines do not jump in.
const FIRST: Duration = Duration::from_millis(150);

type Known = HashMap<String, Option<Checkout>>;

#[derive(Default)]
pub struct Git {
    /// By folder; nothing for one outside any repository.
    known: Known,
    asked: Option<Instant>,
    coming: Option<Receiver<Known>>,
}

impl Git {
    /// Takes in what came, and asks again now and then, or at once for a folder that is new.
    pub fn look(&mut self, folders: BTreeSet<&str>) {
        self.take(Duration::ZERO);
        let new = folders.iter().any(|f| !self.known.contains_key(*f));
        if self.coming.is_some() || !new && self.asked.is_some_and(|t| t.elapsed() < SLOW) {
            return;
        }
        let first = self.asked.is_none();
        self.asked = Some(Instant::now());
        let folders: Vec<String> = folders.into_iter().map(str::to_string).collect();
        let (tell, coming) = channel();
        self.coming = Some(coming);
        std::thread::spawn(move || {
            let known = folders.into_iter().map(|f| (checkout(f.as_ref()), f)).map(|(c, f)| (f, c)).collect();
            let _ = tell.send(known);
        });
        if first {
            self.take(FIRST);
        }
    }

    fn take(&mut self, wait: Duration) {
        let Some(coming) = &self.coming else { return };
        let came = if wait.is_zero() { coming.try_recv() } else { coming.recv_timeout(wait).map_err(|_| TryRecvError::Empty) };
        match came {
            Ok(known) => (self.known, self.coming) = (known, None),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.coming = None,
        }
    }

    pub fn of(&self, folder: &str) -> Option<&Checkout> {
        self.known.get(folder)?.as_ref()
    }
}
