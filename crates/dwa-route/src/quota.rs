//! What is left of each pool, as the programs that draw on them say.

use crate::route::UNKNOWN;
use dwa_provider::{Left, Provider, ALL};

/// Every pool there is.
pub fn pools() -> impl Iterator<Item = &'static str> {
    ALL.into_iter().flat_map(|p| p.pools().iter().copied())
}

/// What is left of each pool, and which program draws on it.
pub struct Quota(Vec<(&'static dyn Provider, &'static str, Left)>);

impl Quota {
    pub fn of(&self, pool: &str) -> f64 {
        match self.0.iter().find(|(_, p, _)| *p == pool) {
            Some((_, _, Left::Percent(p))) => *p,
            Some((_, _, Left::Absent)) => 0.0,
            _ => UNKNOWN,
        }
    }
}

impl std::fmt::Display for Quota {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (i, (by, pool, left)) in self.0.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            match left {
                Left::Percent(p) => write!(f, "{sep}{pool} {p:.0}%")?,
                Left::Absent => write!(f, "{sep}{pool} none ({} is not on this machine)", by.name())?,
                Left::Unknown => write!(f, "{sep}{pool} not known (taken as {UNKNOWN:.0}%)")?,
            }
        }
        Ok(())
    }
}

/// What is left of each pool; what is not known counts as half. All are asked at once.
pub fn quota() -> Quota {
    let unknown = |p: &'static dyn Provider| p.pools().iter().map(|pool| (*pool, Left::Unknown)).collect();
    let all = std::thread::scope(|s| {
        let asked = ALL.map(|p| (p, s.spawn(|| p.left())));
        asked.map(|(p, left)| (p, left.join().unwrap_or_else(|_| unknown(p))))
    });
    Quota(all.into_iter().flat_map(|(p, left)| left.into_iter().map(move |(pool, l)| (p, pool, l))).collect())
}
