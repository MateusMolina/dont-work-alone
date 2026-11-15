//! Advisory file locks between the `dwa` processes of one machine.
//!
//! - The data lock: every process with the databases open holds it shared; replacing the
//!   databases with the remote's needs it exclusive, so nothing reads them half-replaced.
//! - The op lock: held exclusive for a whole sync, so two processes never run git in the
//!   same mirror at once.
//!
//! A file system without locks (some USB drives) gets no locking rather than no dwa.

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// Released when dropped.
pub struct Lock(#[allow(dead_code)] File);

fn open(path: &Path) -> Result<File> {
    OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).with_context(|| format!("opening {}", path.display()))
}

fn unsupported(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::Unsupported) || e.raw_os_error() == Some(45) /* ENOTSUP on macOS */
}

pub fn shared(path: &Path) -> Result<Lock> {
    let f = open(path)?;
    match f.lock_shared() {
        Err(e) if !unsupported(&e) => Err(e).with_context(|| format!("locking {}", path.display())),
        _ => Ok(Lock(f)),
    }
}

pub fn exclusive(path: &Path) -> Result<Lock> {
    let f = open(path)?;
    match f.lock() {
        Err(e) if !unsupported(&e) => Err(e).with_context(|| format!("locking {}", path.display())),
        _ => Ok(Lock(f)),
    }
}

/// The exclusive lock if it comes free within `wait`.
pub fn try_exclusive(path: &Path, wait: Duration) -> Result<Option<Lock>> {
    let f = open(path)?;
    let start = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Some(Lock(f))),
            Err(TryLockError::Error(e)) if unsupported(&e) => return Ok(Some(Lock(f))),
            Err(TryLockError::Error(e)) => return Err(e).with_context(|| format!("locking {}", path.display())),
            Err(TryLockError::WouldBlock) if start.elapsed() >= wait => return Ok(None),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
