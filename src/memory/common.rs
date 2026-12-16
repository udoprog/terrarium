//! What the memory filesystems of each platform have in common, which is
//! nothing that has to do with paths: what things are called, locks, and
//! making changes fail.

use std::io::{self, ErrorKind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alloc::boxed::Box;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::shared::mode;
use crate::shared::{Platform, error, guard};
use crate::{FileId, Kind, Lock, Metadata};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeId(pub(crate) u64);

pub(super) fn next_id() -> NodeId {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    NodeId(COUNT.fetch_add(1, Ordering::Relaxed))
}

/// What is known about a directory, which has permission bits on Unix.
pub(super) fn dir_metadata(id: FileId, mode: Option<u32>) -> Metadata {
    Metadata {
        kind: Kind::Dir,
        size: 0,
        mode,
        changed: 0,
        modified: 0,
        id,
    }
}

/// What is known about a symbolic link, which has every permission bit on
/// Unix.
pub(super) fn link_metadata(id: FileId, size: u64, platform: Platform) -> Metadata {
    Metadata {
        kind: Kind::Symlink,
        size,
        mode: match platform {
            Platform::Unix => Some(mode::LINK),
            Platform::Windows => None,
        },
        changed: 0,
        modified: 0,
        id,
    }
}

/// Something that can be locked.
#[derive(Default)]
pub(super) struct Locked {
    held: Mutex<bool>,
    released: Condvar,
}

/// Take a lock if nothing else holds it.
pub(super) fn try_lock(locked: Arc<Locked>) -> Option<Lock> {
    if core::mem::replace(&mut *guard(&locked.held), true) {
        return None;
    }

    Some(Lock::new(Held(locked)))
}

/// Take a lock once nothing else holds it.
pub(super) fn lock(locked: Arc<Locked>) -> Lock {
    {
        let mut held = guard(&locked.held);

        while *held {
            held = locked
                .released
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }

        *held = true;
    }

    Lock::new(Held(locked))
}

/// Unlocks when dropped.
struct Held(Arc<Locked>);

impl Drop for Held {
    fn drop(&mut self) {
        *guard(&self.0.held) = false;
        self.0.released.notify_one();
    }
}

/// What is to happen to `T` later.
pub(super) type Later<T> = Box<dyn FnOnce(&T) + Send>;

/// Changes that are made to fail, and what happens after some of them.
pub(super) struct Faults<T> {
    /// How many more changes can be made before they start to fail, and how
    /// many are going to.
    failing: (usize, usize),
    /// Whether any have failed since that was set.
    failed: bool,
    /// What is to happen once this many more changes have been made.
    later: Option<(usize, Later<T>)>,
}

impl<T> Default for Faults<T> {
    fn default() -> Self {
        Self {
            failing: (0, 0),
            failed: false,
            later: None,
        }
    }
}

impl<T> Faults<T> {
    /// Make changes fail, and whether any have since the last time.
    pub(super) fn fail(&mut self, after: usize, times: usize) -> bool {
        self.failing = (after, times);
        core::mem::take(&mut self.failed)
    }

    pub(super) fn later(&mut self, after: usize, later: Later<T>) {
        self.later = Some((after, later));
    }

    /// What is to happen as one more change is made, which has to be done
    /// before [`Faults::check`].
    pub(super) fn due(&mut self) -> Option<Later<T>> {
        match self.later.take() {
            Some((0, later)) => Some(later),
            Some((after, later)) => {
                self.later = Some((after.saturating_sub(1), later));
                None
            }
            None => None,
        }
    }

    /// Whether one more change can be made.
    pub(super) fn check(&mut self) -> io::Result<()> {
        match &mut self.failing {
            (_, 0) => Ok(()),
            (0, times) => {
                *times -= 1;
                self.failed = true;
                error(ErrorKind::StorageFull)
            }
            (after, _) => {
                *after -= 1;
                Ok(())
            }
        }
    }
}
