//! What the memory filesystems of each platform have in common, which is
//! nothing that has to do with paths: what things are called, locks, and
//! making changes and reads fail.

use std::io::{self, ErrorKind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alloc::boxed::Box;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::metadata::{Owner, Stat, blocks};
use crate::shared::mode;
use crate::shared::{Platform, error, guard};
use crate::time::{Time, Times};
use crate::{FileId, Kind, Lock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeId {
    pub(crate) number: u64,
}

pub(crate) fn next_id() -> NodeId {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    NodeId {
        number: COUNT.fetch_add(1, Ordering::Relaxed),
    }
}

/// What is known about a directory, which has permission bits, an owner, one
/// name and no blocks on Unix, and which was last changed at `time`.
pub(crate) fn dir_metadata(
    id: FileId,
    mode: Option<u32>,
    owner: Option<Owner>,
    time: Time,
    created: Option<Time>,
) -> Stat {
    Stat {
        kind: Kind::Dir,
        directory: false,
        len: 0,
        mode,
        owner,
        nlink: mode.map(|_| 1),
        blocks: mode.map(|_| 0),
        only_read: false,
        changed: time,
        modified: time,
        created,
        id,
    }
}

/// What is known about a symbolic link, which has every permission bit and
/// `nlink` names on Unix.
pub(crate) fn link_metadata(
    id: FileId,
    len: u64,
    platform: Platform,
    owner: Option<Owner>,
    nlink: Option<u64>,
    times: &LinkTimes,
) -> Stat {
    Stat {
        kind: Kind::Symlink,
        directory: false,
        len,
        mode: match platform {
            Platform::Unix => Some(mode::LINK),
            Platform::Windows => None,
        },
        owner,
        nlink,
        blocks: nlink.map(|_| blocks(len)),
        only_read: false,
        changed: times.changed,
        modified: times.stamps.modified.unwrap_or(times.made),
        created: Some(times.stamps.created.unwrap_or(times.made)),
        id,
    }
}

/// The times of a symbolic link, where when it was modified only changes when
/// it is set.
pub(crate) struct LinkTimes {
    /// When it was made.
    pub(crate) made: Time,
    /// When it was last changed, which is when it was made, its times were
    /// last set, or it last got or lost a name on Unix.
    pub(crate) changed: Time,
    /// The times that it was set to have.
    pub(crate) stamps: Times,
}

impl LinkTimes {
    pub(crate) const fn new(made: Time) -> Self {
        Self {
            made,
            changed: made,
            stamps: Times {
                modified: None,
                created: None,
            },
        }
    }

    /// Set those of `times` that it has, at `now`.
    pub(crate) fn set(&mut self, times: Times, now: Time) {
        self.changed = now;
        self.stamps = self.stamps.and(times);
    }
}

/// How something is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// By this one alone.
    Exclusive,
    /// Along with any number of others that share it.
    Shared,
}

/// What holds a lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Holders {
    #[default]
    None,
    Exclusive,
    /// This many, besides the first.
    Shared(usize),
}

impl Holders {
    /// What holds it with one more, if it can be held by that as well.
    fn with(self, hold: Hold) -> Option<Self> {
        match (self, hold) {
            (Self::None, Hold::Exclusive) => Some(Self::Exclusive),
            (Self::None, Hold::Shared) => Some(Self::Shared(0)),
            (Self::Shared(more), Hold::Shared) => Some(Self::Shared(more.checked_add(1)?)),
            _ => None,
        }
    }

    /// What holds it once one of them does not.
    fn without(self) -> Self {
        match self {
            Self::None | Self::Exclusive => Self::None,
            Self::Shared(more) => more.checked_sub(1).map_or(Self::None, Self::Shared),
        }
    }
}

/// Something that can be locked.
#[derive(Default)]
pub(crate) struct Locked {
    holders: Mutex<Holders>,
    released: Condvar,
}

impl Locked {
    /// What holds it.
    pub(crate) fn holders(&self) -> Holders {
        *guard(&self.holders)
    }
}

/// Take a lock if nothing else that holds it is in the way.
pub(crate) fn try_lock(locked: Arc<Locked>, hold: Hold) -> Option<Lock> {
    {
        let mut holders = guard(&locked.holders);
        *holders = holders.with(hold)?;
    }

    Some(crate::lock::erase(Held { locked }))
}

/// Take a lock once nothing else that holds it is in the way.
pub(crate) fn lock(locked: Arc<Locked>, hold: Hold) -> Lock {
    {
        let mut holders = guard(&locked.holders);

        loop {
            if let Some(with) = holders.with(hold) {
                *holders = with;
                break;
            }

            holders = locked
                .released
                .wait(holders)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    crate::lock::erase(Held { locked })
}

/// Unlocks when dropped.
struct Held {
    locked: Arc<Locked>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut holders = guard(&self.locked.holders);
        *holders = holders.without();
        drop(holders);
        // More than one can go on if they share it.
        self.locked.released.notify_all();
    }
}

/// What is to happen to `T` later.
pub(crate) type Later<T> = Box<dyn FnOnce(&T) + Send>;

/// Some of what is done which is made to fail, once some more has been done.
struct Failing {
    /// How many more can be done before they start to fail, and how many are
    /// going to.
    after: usize,
    times: usize,
    /// What they fail with.
    kind: ErrorKind,
    /// Whether any have failed since that was set.
    failed: bool,
}

impl Failing {
    const fn new(kind: ErrorKind) -> Self {
        Self {
            after: 0,
            times: 0,
            kind,
            failed: false,
        }
    }

    /// Make some fail, and whether any have since the last time.
    fn set(&mut self, after: usize, times: usize, kind: ErrorKind) -> bool {
        self.after = after;
        self.times = times;
        self.kind = kind;
        core::mem::take(&mut self.failed)
    }

    /// Whether one more can be done.
    fn check(&mut self) -> io::Result<()> {
        let Some(times) = self.times.checked_sub(1) else {
            return Ok(());
        };

        if let Some(after) = self.after.checked_sub(1) {
            self.after = after;
            return Ok(());
        }

        self.times = times;
        self.failed = true;
        error(self.kind)
    }
}

/// Changes and reads that are made to fail, and what happens after some
/// changes.
pub(crate) struct Faults<T> {
    changes: Failing,
    reads: Failing,
    /// What is to happen once this many more changes have been made.
    later: Option<(usize, Later<T>)>,
}

impl<T> Default for Faults<T> {
    fn default() -> Self {
        Self {
            changes: Failing::new(ErrorKind::StorageFull),
            reads: Failing::new(ErrorKind::Other),
            later: None,
        }
    }
}

impl<T> Faults<T> {
    /// Make changes fail, and whether any have since the last time.
    pub(crate) fn fail(&mut self, after: usize, times: usize) -> bool {
        self.changes.set(after, times, ErrorKind::StorageFull)
    }

    /// Make reads fail with `kind`, and whether any have since the last time.
    pub(crate) fn fail_reads(&mut self, after: usize, times: usize, kind: ErrorKind) -> bool {
        self.reads.set(after, times, kind)
    }

    pub(crate) fn later(&mut self, after: usize, later: Later<T>) {
        self.later = Some((after, later));
    }

    /// What is to happen as one more change is made, which has to be done
    /// before [`Faults::check`].
    pub(crate) fn due(&mut self) -> Option<Later<T>> {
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
    pub(crate) fn check(&mut self) -> io::Result<()> {
        self.changes.check()
    }

    /// Whether one more read can be made.
    pub(crate) fn read(&mut self) -> io::Result<()> {
        self.reads.check()
    }
}
