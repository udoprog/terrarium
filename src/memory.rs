use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
#[cfg(windows)]
use alloc::format;
use alloc::vec::Vec;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::capabilities::Capabilities;

use super::shared::{MAX_FOLLOW, error, guard, now};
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
    roots: HashMap<PathBuf, NodeId>,
    current_root: PathBuf,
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
enum Step {
    Name(OsString),
    Parent,
    Current,
}

#[derive(Clone)]
enum Node {
    Dir(NodeId, BTreeMap<OsString, NodeId>),
    Symlink(NodeId, SymlinkTarget),
    File(Arc<Mutex<MemoryFile>>),
}

#[derive(Clone)]
struct SymlinkTarget {
    root: Option<NodeId>,
    steps: Vec<Step>,
}

struct MemoryFile {
    id: NodeId,
    data: Vec<u8>,
    executable: bool,
    capabilities: Capabilities,
    changed: i64,
    modified: i64,
}

struct Shared {
    file: Arc<Mutex<MemoryFile>>,
    position: u64,
}

impl Shared {
    fn len(&self) -> u64 {
        guard(&self.file).data.len() as u64
    }
}

impl Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file = guard(&self.file);
        let start = usize::try_from(self.position)
            .unwrap_or(usize::MAX)
            .min(file.data.len());
        let count = buf.len().min(file.data.len() - start);
        buf[..count].copy_from_slice(&file.data[start..start + count]);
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

impl MemoryFile {
    fn new(data: Vec<u8>, executable: bool) -> Self {
        let now = now();

        Self {
            id: next_id(),
            data,
            executable,
            capabilities: Capabilities::NONE,
            changed: now,
            modified: now,
        }
    }

    /// Has to come after changing the data.
    fn written(&mut self) {
        self.capabilities = Capabilities::NONE;
        self.modified = now();
        self.changed = self.modified;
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
            Self::File(file) => guard(file).id,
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

    fn root(&self, path: &Path) -> io::Result<NodeId> {
        let path = self.qualify_root(path);

        if self.case_sensitive {
            return self
                .roots
                .get(path.as_ref())
                .copied()
                .ok_or_else(|| ErrorKind::NotFound.into());
        }

        self.roots
            .iter()
            .find(|(root, _)| {
                root.as_os_str()
                    .eq_ignore_ascii_case(path.as_ref().as_os_str())
            })
            .map(|(_, id)| *id)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn ensure_root(&mut self, path: &Path) -> NodeId {
        let path = self.qualify_root(path).into_owned();

        if let Ok(id) = self.root(&path) {
            return id;
        }

        let id = next_id();
        self.nodes.insert(id, Node::Dir(id, BTreeMap::new()));
        self.roots.insert(path, id);
        id
    }

    #[cfg(windows)]
    fn qualify_root<'a>(&self, path: &'a Path) -> Cow<'a, Path> {
        if path == Path::new(std::path::MAIN_SEPARATOR_STR) {
            Cow::Owned(self.current_root.clone())
        } else {
            Cow::Borrowed(path)
        }
    }

    #[cfg(not(windows))]
    #[allow(clippy::unused_self)]
    fn qualify_root<'a>(&self, path: &'a Path) -> Cow<'a, Path> {
        Cow::Borrowed(path)
    }

    fn root_path(&self, id: NodeId) -> io::Result<&Path> {
        self.roots
            .iter()
            .find(|(_, root)| **root == id)
            .map(|(path, _)| path.as_path())
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn symlink_target(&mut self, path: &Path) -> io::Result<SymlinkTarget> {
        let (root, steps) = decompose(path, true)?;
        let root = root.as_deref().map(|path| self.ensure_root(path));
        Ok(SymlinkTarget { root, steps })
    }

    fn symlink_path(&self, target: &SymlinkTarget) -> io::Result<PathBuf> {
        let mut path = match target.root {
            Some(root) => self.root_path(root)?.to_owned(),
            None => PathBuf::new(),
        };

        for step in &target.steps {
            match step {
                Step::Name(name) => path.push(name),
                Step::Parent => path.push(".."),
                Step::Current => path.push("."),
            }
        }

        Ok(path)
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
    fn resolved(&self, path: &Path, follow: bool) -> io::Result<Resolved> {
        let absolute;
        let path = if path.is_relative() {
            absolute = self.current_root.join(path);
            absolute.as_path()
        } else {
            path
        };
        let (root, steps) = decompose(path, false)?;
        let Some(root) = root else {
            return error(ErrorKind::InvalidInput);
        };
        let mut root = self.qualify_root(&root).into_owned();
        let mut root_id = self.root(&root)?;
        let mut current = root_id;
        let mut trail = Vec::<(OsString, NodeId)>::new();
        let mut pending = steps.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(step) = pending.pop() {
            match self.find(current)? {
                Node::Dir(..) => {}
                _ => return error(ErrorKind::NotADirectory),
            }

            let name = match step {
                Step::Parent => {
                    if trail.pop().is_some() {
                        current = trail.last().map_or(root_id, |(_, id)| *id);
                    }

                    continue;
                }
                Step::Current => continue,
                Step::Name(name) => name,
            };

            let entries = self.entries(current)?;
            let (stored, id) = self
                .lookup(entries, &name)
                .ok_or_else(|| io::Error::from(ErrorKind::NotFound))?;

            if matches!(self.find(id)?, Node::Symlink(..)) && (follow || !pending.is_empty()) {
                let target = match self.find(id)? {
                    Node::Symlink(_, target) => target.clone(),
                    _ => return error(ErrorKind::InvalidInput),
                };

                followed += 1;

                if followed > MAX_FOLLOW {
                    return Err(io::Error::other("too many levels of symbolic links"));
                }

                if let Some(target_root) = target.root {
                    self.root_path(target_root)?.clone_into(&mut root);
                    root_id = target_root;
                    current = root_id;
                    trail.clear();
                }

                pending.extend(target.steps.into_iter().rev());
                continue;
            }

            trail.push((stored.clone(), id));
            current = id;
        }

        let mut path = root;
        path.extend(trail.into_iter().map(|(name, _)| name));
        Ok(Resolved { id: current, path })
    }

    /// Resolve where something new is to be created.
    fn vacant(&self, path: &Path) -> io::Result<(NodeId, OsString)> {
        let (parent, name) = self.parent(path)?;
        let entries = self.entries(parent)?;

        if self.lookup(entries, &name).is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((parent, name))
    }

    fn parent(&self, path: &Path) -> io::Result<(NodeId, OsString)> {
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
        let mut queue = self.roots.values().copied().collect::<Vec<_>>();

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
        let current_root = default_root();
        let mut state = Self {
            nodes: HashMap::new(),
            roots: HashMap::new(),
            current_root: current_root.clone(),
            locks: HashMap::new(),
            failing: (0, 0),
            failed: false,
            later: None,
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: !cfg!(windows),
        };
        state.ensure_root(&current_root);
        state
    }
}

#[cfg(windows)]
fn default_root() -> PathBuf {
    PathBuf::from(r"C:\")
}

#[cfg(not(windows))]
fn default_root() -> PathBuf {
    PathBuf::from(std::path::MAIN_SEPARATOR_STR)
}

#[cfg(windows)]
fn windows_drive_root(drive: u8) -> io::Result<PathBuf> {
    if !drive.is_ascii_alphabetic() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a drive is an ASCII letter",
        ));
    }

    Ok(PathBuf::from(format!(
        r"{}:\",
        char::from(drive.to_ascii_uppercase())
    )))
}

fn decompose(path: &Path, relative: bool) -> io::Result<(Option<PathBuf>, Vec<Step>)> {
    let mut root = PathBuf::new();
    let mut rooted = false;
    let mut steps = Vec::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => root.push(prefix.as_os_str()),
            Component::RootDir => {
                root.push(component.as_os_str());
                rooted = true;
            }
            Component::CurDir if relative => steps.push(Step::Current),
            Component::CurDir => {}
            Component::ParentDir => steps.push(Step::Parent),
            Component::Normal(name) => steps.push(Step::Name(name.to_owned())),
        }
    }

    if root.as_os_str().is_empty() && !relative {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "paths in memory have to be absolute",
        ));
    }

    if !rooted && !root.as_os_str().is_empty() && !relative {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "drive-relative paths are not supported",
        ));
    }

    Ok((rooted.then_some(root), steps))
}

fn names_equal(a: &OsString, b: &OsString) -> bool {
    a.eq_ignore_ascii_case(b)
        || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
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

    /// Add a Windows drive letter and make its root available.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(windows)]
    /// # {
    /// use terrarium::MemoryFs;
    ///
    /// let fs = MemoryFs::new();
    /// fs.add_drive(b'D')?;
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(windows)]
    pub fn add_drive(&self, drive: u8) -> io::Result<()> {
        let root = windows_drive_root(drive)?;
        guard(&self.state).ensure_root(&root);
        Ok(())
    }

    /// Select the current Windows drive for root-relative paths such as `\path`.
    ///
    /// The drive must already exist. Add it first with [`MemoryFs::add_drive`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(windows)]
    /// # {
    /// use std::path::Path;
    /// use terrarium::{Filesystem, MemoryFs};
    ///
    /// let fs = MemoryFs::new();
    /// fs.add_drive(b'D')?;
    /// fs.select_drive(b'd')?;
    /// assert_eq!(fs.current_dir()?, Path::new(r"D:\"));
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(windows)]
    pub fn select_drive(&self, drive: u8) -> io::Result<()> {
        let root = windows_drive_root(drive)?;
        let mut state = guard(&self.state);
        state.root(&root)?;
        state.current_root = root;
        Ok(())
    }

    /// Configure whether directory entry names distinguish letter case.
    ///
    /// Matching is case-sensitive by default on non-Windows platforms and
    /// case-insensitive by default on Windows.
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
                    data.clone_into(&mut file.data);
                    file.written();
                }
                Some(..) => return error(ErrorKind::IsADirectory),
                None => return error(ErrorKind::NotFound),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let (parent, name) = state.vacant(path)?;
                let file = MemoryFile::new(data.to_owned(), false);
                let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
                state.entries_mut(parent)?.insert(name, id);
            }
            Err(e) => return Err(e),
        }

        Ok(())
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
    /// fs.put("/program", b"binary")?;
    /// fs.set_executable("/program", true)?;
    /// assert!(fs.metadata(Path::new("/program"))?.executable);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_executable(&self, path: impl AsRef<Path>, executable: bool) -> io::Result<()> {
        let state = guard(&self.state);

        match state.find(state.resolved(path.as_ref(), true)?.id)? {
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

        let state = guard(&self.state);

        match state.find(state.resolved(path.as_ref(), true)?.id)? {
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
        let state = guard(&self.state);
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
        let id = match state.resolved(path, true) {
            Ok(found) => found.id,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let (parent, name) = state.vacant(path)?;
                let id = state.insert(Node::File(Arc::new(Mutex::new(MemoryFile::new(
                    Vec::new(),
                    false,
                )))));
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
            executable: true,
            changed: 0,
            modified: 0,
            id: FileId::new(0, id.0),
        },
        Node::Symlink(id, target) => Metadata {
            kind: Kind::Symlink,
            size: state.symlink_path(target)?.as_os_str().len() as u64,
            executable: true,
            changed: 0,
            modified: 0,
            id: FileId::new(0, id.0),
        },
        Node::File(file) => {
            let file = guard(file);

            Metadata {
                kind: Kind::File,
                size: file.data.len() as u64,
                executable: file.executable,
                changed: file.changed,
                modified: file.modified,
                id: FileId::new(0, file.id.0),
            }
        }
    })
}

impl Filesystem for MemoryFs {
    fn current_dir(&self) -> io::Result<PathBuf> {
        let state = guard(&self.state);
        Ok(state.current_root.clone())
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        let mut state = guard(&self.state);
        let found = state.resolved(path, true)?;

        if !matches!(state.find(found.id)?, Node::Dir(..)) {
            return error(ErrorKind::NotADirectory);
        }

        state.current_root = found.path;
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
        let state = guard(&self.state);

        match state.find(state.resolved(path, false)?.id)? {
            Node::Symlink(_, target) => state.symlink_path(target),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let state = guard(&self.state);
        state.resolved(path, true).map(|found| found.path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let state = guard(&self.state);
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
        let state = guard(&self.state);

        Ok(match state.find(state.resolved(path, true)?.id)? {
            Node::File(file) => guard(file).capabilities,
            _ => Capabilities::NONE,
        })
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let absolute;
        let path = if path.is_relative() {
            absolute = state.current_root.join(path);
            absolute.as_path()
        } else {
            path
        };
        let (root, steps) = decompose(path, false)?;
        let Some(mut at) = root else {
            return error(ErrorKind::InvalidInput);
        };
        state.ensure_root(&at);

        for step in steps {
            match step {
                Step::Parent => {
                    at.pop();
                    continue;
                }
                Step::Current => continue,
                Step::Name(name) => at.push(name),
            }

            match state.resolved(&at, true) {
                Ok(found) if matches!(state.find(found.id)?, Node::Dir(..)) => at = found.path,
                Ok(_) if at == path => return error(ErrorKind::AlreadyExists),
                Ok(_) => return error(ErrorKind::NotADirectory),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let (parent, name) = state.vacant(&at)?;
                    let id = state.insert(Node::Dir(next_id(), BTreeMap::new()));
                    state.entries_mut(parent)?.insert(name, id);
                }
                Err(e) if at == path => match state.resolved(&at, false) {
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

    fn create(&self, path: &Path, executable: bool) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (parent, name) = state.vacant(path)?;

        let file = Arc::new(Mutex::new(MemoryFile::new(Vec::new(), executable)));
        let id = state.insert(Node::File(file.clone()));
        state.entries_mut(parent)?.insert(name, id);

        Ok(File::from_writer(Writer {
            fs: self.clone(),
            file,
        }))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (parent, name) = state.vacant(path)?;
        let target = state.symlink_target(target)?;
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

        let file = match state.find(state.resolved(from, true)?.id)? {
            Node::File(file) => {
                let file = guard(file);
                MemoryFile::new(file.data.clone(), file.executable)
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
    file: Arc<Mutex<MemoryFile>>,
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.fs.change()?;
        let mut file = guard(&self.file);
        file.data.extend_from_slice(buf);
        file.written();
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
