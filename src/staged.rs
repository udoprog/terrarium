//! Changes to a filesystem which are held in memory until they are applied.
//!
//! What has been staged is kept in two ways. [`State::nodes`] is how things are
//! now, which is what everything that looks at the filesystem goes by.
//! [`State::log`] is how they got there, which is what is done to the base when
//! it is applied. [`State::changes`] only compares the first to the base.
//!
//! Nothing in the base is read in order to move, link or copy it, and only what
//! is different from it is in `nodes`. A directory that has been moved is a
//! [`Node::Base`], and what is in it is looked up where it was.
//!
//! Every step in the log has what it found when it was staged, see [`Dep`]. All
//! of it is compared to the base before anything is applied, and once more right
//! before each step, since applying takes a while.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use alloc::borrow::ToOwned;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use core::clone::Clone;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::capabilities::Capabilities;

use super::memory_node::{MemoryData, MemoryFile, MemoryNode};
use super::shared::{error, guard, now};
use super::tree::{self, Detached, PathTree, Resolver, Step as PathStep, Target};
use super::{DirEntry, File, FileId, Filesystem, Kind, Lock, Metadata};

type Id = FileId;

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
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
/// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
/// let contents = staged.changes()?[0].after.as_ref().unwrap().clone();
/// assert_eq!(contents.metadata().size, 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Contents {
    metadata: Metadata,
    source: Source,
    base: Arc<dyn Filesystem>,
    base_paths: Arc<Mutex<BasePaths>>,
}

#[derive(Clone)]
enum Source {
    Dir,
    Symlink(PathBuf),
    Memory(Arc<Vec<u8>>),
    Base(BaseRef),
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
    CreateDir { path: PathBuf },
    Create { path: PathBuf, executable: bool },
    Write { path: PathBuf },
    Symlink { target: PathBuf, path: PathBuf },
    HardLink { original: PathBuf, path: PathBuf },
    Copy { from: PathBuf, to: PathBuf },
    Rename { from: PathBuf, to: PathBuf },
    Exchange { a: PathBuf, b: PathBuf },
    RemoveFile { path: PathBuf },
    RemoveDir { path: PathBuf },
    RemoveDirAll { path: PathBuf },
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
            OperationKind::Write { .. } => "write",
            OperationKind::Symlink { .. } => "symlink",
            OperationKind::HardLink { .. } => "hard_link",
            OperationKind::Copy { .. } => "copy",
            OperationKind::Rename { .. } => "rename",
            OperationKind::Exchange { .. } => "exchange",
            OperationKind::RemoveFile { .. } => "remove_file",
            OperationKind::RemoveDir { .. } => "remove_dir",
            OperationKind::RemoveDirAll { .. } => "remove_dir_all",
        }
    }

    /// The primary destination path affected by this operation.
    #[must_use]
    pub fn path(&self) -> &Path {
        match &self.kind {
            OperationKind::CreateDir { path }
            | OperationKind::Create { path, .. }
            | OperationKind::Write { path }
            | OperationKind::Symlink { path, .. }
            | OperationKind::HardLink { path, .. }
            | OperationKind::Copy { to: path, .. }
            | OperationKind::Rename { to: path, .. }
            | OperationKind::Exchange { b: path, .. }
            | OperationKind::RemoveFile { path }
            | OperationKind::RemoveDir { path }
            | OperationKind::RemoveDirAll { path } => path,
        }
    }

    /// The source path for operations involving two paths.
    #[must_use]
    pub fn source(&self) -> Option<&Path> {
        match &self.kind {
            OperationKind::HardLink { original, .. } => Some(original),
            OperationKind::Copy { from, .. } | OperationKind::Rename { from, .. } => Some(from),
            OperationKind::Exchange { a, .. } => Some(a),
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

    /// Whether a created file is executable.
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

struct State {
    base: Arc<dyn Filesystem>,
    /// Sparse overlay graph and its resolved-directory cache.
    tree: PathTree<Node, Thing>,
    /// When files in the base were given another name or lost one.
    touched: HashMap<Id, i64>,
    log: Vec<Step>,
    /// Immutable first observations of base nodes, updated copy-on-write as a
    /// node is observed in another way.
    observed: HashMap<BaseRef, Arc<ObservedNode>>,
    base_paths: Arc<Mutex<BasePaths>>,
}

#[derive(Clone)]
enum Node {
    /// There is nothing here, whatever the base has.
    Gone,
    /// What the base has at a path. If it is a directory, so is everything in it
    /// that does not have a node.
    Base(BaseRef),
    /// One of the graph nodes shared with `MemoryFs`.
    Memory(MemoryNode<Id, BaseRef, PathBuf>),
}

/// Something that is there.
#[derive(Clone)]
struct Thing {
    /// Never [`Node::Gone`].
    node: Node,
    /// For something in the base this is what the base says.
    metadata: Metadata,
}

/// What a step needs to find at a path, where `None` is nothing.
struct Dep {
    path: PathBuf,
    observed: Arc<ObservedNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BaseRef(u64);

#[derive(Default)]
struct BasePaths {
    next: u64,
    by_ref: HashMap<BaseRef, PathBuf>,
    by_path: HashMap<PathBuf, BaseRef>,
}

impl BasePaths {
    fn get(&self, base: BaseRef) -> io::Result<&Path> {
        self.by_ref
            .get(&base)
            .map(PathBuf::as_path)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn intern(&mut self, path: &Path) -> BaseRef {
        if let Some(base) = self.by_path.get(path) {
            return *base;
        }

        self.next = self.next.saturating_add(1);
        let base = BaseRef(self.next);
        self.by_ref.insert(base, path.to_owned());
        self.by_path.insert(path.to_owned(), base);
        base
    }
}

struct Step {
    operation: Operation,
    deps: Vec<Dep>,
    /// Everything in a directory that is removed, along with itself.
    tree: BTreeMap<PathBuf, Arc<ObservedNode>>,
    /// What identifies what this creates while it is staged.
    made: Option<Id>,
    /// What is written, and to which file.
    part: Option<Part>,
}

struct Part {
    file: Arc<Mutex<MemoryFile<BaseRef>>>,
    id: Id,
    start: usize,
    end: usize,
}

/// A versioned snapshot of what has been observed at a base path.
///
/// Existing dependencies retain their snapshot while a later kind of
/// observation can extend the graph entry with copy-on-write.
#[derive(Clone)]
struct ObservedNode {
    metadata: Option<Metadata>,
    metadata_step: Option<usize>,
    names: Option<Arc<BTreeSet<OsString>>>,
    names_step: Option<usize>,
}

impl ObservedNode {
    fn new(metadata: Option<Metadata>, metadata_step: Option<usize>) -> Self {
        Self {
            metadata,
            metadata_step,
            names: None,
            names_step: None,
        }
    }

    fn metadata(&self) -> Option<&Metadata> {
        self.metadata.as_ref()
    }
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

fn parent(path: &Path) -> io::Result<&Path> {
    // Only the root does not have one.
    path.parent().ok_or_else(|| ErrorKind::ResourceBusy.into())
}

impl Thing {
    fn kind(&self) -> Kind {
        self.metadata.kind
    }

    fn is_dir(&self) -> bool {
        self.kind() == Kind::Dir
    }
}

impl Step {
    fn new(operation: Operation, deps: Vec<Dep>) -> Self {
        Self {
            operation,
            deps,
            tree: BTreeMap::new(),
            made: None,
            part: None,
        }
    }

    fn making(self, id: Id) -> Self {
        Self {
            made: Some(id),
            ..self
        }
    }
}

impl State {
    fn new(base: Arc<dyn Filesystem>) -> Self {
        Self {
            base,
            tree: PathTree::default(),
            touched: HashMap::new(),
            log: Vec::new(),
            observed: HashMap::new(),
            base_paths: Arc::new(Mutex::new(BasePaths::default())),
        }
    }

    fn base_ref(&self, path: &Path) -> BaseRef {
        guard(&self.base_paths).intern(path)
    }

    fn base_path(&self, base: BaseRef) -> io::Result<PathBuf> {
        Ok(guard(&self.base_paths).get(base)?.to_owned())
    }

    /// What is at a path without any symbolic links in it, going only by what is
    /// staged. The base does not have to have what this says that it does.
    fn place(&self, path: &Path) -> Node {
        if let Some(dir) = path.parent()
            && let Some(name) = path.file_name()
            && let Some((real, thing)) = self.tree.dir(dir)
            && real == dir
        {
            return match (self.tree.node(path), &thing.node) {
                (Some(node), _) => node.clone(),
                (None, Node::Base(base)) => self.base_path(*base).map_or(Node::Gone, |base| {
                    Node::Base(self.base_ref(&base.join(name)))
                }),
                _ => Node::Gone,
            };
        }

        for at in path.ancestors() {
            let Some(node) = self.tree.node(at) else {
                continue;
            };

            if at == path {
                return node.clone();
            }

            return match (node, path.strip_prefix(at)) {
                (Node::Base(base), Ok(rest)) => self.base_path(*base).map_or(Node::Gone, |base| {
                    Node::Base(self.base_ref(&base.join(rest)))
                }),
                _ => Node::Gone,
            };
        }

        Node::Base(self.base_ref(path))
    }

    /// Look up what is at a path without any symbolic links in it.
    fn look(&self, path: &Path) -> io::Result<Option<Thing>> {
        let node = self.place(path);

        let unchanging = |kind, id, size| Metadata {
            kind,
            size,
            executable: true,
            changed: 0,
            modified: 0,
            id,
        };

        let metadata = match &node {
            Node::Gone => return Ok(None),
            Node::Base(base) => {
                match absent(self.base.symlink_metadata(&self.base_path(*base)?))? {
                    Some(metadata) => metadata,
                    None => return Ok(None),
                }
            }
            Node::Memory(MemoryNode::Dir(id, _)) => unchanging(Kind::Dir, *id, 0),
            Node::Memory(MemoryNode::Symlink(id, target)) => {
                unchanging(Kind::Symlink, *id, target.as_os_str().len() as u64)
            }
            Node::Memory(MemoryNode::File(file)) => guard(file).metadata(),
        };

        Ok(Some(Thing { node, metadata }))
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

    fn target(&self, thing: &Thing) -> io::Result<PathBuf> {
        match &thing.node {
            Node::Memory(MemoryNode::Symlink(_, target)) => Ok(target.clone()),
            Node::Base(base) => self.base.read_link(&self.base_path(*base)?),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Every node inside of a directory.
    fn inside<'a>(&'a self, dir: &'a Path) -> impl Iterator<Item = (&'a PathBuf, &'a Node)> {
        self.tree.inside(dir)
    }

    /// What is in a directory.
    fn children(&self, path: &Path, dir: &Thing) -> io::Result<BTreeMap<OsString, Kind>> {
        let mut out = BTreeMap::new();

        if let Node::Base(base) = &dir.node {
            for entry in self.base.read_dir(&self.base_path(*base)?)? {
                if let Some(name) = entry.path.file_name() {
                    out.insert(name.to_owned(), entry.kind);
                }
            }
        }

        for (child, _) in self.inside(path) {
            let (true, Some(name)) = (child.parent() == Some(path), child.file_name()) else {
                continue;
            };

            match self.look(child)? {
                Some(thing) => out.insert(name.to_owned(), thing.kind()),
                None => out.remove(name),
            };
        }

        Ok(out)
    }

    fn is_empty(&self, path: &Path, dir: &Thing) -> io::Result<bool> {
        Ok(self.children(path, dir)?.is_empty())
    }

    /// Remember that the next step depends on what is at a path, which has to
    /// come before anything there is changed.
    fn dep(&mut self, path: &Path, thing: Option<&Thing>) -> Dep {
        let metadata = thing.map(|thing| thing.metadata);

        let node = match thing {
            Some(thing) => thing.node.clone(),
            None => self.place(path),
        };

        if let Node::Base(base) = node {
            let step = self.log.len();
            let observed = self
                .observed
                .entry(base)
                .or_insert_with(|| Arc::new(ObservedNode::new(metadata, Some(step))));

            if observed.metadata_step.is_none() {
                let observed = Arc::make_mut(observed);
                observed.metadata = metadata;
                observed.metadata_step = Some(step);
            }

            return Dep {
                path: path.to_owned(),
                observed: observed.clone(),
            };
        }

        Dep {
            path: path.to_owned(),
            observed: Arc::new(ObservedNode::new(metadata, None)),
        }
    }

    /// Remember that the next step depends on what is in a directory.
    fn dep_names(&mut self, dir: &Thing) -> io::Result<()> {
        if let Node::Base(base) = &dir.node
            && dir.is_dir()
        {
            let base_path = self.base_path(*base)?;
            let step = self.log.len();
            let observed = self
                .observed
                .entry(*base)
                .or_insert_with(|| Arc::new(ObservedNode::new(None, None)));

            if observed.names_step.is_none() {
                let names = Arc::new(names(&*self.base, &base_path)?);
                let observed = Arc::make_mut(observed);
                observed.names = Some(names);
                observed.names_step = Some(step);
            }
        }

        Ok(())
    }

    /// The same for the directory that a path is in. Also gives what device that
    /// is on.
    fn dep_parent(&mut self, path: &Path) -> io::Result<(Dep, u64)> {
        let parent = parent(path)?;

        let known = self.tree.dir(parent).map(|(_, thing)| thing.clone());

        let Some(thing) = known.map_or_else(|| self.look(parent), |thing| Ok(Some(thing)))? else {
            return error(ErrorKind::NotFound);
        };

        Ok((self.dep(parent, Some(&thing)), thing.metadata.id.device()))
    }

    /// Has to be told about everything that gets or loses a name, before that is
    /// in [`Self::nodes`]. How many a file has also is something about it.
    fn touch(&mut self, thing: &Thing) {
        if matches!(thing.kind(), Kind::Dir | Kind::Symlink) {
            self.tree.clear_dirs();
        }

        match &thing.node {
            Node::Memory(MemoryNode::File(file)) => guard(file).changed = now(),
            Node::Base(..) if thing.kind() == Kind::File => {
                self.touched.insert(thing.metadata.id, now());
            }
            _ => {}
        }
    }

    /// Take every node inside of a directory, with their paths in it.
    fn take(&mut self, dir: &Path) -> Vec<(PathBuf, Node)> {
        self.tree.take(dir)
    }

    /// Make there be nothing at a path.
    fn vacate(&mut self, path: &Path) {
        self.take(path);
        self.tree.remove(path);

        if !matches!(self.place(path), Node::Gone) {
            self.tree.insert(path.to_owned(), Node::Gone);
        }
    }

    fn put(&mut self, path: &Path, node: Node, inside: Vec<(PathBuf, Node)>) {
        self.tree.attach(
            path,
            Detached {
                root: Some(node),
                inside,
            },
        );
    }

    /// Stage something that has been resolved and does not exist. `make` is given
    /// its identifier.
    fn make(
        &mut self,
        path: &Path,
        operation: Operation,
        mut deps: Vec<Dep>,
        make: impl FnOnce(Id) -> Node,
    ) -> io::Result<Node> {
        let (dir, device) = self.dep_parent(path)?;
        deps.push(dir);
        deps.push(self.dep(path, None));

        let id = fresh(device);
        let node = make(id);
        self.log.push(Step::new(operation, deps).making(id));
        self.put(path, node.clone(), Vec::new());
        Ok(node)
    }

    fn create_dir_all(&mut self, path: &Path) -> io::Result<()> {
        if let Ok((_, Some(thing))) = self.resolve(path, true)
            && thing.is_dir()
        {
            return Ok(());
        }

        let path = self.absolute(path)?;
        let mut at = PathBuf::new();

        for part in path.components() {
            at.push(part);
            let (real, thing) = self.resolve(&at, false)?;

            let Some(mut thing) = thing else {
                let operation = Operation::new(OperationKind::CreateDir { path: real.clone() });
                self.make(&real, operation, Vec::new(), |id| {
                    Node::Memory(MemoryNode::Dir(id, BTreeMap::new()))
                })?;
                continue;
            };

            if thing.kind() == Kind::Symlink {
                thing = match self.resolve(&at, true) {
                    Ok((_, Some(thing))) => thing,
                    Err(e) if e.kind() != ErrorKind::NotFound && at != path => return Err(e),
                    _ => return error(ErrorKind::AlreadyExists),
                };
            }

            match thing.is_dir() {
                true => {}
                false if at == path => return error(ErrorKind::AlreadyExists),
                false => return error(ErrorKind::NotADirectory),
            }
        }

        Ok(())
    }

    fn create(
        &mut self,
        path: &Path,
        executable: bool,
        data: MemoryData<BaseRef>,
    ) -> io::Result<(PathBuf, Arc<Mutex<MemoryFile<BaseRef>>>)> {
        let path = self.vacant(path)?;

        let operation = Operation::new(OperationKind::Create {
            path: path.clone(),
            executable,
        });

        let mut made = None;

        self.make(&path, operation, Vec::new(), |id| {
            let file = Arc::new(Mutex::new(MemoryFile::new(id, data, executable, now())));
            made = Some(file.clone());
            Node::Memory(MemoryNode::File(file))
        })?;

        match made {
            Some(file) => Ok((path, file)),
            None => error(ErrorKind::Other),
        }
    }

    fn symlink(&mut self, target: &Path, path: &Path) -> io::Result<()> {
        let path = self.vacant(path)?;
        let target = target.to_owned();

        let operation = Operation::new(OperationKind::Symlink {
            target: target.clone(),
            path: path.clone(),
        });

        self.make(&path, operation, Vec::new(), |id| {
            Node::Memory(MemoryNode::Symlink(id, target))
        })?;
        Ok(())
    }

    fn hard_link(&mut self, original: &Path, path: &Path) -> io::Result<()> {
        let (original, thing) = self.find(original, false)?;

        if thing.is_dir() {
            return error(ErrorKind::PermissionDenied);
        }

        let path = self.vacant(path)?;
        let (from, a) = self.dep_parent(&original)?;
        let (to, b) = self.dep_parent(&path)?;

        if a != b {
            return error(ErrorKind::CrossesDevices);
        }

        let deps = vec![
            from,
            self.dep(&original, Some(&thing)),
            to,
            self.dep(&path, None),
        ];

        let operation = Operation::new(OperationKind::HardLink {
            original: original.clone(),
            path: path.clone(),
        });

        self.log.push(Step::new(operation, deps));
        self.touch(&thing);
        // The original gets a node as well, which is what tells that it was not
        // moved from there.
        self.tree.insert(original, thing.node.clone());
        self.put(&path, thing.node, Vec::new());
        Ok(())
    }

    fn copy(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let to = self.vacant(to)?;
        let (from, thing) = self.find(from, true)?;

        let data = match (&thing.node, thing.kind()) {
            (_, Kind::Dir) => return error(ErrorKind::IsADirectory),
            (Node::Base(base), Kind::File) => MemoryData::Base(*base, thing.metadata.size),
            (Node::Memory(MemoryNode::File(file)), _) => guard(file).data.clone(),
            _ => return error(ErrorKind::InvalidInput),
        };

        let executable = thing.metadata.executable;
        let deps = vec![self.dep_parent(&from)?.0, self.dep(&from, Some(&thing))];

        let operation = Operation::new(OperationKind::Copy {
            from,
            to: to.clone(),
        });

        self.make(&to, operation, deps, |id| {
            Node::Memory(MemoryNode::File(Arc::new(Mutex::new(MemoryFile::new(
                id,
                data,
                executable,
                now(),
            )))))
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

        if thing.is_dir() && to.starts_with(&from) {
            return error(ErrorKind::InvalidInput);
        }

        if let Some(there) = &there {
            match (thing.is_dir(), there.is_dir()) {
                (false, true) => return error(ErrorKind::IsADirectory),
                (true, false) => return error(ErrorKind::NotADirectory),
                (true, true) if !self.is_empty(&to, there)? => {
                    return error(ErrorKind::DirectoryNotEmpty);
                }
                // Both are names of the same file, which then keeps them.
                (false, false) if thing.metadata.id == there.metadata.id => return Ok(()),
                _ => {}
            }
        }

        let (a, x) = self.dep_parent(&from)?;
        let (b, y) = self.dep_parent(&to)?;

        if x != y {
            return error(ErrorKind::CrossesDevices);
        }

        if let Some(there) = &there {
            self.dep_names(there)?;
        }

        let deps = vec![
            a,
            self.dep(&from, Some(&thing)),
            b,
            self.dep(&to, there.as_ref()),
        ];

        let operation = Operation::new(OperationKind::Rename {
            from: from.clone(),
            to: to.clone(),
        });

        self.log.push(Step::new(operation, deps));

        for thing in [Some(&thing), there.as_ref()].into_iter().flatten() {
            self.touch(thing);
        }

        let inside = self.take(&from);
        self.vacate(&from);
        self.put(&to, thing.node, inside);
        Ok(())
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

        let (a_dir, a_device) = self.dep_parent(&a)?;
        let (b_dir, b_device) = self.dep_parent(&b)?;

        if a_device != b_device {
            return error(ErrorKind::CrossesDevices);
        }

        let deps = vec![a_dir, self.dep(&a, Some(&x)), b_dir, self.dep(&b, Some(&y))];
        let operation = Operation::new(OperationKind::Exchange {
            a: a.clone(),
            b: b.clone(),
        });
        self.log.push(Step::new(operation, deps));
        self.touch(&x);
        self.touch(&y);

        let (in_a, in_b) = (self.take(&a), self.take(&b));
        self.put(&a, y.node, in_b);
        self.put(&b, x.node, in_a);
        Ok(())
    }

    /// Remove something that has nothing in it.
    fn remove(&mut self, path: &Path, thing: &Thing, operation: Operation) -> io::Result<()> {
        let deps = vec![self.dep_parent(path)?.0, self.dep(path, Some(thing))];
        self.dep_names(thing)?;
        self.log.push(Step::new(operation, deps));
        self.touch(thing);
        self.vacate(path);
        Ok(())
    }

    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        if thing.is_dir() {
            return error(ErrorKind::IsADirectory);
        }

        self.remove(
            &path,
            &thing,
            Operation::new(OperationKind::RemoveFile { path: path.clone() }),
        )
    }

    fn remove_dir(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        if !thing.is_dir() {
            return error(ErrorKind::NotADirectory);
        }

        if !self.is_empty(&path, &thing)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        self.remove(
            &path,
            &thing,
            Operation::new(OperationKind::RemoveDir { path: path.clone() }),
        )
    }

    fn remove_dir_all(&mut self, path: &Path) -> io::Result<()> {
        let (path, thing) = self.find(path, false)?;

        // A symbolic link is removed rather than what it leads to.
        if !matches!(thing.kind(), Kind::Dir | Kind::Symlink) {
            return error(ErrorKind::NotADirectory);
        }

        let deps = vec![self.dep_parent(&path)?.0];

        // Everything in it has to be known, so that something that is saved there
        // later is not removed along with it.
        let mut things = Vec::new();
        let mut queue = vec![(path.clone(), thing)];

        while let Some((at, thing)) = queue.pop() {
            if thing.is_dir() {
                for name in self.children(&at, &thing)?.into_keys() {
                    let child = at.join(name);

                    if let Some(thing) = self.look(&child)? {
                        queue.push((child, thing));
                    }
                }
            }

            things.push((at, thing));
        }

        let mut step = Step::new(
            Operation::new(OperationKind::RemoveDirAll { path: path.clone() }),
            deps,
        );

        for (at, thing) in &things {
            self.dep_names(thing)?;
            let dep = self.dep(at, Some(thing));
            step.tree.insert(at.clone(), dep.observed);
        }

        self.log.push(step);

        for (_, thing) in &things {
            self.touch(thing);
        }

        self.vacate(&path);
        Ok(())
    }

    /// Something was written to the end of a file.
    fn wrote(
        &mut self,
        path: &Path,
        file: &Arc<Mutex<MemoryFile<BaseRef>>>,
        id: Id,
        start: usize,
        end: usize,
    ) {
        if let Some(Step {
            part: Some(part), ..
        }) = self.log.last_mut()
            && part.id == id
        {
            part.end = end;
            return;
        }

        let mut step = Step::new(
            Operation::new(OperationKind::Write {
                path: path.to_owned(),
            }),
            Vec::new(),
        );

        step.part = Some(Part {
            file: file.clone(),
            id,
            start,
            end,
        });

        self.log.push(step);
    }

    fn contents(&self, thing: &Thing) -> Contents {
        let source = match &thing.node {
            Node::Base(base) => Source::Base(*base),
            Node::Memory(MemoryNode::Symlink(_, target)) => Source::Symlink(target.clone()),
            Node::Memory(MemoryNode::File(file)) => match &guard(file).data {
                MemoryData::Memory(data) => Source::Memory(data.clone()),
                MemoryData::Base(base, _) => Source::Base(*base),
                MemoryData::Elsewhere(read, _) => Source::Elsewhere(read.clone()),
            },
            Node::Memory(MemoryNode::Dir(..)) | Node::Gone => Source::Dir,
        };

        Contents {
            metadata: self.metadata(thing),
            source,
            base: self.base.clone(),
            base_paths: self.base_paths.clone(),
        }
    }

    fn metadata(&self, thing: &Thing) -> Metadata {
        let mut metadata = thing.metadata;

        if let (Node::Base(..), Some(touched)) = (&thing.node, self.touched.get(&metadata.id)) {
            metadata.changed = metadata.changed.max(*touched);
        }

        metadata
    }

    /// Tell which paths have something that was moved there, and which paths of
    /// the base have something that still is somewhere.
    fn moved(&self) -> (HashSet<PathBuf>, HashSet<PathBuf>) {
        let mut moved = HashSet::new();
        let mut kept = HashSet::new();
        let mut elsewhere = Vec::new();

        for (path, node) in self.tree.nodes() {
            let Node::Base(base) = node else {
                continue;
            };
            let Ok(base_path) = self.base_path(*base) else {
                continue;
            };

            // Where it would be if it had not been moved by itself.
            let home = match (path.parent(), path.file_name()) {
                (Some(dir), Some(name)) => match self.place(dir) {
                    Node::Base(dir) => self
                        .base_path(dir)
                        .is_ok_and(|dir| dir.join(name) == base_path),
                    _ => false,
                },
                _ => true,
            };

            if home {
                kept.insert(base_path);
            } else {
                elsewhere.push((path, base_path));
            }
        }

        // What has ended up with the path that it had goes first.
        elsewhere.sort_by_key(|(path, base)| *path != base);

        for (path, base) in elsewhere {
            // If there is a node there it is one of those that are looked at here.
            let there = !self.tree.contains(&base)
                && matches!(self.place(&base), Node::Base(other) if self.base_path(other).is_ok_and(|other| other == base));

            // Only one of the names of a file is the one that was moved.
            if !there && kept.insert(base.clone()) {
                moved.insert(path.clone());
            }
        }

        (moved, kept)
    }

    fn changes(&self) -> io::Result<Vec<Change>> {
        let (moved, kept) = self.moved();
        let mut out = Vec::new();

        // Each path along with the one in the base that has what it replaces.
        let root = PathBuf::from("/");
        let mut queue = vec![(root.clone(), Some(root))];

        while let Some((path, base)) = queue.pop() {
            let after = self.look(&path)?;

            let same = match (&after, &base) {
                (Some(after), Some(base)) => {
                    matches!(&after.node, Node::Base(other) if self.base_path(*other).is_ok_and(|other| other == *base))
                }
                _ => false,
            };

            let mut names = self
                .inside(&path)
                .filter_map(|(inside, _)| {
                    let rest = inside.strip_prefix(&path).ok()?;
                    Some(rest.components().next()?.as_os_str().to_owned())
                })
                .collect::<BTreeSet<_>>();

            // What is in a directory of the base is compared to what is in the same
            // place there, which also goes for one that has been moved.
            let mut inside = match &after {
                Some(Thing {
                    node: Node::Base(base),
                    ..
                }) => Some(self.base_path(*base)?),
                _ => None,
            };

            if !same {
                let base = base.filter(|base| !kept.contains(base));

                let before = match base {
                    Some(base) => absent(self.base.symlink_metadata(&base))?.map(|metadata| {
                        let node = Node::Base(self.base_ref(&base));
                        (base, Thing { node, metadata })
                    }),
                    None => None,
                };

                let Some(after) = &after else {
                    if let Some((base, before)) = before {
                        out.push(Change {
                            path: base,
                            change: ChangeKind::Removed,
                            before: Some(self.contents(&before)),
                            after: None,
                        });
                    }

                    continue;
                };

                let is_new = matches!(after.node, Node::Memory(MemoryNode::Dir(..)));

                match (before, &after.node) {
                    // It is what is in them that matters.
                    (Some((base, before)), _) if is_new && before.is_dir() => {
                        names.extend(self::names(&*self.base, &base)?);
                        inside = Some(base);
                    }
                    (before, node) => {
                        let before = before.map(|(_, before)| self.contents(&before));
                        let contents = self.contents(after);

                        let change = match (node, &before) {
                            (Node::Base(from), _) if moved.contains(&path) => {
                                Some(ChangeKind::Moved(self.base_path(*from)?))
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

            if after.is_some_and(|after| after.is_dir()) {
                queue.extend(names.into_iter().map(|name| {
                    let inside = inside.as_ref().map(|dir| dir.join(&name));
                    (path.join(name), inside)
                }));
            }
        }

        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }
}

impl Resolver for State {
    type Node = Thing;

    fn start(&mut self, path: &Path) -> io::Result<(PathBuf, Thing, Vec<PathStep>)> {
        let absolute = self.absolute(path)?;
        let known = absolute
            .ancestors()
            .skip(1)
            .find_map(|at| Some((at, self.tree.dir(at)?.clone())));

        if let Some((at, (real, thing))) = known {
            let rest = absolute
                .strip_prefix(at)
                .map_err(|_| ErrorKind::InvalidInput)?;
            let (_, steps) = tree::decompose(rest, true)?;

            if !steps.iter().any(|step| matches!(step, PathStep::Parent)) {
                return Ok((real, thing, steps));
            }
        }

        let (root, steps) = tree::decompose(&absolute, false)?;
        let root = root.ok_or(ErrorKind::InvalidInput)?;
        let thing = self.look(&root)?.ok_or(ErrorKind::NotFound)?;
        Ok((root, thing, steps))
    }

    fn child(
        &mut self,
        _parent: &Thing,
        name: &OsString,
        path: &Path,
    ) -> io::Result<Option<(OsString, Thing)>> {
        Ok(self.look(path)?.map(|thing| (name.to_owned(), thing)))
    }

    fn is_dir(&self, node: &Thing) -> bool {
        node.is_dir()
    }

    fn is_symlink(&self, node: &Thing) -> bool {
        node.kind() == Kind::Symlink
    }

    fn target(&mut self, node: &Thing) -> io::Result<Target<Thing>> {
        let target = State::target(self, node)?;
        let (root, steps) = tree::decompose(&target, true)?;

        if root.is_none() {
            return Ok((None, steps));
        }

        let (root, thing, steps) = Resolver::start(self, &target)?;
        Ok((Some((root, thing)), steps))
    }

    fn cache(&mut self, path: &Path, node: &Thing) {
        self.tree
            .insert_dir(path.to_owned(), (path.to_owned(), node.clone()));
    }
}

fn names(fs: &dyn Filesystem, dir: &Path) -> io::Result<BTreeSet<OsString>> {
    let entries = fs.read_dir(dir)?.into_iter();
    let names = entries.filter_map(|entry| Some(entry.path.file_name()?.to_owned()));
    Ok(names.collect())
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
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
            (Source::Base(base), _) => {
                let path = guard(&self.base_paths).get(*base)?.to_owned();
                self.base.open(&path)
            }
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
            Source::Base(base) => {
                let path = guard(&self.base_paths).get(*base)?.to_owned();
                self.base.read_link(&path)
            }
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
                a.id == b.id
                    || (a.size, a.executable) == (b.size, b.executable)
                        && self.has_same_data(other).unwrap_or(false)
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
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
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
    /// staged.create_from(Path::new("/file"), false, 5, read)?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn create_from(
        &self,
        path: &Path,
        executable: bool,
        size: u64,
        read: Elsewhere,
    ) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (path, file) = state.create(path, executable, MemoryData::Elsewhere(read, size))?;
        let id = guard(&file).id;
        state.wrote(&path, &file, id, 0, 0);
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
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, Path::new("/file"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        guard(&self.state).changes()
    }

    /// Everything that applying what is staged would do, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::sync::Arc;
    /// use terrarium::{Filesystem, MemoryFs, StagedFs};
    ///
    /// let staged = StagedFs::new(Arc::new(MemoryFs::new()));
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
    /// let operations = staged.operations();
    /// assert_eq!(operations[0].name(), "create");
    /// assert_eq!(operations[1].name(), "write");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        let state = guard(&self.state);
        state.log.iter().map(|s| s.operation.clone()).collect()
    }

    /// Do everything that has been staged, in the order it was staged.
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
    /// (&staged as &dyn Filesystem).write_new(Path::new("/file"), b"hello", false)?;
    /// staged.apply()?;
    /// assert_eq!((&*base as &dyn Filesystem).read(Path::new("/file"))?, b"hello");
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn apply(&self) -> Result<(), ApplyError> {
        // Held until the end, so that nobody sees half of it.
        let mut state = guard(&self.state);
        let staged = std::mem::replace(&mut *state, State::new(self.base.clone()));
        let mut apply = Apply::new(&*self.base, &staged.log);

        let conflict = apply.conflict(&staged);
        let mut applied = Vec::new();

        for (index, step) in staged.log.into_iter().enumerate() {
            let result = match &conflict {
                Some((at, _)) if *at != index => continue,
                Some((_, path)) => Err(Reason::Changed(path.clone())),
                None => apply.step(&step),
            };

            if let Err(reason) = result {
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

struct Apply<'a> {
    base: &'a dyn Filesystem,
    /// What the things that were created turned out to be, by what identified
    /// them while they were staged, and whether more than that is known.
    made: HashMap<Id, (Metadata, bool)>,
    /// What has been given other names, so that [`Metadata::changed`] no longer
    /// is what it was.
    renamed: HashSet<Id>,
    /// Those that there is more to write to.
    open: HashMap<Id, File>,
    /// How many more times something is written to a file.
    writes: HashMap<Id, usize>,
}

impl<'a> Apply<'a> {
    fn new(base: &'a dyn Filesystem, log: &[Step]) -> Self {
        let mut writes = HashMap::<_, usize>::new();

        for part in log.iter().filter_map(|step| step.part.as_ref()) {
            let count = writes.entry(part.id).or_default();
            *count = count.saturating_add(1);
            guard(&part.file).applied = true;
        }

        Self {
            base,
            made: HashMap::new(),
            renamed: HashSet::new(),
            open: HashMap::new(),
            writes,
        }
    }

    /// Find the first step that depends on something in the base that has been
    /// changed. What can't be looked at is left for the step to fail on.
    fn conflict(&self, staged: &State) -> Option<(usize, PathBuf)> {
        staged
            .observed
            .iter()
            .filter_map(|(base, observed)| {
                let path = staged.base_path(*base).ok()?;
                let metadata_path = path.clone();
                let metadata = observed.metadata_step.into_iter().filter(move |_| {
                    absent(self.base.symlink_metadata(&metadata_path))
                        .is_ok_and(|found| !self.is_same(observed.metadata(), found.as_ref()))
                });
                let names_path = path.clone();
                let names = observed.names_step.into_iter().filter(move |_| {
                    observed.names.as_ref().is_some_and(|had| {
                        absent(names(self.base, &names_path))
                            .is_ok_and(|found| found.as_ref() != Some(had.as_ref()))
                    })
                });

                Some(metadata.chain(names).map(move |step| (step, path.clone())))
            })
            .flatten()
            .min()
    }

    fn is_same(&self, was: Option<&Metadata>, found: Option<&Metadata>) -> bool {
        let (was, found) = match (was, found) {
            (Some(was), Some(found)) => (was, found),
            (None, None) => return true,
            _ => return false,
        };

        let (was, known, strict) = match self.made.get(&was.id) {
            Some((made, known)) => (made, *known, false),
            None => (was, true, !self.renamed.contains(&was.id)),
        };

        // What is in a directory is not a part of it.
        (was.kind, was.id) == (found.kind, found.id)
            && (was.kind != Kind::File
                || !known
                || (was.size, was.executable, was.modified)
                    == (found.size, found.executable, found.modified)
                    && (!strict || was.changed == found.changed))
    }

    fn check(&self, path: &Path, was: Option<&Metadata>) -> Result<(), Reason> {
        let found = absent(self.base.symlink_metadata(path)).map_err(Reason::Failed)?;

        if !self.is_same(was, found.as_ref()) {
            return Err(Reason::Changed(path.to_owned()));
        }

        Ok(())
    }

    /// Make sure that a directory has exactly what it had.
    fn check_tree(
        &self,
        root: &Path,
        tree: &BTreeMap<PathBuf, Arc<ObservedNode>>,
    ) -> Result<(), Reason> {
        let mut queue = vec![root.to_owned()];
        let mut found = HashSet::new();

        while let Some(path) = queue.pop() {
            let was = tree.get(&path);

            let Some(was) = was else {
                return Err(Reason::Changed(path));
            };

            self.check(&path, was.metadata())?;

            if was.metadata().is_some_and(|was| was.kind == Kind::Dir) {
                let names = names(self.base, &path).map_err(Reason::Failed)?;
                queue.extend(names.into_iter().map(|name| path.join(name)));
            }

            found.insert(path);
        }

        match tree.keys().find(|path| !found.contains(*path)) {
            Some(path) => Err(Reason::Changed(path.clone())),
            None => Ok(()),
        }
    }

    fn step(&mut self, step: &Step) -> Result<(), Reason> {
        for dep in &step.deps {
            self.check(&dep.path, dep.observed.metadata())?;
        }

        if let OperationKind::RemoveDirAll { path } = &step.operation.kind {
            self.check_tree(path, &step.tree)?;
        }

        self.perform(step).map_err(Reason::Failed)?;

        let deps = step.deps.iter().filter_map(|dep| dep.observed.metadata());
        let touched = deps.chain(step.tree.values().filter_map(|node| node.metadata()));
        let touched = touched.filter(|metadata| metadata.kind == Kind::File);

        // Copying something does nothing to it.
        if !matches!(step.operation.kind, OperationKind::Copy { .. }) {
            self.renamed.extend(touched.map(|metadata| metadata.id));
        }

        Ok(())
    }

    fn perform(&mut self, step: &Step) -> io::Result<()> {
        let base = self.base;

        let made = match &step.operation.kind {
            OperationKind::CreateDir { path } => {
                base.create_dir_all(path)?;
                path
            }
            OperationKind::Create { path, executable } => {
                let mut file = base.create(path, *executable)?;

                match step.made {
                    Some(id) if self.writes.contains_key(&id) => {
                        self.open.insert(id, file);
                    }
                    _ => file.flush()?,
                }

                path
            }
            OperationKind::Write { path } => return self.write(path, step),
            OperationKind::Symlink { target, path } => {
                base.symlink(target, path)?;
                path
            }
            OperationKind::Copy { from, to } => {
                base.copy(from, to)?;
                to
            }
            OperationKind::HardLink { original, path } => return base.hard_link(original, path),
            OperationKind::Rename { from, to } => return base.rename(from, to),
            OperationKind::Exchange { a, b } => return base.exchange(a, b),
            OperationKind::RemoveFile { path } => return base.remove_file(path),
            OperationKind::RemoveDir { path } => return base.remove_dir(path),
            OperationKind::RemoveDirAll { path } => return base.remove_dir_all(path),
        };

        if let Some(id) = step.made {
            let known = !self.open.contains_key(&id);
            self.made.insert(id, (base.symlink_metadata(made)?, known));
        }

        Ok(())
    }

    fn write(&mut self, path: &Path, step: &Step) -> io::Result<()> {
        let Some(Part {
            file,
            id,
            start,
            end,
        }) = &step.part
        else {
            return Ok(());
        };

        let data = guard(file).data.clone();

        // All of it is written at once if it is from elsewhere.
        let (data, part) = match data {
            MemoryData::Memory(data) => (data, *start..*end),
            MemoryData::Elsewhere(read, _) => {
                let data = read()?;
                let end = data.len();
                (Arc::new(data), 0..end)
            }
            MemoryData::Base(..) => return error(ErrorKind::InvalidInput),
        };

        let (Some(mut out), Some(data)) = (self.open.remove(id), data.get(part)) else {
            return error(ErrorKind::InvalidInput);
        };

        out.write_all(data)?;

        if let Some(left) = self.writes.get_mut(id) {
            *left = left.saturating_sub(1);

            if *left > 0 {
                self.open.insert(*id, out);
                return Ok(());
            }
        }

        out.flush()?;
        drop(out);

        // It can have another name by now, and then this is not it.
        if let (Some((made, known)), Some(found)) = (
            self.made.get_mut(id),
            absent(self.base.symlink_metadata(path))?,
        ) && made.id == found.id
        {
            (*made, *known) = (found, true);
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

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let thing = state.find(path, true)?.1;

        match &thing.node {
            Node::Base(base) => self.base.capabilities(&state.base_path(*base)?),
            // It is new, even if it is a copy of something that has them.
            _ => Ok(Capabilities::NONE),
        }
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, true)?;
        Ok(state.metadata(&thing))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        Ok(state.metadata(&thing))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        state.target(&thing)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(guard(&self.state).find(path, true)?.0)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut state = guard(&self.state);
        let (real, dir) = state.find(path, true)?;

        if !dir.is_dir() {
            return error(ErrorKind::NotADirectory);
        }

        let children = state.children(&real, &dir)?.into_iter();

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
            state.contents(&thing)
        };

        contents.open()
    }

    fn create(&self, path: &Path, executable: bool) -> io::Result<File> {
        let data = MemoryData::Memory(Arc::default());
        let (path, file) = guard(&self.state).create(path, executable, data)?;

        Ok(File::from_writer(Writer {
            state: self.state.clone(),
            file,
            path,
        }))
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
    state: Arc<Mutex<State>>,
    file: Arc<Mutex<MemoryFile<BaseRef>>>,
    /// What it was created as.
    path: PathBuf,
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        // Always in this order.
        let mut state = guard(&self.state);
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

        let start = data.len();
        Arc::make_mut(data).extend_from_slice(buf);
        let end = data.len();

        file.modified = now();
        file.changed = file.modified;
        state.wrote(&self.path, &self.file, file.id, start, end);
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
            OperationKind::Write { path } => write!(f, "writing {}", path.display()),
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
            OperationKind::Exchange { a, b } => {
                write!(f, "exchanging {} and {}", a.display(), b.display())
            }
            OperationKind::RemoveFile { path }
            | OperationKind::RemoveDir { path }
            | OperationKind::RemoveDirAll { path } => {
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
