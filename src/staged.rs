//! Changes to a filesystem which are held in memory until they are applied.
//!
//! What has been staged is a graph of nodes held in memory, which is how things
//! are now and what everything that looks at the filesystem goes by. Nothing is
//! recorded about how it got there.
//!
//! What is done to the base when applying is worked out by comparing that graph
//! to the base, see [`plan`]. This means that what happens on the way, like
//! writing to a temporary file that is then moved over another one, is not
//! repeated. What it was for is: anything that takes the place of something is
//! made beside it and moved over it, see [`Emit`].
//!
//! Nothing in the base is read in order to move, link or copy it, and only what
//! is different from it is in the graph. A node that is in the base refers to
//! what was found there, see [`Seen`], which is where it was found and not a
//! path: it is found as a name in a directory that was found. That is also what
//! is looked up in a directory that has been moved, so nothing that is staged
//! has to be told about where something is when something else is moved.
//!
//! What was found in the base is kept, and everything that what is staged
//! depends on is compared to the base before anything is applied, and again
//! right before each step that depends on it, since applying takes a while.
//! What nothing depends on is whatever the base has by now.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use alloc::borrow::ToOwned;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use core::clone::Clone;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use crate::capabilities::Capabilities;

use super::memory_node::{MemoryData, MemoryFile};
use super::shared::{error, guard, now};
use super::tree::{self, Resolver, Step as PathStep, Target};
use super::{DirEntry, File, FileId, Filesystem, Kind, Lock, Metadata};

type Id = FileId;
type Key = u64;
type Shared = Arc<Mutex<MemoryFile<Found>>>;

impl MemoryFile<Found> {
    fn metadata(&self) -> Metadata {
        Metadata {
            kind: Kind::File,
            size: self.len(),
            #[cfg(unix)]
            executable: self.executable,
            changed: self.changed,
            modified: self.modified,
            id: self.id,
        }
    }
}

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

/// A filesystem on top of another one, which is not changed until what has been
/// staged is applied.
///
/// Clones refer to the same changes. Locks are not staged, they are those of the
/// filesystem below and have to be in a directory that it has.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// let staged = StagedFs::new(base.clone());
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// assert!((&*base as &dyn Filesystem).read(Path::new("/file")).is_err());
/// staged.apply()?;
/// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct StagedFs {
    base: Arc<dyn Filesystem>,
    state: Arc<Mutex<State>>,
}

/// How something came to differ from what is in the filesystem below.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{ChangeKind, Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// assert_eq!(staged.changes()?[0].change, ChangeKind::Created);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// The path did not exist in the base filesystem.
    Created,
    /// The entry at the path existed and has different contents or metadata.
    Changed,
    /// The path no longer exists.
    Removed,
    /// From this path, along with everything in it if it is a directory.
    Moved(PathBuf),
}

/// What applying everything that is staged would do to a path.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// let change = &staged.changes()?[0];
/// assert_eq!(change.path, Path::new("/file"));
/// assert!(change.before.is_none());
/// assert!(change.after.is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Change {
    /// The affected path.
    pub path: PathBuf,
    /// How the entry differs from the base filesystem.
    pub change: ChangeKind,
    /// What is lost or replaced. This is not there if it is moved to somewhere
    /// else.
    pub before: Option<Contents>,
    /// What is staged at the path, or `None` if it is removed.
    pub after: Option<Contents>,
}

/// One side of a [`Change`], which can be used until what is staged is applied.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
/// let contents = staged.changes()?[0].after.as_ref().unwrap().clone();
/// assert_eq!(contents.metadata().size, 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Contents {
    metadata: Metadata,
    source: Source,
    base: Arc<dyn Filesystem>,
}

#[derive(Clone)]
enum Source {
    Dir,
    Symlink(PathBuf),
    Memory(Arc<Vec<u8>>),
    /// What is at this path in the base.
    Base(PathBuf),
    Elsewhere(Elsewhere),
}

/// Something that is done when applying what is staged.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
/// staged.create_dir_all(Path::new("/dir"))?;
/// assert_eq!(staged.operations()[0].name(), "create_dir");
/// assert_eq!(staged.operations()[0].path(), Path::new("/dir"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    kind: OperationKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OperationKind {
    CreateDir {
        path: PathBuf,
    },
    Create {
        path: PathBuf,
        #[cfg(unix)]
        executable: bool,
    },
    Symlink {
        target: PathBuf,
        path: PathBuf,
    },
    HardLink {
        original: PathBuf,
        path: PathBuf,
    },
    Copy {
        from: PathBuf,
        to: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    RemoveFile {
        path: PathBuf,
    },
    RemoveDir {
        path: PathBuf,
    },
}

impl Operation {
    fn new(kind: OperationKind) -> Self {
        Self { kind }
    }

    /// The stable, machine-readable operation name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match &self.kind {
            OperationKind::CreateDir { .. } => "create_dir",
            OperationKind::Create { .. } => "create",
            OperationKind::Symlink { .. } => "symlink",
            OperationKind::HardLink { .. } => "hard_link",
            OperationKind::Copy { .. } => "copy",
            OperationKind::Rename { .. } => "rename",
            OperationKind::RemoveFile { .. } => "remove_file",
            OperationKind::RemoveDir { .. } => "remove_dir",
        }
    }

    /// The primary destination path affected by this operation.
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            OperationKind::CreateDir { path }
            | OperationKind::Create { path, .. }
            | OperationKind::Symlink { path, .. }
            | OperationKind::HardLink { path, .. }
            | OperationKind::Copy { to: path, .. }
            | OperationKind::Rename { to: path, .. }
            | OperationKind::RemoveFile { path }
            | OperationKind::RemoveDir { path } => path,
        }
    }

    /// The source path for operations involving two paths.
    #[must_use]
    pub fn source(&self) -> Option<&Path> {
        match &self.kind {
            OperationKind::HardLink { original, .. } => Some(original),
            OperationKind::Copy { from, .. } | OperationKind::Rename { from, .. } => Some(from),
            _ => None,
        }
    }

    /// The symbolic-link target, if this is a symlink operation.
    #[must_use]
    pub fn target(&self) -> Option<&Path> {
        match &self.kind {
            OperationKind::Symlink { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Whether a created file is executable. Only Unix has this.
    #[cfg(unix)]
    #[must_use]
    pub fn executable(&self) -> Option<bool> {
        match &self.kind {
            OperationKind::Create { executable, .. } => Some(*executable),
            _ => None,
        }
    }
}

/// Why not everything that was staged has been applied.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// base.put("/file", b"before")?;
/// let staged = StagedFs::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert_eq!(error.operation.name(), "remove_file");
/// assert_eq!(error.operation.path(), Path::new("/file"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ApplyError {
    /// What was not done.
    pub operation: Operation,
    /// Everything that was done before that, in order.
    pub applied: Vec<Operation>,
    /// Why the operation failed.
    pub reason: Reason,
}

/// The reason an apply operation failed.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use std::sync::Arc;
/// use terrarium::{Filesystem, MemoryFs, Reason, StagedFs};
///
/// let base = Arc::new(MemoryFs::new());
/// base.put("/file", b"before")?;
/// let staged = StagedFs::new(base.clone());
/// staged.remove_file(Path::new("/file"))?;
/// base.put("/file", b"after")?;
/// let error = staged.apply().unwrap_err();
/// assert!(matches!(
///     error.reason,
///     Reason::Changed(path) if path == Path::new("/file")
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub enum Reason {
    /// Something else has changed what is at this path since it was staged.
    Changed(PathBuf),
    /// An operation on the base filesystem returned an error.
    Failed(io::Error),
}

/// Something that has been found in the base, see [`Seen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Found(usize);

/// What was found in the base, and where. This is what the base is compared to
/// when applying.
///
/// Where it is found is what it is called in the directory that it was found
/// in, and not a path, since that is what it is called no matter where that
/// directory has been moved to by what is staged. Its path is only worked out
/// when the base has to be looked at, see [`State::base_path`].
struct Seen {
    /// The directory that it was found in. Only a root is not in one, and then
    /// its name is that of the root, like `/` or `C:\`.
    parent: Option<Found>,
    name: OsString,
    metadata: Metadata,
    /// Whether anything that is staged depends on it being as it was found.
    /// Until then it is whatever the base has, and is kept up to date with it.
    depended: bool,
    /// What was in it, if what is staged depends on that.
    listing: Option<BTreeSet<OsString>>,
    /// What was found not to be in it, where something has been made.
    vacant: BTreeSet<OsString>,
}

struct State {
    base: Arc<dyn Filesystem>,
    /// Every node. Those that something replaced or removed are kept until it
    /// is applied, since a file that is open for writing can still refer to
    /// them.
    nodes: HashMap<Key, Node>,
    next: Key,
    /// The directory that is each root, by the name of the root.
    roots: BTreeMap<OsString, Key>,
    /// Everything that has been found in the base. What was found is kept
    /// even if it has been found again since, since what depends on it still
    /// has to hold.
    seen: Vec<Seen>,
    /// When files in the base were given another name or lost one.
    touched: HashMap<Id, i64>,
}

enum Node {
    Dir(Dir),
    File(Shared),
    /// A symbolic link that is made, which leads to what it leads to. That is
    /// what it is, and not where it is.
    Symlink(Id, PathBuf),
    /// A file or symbolic link in the base, wherever it is now.
    Base(Found),
}

struct Dir {
    id: Id,
    /// A directory in the base that what is not here is looked up in.
    origin: Option<Found>,
    entries: BTreeMap<OsString, Slot>,
}

#[derive(Clone, Copy)]
enum Slot {
    /// There is nothing here, whatever the base has.
    Gone,
    At(Key),
}

/// Something that is there.
#[derive(Clone, Copy)]
struct Thing {
    key: Key,
    kind: Kind,
}

/// Where something is going by what is staged.
enum Place {
    Gone,
    Node(Key),
    /// Nothing is staged, so it is what the base has at this path.
    Implicit(PathBuf),
}

/// Come up with an identifier for something in a directory that is on `device`.
/// The numbers are far beyond those that filesystems use.
fn fresh(device: u64) -> Id {
    static COUNT: AtomicU64 = AtomicU64::new(1 << 63);
    FileId::new_staged(device, COUNT.fetch_add(1, Ordering::Relaxed))
}

/// Treat something that can't be there as not being there.
fn absent<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

fn names(fs: &dyn Filesystem, dir: &Path) -> io::Result<BTreeSet<OsString>> {
    let entries = fs.read_dir(dir)?.into_iter();
    let names = entries.filter_map(|entry| Some(entry.path.file_name()?.to_owned()));
    Ok(names.collect())
}

fn unchanging(kind: Kind, id: Id, size: u64) -> Metadata {
    Metadata {
        kind,
        size,
        #[cfg(unix)]
        executable: true,
        changed: 0,
        modified: 0,
        id,
    }
}

/// Whether two things that were found are the same thing, whatever has been
/// done to it.
fn is_same_thing(a: &Metadata, b: &Metadata) -> bool {
    (a.kind, a.id) == (b.kind, b.id)
}

impl Dir {
    fn new(id: Id, origin: Option<Found>) -> Self {
        Self {
            id,
            origin,
            entries: BTreeMap::new(),
        }
    }
}

impl State {
    fn new(base: Arc<dyn Filesystem>) -> Self {
        Self {
            base,
            nodes: HashMap::new(),
            next: 0,
            roots: BTreeMap::new(),
            seen: Vec::new(),
            touched: HashMap::new(),
        }
    }

    fn node(&self, key: Key) -> io::Result<&Node> {
        self.nodes
            .get(&key)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn dir(&self, key: Key) -> io::Result<&Dir> {
        match self.node(key)? {
            Node::Dir(dir) => Ok(dir),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn dir_mut(&mut self, key: Key) -> io::Result<&mut Dir> {
        match self.nodes.get_mut(&key) {
            Some(Node::Dir(dir)) => Ok(dir),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn insert(&mut self, node: Node) -> Key {
        self.next = self.next.saturating_add(1);
        self.nodes.insert(self.next, node);
        self.next
    }

    fn seen(&self, found: Found) -> &Seen {
        &self.seen[found.0]
    }

    fn seen_mut(&mut self, found: Found) -> &mut Seen {
        &mut self.seen[found.0]
    }

    /// Remember something that was found in the base.
    fn found(&mut self, parent: Option<Found>, name: OsString, metadata: Metadata) -> Found {
        self.seen.push(Seen {
            parent,
            name,
            metadata,
            depended: false,
            listing: None,
            vacant: BTreeSet::new(),
        });

        Found(self.seen.len() - 1)
    }

    /// Where something that was found in the base is there, which is the path
    /// that it was found at.
    fn base_path(&self, found: Found) -> PathBuf {
        let mut names = Vec::new();
        let mut at = self.seen(found);

        while let Some(parent) = at.parent {
            names.push(&at.name);
            at = self.seen(parent);
        }

        let mut path = PathBuf::from(&at.name);
        path.extend(names.into_iter().rev());
        path
    }

    fn kind(&self, key: Key) -> io::Result<Kind> {
        Ok(match self.node(key)? {
            Node::Dir(..) => Kind::Dir,
            Node::File(..) => Kind::File,
            Node::Symlink(..) => Kind::Symlink,
            Node::Base(found) => self.seen(*found).metadata.kind,
        })
    }

    fn thing(&self, key: Key) -> io::Result<Thing> {
        Ok(Thing {
            key,
            kind: self.kind(key)?,
        })
    }

    /// What a node is in the base.
    fn origin(&self, key: Key) -> Option<Found> {
        match self.nodes.get(&key)? {
            Node::Dir(Dir { origin, .. }) => *origin,
            Node::Base(found) => Some(*found),
            _ => None,
        }
    }

    /// Whether a node is whatever the base has, since nothing depends on it.
    fn is_live(&self, key: Key) -> bool {
        self.origin(key)
            .is_some_and(|found| !self.seen(found).depended)
    }

    fn ensure_root(&mut self, root: &Path) -> io::Result<Key> {
        if let Some(key) = self.roots.get(root.as_os_str()) {
            return Ok(*key);
        }

        let metadata = self.base.symlink_metadata(root)?;

        if metadata.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        let name = root.as_os_str().to_owned();
        let found = self.found(None, name.clone(), metadata);
        let key = self.insert(Node::Dir(Dir::new(metadata.id, Some(found))));
        self.roots.insert(name, key);
        Ok(key)
    }

    /// What is in a directory by that name, which is looked up in the base if
    /// that is the only place that it can be.
    ///
    /// What nothing depends on is looked up again if it is what was asked for,
    /// since it is whatever the base has by now. What is on the way to it is
    /// not, which is what keeps this from depending on how deep it is.
    fn child(&mut self, dir: Key, name: &OsStr, last: bool) -> io::Result<Option<Thing>> {
        let found = self.dir(dir)?;
        let inside = found.origin;

        if let Some(slot) = found.entries.get(name).copied() {
            let Slot::At(key) = slot else {
                return Ok(None);
            };

            let thing = self.thing(key)?;

            let (true, Some(inside), Some(origin)) = (last, inside, self.origin(key)) else {
                return Ok(Some(thing));
            };

            if self.seen(origin).depended {
                return Ok(Some(thing));
            }

            let path = self.base_path(origin);

            return match absent(self.base.symlink_metadata(&path))? {
                None => {
                    self.dir_mut(dir)?.entries.remove(name);
                    Ok(None)
                }
                Some(metadata) if is_same_thing(&self.seen(origin).metadata, &metadata) => {
                    self.seen_mut(origin).metadata = metadata;
                    Ok(Some(thing))
                }
                Some(metadata) => {
                    let thing = self.insert_base(inside, name, metadata);
                    let slot = Slot::At(thing.key);
                    self.dir_mut(dir)?.entries.insert(name.to_owned(), slot);
                    Ok(Some(thing))
                }
            };
        }

        let Some(inside) = inside else {
            return Ok(None);
        };

        let path = self.base_path(inside).join(name);

        let Some(metadata) = absent(self.base.symlink_metadata(&path))? else {
            return Ok(None);
        };

        let thing = self.insert_base(inside, name, metadata);
        let slot = Slot::At(thing.key);
        self.dir_mut(dir)?.entries.insert(name.to_owned(), slot);
        Ok(Some(thing))
    }

    /// Make a node for what was found in a directory in the base.
    fn insert_base(&mut self, inside: Found, name: &OsStr, metadata: Metadata) -> Thing {
        let found = self.found(Some(inside), name.to_owned(), metadata);

        let node = match metadata.kind {
            Kind::Dir => Node::Dir(Dir::new(metadata.id, Some(found))),
            _ => Node::Base(found),
        };

        Thing {
            key: self.insert(node),
            kind: metadata.kind,
        }
    }

    /// The directory that is at a path without any symbolic links in it.
    fn dir_key(&mut self, path: &Path) -> io::Result<Key> {
        let (root, steps) = tree::decompose(path, false)?;
        let root = root.ok_or(ErrorKind::InvalidInput)?;
        let mut key = self.ensure_root(&root)?;
        let count = steps.len();

        for (n, step) in steps.into_iter().enumerate() {
            let PathStep::Name(name) = step else {
                return error(ErrorKind::InvalidInput);
            };

            let Some(thing) = self.child(key, &name, n + 1 == count)? else {
                return error(ErrorKind::NotFound);
            };

            if thing.kind != Kind::Dir {
                return error(ErrorKind::NotADirectory);
            }

            key = thing.key;
        }

        Ok(key)
    }

    /// What device a directory is on.
    fn device(&self, key: Key) -> io::Result<u64> {
        let dir = self.dir(key)?;

        Ok(match dir.origin {
            Some(found) => self.seen(found).metadata.id.device(),
            None => dir.id.device(),
        })
    }

    /// The directory that a path is in, and what it is called there. Also gives
    /// what device that is on.
    fn parent_info(&mut self, path: &Path) -> io::Result<(Key, OsString, u64)> {
        // Only the root does not have one.
        let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
            return error(ErrorKind::ResourceBusy);
        };

        let key = self.dir_key(parent)?;
        self.depend(key);
        Ok((key, name.to_owned(), self.device(key)?))
    }

    fn metadata(&self, thing: Thing) -> io::Result<Metadata> {
        Ok(match self.node(thing.key)? {
            Node::Dir(dir) => match dir.origin {
                Some(found) => self.current(found)?,
                None => unchanging(Kind::Dir, dir.id, 0),
            },
            Node::Symlink(id, target) => {
                unchanging(Kind::Symlink, *id, target.as_os_str().len() as u64)
            }
            Node::File(file) => guard(file).metadata(),
            Node::Base(found) => {
                let mut metadata = self.current(*found)?;

                if let Some(touched) = self.touched.get(&metadata.id) {
                    metadata.changed = metadata.changed.max(*touched);
                }

                metadata
            }
        })
    }

    /// What is known about something in the base by now. What something
    /// depends on is what it was found to be, unless the base still has it.
    fn current(&self, found: Found) -> io::Result<Metadata> {
        let seen = self.seen(found);

        // It was brought up to date when it was looked up.
        if !seen.depended {
            return Ok(seen.metadata);
        }

        let now = absent(self.base.symlink_metadata(&self.base_path(found)))?;

        Ok(match now {
            Some(now) if is_same_thing(&seen.metadata, &now) => now,
            _ => seen.metadata,
        })
    }

    fn absolute(&self, path: &Path) -> io::Result<PathBuf> {
        if path.is_absolute() {
            return Ok(path.to_owned());
        }

        if path.as_os_str().is_empty() {
            return error(ErrorKind::NotFound);
        }

        Ok(self.base.canonicalize(Path::new("."))?.join(path))
    }

    /// Determine the real path of something and what is there, which can be
    /// nothing as long as the directory that it is in is there. `follow` is
    /// whether the last component is followed if it is a symbolic link.
    fn resolve(&mut self, path: &Path, follow: bool) -> io::Result<(PathBuf, Option<Thing>)> {
        tree::resolve(self, path, follow)
    }

    /// Like [`Self::resolve`], for something that has to be there.
    fn find(&mut self, path: &Path, follow: bool) -> io::Result<(PathBuf, Thing)> {
        match self.resolve(path, follow)? {
            (path, Some(thing)) => Ok((path, thing)),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// Resolve where something new is to be created.
    fn vacant(&mut self, path: &Path) -> io::Result<PathBuf> {
        match self.resolve(path, false)? {
            (path, None) => Ok(path),
            _ => error(ErrorKind::AlreadyExists),
        }
    }

    fn link_target(&self, thing: Thing) -> io::Result<PathBuf> {
        match self.node(thing.key)? {
            Node::Symlink(_, target) => Ok(target.clone()),
            Node::Base(found) if thing.kind == Kind::Symlink => {
                self.base.read_link(&self.base_path(*found))
            }
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// What is in a directory.
    fn children(&self, key: Key) -> io::Result<BTreeMap<OsString, Kind>> {
        let dir = self.dir(key)?;
        let mut out = BTreeMap::new();

        if let Some(origin) = dir.origin
            && let Some(entries) = absent(self.base.read_dir(&self.base_path(origin)))?
        {
            for entry in entries {
                if let Some(name) = entry.path.file_name() {
                    out.insert(name.to_owned(), entry.kind);
                }
            }
        }

        for (name, slot) in &dir.entries {
            match slot {
                Slot::Gone => {
                    out.remove(name);
                }
                // What nothing depends on is what the base says that it is.
                Slot::At(key) if self.is_live(*key) => {}
                Slot::At(key) => {
                    out.insert(name.clone(), self.kind(*key)?);
                }
            }
        }

        Ok(out)
    }

    /// Remember that what is staged depends on something being as it was.
    fn depend(&mut self, key: Key) {
        if let Some(found) = self.origin(key) {
            self.seen_mut(found).depended = true;
        }
    }

    /// Remember what is in a directory, since what is staged depends on it.
    fn observe_names(&mut self, key: Key) -> io::Result<()> {
        let Some(found) = self.origin(key) else {
            return Ok(());
        };

        if self.seen(found).metadata.kind != Kind::Dir || self.seen(found).listing.is_some() {
            return Ok(());
        }

        let listing = absent(names(&*self.base, &self.base_path(found)))?.unwrap_or_default();
        self.seen_mut(found).listing = Some(listing);
        Ok(())
    }

    /// Has to be told about everything that gets or loses a name. How many a
    /// file has also is something about it.
    fn touch(&mut self, key: Key) {
        match self.nodes.get(&key) {
            Some(Node::File(file)) => guard(file).changed = now(),
            Some(Node::Base(found)) if self.seen(*found).metadata.kind == Kind::File => {
                let id = self.seen(*found).metadata.id;
                self.touched.insert(id, now());
            }
            _ => {}
        }
    }

    /// What is staged in a directory depends on it, and on everything that it
    /// is in, being the directories that they were. Otherwise what is in it
    /// would be lost if the base had something else there by now.
    fn depend_inside(&mut self, dir: Key) -> io::Result<()> {
        let mut found = self.dir(dir)?.origin;

        while let Some(at) = found {
            let seen = self.seen_mut(at);
            seen.depended = true;
            found = seen.parent;
        }

        Ok(())
    }

    /// Put something in a directory.
    fn set(&mut self, dir: Key, name: OsString, slot: Slot) -> io::Result<()> {
        self.depend_inside(dir)?;
        let found = self.dir(dir)?;

        // It has been looked for, so if it is not in the directory it was not in
        // the base.
        if let Some(origin) = found.origin
            && !found.entries.contains_key(&name)
        {
            self.seen_mut(origin).vacant.insert(name.clone());
        }

        self.dir_mut(dir)?.entries.insert(name, slot);
        Ok(())
    }

    /// Make there be nothing at a name in a directory.
    fn vacate(&mut self, dir: Key, name: OsString) -> io::Result<()> {
        self.depend_inside(dir)?;
        let dir = self.dir_mut(dir)?;

        if dir.origin.is_some() {
            dir.entries.insert(name, Slot::Gone);
        } else {
            dir.entries.remove(&name);
        }

        Ok(())
    }

    /// Stage something that has been resolved and does not exist.
    fn make(&mut self, path: &Path, make: impl FnOnce(Id) -> Node) -> io::Result<Key> {
        let (dir, name, device) = self.parent_info(path)?;
        let key = self.insert(make(fresh(device)));
        self.set(dir, name, Slot::At(key))?;
        Ok(key)
    }

    fn create_dir_all(&mut self, path: &Path) -> io::Result<()> {
        if let Ok((_, Some(thing))) = self.resolve(path, true)
            && thing.kind == Kind::Dir
        {
            return Ok(());
        }

        let path = self.absolute(path)?;
        let mut at = PathBuf::new();

        for part in path.components() {
            at.push(part);

            // A prefix on its own is where that volume currently is, which
            // is not what is meant.
            if matches!(part, Component::Prefix(..)) {
                continue;
            }

            let (real, thing) = self.resolve(&at, false)?;

            let Some(mut thing) = thing else {
                self.make(&real, |id| Node::Dir(Dir::new(id, None)))?;
                continue;
            };

            if thing.kind == Kind::Symlink {
                thing = match self.resolve(&at, true) {
                    Ok((_, Some(thing))) => thing,
                    Err(e) if e.kind() != ErrorKind::NotFound && at != path => return Err(e),
                    _ => return error(ErrorKind::AlreadyExists),
                };
            }

            match thing.kind == Kind::Dir {
                true => {}
                false if at == path => return error(ErrorKind::AlreadyExists),
                false => return error(ErrorKind::NotADirectory),
            }
        }

        Ok(())
    }

    fn create(&mut self, path: &Path, data: MemoryData<Found>) -> io::Result<Shared> {
        let path = self.vacant(path)?;
        let mut made = None;

        self.make(&path, |id| {
            let file = Arc::new(Mutex::new(MemoryFile::new(id, data, now())));
            made = Some(file.clone());
            Node::File(file)
        })?;

        match made {
            Some(file) => Ok(file),
            None => error(ErrorKind::Other),
        }
    }

    fn symlink(&mut self, target: &Path, path: &Path) -> io::Result<()> {
        let path = self.vacant(path)?;
        let target = target.to_owned();
        self.make(&path, |id| Node::Symlink(id, target))?;
        Ok(())
    }

    fn hard_link(&mut self, original: &Path, path: &Path) -> io::Result<()> {
        let (original, thing) = self.find(original, false)?;

        if thing.kind == Kind::Dir {
            return error(ErrorKind::PermissionDenied);
        }

        let path = self.vacant(path)?;
        let (_, _, a) = self.parent_info(&original)?;
        let (dir, name, b) = self.parent_info(&path)?;

        if a != b {
            return error(ErrorKind::CrossesDevices);
        }

        let node = match self.node(thing.key)? {
            Node::File(file) => Node::File(file.clone()),
            Node::Symlink(id, target) => Node::Symlink(*id, target.clone()),
            Node::Base(found) => Node::Base(*found),
            Node::Dir(..) => return error(ErrorKind::PermissionDenied),
        };

        self.depend(thing.key);
        self.touch(thing.key);
        let key = self.insert(node);
        self.set(dir, name, Slot::At(key))
    }

    fn copy(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let to = self.vacant(to)?;
        let (_, thing) = self.find(from, true)?;
        let metadata = self.metadata(thing)?;

        let data = match (self.node(thing.key)?, thing.kind) {
            (_, Kind::Dir) => return error(ErrorKind::IsADirectory),
            (Node::Base(found), Kind::File) => MemoryData::Base(*found, metadata.size),
            (Node::File(file), _) => guard(file).data.clone(),
            _ => return error(ErrorKind::InvalidInput),
        };

        // What it is a copy of is depended on, which goes for a copy of a copy
        // as well.
        if let MemoryData::Base(found, _) = &data {
            self.seen_mut(*found).depended = true;
        }

        self.make(&to, |id| {
            #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets it"))]
            let mut copy = MemoryFile::new(id, data, now());

            #[cfg(unix)]
            {
                copy.executable = metadata.executable;
            }

            Node::File(Arc::new(Mutex::new(copy)))
        })?;

        Ok(())
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let (from, thing) = self.resolve(from, false)?;
        let (to, there) = self.resolve(to, false)?;

        let Some(thing) = thing else {
            return error(ErrorKind::NotFound);
        };

        if from == to {
            return Ok(());
        }

        if thing.kind == Kind::Dir && to.starts_with(&from) {
            return error(ErrorKind::InvalidInput);
        }

        if let Some(there) = there {
            match (thing.kind == Kind::Dir, there.kind == Kind::Dir) {
                (false, true) => return error(ErrorKind::IsADirectory),
                (true, false) => return error(ErrorKind::NotADirectory),
                (true, true) if !self.children(there.key)?.is_empty() => {
                    return error(ErrorKind::DirectoryNotEmpty);
                }
                // Both are names of the same file, which then keeps them.
                (false, false) if self.metadata(thing)?.id == self.metadata(there)?.id => {
                    return Ok(());
                }
                _ => {}
            }
        }

        let (a_dir, a_name, x) = self.parent_info(&from)?;
        let (b_dir, b_name, y) = self.parent_info(&to)?;

        if x != y {
            return error(ErrorKind::CrossesDevices);
        }

        self.depend(thing.key);
        self.touch(thing.key);

        if let Some(there) = there {
            self.depend(there.key);
            self.observe_names(there.key)?;
            self.touch(there.key);
        }

        self.set(b_dir, b_name, Slot::At(thing.key))?;
        self.vacate(a_dir, a_name)
    }

    fn exchange(&mut self, a: &Path, b: &Path) -> io::Result<()> {
        let (a, x) = self.resolve(a, false)?;
        let (b, y) = self.resolve(b, false)?;

        let (Some(x), Some(y)) = (x, y) else {
            return error(ErrorKind::NotFound);
        };

        if a == b {
            return Ok(());
        }

        if a.starts_with(&b) || b.starts_with(&a) {
            return error(ErrorKind::InvalidInput);
        }

        let (a_dir, a_name, a_device) = self.parent_info(&a)?;
        let (b_dir, b_name, b_device) = self.parent_info(&b)?;

        if a_device != b_device {
            return error(ErrorKind::CrossesDevices);
        }

        for thing in [x, y] {
            self.depend(thing.key);
            self.touch(thing.key);
        }

        self.set(a_dir, a_name, Slot::At(y.key))?;
        self.set(b_dir, b_name, Slot::At(x.key))
    }

    /// Remove something that has nothing in it.
    fn remove(&mut self, path: &Path, thing: Thing) -> io::Result<()> {
        let (dir, name, _) = self.parent_info(path)?;
        self.depend(thing.key);
        self.observe_names(thing.key)?;
        self.touch(thing.key);
        self.vacate(dir, name)
    }

    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        if thing.kind == Kind::Dir {
            return error(ErrorKind::IsADirectory);
        }

        self.remove(&path, thing)
    }

    fn remove_dir(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        if thing.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        if !self.children(thing.key)?.is_empty() {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        self.remove(&path, thing)
    }

    fn remove_dir_all(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        // A symbolic link is removed rather than what it leads to.
        if !matches!(thing.kind, Kind::Dir | Kind::Symlink) {
            return error(ErrorKind::NotADirectory);
        }

        let (dir, name, _) = self.parent_info(&path)?;

        // Everything in it has to be known, so that something that is saved there
        // later is not removed along with it.
        let mut queue = vec![thing];

        while let Some(thing) = queue.pop() {
            self.depend(thing.key);
            self.touch(thing.key);

            if thing.kind == Kind::Dir {
                self.observe_names(thing.key)?;

                for name in self.children(thing.key)?.into_keys() {
                    if let Some(child) = self.child(thing.key, &name, true)? {
                        queue.push(child);
                    }
                }
            }
        }

        self.vacate(dir, name)
    }

    fn contents(&self, thing: Thing) -> io::Result<Contents> {
        let source = match self.node(thing.key)? {
            Node::Base(found)
            | Node::Dir(Dir {
                origin: Some(found),
                ..
            }) => Source::Base(self.base_path(*found)),
            Node::Symlink(_, target) => Source::Symlink(target.clone()),
            Node::File(file) => match &guard(file).data {
                MemoryData::Memory(data) => Source::Memory(data.clone()),
                MemoryData::Base(found, _) => Source::Base(self.base_path(*found)),
                MemoryData::Elsewhere(read, _) => Source::Elsewhere(read.clone()),
            },
            Node::Dir(..) => Source::Dir,
        };

        Ok(Contents {
            metadata: self.metadata(thing)?,
            source,
            base: self.base.clone(),
        })
    }

    /// What is going to be at a path, going only by what is staged. The base
    /// does not have to have what this says that it does.
    fn place(&self, path: &Path) -> Place {
        let Ok((Some(root), steps)) = tree::decompose(path, false) else {
            return Place::Gone;
        };

        let mut at = match self.roots.get(root.as_os_str()) {
            Some(key) => Place::Node(*key),
            None => Place::Implicit(root),
        };

        for step in steps {
            let PathStep::Name(name) = step else {
                return Place::Gone;
            };

            at = match at {
                Place::Gone => return Place::Gone,
                Place::Implicit(path) => Place::Implicit(path.join(name)),
                Place::Node(key) => match self.nodes.get(&key) {
                    Some(Node::Dir(dir)) => match dir.entries.get(&name) {
                        Some(Slot::At(key)) => Place::Node(*key),
                        Some(Slot::Gone) => return Place::Gone,
                        None => match dir.origin {
                            Some(origin) => Place::Implicit(self.base_path(origin).join(name)),
                            None => return Place::Gone,
                        },
                    },
                    _ => return Place::Gone,
                },
            };
        }

        at
    }

    /// Every node that is staged, in the order of their paths, with the path
    /// in the base of the directory that the one that they are in was found as.
    fn explicit(&self) -> Vec<(PathBuf, Key, Option<PathBuf>)> {
        fn visit(
            state: &State,
            path: &Path,
            key: Key,
            out: &mut Vec<(PathBuf, Key, Option<PathBuf>)>,
        ) {
            let Some(Node::Dir(dir)) = state.nodes.get(&key) else {
                return;
            };

            let inside = dir.origin.map(|origin| state.base_path(origin));

            for (name, slot) in &dir.entries {
                if let Slot::At(child) = slot {
                    let path = path.join(name);
                    out.push((path.clone(), *child, inside.clone()));
                    visit(state, &path, *child, out);
                }
            }
        }

        let mut out = Vec::new();

        for (root, key) in &self.roots {
            visit(self, Path::new(root), *key, &mut out);
        }

        out
    }

    /// Tell which paths have something that was moved there, and which paths of
    /// the base have something that still is somewhere.
    fn moved(&self) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
        let mut moved = HashSet::new();
        let mut kept = HashSet::new();
        let mut elsewhere = Vec::new();

        for (path, key, inside) in self.explicit() {
            let Some(origin) = self.origin(key) else {
                continue;
            };

            let origin = self.base_path(origin);

            // Where it would be if it had not been moved by itself.
            let home = match (inside, path.file_name()) {
                (Some(inside), Some(name)) => inside.join(name) == origin,
                _ => false,
            };

            if home {
                kept.insert(origin);
            } else {
                elsewhere.push((path, origin));
            }
        }

        // What has ended up with the path that it had goes first.
        elsewhere.sort_by_key(|(path, base)| path != base);

        for (path, base) in elsewhere {
            // If there is a node there it is one of those that are looked at here.
            let there = matches!(self.place(&base), Place::Implicit(other) if other == base);

            // Only one of the names of a file is the one that was moved.
            if !there && kept.insert(base.clone()) {
                moved.insert(path);
            }
        }

        (moved, kept)
    }

    fn changes(&self) -> io::Result<Vec<Change>> {
        let (moved, kept) = self.moved();
        let mut out = Vec::new();

        // Each path along with the one in the base that has what it replaces.
        let mut queue = self
            .roots
            .iter()
            .map(|(root, key)| (PathBuf::from(root), Some(*key), Some(PathBuf::from(root))))
            .collect::<Vec<_>>();

        while let Some((path, after, base)) = queue.pop() {
            let after = match after {
                Some(key) => Some(self.thing(key)?),
                None => None,
            };

            let origin = after
                .and_then(|after| self.origin(after.key))
                .map(|origin| self.base_path(origin));

            let same = match (&origin, &base) {
                (Some(origin), Some(base)) => origin == base,
                _ => false,
            };

            let entries = match after.map(|after| self.node(after.key)) {
                Some(Ok(Node::Dir(dir))) => Some(&dir.entries),
                _ => None,
            };

            let mut names = entries
                .into_iter()
                .flat_map(|entries| entries.keys().cloned())
                .collect::<BTreeSet<_>>();

            // What is in a directory of the base is compared to what is in the same
            // place there, which also goes for one that has been moved.
            let mut inside = origin.clone();

            if !same {
                let base = base.filter(|base| !kept.contains(base));

                let before = match base {
                    Some(base) => {
                        absent(self.base.symlink_metadata(&base))?.map(|metadata| (base, metadata))
                    }
                    None => None,
                };

                let Some(after) = after else {
                    if let Some((base, metadata)) = before {
                        out.push(Change {
                            path: base.clone(),
                            change: ChangeKind::Removed,
                            before: Some(self.base_contents(base, metadata)),
                            after: None,
                        });
                    }

                    continue;
                };

                let is_new = matches!(self.node(after.key)?, Node::Dir(Dir { origin: None, .. }));

                match before {
                    // It is what is in them that matters.
                    Some((base, metadata)) if is_new && metadata.kind == Kind::Dir => {
                        names.extend(absent(self::names(&*self.base, &base))?.unwrap_or_default());
                        inside = Some(base);
                    }
                    before => {
                        let before =
                            before.map(|(base, metadata)| self.base_contents(base, metadata));
                        let contents = self.contents(after)?;

                        let change = match (origin, &before) {
                            (Some(from), _) if moved.contains(&path) => {
                                Some(ChangeKind::Moved(from))
                            }
                            (_, Some(before)) if before.is_same(&contents) => None,
                            (_, Some(..)) => Some(ChangeKind::Changed),
                            (_, None) => Some(ChangeKind::Created),
                        };

                        if let Some(change) = change {
                            out.push(Change {
                                path: path.clone(),
                                change,
                                before,
                                after: Some(contents),
                            });
                        }
                    }
                }
            }

            if let Some(after) = after
                && after.kind == Kind::Dir
            {
                for name in names {
                    let child = match entries.and_then(|entries| entries.get(&name)) {
                        Some(Slot::At(key)) => Some(*key),
                        _ => None,
                    };

                    let inside = inside.as_ref().map(|dir| dir.join(&name));
                    queue.push((path.join(name), child, inside));
                }
            }
        }

        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// What is in the base at a path.
    fn base_contents(&self, path: PathBuf, metadata: Metadata) -> Contents {
        Contents {
            metadata,
            source: Source::Base(path),
            base: self.base.clone(),
        }
    }
}

impl Resolver for State {
    type Node = Thing;

    fn start(&mut self, path: &Path) -> io::Result<(PathBuf, Thing, Vec<PathStep>)> {
        let absolute = self.absolute(path)?;
        let (root, steps) = tree::decompose(&absolute, false)?;
        let root = root.ok_or(ErrorKind::InvalidInput)?;
        let key = self.ensure_root(&root)?;
        let thing = self.thing(key)?;
        Ok((root, thing, steps))
    }

    fn child(
        &mut self,
        parent: &Thing,
        name: &OsString,
        last: bool,
    ) -> io::Result<Option<(OsString, Thing)>> {
        Ok(State::child(self, parent.key, name, last)?.map(|thing| (name.to_owned(), thing)))
    }

    fn is_dir(&self, node: &Thing) -> bool {
        node.kind == Kind::Dir
    }

    fn is_symlink(&self, node: &Thing) -> bool {
        node.kind == Kind::Symlink
    }

    fn target(&mut self, node: &Thing) -> io::Result<Target<Thing>> {
        let target = self.link_target(*node)?;
        let (root, steps) = tree::decompose(&target, true)?;

        if root.is_none() {
            return Ok((None, steps));
        }

        let (root, thing, steps) = Resolver::start(self, &target)?;
        Ok((Some((root, thing)), steps))
    }
}

/// Something to do to the base.
struct Planned {
    operation: Operation,
    action: Action,
    /// What has to be as it was found before this is done, and where it is by
    /// then.
    watch: Vec<(PathBuf, Found)>,
    /// Whether this takes the place of what is at its path, which then is in
    /// `watch`, rather than there having to be nothing there.
    replaces: bool,
}

enum Action {
    CreateDir,
    Create(Shared),
    Symlink,
    HardLink,
    Copy,
    Rename,
    RemoveFile,
    RemoveDir,
}

/// Something that is at a path when everything is done.
struct Placement {
    path: PathBuf,
    /// What the directory that it is in was found to be, if it was in the base.
    parent: Option<Found>,
    what: What,
    /// The path in the base of what it takes the place of, if anything.
    virt: Option<PathBuf>,
}

enum What {
    Dir,
    File(Shared),
    Symlink(PathBuf),
    /// What is at this path in the base, which is moved here.
    Base(PathBuf, Kind),
    /// A copy of something in the base.
    Copy(Found),
    /// Another name for something that is made.
    Link(PathBuf),
}

/// Work out what has to be done to the base to make it what is staged, which
/// is done by comparing the two.
///
/// Things are done in an order where as little as possible is lost if it
/// stops part of the way, see [`Emit`].
fn plan(state: &State) -> Vec<Planned> {
    let mut planner = Planner {
        state,
        base: &*state.base,
        origins: HashSet::new(),
        registry: HashMap::new(),
        placements: Vec::new(),
        occupants: Vec::new(),
        moves: BTreeMap::new(),
        inplace: HashSet::new(),
        files: HashMap::new(),
        symlinks: HashMap::new(),
    };

    for (index, seen) in state.seen.iter().enumerate() {
        if seen.depended {
            let found = Found(index);

            planner
                .registry
                .entry(state.base_path(found))
                .or_insert(found);
        }
    }

    for (_, key, _) in state.explicit() {
        if let Some(origin) = state.origin(key) {
            planner.origins.insert(state.base_path(origin));
        }
    }

    for (root, key) in &state.roots {
        if let Some(origin) = state.origin(*key) {
            planner.dir(Path::new(root), *key, Some(&state.base_path(origin)));
        }
    }

    planner.finish()
}

struct Planner<'a> {
    state: &'a State,
    base: &'a dyn Filesystem,
    /// Everything in the base that something that is staged refers to.
    origins: HashSet<PathBuf>,
    /// What was found in the base, for what is depended on.
    registry: HashMap<PathBuf, Found>,
    placements: Vec<Placement>,
    /// Where something in the base is in the way of what is staged, or is not
    /// part of it.
    occupants: Vec<PathBuf>,
    /// Where each thing in the base goes, if it is not where it is.
    moves: BTreeMap<PathBuf, Vec<PathBuf>>,
    /// What stays where it is.
    inplace: HashSet<PathBuf>,
    /// Where each file that is made is first.
    files: HashMap<usize, PathBuf>,
    /// Where each symbolic link that is made is first.
    symlinks: HashMap<Id, PathBuf>,
}

impl Planner<'_> {
    fn occupy(&mut self, virt: Option<&PathBuf>) {
        self.occupants.extend(virt.cloned());
    }

    fn place(&mut self, path: PathBuf, parent: Option<Found>, what: What, virt: Option<PathBuf>) {
        self.placements.push(Placement {
            path,
            parent,
            what,
            virt,
        });
    }

    /// What is in a directory when everything is done. `inside` is where what is
    /// not here is, in the base.
    fn dir(&mut self, path: &Path, key: Key, inside: Option<&Path>) {
        let state = self.state;

        let Some(Node::Dir(dir)) = state.nodes.get(&key) else {
            return;
        };

        let mut all = dir.entries.keys().cloned().collect::<BTreeSet<_>>();

        // What is not staged in a directory that is made new is not there.
        if dir.origin.is_none()
            && let Some(inside) = inside
        {
            all.extend(
                absent(names(self.base, inside))
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            );
        }

        for name in all {
            let at = path.join(&name);
            let virt = inside.map(|inside| inside.join(&name));

            match dir.entries.get(&name) {
                Some(Slot::At(child)) => self.node(at, *child, virt, dir.origin),
                _ => self.occupy(virt.as_ref()),
            }
        }
    }

    fn relocate(&mut self, at: &Path, origin: Found, parent: Option<Found>, virt: Option<PathBuf>) {
        let from = self.state.base_path(origin);
        let kind = self.state.seen(origin).metadata.kind;
        self.moves
            .entry(from.clone())
            .or_default()
            .push(at.to_owned());
        self.place(at.to_owned(), parent, What::Base(from, kind), virt);
    }

    fn node(&mut self, at: PathBuf, key: Key, virt: Option<PathBuf>, parent: Option<Found>) {
        let state = self.state;

        let what = match state.nodes.get(&key) {
            Some(Node::Dir(dir)) => {
                if let Some(origin) = dir.origin {
                    let from = state.base_path(origin);

                    if virt.as_ref() == Some(&from) {
                        self.inplace.insert(from.clone());
                    } else {
                        self.occupy(virt.as_ref());
                        self.relocate(&at, origin, parent, virt);
                    }

                    self.dir(&at, key, Some(&from));
                    return;
                }

                // Something that is made where the base has a directory that
                // nothing else refers to is that directory.
                let merge = virt
                    .as_ref()
                    .filter(|virt| !self.origins.contains(*virt))
                    .filter(|virt| {
                        absent(self.base.symlink_metadata(virt))
                            .ok()
                            .flatten()
                            .is_some_and(|metadata| metadata.kind == Kind::Dir)
                    });

                if let Some(merge) = merge {
                    let merge = merge.clone();
                    self.dir(&at, key, Some(&merge));
                    return;
                }

                self.occupy(virt.as_ref());
                self.place(at.clone(), parent, What::Dir, virt);
                self.dir(&at, key, None);
                return;
            }
            Some(Node::Base(origin)) => {
                let from = state.base_path(*origin);

                if virt.as_ref() == Some(&from) {
                    self.inplace.insert(from);
                } else {
                    self.occupy(virt.as_ref());
                    self.relocate(&at, *origin, parent, virt);
                }

                return;
            }
            Some(Node::File(file)) => {
                let id = Arc::as_ptr(file).cast::<()>() as usize;

                if let Some(first) = self.files.get(&id) {
                    What::Link(first.clone())
                } else {
                    self.files.insert(id, at.clone());

                    match &guard(file).data {
                        MemoryData::Base(origin, _) => What::Copy(*origin),
                        _ => What::File(file.clone()),
                    }
                }
            }
            Some(Node::Symlink(id, target)) => {
                if let Some(first) = self.symlinks.get(id) {
                    What::Link(first.clone())
                } else {
                    self.symlinks.insert(*id, at.clone());
                    What::Symlink(target.clone())
                }
            }
            None => return,
        };

        self.occupy(virt.as_ref());
        self.place(at, parent, what, virt);
    }

    /// Whether something in the base is still where it was.
    fn home(&self, path: &Path) -> bool {
        self.inplace.contains(path)
            || matches!(self.state.place(path), Place::Implicit(other) if other == path)
    }

    /// Whether what is at a path in the base is removed before what is copied
    /// from it is, which is when it, or something that it is in, is replaced
    /// by or with a directory. What is replaced otherwise is replaced after
    /// copies are made, and what is removed is removed last.
    fn removed_early(&self, deletes: &BTreeSet<PathBuf>, path: &Path) -> bool {
        for above in path.ancestors() {
            if self.moves.contains_key(above) || self.inplace.contains(above) {
                return false;
            }

            if deletes.contains(above) {
                let in_dir = above != path;

                return self.placements.iter().any(|placement| {
                    placement.virt.as_deref() == Some(above)
                        && (in_dir
                            || matches!(placement.what, What::Dir | What::Base(_, Kind::Dir)))
                });
            }
        }

        false
    }

    /// What is moved out of the way before anything is put in place, which is
    /// what is moved and has something else that is moved or removed around
    /// it, and what something is copied from that is removed. The rest is moved
    /// straight to where it is going, which is almost all of it.
    fn evacuated(
        renames: &BTreeMap<PathBuf, PathBuf>,
        deletes: &BTreeSet<PathBuf>,
        spare: &BTreeSet<PathBuf>,
        placed: &BTreeSet<PathBuf>,
    ) -> Vec<PathBuf> {
        let related = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
        let mut evacuate = Vec::new();

        for (from, to) in renames {
            let conflict = renames.iter().any(|(other_from, other_to)| {
                other_from != from
                    && (related(other_from, from)
                        || related(from, other_to)
                        || related(other_from, to))
            }) || deletes
                .iter()
                .any(|delete| from.starts_with(delete) && delete != from)
                || spare.iter().any(|spare| spare.starts_with(from))
                // Something else is put where it is, or inside of it.
                || from.ancestors().any(|above| above != to && placed.contains(above))
                || placed
                    .range(from.clone()..)
                    .take_while(|path| path.starts_with(from))
                    .any(|path| path != to);

            if conflict {
                evacuate.push(from.clone());
            }
        }

        evacuate.extend(spare.iter().cloned());

        // Those that are deepest go first, since what is in them has to be out
        // before they are.
        evacuate.sort_by_key(|path| core::cmp::Reverse(path.components().count()));
        evacuate
    }

    fn finish(self) -> Vec<Planned> {
        // The one of the names of what is moved that it is moved to.
        let renames = self
            .moves
            .iter()
            .filter(|(from, _)| !self.home(from))
            .filter_map(|(from, to)| Some((from.clone(), to.first()?.clone())))
            .collect::<BTreeMap<_, _>>();

        let mut deletes = self
            .occupants
            .iter()
            .filter(|path| !self.moves.contains_key(*path))
            .cloned()
            .collect::<BTreeSet<_>>();

        // What is removed along with something that it is in is not removed on
        // its own, unless something between them is moved somewhere else.
        let all = deletes.clone();

        deletes.retain(|path| {
            !path
                .ancestors()
                .skip(1)
                .take_while(|above| {
                    !self.moves.contains_key(*above) && !self.inplace.contains(*above)
                })
                .any(|above| all.contains(above))
        });

        // What is copied from something that is removed before it is copied is
        // kept somewhere else until it has been. It can't be moved to where the
        // copy goes, since there could be other names for it in the base.
        let spare = self
            .placements
            .iter()
            .filter_map(|placement| match &placement.what {
                What::Copy(origin) => Some(self.state.base_path(*origin)),
                _ => None,
            })
            .filter(|path| self.removed_early(&deletes, path))
            .collect::<BTreeSet<_>>();

        let placed = self
            .placements
            .iter()
            .map(|placement| placement.path.clone())
            .collect::<BTreeSet<_>>();

        let evacuate = Self::evacuated(&renames, &deletes, &spare, &placed);

        let mut emit = Emit {
            state: self.state,
            base: self.base,
            registry: &self.registry,
            moves: &self.moves,
            renames: &renames,
            deletes: &deletes,
            spare: &spare,
            placed,
            located: BTreeMap::new(),
            pending: HashMap::new(),
            taken: HashSet::new(),
            count: 0,
            removed: HashSet::new(),
            ops: Vec::new(),
            replace: Vec::new(),
        };

        emit.evacuate(&evacuate);

        let mut late = Vec::new();

        for placement in self.placements {
            late.extend(emit.place(placement));
        }

        // Copies, which need what they are copied from, and then the other names
        // of what has been put in place.
        late.sort_by_key(|late| late.order);

        for late in late {
            emit.late(late);
        }

        emit.finish()
    }
}

/// Something that is put in place after everything else is, since it needs
/// something else to be.
struct Late {
    order: u8,
    what: What,
    path: PathBuf,
    parent: Option<(PathBuf, Found)>,
    occupant: Option<(PathBuf, bool)>,
}

/// Puts what is planned in order.
///
/// What is moved out of the way goes first, then what is staged is put in
/// place from the top. What is put where something else is, is made somewhere
/// else first and then moved over it once everything else has been done, which
/// replaces it all at once. What is removed goes last. Things that are moved
/// and where nothing else is in the way are only moved once, which is almost
/// all of them.
struct Emit<'a> {
    state: &'a State,
    base: &'a dyn Filesystem,
    registry: &'a HashMap<PathBuf, Found>,
    moves: &'a BTreeMap<PathBuf, Vec<PathBuf>>,
    /// The one of the names of what is moved that it is moved to.
    renames: &'a BTreeMap<PathBuf, PathBuf>,
    /// What is removed from the base, along with what is in it.
    deletes: &'a BTreeSet<PathBuf>,
    /// What something is copied from, which is removed once it has been.
    spare: &'a BTreeSet<PathBuf>,
    /// Everything that is put somewhere, which is not used for something
    /// temporary.
    placed: BTreeSet<PathBuf>,
    /// Where things in the base are by now, if they have been moved.
    located: BTreeMap<PathBuf, PathBuf>,
    /// Where what is put in place is until it replaces something.
    pending: HashMap<PathBuf, PathBuf>,
    taken: HashSet<PathBuf>,
    count: u64,
    /// What in the base has been removed or replaced already.
    removed: HashSet<PathBuf>,
    ops: Vec<Planned>,
    replace: Vec<Planned>,
}

impl Emit<'_> {
    /// Move what has to be out of the way first, to somewhere that is not in
    /// anything that is moved or removed.
    fn evacuate(&mut self, evacuate: &[PathBuf]) {
        let around = evacuate
            .iter()
            .chain(self.deletes.iter())
            .cloned()
            .collect::<HashSet<_>>();

        for from in evacuate {
            let top = from
                .ancestors()
                .filter(|above| around.contains(*above))
                .last()
                .unwrap_or(from);

            let temporary = self.temporary(top.parent().unwrap_or(top));
            self.rename(from, temporary, None);
        }
    }

    /// What in the base something takes the place of, if anything, and whether
    /// that is a directory.
    fn occupant(&self, virt: Option<PathBuf>) -> Option<(PathBuf, bool)> {
        let virt = virt?;

        if !self.deletes.contains(&virt) || self.spare.contains(&virt) {
            return None;
        }

        let metadata = absent(self.base.symlink_metadata(&virt)).ok().flatten()?;
        Some((virt, metadata.kind == Kind::Dir))
    }

    /// Put something in place, or tell what has to wait until everything else
    /// is.
    fn place(&mut self, placement: Placement) -> Option<Late> {
        let Placement {
            path,
            parent,
            what,
            virt,
        } = placement;

        let parent = path.parent().map(Path::to_owned).zip(parent);
        let occupant = self.occupant(virt);

        let order = match what {
            What::Dir => {
                self.put(&path, parent, occupant, Vec::new(), true, |path| {
                    (OperationKind::CreateDir { path }, Action::CreateDir)
                });

                return None;
            }
            What::File(file) => {
                #[cfg(unix)]
                let executable = guard(&file).executable;

                self.put(&path, parent, occupant, Vec::new(), false, |path| {
                    let operation = OperationKind::Create {
                        path,
                        #[cfg(unix)]
                        executable,
                    };
                    (operation, Action::Create(file))
                });

                return None;
            }
            What::Symlink(target) => {
                self.put(&path, parent, occupant, Vec::new(), false, |path| {
                    (OperationKind::Symlink { target, path }, Action::Symlink)
                });

                return None;
            }
            What::Base(ref from, kind) if self.renames.get(from) == Some(&path) => {
                match occupant {
                    // It is moved over what it replaces, once everything else is
                    // in place.
                    Some((virt, false)) if kind != Kind::Dir => {
                        self.removed.insert(virt.clone());
                        let mut step = self.move_step(from, path.clone(), parent, true);
                        self.watch(&virt, &path, &mut step.watch);
                        self.replace.push(step);
                    }
                    occupant => {
                        if let Some((virt, _)) = occupant {
                            self.remove_tree(&virt);
                        }

                        self.rename(from, path, parent);
                    }
                }

                return None;
            }
            What::Copy(..) => 0,
            What::Base(..) => 1,
            What::Link(..) => 2,
        };

        Some(Late {
            order,
            what,
            path,
            parent,
            occupant,
        })
    }

    fn late(&mut self, late: Late) {
        let Late {
            what,
            path,
            parent,
            occupant,
            ..
        } = late;

        let mut watch = Vec::new();

        match what {
            What::Copy(origin) => {
                let base = self.state.base_path(origin);
                let from = self.now(&base);
                self.watch(&base, &from, &mut watch);

                self.put(&path, parent, occupant, watch, false, |to| {
                    (OperationKind::Copy { from, to }, Action::Copy)
                });
            }
            What::Base(from, _) => {
                let original = self.now(&from);
                self.watch(&from, &original, &mut watch);

                self.put(&path, parent, occupant, watch, false, |path| {
                    (OperationKind::HardLink { original, path }, Action::HardLink)
                });
            }
            What::Link(original) => {
                let original = self.pending.get(&original).cloned().unwrap_or(original);

                self.put(&path, parent, occupant, watch, false, |path| {
                    (OperationKind::HardLink { original, path }, Action::HardLink)
                });
            }
            _ => {}
        }
    }

    /// What replaces something, which is not lost until now, and then what is
    /// no longer there, which is all that is lost.
    fn finish(mut self) -> Vec<Planned> {
        let replace = core::mem::take(&mut self.replace);
        self.ops.extend(replace);

        for path in self.deletes {
            self.remove_tree(path);
        }

        for path in self.spare {
            let now = self.now(path);
            let mut watch = Vec::new();
            self.watch(path, &now, &mut watch);
            let operation = OperationKind::RemoveFile { path: now };
            self.push(operation, Action::RemoveFile, watch);
        }

        self.ops
    }

    /// Where something in the base is by now.
    fn now(&self, path: &Path) -> PathBuf {
        for above in path.ancestors() {
            if let Some(to) = self.located.get(above) {
                return match path.strip_prefix(above) {
                    Ok(rest) if !rest.as_os_str().is_empty() => to.join(rest),
                    _ => to.clone(),
                };
            }
        }

        path.to_owned()
    }

    /// Watch what was found at `path` in the base while it is at `at`.
    fn watch(&self, path: &Path, at: &Path, watch: &mut Vec<(PathBuf, Found)>) {
        if let Some(found) = self.registry.get(path) {
            watch.push((at.to_owned(), *found));
        }
    }

    fn push(&mut self, operation: OperationKind, action: Action, watch: Vec<(PathBuf, Found)>) {
        self.ops.push(Planned {
            operation: Operation::new(operation),
            action,
            watch,
            replaces: false,
        });
    }

    /// Somewhere in a directory that nothing is going to be at.
    fn temporary(&mut self, dir: &Path) -> PathBuf {
        loop {
            let path = dir.join(alloc::format!(".terrarium-{}", self.count));
            self.count = self.count.saturating_add(1);

            if !self.taken.contains(&path)
                && !self.placed.contains(&path)
                && absent(self.base.symlink_metadata(&path))
                    .ok()
                    .flatten()
                    .is_none()
            {
                self.taken.insert(path.clone());
                return path;
            }
        }
    }

    /// Move something that was found at `from` in the base, from wherever it is
    /// by now.
    fn rename(&mut self, from: &Path, to: PathBuf, parent: Option<(PathBuf, Found)>) {
        let step = self.move_step(from, to.clone(), parent, false);
        self.located.insert(from.to_owned(), to);
        self.ops.push(step);
    }

    /// Move something that was found at `from` in the base, from where it is
    /// by now, which is where it has to be when this is done.
    fn move_step(
        &self,
        from: &Path,
        to: PathBuf,
        parent: Option<(PathBuf, Found)>,
        replaces: bool,
    ) -> Planned {
        let source = self.now(from);
        let mut watch = Vec::new();
        watch.extend(parent);
        self.watch(from, &source, &mut watch);

        Planned {
            operation: Operation::new(OperationKind::Rename { from: source, to }),
            action: Action::Rename,
            watch,
            replaces,
        }
    }

    /// Put something at `path`. If something in the base is there, which is
    /// `occupant` along with whether it is a directory, it is replaced.
    ///
    /// Something that is not a directory is made somewhere else and moved over
    /// what it replaces later. Otherwise there is no way to do that at once, so
    /// what is there is removed first.
    fn put(
        &mut self,
        path: &Path,
        parent: Option<(PathBuf, Found)>,
        occupant: Option<(PathBuf, bool)>,
        mut watch: Vec<(PathBuf, Found)>,
        is_dir: bool,
        make: impl FnOnce(PathBuf) -> (OperationKind, Action),
    ) {
        watch.extend(parent.clone());

        let Some((virt, occupant_is_dir)) = occupant else {
            let (operation, action) = make(path.to_owned());
            self.push(operation, action, watch);
            return;
        };

        if is_dir || occupant_is_dir {
            self.remove_tree(&virt);
            let (operation, action) = make(path.to_owned());
            self.push(operation, action, watch);
            return;
        }

        let dir = path.parent().unwrap_or(path);
        let temporary = self.temporary(dir);
        let (operation, action) = make(temporary.clone());
        self.push(operation, action, watch);
        self.pending.insert(path.to_owned(), temporary.clone());
        self.removed.insert(virt.clone());

        let mut watch = Vec::new();
        watch.extend(parent);
        self.watch(&virt, path, &mut watch);

        self.replace.push(Planned {
            operation: Operation::new(OperationKind::Rename {
                from: temporary,
                to: path.to_owned(),
            }),
            action: Action::Rename,
            watch,
            replaces: true,
        });
    }

    /// Remove what is in the base at `path`, except what is moved somewhere.
    fn remove_tree(&mut self, path: &Path) {
        if self.moves.contains_key(path) || self.spare.contains(path) {
            return;
        }

        if !self.removed.insert(path.to_owned()) {
            return;
        }

        let Some(metadata) = absent(self.base.symlink_metadata(path)).ok().flatten() else {
            return;
        };

        let now = self.now(path);
        let mut watch = Vec::new();

        if metadata.kind == Kind::Dir {
            for name in absent(names(self.base, path))
                .ok()
                .flatten()
                .unwrap_or_default()
            {
                self.remove_tree(&path.join(name));
            }

            self.watch(path, &now, &mut watch);
            self.push(
                OperationKind::RemoveDir { path: now },
                Action::RemoveDir,
                watch,
            );
        } else {
            self.watch(path, &now, &mut watch);
            self.push(
                OperationKind::RemoveFile { path: now },
                Action::RemoveFile,
                watch,
            );
        }
    }
}

/// Whether something in the base has changed since it was found.
struct Apply<'a> {
    state: &'a State,
    base: &'a dyn Filesystem,
    /// What has been given other names, so that [`Metadata::changed`] no longer
    /// is what it was.
    renamed: HashSet<Id>,
}

impl<'a> Apply<'a> {
    fn new(state: &'a State) -> Self {
        Self {
            state,
            base: &*state.base,
            renamed: HashSet::new(),
        }
    }

    fn is_same(&self, was: &Metadata, found: Option<&Metadata>) -> bool {
        let Some(found) = found else {
            return false;
        };

        let strict = !self.renamed.contains(&was.id);

        if !is_same_thing(was, found) {
            return false;
        }

        // What is in a directory is not a part of it.
        if was.kind != Kind::File {
            return true;
        }

        #[cfg(unix)]
        if was.executable != found.executable {
            return false;
        }

        (was.size, was.modified) == (found.size, found.modified)
            && (!strict || was.changed == found.changed)
    }

    /// Make sure that what depends on something finds it as it was.
    fn check(&self, path: &Path, found: Found) -> Result<(), Reason> {
        let seen = self.state.seen(found);

        if !seen.depended {
            return Ok(());
        }

        let now = absent(self.base.symlink_metadata(path)).map_err(Reason::Failed)?;

        if !self.is_same(&seen.metadata, now.as_ref()) {
            return Err(Reason::Changed(path.to_owned()));
        }

        Ok(())
    }

    /// The first thing that has been changed in the base since what depends on
    /// it found it. What can't be looked at is left for the step to fail on.
    fn conflict(&self) -> Option<PathBuf> {
        let mut changed = Vec::new();

        for (index, seen) in self.state.seen.iter().enumerate() {
            if !seen.depended {
                continue;
            }

            let path = self.state.base_path(Found(index));

            if matches!(self.check(&path, Found(index)), Err(Reason::Changed(..))) {
                changed.push(path.clone());
            }

            if let Some(had) = &seen.listing
                && absent(names(self.base, &path)).is_ok_and(|names| names.as_ref() != Some(had))
            {
                changed.push(path.clone());
            }

            for name in &seen.vacant {
                let path = path.join(name);

                if absent(self.base.symlink_metadata(&path)).is_ok_and(|found| found.is_some()) {
                    changed.push(path);
                }
            }
        }

        changed.into_iter().min()
    }

    fn step(&mut self, step: &Planned) -> Result<(), Reason> {
        for (path, found) in &step.watch {
            self.check(path, *found)?;
        }

        let path = step.operation.path();

        match step.action {
            Action::RemoveDir => {
                // What is left was not there when this was staged.
                let left = absent(names(self.base, path)).map_err(Reason::Failed)?;

                if left.is_some_and(|left| !left.is_empty()) {
                    return Err(Reason::Changed(path.to_owned()));
                }
            }
            Action::RemoveFile => {}
            _ if step.replaces => {}
            _ => {
                // Everything that was in the way has been taken care of.
                let found = absent(self.base.symlink_metadata(path)).map_err(Reason::Failed)?;

                if found.is_some() {
                    return Err(Reason::Changed(path.to_owned()));
                }
            }
        }

        self.perform(step).map_err(Reason::Failed)?;

        // Copying something does nothing to it.
        if !matches!(step.action, Action::Copy) {
            let touched = step
                .watch
                .iter()
                .map(|(_, found)| self.state.seen(*found).metadata);
            let touched = touched.filter(|metadata| metadata.kind == Kind::File);
            self.renamed.extend(touched.map(|metadata| metadata.id));
        }

        Ok(())
    }

    fn perform(&mut self, step: &Planned) -> io::Result<()> {
        let base = self.base;

        match (&step.action, &step.operation.kind) {
            (Action::CreateDir, OperationKind::CreateDir { path }) => base.create_dir_all(path),
            (Action::Create(file), OperationKind::Create { path, .. }) => {
                let data = guard(file).data.clone();

                #[cfg(unix)]
                let mut out = match step.operation.executable() {
                    Some(true) => base.create_executable(path)?,
                    _ => base.create(path)?,
                };

                #[cfg(not(unix))]
                let mut out = base.create(path)?;

                match data {
                    MemoryData::Memory(data) => out.write_all(&data)?,
                    MemoryData::Elsewhere(read, _) => out.write_all(&read()?)?,
                    MemoryData::Base(..) => return error(ErrorKind::InvalidInput),
                }

                out.flush()
            }
            (Action::Symlink, OperationKind::Symlink { target, path }) => {
                base.symlink(target, path)
            }
            (Action::HardLink, OperationKind::HardLink { original, path }) => {
                base.hard_link(original, path)
            }
            (Action::Copy, OperationKind::Copy { from, to }) => base.copy(from, to),
            (Action::Rename, OperationKind::Rename { from, to }) => {
                // Moving something over another name of it does nothing, where
                // what is moved is to be gone afterwards.
                if step.replaces
                    && let Some(over) = absent(base.symlink_metadata(to))?
                    && over.kind != Kind::Dir
                    && base.symlink_metadata(from)?.id == over.id
                {
                    return base.remove_file(from);
                }

                base.rename(from, to)
            }
            (Action::RemoveFile, OperationKind::RemoveFile { path }) => base.remove_file(path),
            (Action::RemoveDir, OperationKind::RemoveDir { path }) => base.remove_dir(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }
}

impl Contents {
    /// What is known about it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, Kind, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let metadata = staged.changes()?[0].after.as_ref().unwrap().metadata();
    /// assert_eq!(metadata.kind, Kind::File);
    /// assert_eq!(metadata.size, 5);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn metadata(&self) -> Metadata {
        self.metadata
    }

    /// Open a file.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let mut file = staged.changes()?[0].after.as_ref().unwrap().open()?;
    /// let mut text = String::new();
    /// file.read_to_string(&mut text)?;
    /// assert_eq!(text, "hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(&self) -> io::Result<File> {
        match (&self.source, self.metadata.kind) {
            (_, Kind::Dir) => error(ErrorKind::IsADirectory),
            (_, Kind::Symlink) => error(ErrorKind::InvalidInput),
            (Source::Memory(data), _) => Ok(read(data)),
            (Source::Elsewhere(read), _) => Ok(File::from_reader(Cursor::new(read()?))),
            (Source::Base(path), _) => self.base.open(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// staged.symlink(Path::new("target"), Path::new("/link"))?;
    /// let contents = &staged.changes()?[0].after;
    /// assert_eq!(
    ///     contents.as_ref().unwrap().target()?,
    ///     Path::new("target"),
    /// );
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn target(&self) -> io::Result<PathBuf> {
        match &self.source {
            Source::Symlink(target) => Ok(target.clone()),
            Source::Base(path) => self.base.read_link(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Anything that can't be read is taken to be different.
    fn is_same(&self, other: &Self) -> bool {
        let (a, b) = (&self.metadata, &other.metadata);

        match (a.kind, b.kind) {
            (Kind::Dir, Kind::Dir) => true,
            (Kind::Symlink, Kind::Symlink) => {
                matches!((self.target(), other.target()), (Ok(a), Ok(b)) if a == b)
            }
            (Kind::File, Kind::File) => {
                if a.id == b.id {
                    return true;
                }

                #[cfg(unix)]
                if a.executable != b.executable {
                    return false;
                }

                a.size == b.size && self.has_same_data(other).unwrap_or(false)
            }
            _ => a.id == b.id,
        }
    }

    fn has_same_data(&self, other: &Self) -> io::Result<bool> {
        const CHUNK: u64 = 64 * 1024;

        let (mut a, mut b) = (self.open()?, other.open()?);
        let (mut x, mut y) = (Vec::new(), Vec::new());

        loop {
            x.clear();
            y.clear();
            Read::by_ref(&mut a).take(CHUNK).read_to_end(&mut x)?;
            Read::by_ref(&mut b).take(CHUNK).read_to_end(&mut y)?;

            if x != y {
                return Ok(false);
            }

            if x.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl Change {
    /// What it is, or was if it is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, Kind, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base);
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// assert_eq!(staged.changes()?[0].kind(), Some(Kind::File));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn kind(&self) -> Option<Kind> {
        let contents = self.after.as_ref().or(self.before.as_ref())?;
        Some(contents.metadata.kind)
    }
}

fn read(data: &Arc<Vec<u8>>) -> File {
    struct Shared(Arc<Vec<u8>>);

    impl AsRef<[u8]> for Shared {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }

    File::from_reader(Cursor::new(Shared(data.clone())))
}

impl StagedFs {
    /// Construct a filesystem with nothing staged.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use terrarium::{MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// assert!(staged.operations().is_empty());
    /// ```
    pub fn new(base: Arc<dyn Filesystem>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::new(base.clone()))),
            base,
        }
    }

    /// The filesystem below.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use terrarium::{MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let expected: Arc<dyn terrarium::Filesystem> = base.clone();
    /// assert!(Arc::ptr_eq(staged.base(), &expected));
    /// ```
    #[must_use]
    pub fn base(&self) -> &Arc<dyn Filesystem> {
        &self.base
    }

    /// Create a file of a known size without holding on to what is in it, which
    /// is read from somewhere else than this filesystem.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be staged.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Elsewhere, Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let read: Elsewhere = Arc::new(|| Ok(b"hello".to_vec()));
    /// staged.create_from(Path::new("/file"), 5, read)?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn create_from(&self, path: &Path, size: u64, read: Elsewhere) -> io::Result<()> {
        let data = MemoryData::Elsewhere(read, size);
        guard(&self.state).create(path, data)?;
        Ok(())
    }

    /// The same as [`StagedFs::create_from`], for a file that its owner is
    /// allowed to execute. Only Unix has this.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be staged.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(unix)] {
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Elsewhere, Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// let read: Elsewhere = Arc::new(|| Ok(b"binary".to_vec()));
    /// staged.create_from_executable(Path::new("/program"), 6, read)?;
    /// staged.apply()?;
    /// assert!(base.metadata(Path::new("/program"))?.executable);
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(unix)]
    pub fn create_from_executable(
        &self,
        path: &Path,
        size: u64,
        read: Elsewhere,
    ) -> io::Result<()> {
        let data = MemoryData::Elsewhere(read, size);
        let file = guard(&self.state).create(path, data)?;
        guard(&file).executable = true;
        Ok(())
    }

    /// What applying everything that is staged would change, by path. This is how
    /// things would end up, and not what is done to get there.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new("/file"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        guard(&self.state).changes()
    }

    /// Everything that applying what is staged would do, in order. This is worked
    /// out by comparing what is staged to what is in the filesystem below, and
    /// is not what was done to get there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// let operations = staged.operations();
    /// assert_eq!(operations.len(), 1);
    /// assert_eq!(operations[0].name(), "create");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        let state = guard(&self.state);
        let planned = plan(&state);
        planned.into_iter().map(|step| step.operation).collect()
    }

    /// Do everything that has been staged, in the order that makes it possible.
    ///
    /// This stops at the first thing that can't be done. If something that is
    /// depended on has been changed by something else, nothing is done at all
    /// unless that happens while this is running. Nothing is staged after this,
    /// whether it fails or not, and files that still are open can't be written
    /// to.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let base = Arc::new(MemoryFs::new());
    /// let staged = StagedFs::new(base.clone());
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello")?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn apply(&self) -> Result<(), ApplyError> {
        // Held until the end, so that nobody sees half of it.
        let mut state = guard(&self.state);
        let staged = std::mem::replace(&mut *state, State::new(self.base.clone()));

        for node in staged.nodes.values() {
            if let Node::File(file) = node {
                guard(file).applied = true;
            }
        }

        let planned = plan(&staged);
        let mut apply = Apply::new(&staged);

        if let Some(path) = apply.conflict() {
            let at = planned
                .iter()
                .position(|step| step.watch.iter().any(|(watched, _)| *watched == path))
                .unwrap_or_default();

            return match planned.into_iter().nth(at) {
                Some(step) => Err(ApplyError {
                    operation: step.operation,
                    applied: Vec::new(),
                    reason: Reason::Changed(path),
                }),
                None => Ok(()),
            };
        }

        let mut applied = Vec::new();

        for step in planned {
            if let Err(reason) = apply.step(&step) {
                return Err(ApplyError {
                    operation: step.operation,
                    applied,
                    reason,
                });
            }

            applied.push(step.operation);
        }

        Ok(())
    }
}

impl Filesystem for StagedFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        self.base.current_dir()
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        self.base.set_current_dir(path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let thing = state.find(path, true)?.1;

        match state.origin(thing.key) {
            Some(origin) => self.base.capabilities(&state.base_path(origin)),
            // It is new, even if it is a copy of something that has them.
            None => Ok(Capabilities::NONE),
        }
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, true)?;
        state.metadata(thing)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        state.metadata(thing)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        state.link_target(thing)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(guard(&self.state).find(path, true)?.0)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut state = guard(&self.state);
        let (_, dir) = state.find(path, true)?;

        if dir.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        let children = state.children(dir.key)?.into_iter();

        Ok(children
            .map(|(name, kind)| DirEntry {
                path: path.join(name),
                kind,
            })
            .collect())
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        guard(&self.state).create_dir_all(path)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        let contents = {
            let mut state = guard(&self.state);
            let (_, thing) = state.find(path, true)?;
            state.contents(thing)?
        };

        contents.open()
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        let data = MemoryData::Memory(Arc::default());
        let file = guard(&self.state).create(path, data)?;
        Ok(File::from_writer(Writer { file }))
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &Path) -> io::Result<File> {
        let data = MemoryData::Memory(Arc::default());
        let file = guard(&self.state).create(path, data)?;
        guard(&file).executable = true;
        Ok(File::from_writer(Writer { file }))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        guard(&self.state).symlink(target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        guard(&self.state).hard_link(original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard(&self.state).copy(from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard(&self.state).rename(from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        guard(&self.state).exchange(a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        guard(&self.state).remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        guard(&self.state).remove_dir(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        guard(&self.state).remove_dir_all(path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.base.try_lock(path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.base.lock(path)
    }
}

struct Writer {
    file: Shared,
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        let mut file = guard(&self.file);

        if file.applied {
            return Err(io::Error::other("the file has already been applied"));
        }

        let data = match &mut file.data {
            MemoryData::Memory(data) => data,
            MemoryData::Base(..) | MemoryData::Elsewhere(..) => {
                return error(ErrorKind::InvalidInput);
            }
        };

        Arc::make_mut(data).extend_from_slice(buf);
        file.modified = now();
        file.changed = file.modified;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            OperationKind::CreateDir { path } | OperationKind::Create { path, .. } => {
                write!(f, "creating {}", path.display())
            }
            OperationKind::Symlink { target, path } => {
                write!(f, "linking {} to {}", path.display(), target.display())
            }
            OperationKind::HardLink { original, path } => {
                write!(f, "linking {} to {}", path.display(), original.display())
            }
            OperationKind::Copy { from, to } => {
                write!(f, "copying {} to {}", from.display(), to.display())
            }
            OperationKind::Rename { from, to } => {
                write!(f, "moving {} to {}", from.display(), to.display())
            }
            OperationKind::RemoveFile { path } | OperationKind::RemoveDir { path } => {
                write!(f, "removing {}", path.display())
            }
        }
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.operation.fmt(f)
    }
}

impl std::error::Error for ApplyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            Reason::Failed(error) => Some(error),
            reason @ Reason::Changed(_) => Some(reason),
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(path) => write!(f, "{} was changed in the meantime", path.display()),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Reason {}
