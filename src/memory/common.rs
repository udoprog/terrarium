//! What the memory filesystems of each platform have in common, which is
//! nothing that has to do with paths: what is in files, reading and writing
//! them, locks, and making changes fail.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alloc::boxed::Box;
use alloc::vec::Vec;

use core::convert::Infallible;
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::memory_node::{MemoryData, MemoryFile};
use crate::shared::{error, guard, now};
use crate::{File, FileId, Kind, Lock, Metadata};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct NodeId(pub(super) u64);

pub(super) fn next_id() -> NodeId {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    NodeId(COUNT.fetch_add(1, Ordering::Relaxed))
}

pub(super) type PlainMemoryFile = MemoryFile<Infallible>;

pub(super) type SharedFile = Arc<Mutex<PlainMemoryFile>>;

impl PlainMemoryFile {
    /// Has to come after what is in it has been changed, which also takes away
    /// what it was allowed to do.
    pub(super) fn written(&mut self, now: i64) {
        #[cfg(unix)]
        {
            self.capabilities = Capabilities::NONE;
        }

        self.modified = now;
        self.changed = now;
    }
}

/// A new file with something in it, and what it is.
pub(super) fn new_file(data: Vec<u8>) -> (NodeId, PlainMemoryFile) {
    let id = next_id();
    let data = MemoryData::Memory(Arc::new(data));
    (id, MemoryFile::new(FileId::new(0, id.0), data, now()))
}

/// The node that a file is.
pub(super) fn file_id(file: &SharedFile) -> NodeId {
    NodeId(guard(file).id.file())
}

/// A copy of what is in a file, which is a new one.
pub(super) fn copy_file(file: &SharedFile) -> io::Result<(NodeId, PlainMemoryFile)> {
    let file = guard(file);

    let MemoryData::Memory(data) = &file.data else {
        return error(ErrorKind::InvalidInput);
    };

    #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets it"))]
    let (id, mut copy) = new_file(data.as_ref().clone());

    #[cfg(unix)]
    {
        copy.executable = file.executable;
    }

    Ok((id, copy))
}

/// Replace what is in a file.
pub(super) fn replace(file: &SharedFile, data: &[u8]) {
    let mut file = guard(file);
    file.data = MemoryData::Memory(Arc::new(data.to_vec()));
    file.written(now());
}

/// Has to come after a file has got or lost a name, since how many it has
/// also is something about it.
pub(super) fn renamed(file: &SharedFile) {
    guard(file).changed = now();
}

pub(super) fn dir_metadata(id: NodeId) -> Metadata {
    Metadata {
        kind: Kind::Dir,
        size: 0,
        #[cfg(unix)]
        executable: true,
        changed: 0,
        modified: 0,
        id: FileId::new(0, id.0),
    }
}

pub(super) fn link_metadata(id: NodeId, size: u64) -> Metadata {
    Metadata {
        kind: Kind::Symlink,
        size,
        #[cfg(unix)]
        executable: true,
        changed: 0,
        modified: 0,
        id: FileId::new(0, id.0),
    }
}

pub(super) fn file_metadata(file: &SharedFile) -> Metadata {
    let file = guard(file);

    Metadata {
        kind: Kind::File,
        size: file.len(),
        #[cfg(unix)]
        executable: file.executable,
        changed: file.changed,
        modified: file.modified,
        id: file.id,
    }
}

/// Change what a file that is there is allowed to do when it runs.
#[cfg(unix)]
pub(super) fn set_capabilities(file: &SharedFile, names: &[&str]) -> io::Result<()> {
    let capabilities = match names {
        [] => Capabilities::NONE,
        names => Capabilities::parse(names.iter().copied())
            .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))?,
    };

    let mut file = guard(file);
    file.capabilities = capabilities;
    file.changed = now();
    Ok(())
}

/// Change whether a file that is there can be executed.
#[cfg(unix)]
pub(super) fn set_executable(file: &SharedFile, executable: bool) {
    let mut file = guard(file);
    file.executable = executable;
    file.changed = now();
}

/// Read a file from the start.
pub(super) fn reader(file: SharedFile) -> File {
    File::from_reader(Shared { file, position: 0 })
}

/// Write to the end of a file, where `change` has to come before each time.
pub(super) fn writer(
    file: SharedFile,
    change: impl Fn() -> io::Result<()> + Send + 'static,
) -> File {
    File::from_writer(Writer { file, change })
}

struct Shared {
    file: SharedFile,
    position: u64,
}

impl Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file = guard(&self.file);

        let MemoryData::Memory(data) = &file.data else {
            return error(ErrorKind::InvalidInput);
        };

        let start = usize::try_from(self.position)
            .unwrap_or(usize::MAX)
            .min(data.len());
        let count = buf.len().min(data.len() - start);
        buf[..count].copy_from_slice(&data[start..start + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for Shared {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let position = match from {
            SeekFrom::Start(position) => i128::from(position),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
            SeekFrom::End(offset) => i128::from(guard(&self.file).len()) + i128::from(offset),
        };

        let position =
            u64::try_from(position).map_err(|_| io::Error::from(ErrorKind::InvalidInput))?;
        self.position = position;
        Ok(position)
    }
}

struct Writer<C> {
    file: SharedFile,
    change: C,
}

impl<C> Write for Writer<C>
where
    C: Fn() -> io::Result<()>,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (self.change)()?;
        let mut file = guard(&self.file);

        let MemoryData::Memory(data) = &mut file.data else {
            return error(ErrorKind::InvalidInput);
        };

        Arc::make_mut(data).extend_from_slice(buf);
        file.written(now());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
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
