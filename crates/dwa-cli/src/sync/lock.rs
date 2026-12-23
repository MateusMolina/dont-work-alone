//! The op lock between the `dwa` processes of one machine: held exclusive for a whole sync, so
//! two processes never run git in the same mirror at once. A merge needs no lock of its own: it
//! goes into the live database through SQLite, in one transaction.
//!
//! A file system without locks (some USB drives) gets no locking rather than no dwa.

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::Path;

/// Released when dropped.
pub struct Lock(#[allow(dead_code)] File);

fn unsupported(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::Unsupported) || e.raw_os_error() == Some(45) /* ENOTSUP on macOS */
}

pub fn exclusive(path: &Path) -> Result<Lock> {
    let f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).with_context(|| format!("opening {}", path.display()))?;
    match f.lock() {
        Err(e) if !unsupported(&e) => Err(e).with_context(|| format!("locking {}", path.display())),
        _ => Ok(Lock(f)),
    }
}

/// The lock, unless another process holds it.
pub fn try_exclusive(path: &Path) -> Option<Lock> {
    let f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).ok()?;
    match f.try_lock() {
        Ok(()) => Some(Lock(f)),
        Err(TryLockError::Error(e)) if unsupported(&e) => Some(Lock(f)),
        Err(_) => None,
    }
}
