//! Files in memory, where what is in them is in memory, in the lower layer of
//! an overlay, or somewhere else.

use std::io::{self, Cursor, ErrorKind, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::shared::{error, guard, now};
use crate::{File, FileId, Kind, Metadata};

use super::common::NodeId;
use super::lower::Lower;

/// Reads what is in a file that is somewhere else than in the filesystem below,
/// each time that something needs it.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use terrarium::Elsewhere;
///
/// let read: Elsewhere = Arc::new(|| Ok(b"hello".to_vec()));
/// assert_eq!(read()?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
pub type Elsewhere = Arc<dyn Fn() -> io::Result<Vec<u8>> + Send + Sync>;

pub(crate) struct MemoryFile<B> {
    pub(crate) id: FileId,
    pub(crate) data: MemoryData<B>,
    /// Whether its owner is allowed to execute it. Only Unix has this.
    #[cfg(unix)]
    pub(crate) executable: bool,
    /// What it is allowed to do when it runs, which only Unix has.
    #[cfg(unix)]
    pub(crate) capabilities: Capabilities,
    pub(crate) changed: i64,
    pub(crate) modified: i64,
    /// Whether what is staged has been applied, which it then can't be
    /// written to.
    pub(crate) applied: bool,
}

#[derive(Clone)]
pub(crate) enum MemoryData<B> {
    Memory(Arc<Vec<u8>>),
    /// What is in something in the base, and how much of it there is.
    Base(B, u64),
    /// What is read from somewhere else, and how much of it there is.
    Elsewhere(Elsewhere, u64),
}

impl<B> MemoryFile<B> {
    pub(crate) fn new(id: FileId, data: MemoryData<B>, now: i64) -> Self {
        Self {
            id,
            data,
            #[cfg(unix)]
            executable: false,
            #[cfg(unix)]
            capabilities: Capabilities::NONE,
            changed: now,
            modified: now,
            applied: false,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        match &self.data {
            MemoryData::Memory(data) => data.len() as u64,
            MemoryData::Base(_, size) | MemoryData::Elsewhere(_, size) => *size,
        }
    }
}

/// A file, where `O` is what something in the lower layer is.
pub(crate) type SharedFile<O> = Arc<Mutex<MemoryFile<O>>>;

impl<O> MemoryFile<O> {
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

/// A new file.
pub(super) fn new_file<O>(id: FileId, data: MemoryData<O>) -> SharedFile<O> {
    Arc::new(Mutex::new(MemoryFile::new(id, data, now())))
}

/// What is in memory.
pub(super) fn memory<O>(data: Vec<u8>) -> MemoryData<O> {
    MemoryData::Memory(Arc::new(data))
}

/// The node that a file is.
pub(super) fn file_id<O>(file: &SharedFile<O>) -> NodeId {
    NodeId(guard(file).id.file())
}

/// Replace what is in a file.
pub(super) fn replace<O>(file: &SharedFile<O>, data: &[u8]) {
    let mut file = guard(file);
    file.data = memory(data.to_vec());
    file.written(now());
}

/// Has to come after a file has got or lost a name, since how many it has
/// also is something about it.
pub(super) fn renamed<O>(file: &SharedFile<O>) {
    guard(file).changed = now();
}

pub(super) fn file_metadata<O>(file: &SharedFile<O>) -> Metadata {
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
pub(super) fn set_capabilities<O>(file: &SharedFile<O>, names: &[&str]) -> io::Result<()> {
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
pub(super) fn set_executable<O>(file: &SharedFile<O>, executable: bool) {
    let mut file = guard(file);
    file.executable = executable;
    file.changed = now();
}

/// Read a file, where what is in it can be in the lower layer.
pub(super) fn open<L: Lower>(file: &SharedFile<L::Origin>, lower: &L) -> io::Result<File> {
    let data = guard(file).data.clone();

    match data {
        MemoryData::Memory(..) => Ok(reader(file.clone())),
        MemoryData::Base(origin, _) => lower.open(origin),
        MemoryData::Elsewhere(read, _) => Ok(File::from_reader(Cursor::new(read()?))),
    }
}

/// Read a file from the start.
fn reader<O: Send + 'static>(file: SharedFile<O>) -> File {
    File::from_reader(Shared { file, position: 0 })
}

/// Write to the end of a file, where `change` has to come before each time.
pub(super) fn writer<O: Send + 'static>(
    file: SharedFile<O>,
    change: impl Fn() -> io::Result<()> + Send + 'static,
) -> File {
    File::from_writer(Writer { file, change })
}

struct Shared<O> {
    file: SharedFile<O>,
    position: u64,
}

impl<O> Read for Shared<O> {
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

impl<O> Seek for Shared<O> {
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

struct Writer<O, C> {
    file: SharedFile<O>,
    change: C,
}

impl<O, C> Write for Writer<O, C>
where
    C: Fn() -> io::Result<()>,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (self.change)()?;
        let mut file = guard(&self.file);

        // What is staged can't be written to once it has been applied.
        if file.applied {
            return Err(io::Error::other("the file has already been applied"));
        }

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

