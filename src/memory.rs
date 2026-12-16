use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, MAIN_SEPARATOR_STR, Path, PathBuf, Prefix};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::capabilities::Capabilities;

use super::memory_node::{MemoryData, MemoryFile};
use super::shared::{error, guard, now};
use super::tree::{self, Resolver, Step};
use super::{DirEntry, File, FileId, Filesystem, Kind, Lock, Metadata};

/// A filesystem which only exists in memory, for use in tests.
///
/// Clones refer to the same filesystem. Open files read the current contents
/// of the shared underlying file.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use terrarium::{Filesystem, MemoryFs};
///
/// let fs = MemoryFs::new();
/// fs.put("/file", b"hello")?;
/// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Default, Clone)]
pub struct MemoryFs {
    state: Arc<Mutex<State>>,
}

struct State {
    /// Every live node, including roots and nodes no longer reachable through
    /// a directory entry until they are pruned.
    nodes: HashMap<NodeId, Node>,
    /// The directory that is the root of each volume.
    roots: Vec<(Volume, NodeId)>,
    /// The volume that a path without a prefix is on.
    current: Volume,
    current_dir: PathBuf,
    locks: HashMap<NodeId, Arc<Locked>>,
    /// How many more changes can be made before they start to fail, and how
    /// many are going to.
    failing: (usize, usize),
    /// Whether any have failed since that was set.
    failed: bool,
    /// What is to happen once this many more changes have been made.
    later: Option<(usize, Box<Later>)>,
    /// Every file that has been opened to read it.
    opened: Vec<PathBuf>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made, and things can't be exchanged.
    basic: bool,
    /// Whether directory entry names distinguish letter case.
    case_sensitive: bool,
}

type Later = dyn FnOnce(&MemoryFs) + Send;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct NodeId(u64);

struct Resolved {
    id: NodeId,
    path: PathBuf,
}

#[derive(Clone)]
enum Node {
    Dir(NodeId, BTreeMap<OsString, NodeId>),
    Symlink(NodeId, SymlinkTarget),
    File(Arc<Mutex<PlainMemoryFile>>),
}

/// Where a symbolic link leads, which is kept the way that it was given.
#[derive(Clone)]
struct SymlinkTarget {
    root: Option<Root>,
    steps: Vec<Step>,
}

/// What the root of a path is.
#[derive(Debug, Clone)]
enum Root {
    /// The root of whichever volume is the current one, like `/` or `\`.
    Current,
    /// The root of a volume, which a path names with its prefix.
    Volume(Volume),
}

/// Something that has a root, which is what the prefix of a path refers to.
/// Each can be named in more than one way, see [`Volume::from_prefix`].
#[derive(Debug, Clone)]
pub(crate) enum Volume {
    /// A drive by its letter, like `C:\`.
    Drive(u8),
    /// A share on a server, like `\\server\share\`.
    Share(OsString, OsString),
    /// Something in the device namespace, like a volume by its identifier as
    /// in `\\?\Volume{...}\`.
    Device(OsString),
}

impl Volume {
    /// What a prefix refers to. `\\?\` only means that what comes after it is
    /// not changed in any way before it is used, which is what is done here
    /// anyway, and `\\.\` and `\\?\` are the same namespace.
    pub(crate) fn from_prefix(prefix: Prefix<'_>) -> io::Result<Self> {
        Ok(match prefix {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Self::Drive(drive_letter(drive)?),
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Self::Share(server.to_owned(), share.to_owned())
            }
            Prefix::DeviceNS(name) | Prefix::Verbatim(name) => match name.as_encoded_bytes() {
                [drive, b':'] => Self::Drive(drive_letter(*drive)?),
                _ => Self::Device(name.to_owned()),
            },
        })
    }

    /// Whether this is the same as another one, which does not depend on the
    /// case of what they are called.
    pub(crate) fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Drive(a), Self::Drive(b)) => a == b,
            (Self::Share(a, b), Self::Share(c, d)) => {
                a.eq_ignore_ascii_case(c) && b.eq_ignore_ascii_case(d)
            }
            (Self::Device(a), Self::Device(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }

    /// The path of its root. That has a prefix where paths can, and otherwise
    /// it is the root of whichever volume is the current one, like `/`.
    fn path(&self) -> PathBuf {
        let path = self.spelled();

        match path.components().next() {
            Some(Component::Prefix(..)) => path,
            _ => PathBuf::from(MAIN_SEPARATOR_STR),
        }
    }

    /// The path of its root where paths can have a prefix.
    pub(crate) fn spelled(&self) -> PathBuf {
        let mut path = OsString::new();

        match self {
            Self::Drive(drive) => path.push(format!("{}:", char::from(*drive))),
            Self::Share(server, share) => {
                path.push(r"\\");
                path.push(server);
                path.push(r"\");
                path.push(share);
            }
            Self::Device(name) => {
                path.push(r"\\.\");
                path.push(name);
            }
        }

        path.push(r"\");
        PathBuf::from(path)
    }
}
type PlainMemoryFile = MemoryFile<core::convert::Infallible>;

impl PlainMemoryFile {
    fn plain(data: Vec<u8>, id: FileId, now: i64) -> Self {
        Self::new(id, MemoryData::Memory(Arc::new(data)), now)
    }

    /// Has to come after what is in it has been changed, which also takes away
    /// what it was allowed to do.
    fn written(&mut self, now: i64) {
        self.capabilities = Capabilities::NONE;
        self.modified = now;
        self.changed = now;
    }
}

struct Shared {
    file: Arc<Mutex<PlainMemoryFile>>,
    position: u64,
}

impl Shared {
    fn len(&self) -> u64 {
        guard(&self.file).len()
    }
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
            SeekFrom::End(offset) => i128::from(self.len()) + i128::from(offset),
        };

        let position =
            u64::try_from(position).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        self.position = position;
        Ok(position)
    }
}

fn next_id() -> NodeId {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    NodeId(COUNT.fetch_add(1, Ordering::Relaxed))
}

impl Node {
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(id, _) | Self::Symlink(id, _) => *id,
            Self::File(file) => NodeId(guard(file).id.file()),
        }
    }

    /// Has to come after a file has got or lost a name, since how many it has
    /// also is something about it.
    fn renamed(&self) {
        if let Self::File(file) = self {
            guard(file).changed = now();
        }
    }
}

impl State {
    fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    /// Like [`Self::get`], for something that has to be there.
    fn find(&self, id: NodeId) -> io::Result<&Node> {
        self.get(id).ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn find_mut(&mut self, id: NodeId) -> io::Result<&mut Node> {
        self.get_mut(id).ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn entries(&self, id: NodeId) -> io::Result<&BTreeMap<OsString, NodeId>> {
        match self.find(id)? {
            Node::Dir(_, entries) => Ok(entries),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn entries_mut(&mut self, id: NodeId) -> io::Result<&mut BTreeMap<OsString, NodeId>> {
        match self.find_mut(id)? {
            Node::Dir(_, entries) => Ok(entries),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn insert(&mut self, node: Node) -> NodeId {
        let id = node.id();
        self.nodes.insert(id, node);
        id
    }

    /// The directory that is the root of a volume.
    fn volume(&self, volume: &Volume) -> io::Result<NodeId> {
        self.roots
            .iter()
            .find(|(other, _)| other.is(volume))
            .map(|(_, id)| *id)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    /// Make a volume available, if it is not already.
    fn add_volume(&mut self, volume: Volume) {
        if self.volume(&volume).is_err() {
            let id = next_id();
            self.nodes.insert(id, Node::Dir(id, BTreeMap::new()));
            self.roots.push((volume, id));
        }
    }

    /// The path and directory that the root of a path is.
    fn root(&self, root: &Path) -> io::Result<(PathBuf, NodeId)> {
        self.root_of(&parse_root(root)?)
    }

    fn root_of(&self, root: &Root) -> io::Result<(PathBuf, NodeId)> {
        let volume = match root {
            Root::Current => &self.current,
            Root::Volume(volume) => volume,
        };

        Ok((volume.path(), self.volume(volume)?))
    }

    fn symlink_target(path: &Path) -> io::Result<SymlinkTarget> {
        let (root, steps) = tree::decompose(path, true)?;
        let root = root.as_deref().map(parse_root).transpose()?;
        Ok(SymlinkTarget { root, steps })
    }

    fn symlink_path(target: &SymlinkTarget) -> PathBuf {
        let mut path = match &target.root {
            Some(Root::Volume(volume)) => volume.path(),
            Some(Root::Current) => PathBuf::from(MAIN_SEPARATOR_STR),
            None => PathBuf::new(),
        };

        for step in &target.steps {
            match step {
                Step::Name(name) => path.push(name),
                Step::Parent => path.push(".."),
                Step::Current => path.push("."),
            }
        }

        path
    }

    fn lookup<'a>(
        &self,
        entries: &'a BTreeMap<OsString, NodeId>,
        name: &OsString,
    ) -> Option<(&'a OsString, NodeId)> {
        if self.case_sensitive {
            return entries.get_key_value(name).map(|(name, id)| (name, *id));
        }

        entries
            .iter()
            .find(|(entry, _)| names_equal(entry, name))
            .map(|(name, id)| (name, *id))
    }

    /// Determine the real path and node of something. `follow` controls
    /// whether the last component is followed if it is a symbolic link.
    fn resolved(&mut self, path: &Path, follow: bool) -> io::Result<Resolved> {
        match tree::resolve(self, path, follow)? {
            (path, Some(id)) => Ok(Resolved { id, path }),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// Resolve where something new is to be created.
    fn vacant(&mut self, path: &Path) -> io::Result<(NodeId, OsString)> {
        let (parent, name) = self.parent(path)?;
        let entries = self.entries(parent)?;

        if self.lookup(entries, &name).is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((parent, name))
    }

    fn parent(&mut self, path: &Path) -> io::Result<(NodeId, OsString)> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::from(ErrorKind::InvalidInput))?
            .to_owned();
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::from(ErrorKind::InvalidInput))?;
        let parent = self.resolved(parent, true)?.id;
        self.entries(parent)?;
        Ok((parent, name))
    }

    fn is_empty(&self, id: NodeId) -> bool {
        self.entries(id).is_ok_and(BTreeMap::is_empty)
    }

    fn paths(&self, path: &Path, id: NodeId, out: &mut Vec<PathBuf>) {
        let Ok(entries) = self.entries(id) else {
            return;
        };

        for (name, child) in entries {
            let path = path.join(name);

            if matches!(self.get(*child), Some(Node::Dir(..))) {
                self.paths(&path, *child, out);
            } else {
                out.push(path);
            }
        }
    }

    fn touch(&self, id: NodeId) {
        let Ok(node) = self.find(id) else {
            return;
        };
        node.renamed();

        if let Ok(entries) = self.entries(id) {
            for child in entries.values() {
                self.touch(*child);
            }
        }
    }

    fn prune(&mut self) {
        let mut live = HashSet::new();
        let mut queue = self.roots.iter().map(|(_, id)| *id).collect::<Vec<_>>();

        while let Some(id) = queue.pop() {
            if !live.insert(id) {
                continue;
            }

            if let Ok(entries) = self.entries(id) {
                queue.extend(entries.values().copied());
            }
        }

        self.nodes.retain(|id, _| live.contains(id));
        self.locks.retain(|id, _| live.contains(id));
    }
}

impl Default for State {
    fn default() -> Self {
        let id = next_id();
        let mut nodes = HashMap::new();
        nodes.insert(id, Node::Dir(id, BTreeMap::new()));

        Self {
            nodes,
            roots: Vec::from([(Volume::Drive(b'C'), id)]),
            current: Volume::Drive(b'C'),
            current_dir: Volume::Drive(b'C').path(),
            locks: HashMap::new(),
            failing: (0, 0),
            failed: false,
            later: None,
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: true,
        }
    }
}

/// The letter of a drive, which is what it is called whatever its case.
fn drive_letter(drive: u8) -> io::Result<u8> {
    if !drive.is_ascii_alphabetic() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a drive is an ASCII letter",
        ));
    }

    Ok(drive.to_ascii_uppercase())
}

/// What the root of a path is, which only has a prefix if paths can.
fn parse_root(root: &Path) -> io::Result<Root> {
    for component in root.components() {
        if let Component::Prefix(prefix) = component {
            return Ok(Root::Volume(Volume::from_prefix(prefix.kind())?));
        }
    }

    Ok(Root::Current)
}

fn names_equal(a: &OsString, b: &OsString) -> bool {
    a.eq_ignore_ascii_case(b)
        || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

impl Resolver for State {
    type Node = NodeId;

    fn start(&mut self, path: &Path) -> io::Result<(PathBuf, NodeId, Vec<Step>)> {
        let absolute;
        let path = if path.is_relative() {
            absolute = self.current_dir.join(path);
            absolute.as_path()
        } else {
            path
        };
        let (root, steps) = tree::decompose(path, false)?;
        let root = root.ok_or(ErrorKind::InvalidInput)?;
        let (root, id) = self.root(&root)?;
        Ok((root, id, steps))
    }

    fn child(
        &mut self,
        parent: &NodeId,
        name: &OsString,
        _last: bool,
    ) -> io::Result<Option<(OsString, NodeId)>> {
        Ok(self
            .lookup(self.entries(*parent)?, name)
            .map(|(stored, id)| (stored.clone(), id)))
    }

    fn is_dir(&self, node: &NodeId) -> bool {
        matches!(self.get(*node), Some(Node::Dir(..)))
    }

    fn is_symlink(&self, node: &NodeId) -> bool {
        matches!(self.get(*node), Some(Node::Symlink(..)))
    }

    fn target(&mut self, node: &NodeId) -> io::Result<(Option<(PathBuf, NodeId)>, Vec<Step>)> {
        let target = match self.find(*node)? {
            Node::Symlink(_, target) => target.clone(),
            _ => return error(ErrorKind::InvalidInput),
        };
        let root = target
            .root
            .as_ref()
            .map(|root| self.root_of(root))
            .transpose()?;
        Ok((root, target.steps))
    }
}

impl MemoryFs {
    /// Construct a filesystem with nothing in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::MemoryFs;
    ///
    /// let fs = MemoryFs::new();
    /// assert!(fs.list("/").is_empty());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a drive, which is empty. Only `C` is there to begin with.
    ///
    /// Where paths can have a drive in them, like on Windows, it is used by
    /// those that do. Everywhere else it is used by paths that start at the
    /// root once it is selected with [`MemoryFs::select_drive`].
    ///
    /// # Errors
    ///
    /// Returns an error if `drive` is not an ASCII letter.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"on c")?;
    /// fs.add_drive(b'D')?;
    /// fs.select_drive(b'd')?;
    /// assert!((&fs as &dyn Filesystem).read(Path::new("/file")).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_drive(&self, drive: u8) -> io::Result<()> {
        let drive = drive_letter(drive)?;
        guard(&self.state).add_volume(Volume::Drive(drive));
        Ok(())
    }

    /// Add the volume that the prefix of a path refers to, which is empty.
    ///
    /// That can be a drive like `D:\`, a share like `\\server\share\`, or
    /// something in the device namespace like `\\?\Volume{...}\`. Each of
    /// those can be named in more than one way, like `\\?\D:\` and `D:\`,
    /// which all refer to the same one.
    ///
    /// # Errors
    ///
    /// Returns an error with [`ErrorKind::InvalidInput`] if the path does not
    /// have a prefix, which is always the case where paths can't have one.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let share = Path::new(r"\\server\share\");
    ///
    /// // Only where paths can have a prefix, like on Windows.
    /// if fs.add_root(share).is_ok() {
    ///     fs.put(share.join("file"), b"shared")?;
    ///     let file = Path::new(r"\\?\UNC\SERVER\share\file");
    ///     assert_eq!((&fs as &dyn Filesystem).read(file)?, b"shared");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_root(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let Some(Component::Prefix(prefix)) = path.as_ref().components().next() else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "the path does not have a prefix",
            ));
        };

        let volume = Volume::from_prefix(prefix.kind())?;
        guard(&self.state).add_volume(volume);
        Ok(())
    }

    /// Select the drive that paths without one are on, such as `/path` or
    /// `\path`, which also makes its root the current directory.
    ///
    /// # Errors
    ///
    /// Returns an error if `drive` is not an ASCII letter, or if it has not
    /// been added with [`MemoryFs::add_drive`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// assert!(fs.select_drive(b'D').is_err());
    /// fs.add_drive(b'D')?;
    /// fs.select_drive(b'd')?;
    /// fs.put("/file", b"on d")?;
    /// fs.select_drive(b'C')?;
    /// assert!((&fs as &dyn Filesystem).read(Path::new("/file")).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn select_drive(&self, drive: u8) -> io::Result<()> {
        let volume = Volume::Drive(drive_letter(drive)?);
        let mut state = guard(&self.state);
        state.volume(&volume)?;
        state.current_dir = volume.path();
        state.current = volume;
        Ok(())
    }

    /// Configure whether directory entry names distinguish letter case.
    ///
    /// Matching is case-sensitive by default, wherever this is used.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.case_sensitive(false);
    /// fs.put("/File", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn case_sensitive(&self, yes: bool) {
        guard(&self.state).case_sensitive = yes;
    }

    /// Create a file or replace its contents, along with the directories that
    /// lead to it. For setting up and interfering with things in tests.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/nested/file", b"hello")?;
    /// assert_eq!((&fs as &dyn Filesystem).read(Path::new("/nested/file"))?, b"hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn put(&self, path: impl AsRef<Path>, data: &[u8]) -> io::Result<()> {
        let path = path.as_ref();

        if let Some(parent) = path.parent() {
            self.create_dir_all(parent)?;
        }

        let mut state = guard(&self.state);
        match state.resolved(path, true).map(|found| found.id) {
            Ok(id) => match state.get(id) {
                Some(Node::File(file)) => {
                    let mut file = guard(file);
                    file.data = MemoryData::Memory(Arc::new(data.to_owned()));
                    file.written(now());
                }
                Some(..) => return error(ErrorKind::IsADirectory),
                None => return error(ErrorKind::NotFound),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let (parent, name) = state.vacant(path)?;
                let id = next_id();
                let file = PlainMemoryFile::plain(data.to_owned(), FileId::new(0, id.0), now());
                let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
                state.entries_mut(parent)?.insert(name, id);
            }
            Err(e) => return Err(e),
        }

        Ok(())
    }

    /// Create a file, with `set` done to it first.
    fn create_file(&self, path: &Path, set: impl FnOnce(&mut PlainMemoryFile)) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (parent, name) = state.vacant(path)?;

        let id = next_id();
        let mut file = PlainMemoryFile::plain(Vec::new(), FileId::new(0, id.0), now());
        set(&mut file);
        let file = Arc::new(Mutex::new(file));
        let id = state.insert(Node::File(file.clone()));
        state.entries_mut(parent)?.insert(name, id);

        Ok(File::from_writer(Writer {
            fs: self.clone(),
            file,
        }))
    }

    /// Change whether a file can be executed.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// # #[cfg(unix)] {
    /// fs.put("/program", b"binary")?;
    /// fs.set_executable("/program", true)?;
    /// assert!(fs.metadata(Path::new("/program"))?.executable);
    /// # }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[cfg(unix)]
    pub fn set_executable(&self, path: impl AsRef<Path>, executable: bool) -> io::Result<()> {
        let mut state = guard(&self.state);
        let id = state.resolved(path.as_ref(), true)?.id;

        match state.find(id)? {
            Node::File(file) => {
                let mut file = guard(file);
                file.executable = executable;
                file.changed = now();
                Ok(())
            }
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Give capabilities to a file by their names, like `setcap` does. There can
    /// be none of them.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/program", b"binary")?;
    /// fs.set_capabilities("/program", &["net_raw"])?;
    /// assert_eq!(
    ///     fs.capabilities(Path::new("/program"))?.argument(),
    ///     "cap_net_raw",
    /// );
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_capabilities(&self, path: impl AsRef<Path>, names: &[&str]) -> io::Result<()> {
        let capabilities = match names {
            [] => Capabilities::NONE,
            names => Capabilities::parse(names.iter().copied())
                .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))?,
        };

        let mut state = guard(&self.state);
        let id = state.resolved(path.as_ref(), true)?.id;

        match state.find(id)? {
            Node::File(file) => {
                let mut file = guard(file);
                file.capabilities = capabilities;
                file.changed = now();
                Ok(())
            }
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// The paths of everything other than directories inside of `dir`, in
    /// order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::PathBuf;
    /// use terrarium::MemoryFs;
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/a", b"one")?;
    /// fs.put("/b", b"two")?;
    /// assert_eq!(fs.list("/"), [PathBuf::from("/a"), PathBuf::from("/b")]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn list(&self, dir: impl AsRef<Path>) -> Vec<PathBuf> {
        let mut state = guard(&self.state);
        let Ok(found) = state.resolved(dir.as_ref(), true) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        state.paths(&found.path, found.id, &mut out);
        out
    }

    /// Whether making hard links and exchanging things fails, like on a
    /// filesystem that does not know of such things.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// fs.basic(true);
    /// assert!(fs.hard_link(Path::new("/file"), Path::new("/link")).is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn basic(&self, yes: bool) {
        guard(&self.state).basic = yes;
    }

    /// Make `times` changes to the filesystem fail as if it was full, once
    /// `after` more of them have been made. This replaces what was previously
    /// set, so zero `times` makes everything work again. Returns whether any
    /// have failed since then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.fail(0, 1);
    /// assert!(fs.create_dir_all(Path::new("/dir")).is_err());
    /// fs.create_dir_all(Path::new("/dir"))?;
    /// assert!(fs.fail(0, 0));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn fail(&self, after: usize, times: usize) -> bool {
        let mut state = guard(&self.state);
        state.failing = (after, times);
        std::mem::take(&mut state.failed)
    }

    /// Do something once `after` more changes have been made, like a program
    /// that is running at the same time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicBool, Ordering};
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// let called = Arc::new(AtomicBool::new(false));
    /// let observed = called.clone();
    /// fs.later(0, move |_| {
    ///     observed.store(true, Ordering::Relaxed);
    /// });
    /// fs.create_dir_all(std::path::Path::new("/dir"))?;
    /// assert!(called.load(Ordering::Relaxed));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
        guard(&self.state).later = Some((after, Box::new(f)));
    }

    /// Every file that has been read since the last time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// (&fs as &dyn Filesystem).read(Path::new("/file"))?;
    /// assert_eq!(fs.opened(), [Path::new("/file")]);
    /// assert!(fs.opened().is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn opened(&self) -> Vec<PathBuf> {
        std::mem::take(&mut guard(&self.state).opened)
    }

    /// How many times the metadata of something has been asked for since the last
    /// time.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.put("/file", b"hello")?;
    /// let _ = fs.metadata(Path::new("/file"))?;
    /// assert!(fs.looked() >= 1);
    /// assert_eq!(fs.looked(), 0);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn looked(&self) -> usize {
        std::mem::take(&mut guard(&self.state).looked)
    }

    /// Has to come before anything is changed.
    fn change(&self) -> io::Result<()> {
        let later = {
            let mut state = guard(&self.state);

            match state.later.take() {
                Some((0, later)) => Some(later),
                Some((after, later)) => {
                    state.later = Some((after.saturating_sub(1), later));
                    None
                }
                None => None,
            }
        };

        if let Some(later) = later {
            later(self);
        }

        let mut state = guard(&self.state);
        let state = &mut *state;

        match &mut state.failing {
            (_, 0) => Ok(()),
            (0, times) => {
                *times -= 1;
                state.failed = true;
                error(ErrorKind::StorageFull)
            }
            (after, _) => {
                *after -= 1;
                Ok(())
            }
        }
    }

    fn locked(&self, path: &Path) -> io::Result<Arc<Locked>> {
        let mut state = guard(&self.state);
        let id =
            match state.resolved(path, true) {
                Ok(found) => found.id,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let (parent, name) = state.vacant(path)?;
                    let node_id = next_id();
                    let id = state.insert(Node::File(Arc::new(Mutex::new(
                        PlainMemoryFile::plain(Vec::new(), FileId::new(0, node_id.0), now()),
                    ))));
                    state.entries_mut(parent)?.insert(name, id);
                    id
                }
                Err(e) => return Err(e),
            };
        Ok(state.locks.entry(id).or_default().clone())
    }
}

fn metadata(state: &mut State, id: NodeId) -> io::Result<Metadata> {
    state.looked = state.looked.saturating_add(1);

    Ok(match state.find(id)? {
        Node::Dir(id, _) => Metadata {
            kind: Kind::Dir,
            size: 0,
            #[cfg(unix)]
            executable: true,
            changed: 0,
            modified: 0,
            id: FileId::new(0, id.0),
        },
        Node::Symlink(id, target) => Metadata {
            kind: Kind::Symlink,
            size: State::symlink_path(target).as_os_str().len() as u64,
            #[cfg(unix)]
            executable: true,
            changed: 0,
            modified: 0,
            id: FileId::new(0, id.0),
        },
        Node::File(file) => {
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
    })
}

impl Filesystem for MemoryFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        let state = guard(&self.state);
        Ok(state.current_dir.clone())
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        let mut state = guard(&self.state);
        let found = state.resolved(path, true)?;

        if !matches!(state.find(found.id)?, Node::Dir(..)) {
            return error(ErrorKind::NotADirectory);
        }

        // That is also the volume that paths without a prefix are on.
        if let Root::Volume(volume) = parse_root(&found.path)? {
            state.current = volume;
        }

        state.current_dir = found.path;
        Ok(())
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let found = state.resolved(path, true)?.id;
        metadata(&mut state, found)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let found = state.resolved(path, false)?.id;
        metadata(&mut state, found)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        let id = state.resolved(path, false)?.id;

        match state.find(id)? {
            Node::Symlink(_, target) => Ok(State::symlink_path(target)),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        state.resolved(path, true).map(|found| found.path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut state = guard(&self.state);
        let real = state.resolved(path, true)?;

        if !matches!(state.find(real.id)?, Node::Dir(..)) {
            return error(ErrorKind::NotADirectory);
        }

        state
            .entries(real.id)?
            .iter()
            .map(|(name, id)| {
                let kind = match state.find(*id)? {
                    Node::Dir(..) => Kind::Dir,
                    Node::Symlink(..) => Kind::Symlink,
                    Node::File(..) => Kind::File,
                };
                Ok(DirEntry {
                    path: path.join(name),
                    kind,
                })
            })
            .collect::<io::Result<_>>()
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let id = state.resolved(path, true)?.id;

        Ok(match state.find(id)? {
            Node::File(file) => guard(file).capabilities,
            _ => Capabilities::NONE,
        })
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let absolute;
        let path = if path.is_relative() {
            absolute = state.current_dir.join(path);
            absolute.as_path()
        } else {
            path
        };
        let (root, steps) = tree::decompose(path, false)?;
        let Some(mut at) = root else {
            return error(ErrorKind::InvalidInput);
        };
        state.root(&at)?;
        let count = steps.len();

        for (n, step) in steps.into_iter().enumerate() {
            match step {
                Step::Parent => {
                    at.pop();
                    continue;
                }
                Step::Current => continue,
                Step::Name(name) => at.push(name),
            }

            // Where it is can be somewhere else than the path says, after a
            // symbolic link.
            let last = n + 1 == count;

            match state.resolved(&at, true) {
                Ok(found) if matches!(state.find(found.id)?, Node::Dir(..)) => at = found.path,
                Ok(_) if last => return error(ErrorKind::AlreadyExists),
                Ok(_) => return error(ErrorKind::NotADirectory),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let (parent, name) = state.vacant(&at)?;
                    let id = state.insert(Node::Dir(next_id(), BTreeMap::new()));
                    state.entries_mut(parent)?.insert(name, id);
                }
                Err(e) if last => match state.resolved(&at, false) {
                    Ok(_) => return error(ErrorKind::AlreadyExists),
                    Err(no_entry) if no_entry.kind() == ErrorKind::NotFound => return Err(e),
                    Err(_) => return Err(e),
                },
                Err(e) => return Err(e),
            }
        }

        Ok(())
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        let mut state = guard(&self.state);
        let found = state.resolved(path, true)?;

        let file = match state.find(found.id)? {
            Node::File(file) => file.clone(),
            _ => return error(ErrorKind::IsADirectory),
        };

        state.opened.push(found.path);
        Ok(File::from_reader(Shared { file, position: 0 }))
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        self.create_file(path, |_| {})
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        self.create_file(path, |file| file.executable = true)
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (parent, name) = state.vacant(path)?;
        let target = State::symlink_target(target)?;
        let id = state.insert(Node::Symlink(next_id(), target));
        state.entries_mut(parent)?.insert(name, id);
        Ok(())
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let id = state.resolved(original, false)?.id;

        if matches!(state.find(id)?, Node::Dir(..)) {
            return error(ErrorKind::PermissionDenied);
        }

        let (parent, name) = state.vacant(path)?;

        state.find(id)?.renamed();
        state.entries_mut(parent)?.insert(name, id);
        Ok(())
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        let (parent, name) = state.vacant(to)?;

        let id = state.resolved(from, true)?.id;
        let file = match state.find(id)? {
            Node::File(file) => {
                let file = guard(file);
                let MemoryData::Memory(data) = &file.data else {
                    return error(ErrorKind::InvalidInput);
                };
                let id = next_id();
                #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets it"))]
                let mut copy =
                    PlainMemoryFile::plain(data.as_ref().clone(), FileId::new(0, id.0), now());

                #[cfg(unix)]
                {
                    copy.executable = file.executable;
                }

                copy
            }
            _ => return error(ErrorKind::IsADirectory),
        };

        let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
        state.entries_mut(parent)?.insert(name, id);
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (from_parent, from_name) = state.parent(from)?;
        let from_entry = state
            .lookup(state.entries(from_parent)?, &from_name)
            .map(|(name, id)| (name.clone(), id));
        let (to_parent, to_name) = state.parent(to)?;
        let existing = state
            .lookup(state.entries(to_parent)?, &to_name)
            .map(|(name, id)| (name.clone(), id));
        let Some((from_name, from_id)) = from_entry else {
            return error(ErrorKind::NotFound);
        };
        let dir = matches!(state.find(from_id)?, Node::Dir(..));

        if existing.as_ref().is_some_and(|(name, id)| {
            from_parent == to_parent && from_id == *id && from_name == *name
        }) {
            return Ok(());
        }

        let from_path = state.resolved(from, false)?.path;
        let to_path = match state.resolved(to, false) {
            Ok(found) => found.path,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let parent = to.parent().ok_or(ErrorKind::InvalidInput)?;
                let path = state.resolved(parent, true)?.path;
                path.join(&to_name)
            }
            Err(e) => return Err(e),
        };

        if dir && to_path.starts_with(&from_path) {
            return error(ErrorKind::InvalidInput);
        }

        match (dir, existing.as_ref().map(|(_, id)| *id)) {
            // Both are names of the same file, which then keeps them.
            (false, Some(there)) if from_id == there => {
                return Ok(());
            }
            (false, Some(id)) if matches!(state.find(id)?, Node::Dir(..)) => {
                return error(ErrorKind::IsADirectory);
            }
            (true, Some(id)) if matches!(state.find(id)?, Node::Dir(..)) && !state.is_empty(id) => {
                return error(ErrorKind::DirectoryNotEmpty);
            }
            (true, Some(id)) if matches!(state.find(id)?, Node::File(..) | Node::Symlink(..)) => {
                return error(ErrorKind::NotADirectory);
            }
            (..) => {}
        }

        state.find(from_id)?.renamed();
        if let Some((_, id)) = existing.as_ref() {
            state.find(*id)?.renamed();
        }

        state.entries_mut(from_parent)?.remove(&from_name);
        if let Some((name, _)) = existing {
            state.entries_mut(to_parent)?.remove(&name);
        }
        state.entries_mut(to_parent)?.insert(to_name, from_id);
        state.prune();

        Ok(())
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let (a_parent, a_name) = state.parent(a)?;
        let a_entry = state
            .lookup(state.entries(a_parent)?, &a_name)
            .map(|(name, id)| (name.clone(), id));
        let (b_parent, b_name) = state.parent(b)?;
        let b_entry = state
            .lookup(state.entries(b_parent)?, &b_name)
            .map(|(name, id)| (name.clone(), id));
        let Some((a_name, a_id)) = a_entry else {
            return error(ErrorKind::NotFound);
        };
        let Some((b_name, b_id)) = b_entry else {
            return error(ErrorKind::NotFound);
        };
        let a_path = state.resolved(a, false)?.path;
        let b_path = state.resolved(b, false)?.path;

        if a_id == b_id && a_parent == b_parent && a_name == b_name {
            return Ok(());
        }

        if a_path.starts_with(&b_path) || b_path.starts_with(&a_path) {
            return error(ErrorKind::InvalidInput);
        }

        state.find(a_id)?.renamed();
        state.find(b_id)?.renamed();
        state.entries_mut(a_parent)?.insert(a_name, b_id);
        state.entries_mut(b_parent)?.insert(b_name, a_id);
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let found = state.resolved(path, false)?;
        let (parent, name) = state.parent(&found.path)?;

        match state.find(found.id)? {
            Node::Dir(..) => return error(ErrorKind::IsADirectory),
            node => node.renamed(),
        }

        state.entries_mut(parent)?.remove(&name);
        state.prune();
        Ok(())
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let found = state.resolved(path, false)?;
        let (parent, name) = state.parent(&found.path)?;

        if !matches!(state.find(found.id)?, Node::Dir(..)) {
            return error(ErrorKind::NotADirectory);
        }

        if !state.is_empty(found.id) {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.entries_mut(parent)?.remove(&name);
        state.prune();
        Ok(())
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let found = state.resolved(path, false)?;
        let (parent, name) = state.parent(&found.path)?;

        // A symbolic link is removed rather than what it leads to.
        match state.find(found.id)? {
            Node::File(..) => return error(ErrorKind::NotADirectory),
            Node::Dir(..) | Node::Symlink(..) => {}
        }

        state.touch(found.id);
        state.entries_mut(parent)?.remove(&name);
        state.prune();
        Ok(())
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        let locked = self.locked(path)?;

        if std::mem::replace(&mut *guard(&locked.held), true) {
            return Ok(None);
        }

        Ok(Some(Lock::new(Held(locked))))
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        let locked = self.locked(path)?;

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

        Ok(Lock::new(Held(locked)))
    }
}

struct Writer {
    fs: MemoryFs,
    file: Arc<Mutex<PlainMemoryFile>>,
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.fs.change()?;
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

/// Unlocks when dropped.
struct Held(Arc<Locked>);

#[derive(Default)]
struct Locked {
    held: Mutex<bool>,
    released: Condvar,
}

impl Drop for Held {
    fn drop(&mut self) {
        *guard(&self.0.held) = false;
        self.0.released.notify_one();
    }
}
