//! Files in memory, where what is in them is in memory, in the lower layer of
//! an overlay, or somewhere else.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex, OnceLock};

use alloc::vec::Vec;

use terrarium_core::backend::AnyPermissions;

use crate::Capabilities;
use crate::file::{Io, Source, read_slice, seek};
use crate::metadata::{Owner, Stat, blocks};
use crate::shared::mode;
use crate::shared::{Platform, error, guard};
use crate::time::{Time, Times};
use crate::{File, FileId, Kind};

use super::common::NodeId;
use super::lower::Lower;

/// Reads what is in a file that is somewhere else than in the filesystem below,
/// each time that something needs it.
///
/// The filesystem can be locked while this is called, so it must not use the
/// filesystem that the file is in, which can deadlock. It must not own a file
/// that was opened from that filesystem either, since the filesystem is locked
/// when such a file is dropped, which can be along with this.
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

#[allow(
    clippy::struct_excessive_bools,
    reason = "each is something else about it"
)]
pub(crate) struct MemoryFile<B> {
    pub(crate) id: FileId,
    pub(crate) data: MemoryData<B>,
    /// Its permission bits, which only Unix has.
    pub(crate) mode: Option<u32>,
    /// Who it belongs to, which only Unix has. One that is copied from the
    /// lower layer is a new file, so it does not belong to who has that one.
    pub(crate) owner: Option<Owner>,
    /// How many names it has, unless the lower layer it was copied from does
    /// not know.
    nlink: Option<u64>,
    /// Whether it can only be read, which only Windows has. What keeps it from
    /// being opened to write to it is the filesystem that it is in, unless
    /// that stages changes, see [`Lower::denies_only_read`].
    pub(crate) only_read: bool,
    /// The attributes that it is known to have, which only Windows has, see
    /// [`Stat::attributes`].
    pub(crate) attributes: Option<u32>,
    /// What it is allowed to do when it runs, which only Unix has, so it is
    /// always none on Windows.
    pub(crate) capabilities: Capabilities,
    pub(crate) changed: Time,
    pub(crate) modified: Time,
    /// When it was made, unless the lower layer it was copied from does not
    /// know.
    pub(crate) created: Option<Time>,
    /// Whether its modified time was set rather than taken from when it was
    /// last written.
    pub(crate) stamped: bool,
    /// Whether when it was created was set rather than when it was made.
    pub(crate) born: bool,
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
    pub(crate) fn new(id: FileId, data: MemoryData<B>, now: Time, platform: Platform) -> Self {
        Self {
            id,
            data,
            mode: match platform {
                Platform::Unix => Some(mode::FILE),
                Platform::Windows => None,
            },
            owner: match platform {
                Platform::Unix => Some(Owner::process()),
                Platform::Windows => None,
            },
            nlink: Some(0),
            only_read: false,
            attributes: None,
            capabilities: Capabilities::NONE,
            changed: now,
            modified: now,
            created: Some(now),
            stamped: false,
            born: false,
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
    pub(crate) fn written(&mut self, now: Time) {
        self.capabilities = Capabilities::NONE;
        self.modified = now;
        self.changed = now;
        self.stamped = false;
    }
}

/// A new file.
pub(crate) fn new_file<O>(
    id: FileId,
    data: MemoryData<O>,
    now: Time,
    platform: Platform,
) -> SharedFile<O> {
    Arc::new(Mutex::new(MemoryFile::new(id, data, now, platform)))
}

/// What is in memory.
pub(crate) fn memory<O>(data: Vec<u8>) -> MemoryData<O> {
    MemoryData::Memory(Arc::new(data))
}

/// The node that a file is.
pub(crate) fn file_id<O>(file: &SharedFile<O>) -> NodeId {
    NodeId {
        number: guard(file).id.file(),
    }
}

/// Replace what is in a file.
pub(crate) fn replace<O>(file: &SharedFile<O>, data: &[u8], now: Time) {
    let mut file = guard(file);
    file.data = memory(data.to_vec());
    file.written(now);
}

/// Has to come after a file has got or lost a name, since how many it has
/// also is something about it.
pub(crate) fn renamed<O>(file: &SharedFile<O>, now: Time) {
    guard(file).changed = now;
}

/// Count how many more names a file has, or fewer.
pub(crate) fn linked<O>(file: &SharedFile<O>, more: i64) {
    let mut file = guard(file);
    file.nlink = file.nlink.map(|nlink| nlink.saturating_add_signed(more));
}

pub(crate) fn file_metadata<O>(file: &SharedFile<O>) -> Stat {
    let file = guard(file);

    Stat {
        kind: Kind::File,
        directory: false,
        len: file.len(),
        mode: file.mode,
        owner: file.owner,
        nlink: file.nlink,
        only_read: file.only_read,
        attributes: file.attributes,
        blocks: file.mode.map(|_| blocks(file.len())),
        changed: file.changed,
        modified: file.modified,
        created: file.created,
        id: file.id,
    }
}

/// Change what a file that is there is allowed to do when it runs.
pub(crate) fn set_capabilities<O>(file: &SharedFile<O>, capabilities: Capabilities, now: Time) {
    let mut file = guard(file);
    file.capabilities = capabilities;
    file.changed = now;
}

/// Change the permission bits of a file that is there, which only those on
/// Unix have.
pub(crate) fn set_mode<O>(file: &SharedFile<O>, mode: u32, now: Time) {
    let mut file = guard(file);
    file.mode = Some(mode & mode::BITS);
    file.changed = now;
}

/// Give a file to another owner, which only those on Unix have.
pub(crate) fn set_owner<O>(file: &SharedFile<O>, owner: Owner, now: Time) {
    let mut file = guard(file);
    file.owner = Some(owner);
    file.changed = now;
}

/// Set the times of a file.
pub(crate) fn set_times<O>(file: &SharedFile<O>, times: Times, now: Time) {
    let mut file = guard(file);

    if let Some(modified) = times.modified {
        file.modified = modified;
        file.stamped = true;
    }

    if let Some(created) = times.created {
        file.created = Some(created);
        file.born = true;
    }

    file.changed = now;
}

/// The times that a file has been set to have.
pub(crate) fn stamps<O>(file: &MemoryFile<O>) -> Times {
    Times {
        modified: file.stamped.then_some(file.modified),
        created: file.born.then_some(file.created).flatten(),
    }
}

/// Read a file, where what is in it can be in the lower layer.
pub(crate) fn open<L: Lower>(
    file: &SharedFile<L::Origin>,
    lower: &L,
    platform: Platform,
) -> io::Result<File> {
    let data = guard(file).data.clone();

    match data {
        MemoryData::Memory(..) => Ok(reader(file.clone(), platform)),
        MemoryData::Base(origin, _) => {
            let (file, shared) = (file.clone(), file.clone());
            let below = lower.open(origin)?;
            Ok(crate::file::with_metadata(
                following(below, platform, move || ready(&shared)),
                move |_| Ok(file_metadata(&file)),
            ))
        }
        MemoryData::Elsewhere(read, _) => {
            let (file, shared) = (file.clone(), file.clone());
            let metadata = move || Ok(file_metadata(&file));
            let elsewhere = crate::file::from_reader(read()?, platform, metadata);
            Ok(following(elsewhere, platform, move || ready(&shared)))
        }
    }
}

/// A directory that is open, as one can be on Unix: it can be synced, but not
/// read.
pub(crate) fn directory<M>(metadata: M) -> File
where
    M: Fn() -> io::Result<Stat> + Send + Sync + 'static,
{
    crate::file::from_reader(Directory, Platform::Unix, metadata)
}

struct Directory;

impl Source for Directory {
    fn read_at(&self, _: &mut [u8], _: u64) -> io::Result<usize> {
        error(ErrorKind::IsADirectory)
    }

    fn size(&self) -> io::Result<u64> {
        Ok(0)
    }
}

/// A file which asks `check` whether as much as it is given can be read each
/// time that it is, so that reads fail when the filesystem it is from has been
/// told to make them, or when something else has locked it on Windows.
pub(crate) fn checked<C>(file: File, check: C) -> File
where
    C: Fn(usize) -> io::Result<()> + Send + Sync + 'static,
{
    crate::file::erase(Checked { file, check })
}

struct Checked<C> {
    file: File,
    check: C,
}

impl<C> Io for Checked<C>
where
    C: Fn(usize) -> io::Result<()> + Send + Sync,
{
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (self.check)(buf.len())?;
        (&self.file).read(buf)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        (self.check)(buf.len())?;
        self.file.read_at(buf, offset)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        (&self.file).write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        (&self.file).flush()
    }

    fn seek(&self, from: SeekFrom) -> io::Result<u64> {
        (&self.file).seek(from)
    }

    fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }

    /// Which is not a read, like looking up a path is not.
    fn metadata(&self) -> io::Result<Stat> {
        crate::file::stat(&self.file)
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        crate::file::stamp(&self.file, times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        self.file.raw_set_permissions(permissions)
    }
}

/// A file that is open to read, whose times and permissions can be set by
/// `backing` anyway, which on Unix is up to who owns it.
pub(crate) fn owned<B: Backing>(file: File, backing: B) -> File {
    crate::file::erase(Owned { file, backing })
}

struct Owned<B> {
    file: File,
    backing: B,
}

impl<B: Backing> Io for Owned<B> {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(buf)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.file.read_at(buf, offset)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        (&self.file).write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        (&self.file).flush()
    }

    fn seek(&self, from: SeekFrom) -> io::Result<u64> {
        (&self.file).seek(from)
    }

    fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }

    fn metadata(&self) -> io::Result<Stat> {
        crate::file::stat(&self.file)
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        self.backing.set_times(times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        self.backing.set_permissions(permissions)
    }
}

/// The file in memory that something in the lower layer has become since it was
/// opened, which what has it open to read shares, so that it is not looked up
/// for each read, and is still known once everything has started over.
pub(crate) type Copied<O> = Arc<OnceLock<SharedFile<O>>>;

/// What is open, which stays for as long as it is, even without a name.
pub(crate) struct Held<O> {
    handles: HashMap<NodeId, Handles<O>>,
}

struct Handles<O> {
    /// How many have it open.
    count: usize,
    /// Whether it has lost its last name.
    removed: bool,
    copied: Copied<O>,
}

impl<O> Held<O> {
    pub(crate) fn new() -> Self {
        Self {
            handles: HashMap::new(),
        }
    }

    /// Keep something until it is released as many times.
    pub(crate) fn hold(&mut self, id: NodeId) -> Copied<O> {
        let handles = self.handles.entry(id).or_insert_with(|| Handles {
            count: 0,
            removed: false,
            copied: Arc::default(),
        });

        handles.count = handles.count.saturating_add(1);
        handles.copied.clone()
    }

    /// Whether it was only kept since it was open, and no longer is.
    pub(crate) fn release(&mut self, id: NodeId) -> bool {
        // Which it is not if everything has started over since.
        let Some(handles) = self.handles.get_mut(&id) else {
            return false;
        };

        handles.count = handles.count.saturating_sub(1);

        if handles.count > 0 {
            return false;
        }

        let removed = handles.removed;
        self.handles.remove(&id);
        removed
    }

    /// Has to come after something has lost its last name. Whether it is open,
    /// and is to be kept.
    pub(crate) fn remove(&mut self, id: NodeId) -> bool {
        let handles = self.handles.get_mut(&id);
        handles.map(|handles| handles.removed = true).is_some()
    }

    /// Whether something is only there since it is open.
    pub(crate) fn removed(&self, id: NodeId) -> bool {
        self.handles.get(&id).is_some_and(|handles| handles.removed)
    }

    /// Have what is open be a file in memory from here on.
    pub(crate) fn copied(&self, id: NodeId, file: &SharedFile<O>) {
        if let Some(handles) = self.handles.get(&id) {
            _ = handles.copied.set(file.clone());
        }
    }
}

/// A file that is open to read where it is, which goes on where it was in what
/// `memory` returns once that is anything, which is when what is in the file has
/// been put in memory to be written to.
pub(crate) fn following<O, M>(file: File, platform: Platform, memory: M) -> File
where
    O: Send + 'static,
    M: Fn() -> Option<SharedFile<O>> + Send + Sync + 'static,
{
    crate::file::erase(Following {
        file,
        position: Mutex::new(None),
        platform,
        memory,
    })
}

struct Following<M> {
    file: File,
    /// Where the next read happens once it has been read or sought in memory,
    /// and until then it is where it is in `file`.
    position: Mutex<Option<u64>>,
    platform: Platform,
    memory: M,
}

impl<M> Following<M> {
    fn position(&self, position: Option<u64>) -> io::Result<u64> {
        match position {
            Some(position) => Ok(position),
            None => (&self.file).stream_position(),
        }
    }
}

impl<O, M> Io for Following<M>
where
    O: Send,
    M: Fn() -> Option<SharedFile<O>> + Send + Sync,
{
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut position = guard(&self.position);

        let Some(memory) = (self.memory)() else {
            return (&self.file).read(buf);
        };

        let at = self.position(*position)?;
        let count = Shared { file: memory }.read_at(buf, at)?;
        *position = Some(at.saturating_add(count as u64));
        Ok(count)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let Some(memory) = (self.memory)() else {
            return self.file.read_at(buf, offset);
        };

        let count = Shared { file: memory }.read_at(buf, offset)?;

        if let Platform::Windows = self.platform {
            *guard(&self.position) = Some(offset.saturating_add(count as u64));
        }

        Ok(count)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        (&self.file).write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        (&self.file).flush()
    }

    fn seek(&self, from: SeekFrom) -> io::Result<u64> {
        let mut position = guard(&self.position);

        let Some(memory) = (self.memory)() else {
            return (&self.file).seek(from);
        };

        let at = seek(self.position(*position)?, from, || {
            Shared { file: memory }.size()
        })?;
        *position = Some(at);
        Ok(at)
    }

    fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }

    fn metadata(&self) -> io::Result<Stat> {
        match (self.memory)() {
            Some(memory) => Ok(file_metadata(&memory)),
            None => crate::file::stat(&self.file),
        }
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        crate::file::stamp(&self.file, times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        self.file.raw_set_permissions(permissions)
    }
}

/// Read a file from the start.
fn reader<O: Send + 'static>(file: SharedFile<O>, platform: Platform) -> File {
    let shared = file.clone();
    let metadata = move || Ok(file_metadata(&shared));
    crate::file::from_reader(Shared { file }, platform, metadata)
}

/// What is done with what is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Write,
}

/// What a file that is open to write to needs from the filesystem that it is
/// in, which is where it is until it is written to.
pub(crate) trait Backing: Send + Sync + 'static {
    /// What something in the lower layer is.
    type Origin: Send + 'static;

    /// Has to come before anything is changed.
    fn change(&self) -> io::Result<()>;

    /// Has to come before anything is read from it or written to it, which
    /// Windows does not let happen while it is locked, except for reading what is
    /// shared.
    fn access(&self, access: Access) -> io::Result<()>;

    /// The time that a change gets.
    fn now(&self) -> Time;

    /// Set the times of the file.
    fn set_times(&self, times: Times) -> io::Result<()>;

    /// Set what may be done with the file.
    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()>;

    /// The file in memory, which is copied there if it is not.
    fn writable(&self) -> io::Result<SharedFile<Self::Origin>>;

    /// The file, if it is in memory.
    fn ready(&self) -> io::Result<Option<SharedFile<Self::Origin>>>;

    /// Read what is in it, wherever that is.
    fn open(&self) -> io::Result<File>;

    /// How much is in it, wherever that is.
    fn len(&self) -> io::Result<u64>;

    /// What is known about it, wherever it is.
    fn metadata(&self) -> io::Result<Stat>;
}

/// Write to a file, and read it as well if `read`, as on `platform`.
/// Everything that is written goes at the end if `append`. A file which is not
/// in memory yet is when it is first written to.
pub(crate) fn handle<B: Backing>(
    file: Option<SharedFile<B::Origin>>,
    read: bool,
    append: bool,
    platform: Platform,
    backing: B,
) -> File {
    let ready = OnceLock::new();

    if let Some(file) = file {
        _ = ready.set(file);
    }

    crate::file::erase(Handle {
        file: ready,
        cursor: Mutex::new(Cursor {
            position: 0,
            reader: None,
        }),
        read,
        append,
        platform,
        backing,
    })
}

/// Make sure that what is in a file is in memory, so that it can be written
/// to. It is read from where it is unless it is not to be `kept`.
pub(crate) fn own<L: Lower>(file: &SharedFile<L::Origin>, lower: &L, kept: bool) -> io::Result<()> {
    let data = guard(file).data.clone();

    let data = match data {
        MemoryData::Memory(..) => return Ok(()),
        _ if !kept => Vec::new(),
        MemoryData::Base(origin, _) => read_all(lower.open(origin)?)?,
        MemoryData::Elsewhere(read, _) => read()?,
    };

    guard(file).data = memory(data);
    Ok(())
}

/// A file which is in memory, with what is in a file in the lower layer unless
/// it is not to be `kept`.
pub(crate) fn copy_up<L: Lower>(
    id: FileId,
    origin: L::Origin,
    lower: &L,
    kept: bool,
    platform: Platform,
) -> io::Result<SharedFile<L::Origin>> {
    let metadata = lower.metadata(origin)?;

    let data = if kept {
        read_all(lower.open(origin)?)?
    } else {
        Vec::new()
    };

    let mut file = MemoryFile::new(id, memory(data), metadata.changed(), platform);

    match platform {
        Platform::Unix => {
            file.mode = metadata.mode;
            file.capabilities = lower.capabilities(origin)?;
        }
        // It either is the same file still, or takes every name along.
        Platform::Windows => {
            file.nlink = metadata.nlink;
            file.only_read = metadata.only_read;
            file.attributes = metadata.attributes;
        }
    }

    file.changed = metadata.changed();
    file.modified = metadata.modified();
    file.created = metadata.created();
    Ok(Arc::new(Mutex::new(file)))
}

/// The file, if what is in it is in memory.
pub(crate) fn ready<O>(file: &SharedFile<O>) -> Option<SharedFile<O>> {
    matches!(guard(file).data, MemoryData::Memory(..)).then(|| file.clone())
}

fn read_all(mut file: File) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

/// Empty a file which is opened to write to it.
pub(crate) fn truncate<O>(file: &SharedFile<O>, now: Time) -> io::Result<()> {
    let mut file = guard(file);

    if file.applied {
        return Err(applied());
    }

    file.data = memory(Vec::new());
    file.written(now);
    Ok(())
}

fn applied() -> io::Error {
    io::Error::other("the file has already been applied")
}

struct Shared<O> {
    file: SharedFile<O>,
}

impl<O: Send> Source for Shared<O> {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let file = guard(&self.file);

        let MemoryData::Memory(data) = &file.data else {
            return error(ErrorKind::InvalidInput);
        };

        Ok(read_slice(data, buf, offset))
    }

    fn size(&self) -> io::Result<u64> {
        Ok(guard(&self.file).len())
    }
}

struct Handle<B: Backing> {
    /// The file once it is in memory.
    file: OnceLock<SharedFile<B::Origin>>,
    /// Taken by each read, write and seek for as long as it takes.
    cursor: Mutex<Cursor>,
    read: bool,
    append: bool,
    platform: Platform,
    backing: B,
}

struct Cursor {
    /// Where the next read or write happens, which can be past the end.
    position: u64,
    /// What it is read through until the file is in memory.
    reader: Option<File>,
}

impl<B: Backing> Handle<B> {
    /// The file once it is in memory, which it might be by now because of
    /// something else.
    fn ready(&self) -> io::Result<Option<&SharedFile<B::Origin>>> {
        if let Some(file) = self.file.get() {
            return Ok(Some(file));
        }

        Ok(self
            .backing
            .ready()?
            .map(|file| self.file.get_or_init(|| file)))
    }

    /// Read from `offset`, through `reader` until the file is in memory.
    fn read_from(
        &self,
        reader: &mut Option<File>,
        buf: &mut [u8],
        offset: u64,
    ) -> io::Result<usize> {
        if !self.read {
            return error(match self.platform {
                Platform::Unix => ErrorKind::Unsupported,
                Platform::Windows => ErrorKind::PermissionDenied,
            });
        }

        if !buf.is_empty() {
            self.backing.access(Access::Read)?;
        }

        if let Some(file) = self.ready()? {
            let file = guard(file);

            let MemoryData::Memory(data) = &file.data else {
                return error(ErrorKind::InvalidInput);
            };

            return Ok(read_slice(data, buf, offset));
        }

        let reader = match reader {
            Some(reader) => reader,
            None => reader.insert(self.backing.open()?),
        };

        reader.seek(SeekFrom::Start(offset))?;
        reader.read(buf)
    }

    /// Change what is in the file, if that can still be done.
    fn modify(&self, f: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> io::Result<()> {
        self.backing.change()?;

        // Before the file is locked, since the filesystem is locked to get
        // it, and is locked before files everywhere else.
        let now = self.backing.now();

        let file = if let Some(file) = self.file.get() {
            file
        } else {
            let file = self.backing.writable()?;
            self.file.get_or_init(|| file)
        };

        let mut file = guard(file);

        // What is staged can't be written to once it has been applied.
        if file.applied {
            return Err(applied());
        }

        let MemoryData::Memory(data) = &mut file.data else {
            return error(ErrorKind::InvalidInput);
        };

        f(Arc::make_mut(data))?;
        file.written(now);
        Ok(())
    }
}

/// Truncate or extend with zeros.
fn resize(data: &mut Vec<u8>, len: u64) -> io::Result<()> {
    let out_of_memory = || io::Error::from(ErrorKind::OutOfMemory);
    let len = usize::try_from(len).map_err(|_| out_of_memory())?;

    data.try_reserve(len.saturating_sub(data.len()))
        .map_err(|_| out_of_memory())?;
    data.resize(len, 0);
    Ok(())
}

impl<B: Backing> Io for Handle<B> {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut cursor = guard(&self.cursor);
        let Cursor { position, reader } = &mut *cursor;
        let count = self.read_from(reader, buf, *position)?;
        *position = position.saturating_add(count as u64);
        Ok(count)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut cursor = guard(&self.cursor);
        let Cursor { position, reader } = &mut *cursor;
        let count = self.read_from(reader, buf, offset)?;

        if let Platform::Windows = self.platform {
            *position = offset.saturating_add(count as u64);
        }

        Ok(count)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        // Which changes nothing about the file, nor where the next write goes.
        if buf.is_empty() {
            return Ok(0);
        }

        let mut cursor = guard(&self.cursor);
        let append = self.append;
        let mut position = cursor.position;

        self.backing.access(Access::Write)?;

        self.modify(|data| {
            if append {
                position = data.len() as u64;
            }

            let end = position.saturating_add(buf.len() as u64);

            if end > data.len() as u64 {
                resize(data, end)?;
            }

            let start = usize::try_from(position).unwrap_or(usize::MAX);

            for (to, from) in data.iter_mut().skip(start).zip(buf) {
                *to = *from;
            }

            Ok(())
        })?;

        cursor.position = position.saturating_add(buf.len() as u64);
        Ok(buf.len())
    }

    fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    fn seek(&self, from: SeekFrom) -> io::Result<u64> {
        let mut cursor = guard(&self.cursor);

        let len = || match self.ready()? {
            Some(file) => Ok(guard(file).len()),
            None => self.backing.len(),
        };

        cursor.position = seek(cursor.position, from, len)?;
        Ok(cursor.position)
    }

    fn sync_all(&self) -> io::Result<()> {
        Ok(())
    }

    fn sync_data(&self) -> io::Result<()> {
        Ok(())
    }

    fn set_len(&self, size: u64) -> io::Result<()> {
        // Sizes are signed on both platforms.
        if i64::try_from(size).is_err() {
            return error(ErrorKind::InvalidInput);
        }

        self.modify(|data| resize(data, size))
    }

    fn metadata(&self) -> io::Result<Stat> {
        match self.ready()? {
            Some(file) => Ok(file_metadata(file)),
            None => self.backing.metadata(),
        }
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        self.backing.set_times(times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        self.backing.set_permissions(permissions)
    }
}
