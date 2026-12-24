//! A filesystem in memory which behaves like one on Windows, where paths are
//! 16-bit units that do not have to be valid UTF-16, there are volumes like
//! drives that each have a root, and each drive has a current directory.
//!
//! Paths are made whole before anything looks at them, so going up takes away
//! the name before no matter what that is. Symbolic links are to files or to
//! directories, which is decided when they are made, and they are removed like
//! what they are to.
//!
//! It can be the upper layer of an overlay, where a directory that came from
//! the lower layer looks up what it does not have there, see [`Lower`].

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex, MutexGuard};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use core::iter::FusedIterator;
use core::ops::Bound;

use crate::clock::Clock;
use crate::file::Io;
use crate::metadata::Stat;
use crate::operation::OperationKind;
use crate::shared::{Platform, error, filesystem_loop, guard};
use crate::time::{Time, Times};
use crate::windows::path::{self, Anchor, At, Cursor, Volume};
use crate::windows::{Path, PathBuf};
use crate::{File, FileId, Kind, Lock, windows};
use terrarium_core::backend::AnyPermissions;
use terrarium_core::backend::windows::{Entry, Rules as CoreRules};

use crate::memory::common::{self, Before, Faults, Hold, Holders, LinkTimes, Locked, NodeId};
use crate::memory::file::{self, Access, Copied, Held, MemoryData, SharedFile};
use crate::memory::lower::{Fresh, Lower, NoLower, Rely};

type Name = Box<[u16]>;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

/// The attributes that something is known to have once it is hidden, or is not.
fn with_hidden(attributes: Option<u32>, hidden: bool) -> u32 {
    let attributes = attributes.unwrap_or_default();

    if hidden {
        attributes | FILE_ATTRIBUTE_HIDDEN
    } else {
        attributes & !FILE_ATTRIBUTE_HIDDEN
    }
}

/// How many reparse points Windows goes through.
const MAX_FOLLOW: usize = 63;

/// Clones refer to the same filesystem.
pub(crate) struct Upper<L = NoLower<u16>>
where
    L: Lower<Unit = u16>,
{
    state: Arc<Mutex<State<L>>>,
}

impl<L> Clone for Upper<L>
where
    L: Lower<Unit = u16>,
{
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

/// A directory that is being read. It keeps no listing of its own: every entry
/// is looked up in the filesystem when it is read, after the name that was
/// read last, so what is added or removed in the meantime is seen as it would
/// be by reading the directory again from there.
pub(crate) struct ReadDir<L>
where
    L: Lower<Unit = u16>,
{
    upper: Upper<L>,
    /// The directory, until everything in it has been read.
    dir: Option<NodeId>,
    /// Kept for as long as there is more to read.
    open: Option<Open>,
    /// The name that was read last.
    after: Option<Name>,
}

impl<L> Iterator for ReadDir<L>
where
    L: Lower<Unit = u16>,
{
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        let dir = self.dir?;
        let next = guard(&self.upper.state).next_child(dir, self.after.as_deref());

        let Some((name, entry)) = next else {
            self.dir = None;
            self.open = None;
            return None;
        };

        self.after = Some(name);
        Some(Ok(entry))
    }
}

impl<L> FusedIterator for ReadDir<L> where L: Lower<Unit = u16> {}

impl Default for Upper {
    /// Only drive C is there to begin with.
    fn default() -> Self {
        let memory = Self::on(NoLower::default());
        memory.add_volume(Volume::Drive(b'C'));
        guard(&memory.state).opened = Some(Vec::new());
        memory
    }
}

/// Where something is, from the root of a volume.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Location {
    pub(crate) volume: Volume,
    pub(crate) names: Vec<Name>,
}

impl Location {
    pub(crate) fn root(volume: Volume) -> Self {
        Self {
            volume,
            names: Vec::new(),
        }
    }

    pub(crate) fn write(&self) -> PathBuf {
        self.volume.path(&self.names)
    }

    /// Where the steps that are left of a path lead from here, without looking
    /// at what is there.
    fn walk(mut self, path: &Path, mut cursor: Cursor) -> Self {
        while let Some(step) = cursor.next(path) {
            match step {
                At::Name(start, end) => {
                    let name = path.as_wide().get(start..end).unwrap_or_default();
                    self.names.push(name.into());
                }
                At::Parent => drop(self.names.pop()),
            }
        }

        self
    }
}

/// Kept by whatever has something open, by the name that it was opened by. The
/// root of a volume has no name.
type Open = Option<Arc<()>>;

struct State<L>
where
    L: Lower<Unit = u16>,
{
    /// Every live node, including roots and nodes no longer reachable through
    /// a directory entry until they are pruned.
    nodes: HashMap<NodeId, Node<L::Origin>>,
    /// The directory that is the root of each volume.
    roots: BTreeMap<Volume, NodeId>,
    /// The current directory, which is on the volume that paths that start
    /// from a root are on. It is shared with walks that start from it.
    current: Arc<Location>,
    /// The current directory of each other volume that has had one, unless
    /// the lower layer is what has them.
    elsewhere: BTreeMap<Volume, Arc<Location>>,
    locks: HashMap<NodeId, Arc<Locked>>,
    /// The names in directories that things have been opened by. Each is open
    /// for as long as something else than this keeps it, see [`Open`].
    names: HashMap<NodeId, HashMap<Name, Arc<()>>>,
    /// How many names lead to each node, other than the roots.
    named: HashMap<NodeId, usize>,
    /// What has lost its last name since it was last pruned, which can have
    /// another one by now.
    unnamed: Vec<NodeId>,
    /// The names in directories that nothing is at any longer since it was last
    /// pruned, unless something is by now.
    lost: Vec<(NodeId, Name)>,
    /// What each of the names of a file that has more than one in the lower
    /// layer is here, by what the file is known as there. It is in memory either
    /// by all of them or by none.
    shared: HashMap<FileId, HashSet<NodeId>>,
    /// What is open, which stays for as long as it is, even without a name.
    held: Held<L::Origin>,
    faults: Faults<Upper<L>, PathBuf>,
    /// Every file that has been opened to read it, if that is kept, which it
    /// only is where it can be taken again.
    opened: Option<Vec<Location>>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made.
    basic: bool,
    /// How many other filesystems than the first volume have been added, which
    /// are each on a device of their own from 1 up. What is below is only ever
    /// on its own, whichever volume it is on.
    devices: u64,
    /// Whether names that differ only by case are different ones.
    case_sensitive: bool,
    rules: Rules,
    /// Where the time comes from, unless the lower layer has a clock.
    clock: Clock,
    lower: L,
}

/// What can be done the way Windows does it, which is all done otherwise to
/// begin with but for what is open, see [`Rules::ntfs`].
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one thing done like Windows"
)]
pub struct Rules {
    /// Whether what a path that ends with a separator leads to has to be a
    /// directory.
    pub(crate) trailing: bool,
    /// Whether errors are those that Windows gives where another would do as
    /// well.
    pub(crate) errors: bool,
    /// Whether `NUL` is the null device.
    pub(crate) nul: bool,
    /// Whether a link that is the last name of a path is followed only to
    /// what it was made to lead to, a directory or not.
    pub(crate) typed: bool,
    /// Whether what is open is not replaced, and what it is in not moved.
    pub(crate) open: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            trailing: false,
            errors: false,
            nul: false,
            typed: false,
            open: true,
        }
    }
}

impl Rules {
    /// Everything done like NTFS, as Win32 sees it.
    pub(crate) const fn ntfs() -> Self {
        Self {
            trailing: true,
            errors: true,
            nul: true,
            typed: true,
            open: true,
        }
    }
}

impl From<Rules> for CoreRules {
    fn from(rules: Rules) -> Self {
        Self::new()
            .with_trailing(rules.trailing)
            .with_errors(rules.errors)
            .with_nul(rules.nul)
            .with_typed(rules.typed)
            .with_open(rules.open)
    }
}

#[cfg(feature = "staged")]
impl From<CoreRules> for Rules {
    fn from(rules: CoreRules) -> Self {
        Self {
            trailing: rules.trailing(),
            errors: rules.errors(),
            nul: rules.nul(),
            typed: rules.typed(),
            open: rules.open(),
        }
    }
}

/// What Windows says when a link is read where there is none, which std has
/// no kind of its own for.
const ERROR_NOT_A_REPARSE_POINT: i32 = 4390;

/// What Windows says when what something else has locked is read or written,
/// which std has no kind of its own for either.
const ERROR_LOCK_VIOLATION: i32 = 33;

/// Something that has a name, where `O` is what something in the lower layer
/// is.
pub(crate) enum Node<O> {
    Dir(Dir<O>),
    Symlink(NodeId, Link),
    /// A file, with what it is in the lower layer if it has other names there.
    /// It is then still that file, where each of the names is a node which has
    /// the same file in memory, see [`State::share`].
    File(SharedFile<O>, Option<O>),
    /// A file or symbolic link in the lower layer, which is whatever it is
    /// there.
    Below(NodeId, O, Kind),
}

pub(crate) struct Dir<O> {
    pub(crate) id: NodeId,
    /// The directory that it is in, which is the only one since directories
    /// have one name, and itself for the root of a volume.
    parent: NodeId,
    /// The device that the filesystem that it is in is on, which is another
    /// one than what it is in is on if it is the root of a filesystem in a
    /// directory.
    device: u64,
    /// The directory in the lower layer that what is not here is looked up in.
    pub(crate) origin: Option<O>,
    pub(crate) entries: BTreeMap<Name, Slot>,
    /// When something was last given or lost a name in it, unless it is in
    /// the lower layer and nothing has been since, when it is the time there.
    pub(crate) time: Option<Time>,
    /// When it was set to have been last modified, unless something has been
    /// given or lost a name in it since.
    pub(crate) stamp: Option<Time>,
    /// When it was made, unless it is in the lower layer.
    pub(crate) created: Option<Time>,
    /// When it was set to have been created.
    pub(crate) birth: Option<Time>,
    /// Whether it can only be read, unless it is in the lower layer. That
    /// keeps nothing from being done in it.
    pub(crate) only_read: bool,
    /// The attributes that it is known to have, unless it is in the lower layer,
    /// see [`Stat::attributes`].
    attributes: Option<u32>,
    /// When something other than its times and what is in it was last changed.
    changed: Option<Time>,
}

/// What a name in a directory is.
#[derive(Clone, Copy)]
pub(crate) enum Slot {
    At(NodeId),
    /// There is nothing by that name, whatever the lower layer has.
    Gone,
}

pub(crate) struct Link {
    /// What it leads to, which is what it reads as.
    pub(crate) target: Arc<Path>,
    /// The device that it is on.
    device: u64,
    /// Whether it is a link to a directory.
    pub(crate) dir: bool,
    /// Whether the link itself can only be read.
    pub(crate) only_read: bool,
    /// The attributes that the link itself is known to have, see
    /// [`Stat::attributes`].
    attributes: Option<u32>,
    /// When it was made, and when it was last changed.
    pub(crate) times: LinkTimes,
}

impl<O> Node<O>
where
    O: Copy,
{
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(dir) => dir.id,
            Self::Symlink(id, _) | Self::Below(id, ..) => *id,
            Self::File(file, _) => file::file_id(file),
        }
    }

    /// What it is in the lower layer, unless what is in it is in memory.
    pub(crate) fn origin(&self) -> Option<O> {
        match self {
            Self::Dir(dir) => dir.origin,
            Self::Below(_, origin, _) => Some(*origin),
            _ => None,
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Dir(..) => Kind::Dir,
            Self::Symlink(..) => Kind::Symlink,
            Self::File(..) => Kind::File,
            Self::Below(_, _, kind) => *kind,
        }
    }
}

/// A directory that is made in `parent`, which is on `device`.
fn made_dir<O>(id: NodeId, parent: NodeId, device: u64, now: Time) -> Node<O> {
    let mut node = dir(id, parent, None, Some(now));

    if let Node::Dir(created) = &mut node {
        created.device = device;
    }

    node
}

/// A directory, which has a time unless it is in the lower layer.
fn dir<O>(id: NodeId, parent: NodeId, origin: Option<O>, time: Option<Time>) -> Node<O> {
    Node::Dir(Dir {
        id,
        parent,
        device: 0,
        time,
        stamp: None,
        created: time,
        birth: None,
        only_read: false,
        attributes: None,
        changed: None,
        origin,
        entries: BTreeMap::new(),
    })
}

/// What is left of the steps of a walk: where the symbolic links that have
/// been followed lead, the last one first, then the names of a current
/// directory, and then the path. Nothing is allocated unless a link is
/// followed, and what it leads to is shared rather than copied.
struct Walking<'p> {
    links: Vec<Source<'p>>,
    base: [Option<Source<'p>>; 2],
    /// Whether the last name of the path has to be a directory, or a link to
    /// one, since the path ends with a separator.
    trailing: bool,
    /// What a link that is the last name fails with where it leads to a
    /// directory but was made to lead to something else.
    typed: ErrorKind,
}

/// Where a walk reads steps from.
#[derive(Clone)]
enum Source<'p> {
    /// What is left of a path, or of where a link leads. Going up from where
    /// it starts is done if the flag is set, and has been done already, or is
    /// not done at all, otherwise.
    Path(Units<'p>, Cursor, bool),
    /// The names of a current directory, from the first up to the second.
    Names(Arc<Location>, usize, usize),
}

#[derive(Clone)]
enum Units<'p> {
    Borrowed(&'p Path),
    Shared(Arc<Path>),
}

/// Where the name of a step is.
pub(crate) enum Here<'p> {
    Borrowed(&'p [u16]),
    Shared(Arc<Path>, usize, usize),
    Names(Arc<Location>, usize),
}

impl Here<'_> {
    fn name(&self) -> &[u16] {
        match self {
            Self::Borrowed(name) => name,
            Self::Shared(path, start, end) => path.as_wide().get(*start..*end).unwrap_or_default(),
            Self::Names(location, n) => location.names.get(*n).map_or(&[], |name| name),
        }
    }
}

enum Next<'p> {
    Name(Here<'p>),
    Parent,
}

/// Where a walk ends up.
enum Walked<'p> {
    /// What the path leads to.
    At(NodeId),
    /// Only the last name is not there, which is this one in this directory,
    /// and whether the path or a link on the way says that it is a directory.
    Missing(NodeId, Here<'p>, bool),
    /// The directory that the last name is in, and that name.
    Parent(NodeId, Here<'p>),
}

/// Where a walk to make a file ends up.
enum Creating<'p> {
    /// What the path leads to.
    At(NodeId),
    /// Nothing is there, and the file is made by this name in this directory.
    Missing(NodeId, Here<'p>),
}

impl<'p> Source<'p> {
    fn next(&mut self) -> Option<Next<'p>> {
        match self {
            Self::Path(units, cursor, up) => loop {
                let step = match units {
                    Units::Borrowed(path) => {
                        let path: &'p Path = path;

                        match cursor.next(path)? {
                            At::Name(start, end) => {
                                Next::Name(Here::Borrowed(path.as_wide().get(start..end)?))
                            }
                            At::Parent => Next::Parent,
                        }
                    }
                    Units::Shared(path) => match cursor.next(path)? {
                        At::Name(start, end) => Next::Name(Here::Shared(path.clone(), start, end)),
                        At::Parent => Next::Parent,
                    },
                };

                if *up || !matches!(step, Next::Parent) {
                    return Some(step);
                }
            },
            Self::Names(location, at, end) => {
                if *at >= *end {
                    return None;
                }

                let n = *at;
                *at = n.saturating_add(1);
                Some(Next::Name(Here::Names(location.clone(), n)))
            }
        }
    }
}

impl<'p> Walking<'p> {
    fn empty() -> Self {
        Self {
            links: Vec::new(),
            base: [None, None],
            trailing: false,
            typed: ErrorKind::PermissionDenied,
        }
    }

    fn sources(&self) -> impl Iterator<Item = &Source<'p>> {
        self.links.iter().rev().chain(self.base.iter().flatten())
    }

    fn next(&mut self) -> Option<Next<'p>> {
        while let Some(top) = self.links.last_mut() {
            if let Some(next) = top.next() {
                return Some(next);
            }

            self.links.pop();
        }

        for slot in &mut self.base {
            if let Some(source) = slot {
                if let Some(next) = source.next() {
                    return Some(next);
                }

                *slot = None;
            }
        }

        None
    }

    /// How many names are left, up to `most`.
    fn names(&self, most: usize) -> usize {
        let mut count = 0usize;

        for source in self.sources() {
            let mut source = source.clone();

            while count < most {
                match source.next() {
                    Some(Next::Name(..)) => count = count.saturating_add(1),
                    Some(Next::Parent) => {}
                    None => break,
                }
            }
        }

        count
    }
}

/// What a walk writes down of where it is without links, if anything.
trait Trail {
    /// Whether it writes anything down.
    fn wants(&self) -> bool;
    fn restart<S: AsRef<[u16]>>(&mut self, volume: &Volume<S>);
    fn push(&mut self, name: &[u16]);
    fn pop(&mut self);
}

impl Trail for () {
    fn wants(&self) -> bool {
        false
    }

    fn restart<S: AsRef<[u16]>>(&mut self, _: &Volume<S>) {}
    fn push(&mut self, _: &[u16]) {}
    fn pop(&mut self) {}
}

impl Trail for Location {
    fn wants(&self) -> bool {
        true
    }

    fn restart<S: AsRef<[u16]>>(&mut self, volume: &Volume<S>) {
        self.volume = volume.owned();
        self.names.clear();
    }

    fn push(&mut self, name: &[u16]) {
        self.names.push(name.into());
    }

    fn pop(&mut self) {
        self.names.pop();
    }
}

impl<L> State<L>
where
    L: Lower<Unit = u16>,
{
    fn new(lower: L) -> Self {
        Self {
            nodes: HashMap::new(),
            roots: BTreeMap::new(),
            current: Arc::new(Location::root(Volume::Drive(b'C'))),
            elsewhere: BTreeMap::new(),
            locks: HashMap::new(),
            names: HashMap::new(),
            named: HashMap::new(),
            unnamed: Vec::new(),
            lost: Vec::new(),
            shared: HashMap::new(),
            held: Held::new(),
            faults: Faults::default(),
            opened: None,
            looked: 0,
            basic: false,
            devices: 0,
            case_sensitive: false,
            rules: Rules::default(),
            clock: Clock::system(),
            lower,
        }
    }

    /// The time that a change gets.
    fn now(&self) -> Time {
        self.lower
            .now()
            .unwrap_or_else(|| self.clock.now_on_windows().to_unix())
    }

    /// Set the times of something that is there.
    fn set_times(&mut self, id: NodeId, times: Times) -> io::Result<()> {
        // Which Windows keeps in steps of 100 nanoseconds.
        let times = times.for_windows()?;

        if times.is_empty() {
            return self.find(id).map(drop);
        }

        // What it was modified, which a directory keeps if only when it was
        // created is set, since it has one time for both.
        let modified = self.metadata(id)?.modified;
        let now = self.now();

        match self.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => file::set_times(file, times, now),
            Some(Node::Symlink(_, link)) => link.times.set(times, now),
            Some(Node::Dir(dir)) => {
                dir.time = Some(now);
                dir.stamp = Some(times.modified.unwrap_or(modified));
                dir.birth = times.created.or(dir.birth);

                if let Some(origin) = dir.origin {
                    self.lower.rely(Rely::Node(origin))?;
                }
            }
            Some(Node::Below(_, origin, _)) => {
                let origin = *origin;
                self.lower.set_times(origin, times)?;
            }
            _ => return error(ErrorKind::NotFound),
        }

        Ok(())
    }

    /// Set whether something that is there can only be read.
    fn set_only_read(&mut self, id: NodeId, only_read: bool) -> io::Result<()> {
        let now = self.now();

        let below = match self.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => {
                let mut file = guard(file);
                file.only_read = only_read;
                file.changed = now;
                None
            }
            Some(Node::Symlink(_, link)) => {
                link.only_read = only_read;
                link.times.changed = now;
                None
            }
            Some(Node::Dir(dir)) => {
                dir.changed = Some(now);

                if dir.origin.is_none() {
                    dir.only_read = only_read;
                }

                dir.origin
            }
            Some(Node::Below(_, origin, _)) => Some(*origin),
            None => return error(ErrorKind::NotFound),
        };

        match below {
            Some(origin) => self.lower.set_only_read(origin, only_read),
            None => Ok(()),
        }
    }

    /// Set whether something that is there is hidden, which what is in the lower
    /// layer can't be.
    fn set_hidden(&mut self, id: NodeId, hidden: bool) -> io::Result<()> {
        let now = self.now();

        match self.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => {
                let mut file = guard(file);
                file.attributes = Some(with_hidden(file.attributes, hidden));
                file.changed = now;
            }
            Some(Node::Symlink(_, link)) => {
                link.attributes = Some(with_hidden(link.attributes, hidden));
                link.times.changed = now;
            }
            Some(Node::Dir(dir)) if dir.origin.is_none() => {
                dir.attributes = Some(with_hidden(dir.attributes, hidden));
                dir.changed = Some(now);
            }
            Some(Node::Dir(..) | Node::Below(..)) => return error(ErrorKind::Unsupported),
            None => return error(ErrorKind::NotFound),
        }

        Ok(())
    }

    /// Fails if something can't be written to or replaced, or if a directory
    /// can't be removed, since it can only be read.
    fn not_only_read(&self, id: NodeId) -> io::Result<()> {
        if self.lower.denies_only_read() && self.metadata(id)?.only_read {
            return error(ErrorKind::PermissionDenied);
        }

        Ok(())
    }

    fn find(&self, id: NodeId) -> io::Result<&Node<L::Origin>> {
        self.nodes
            .get(&id)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn is_dir(&self, id: NodeId) -> bool {
        matches!(self.nodes.get(&id), Some(Node::Dir(..)))
    }

    /// Whether this is something that is removed like a directory, which a
    /// link to one also is.
    fn is_dir_like(&self, id: NodeId) -> bool {
        match self.nodes.get(&id) {
            Some(Node::Dir(..)) => true,
            Some(Node::Symlink(_, link)) => link.dir,
            Some(Node::Below(_, origin, Kind::Symlink)) => self.lower.leads_to_dir(*origin),
            _ => false,
        }
    }

    fn dir(&self, id: NodeId) -> io::Result<&Dir<L::Origin>> {
        match self.find(id)? {
            Node::Dir(dir) => Ok(dir),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn dir_mut(&mut self, id: NodeId) -> io::Result<&mut Dir<L::Origin>> {
        match self.nodes.get_mut(&id) {
            Some(Node::Dir(dir)) => Ok(dir),
            Some(..) => error(ErrorKind::NotADirectory),
            None => error(ErrorKind::NotFound),
        }
    }

    /// What something that is made here on a device is known as.
    fn known(&self, id: NodeId, device: u64) -> FileId {
        match device {
            0 => self.lower.made(id),
            device => FileId::new(device, id.number),
        }
    }

    /// Fails unless two directories are in the same filesystem.
    fn same_filesystem(&self, a: NodeId, b: NodeId) -> io::Result<()> {
        if self.dir(a)?.device != self.dir(b)?.device {
            return error(ErrorKind::CrossesDevices);
        }

        Ok(())
    }

    /// Whether something is the root of a filesystem that has been added in a
    /// directory, which it is busy being.
    fn is_added(&self, id: NodeId) -> bool {
        self.dir(id).is_ok_and(|dir| {
            let parent = self.dir(dir.parent);
            parent.is_ok_and(|parent| parent.device != dir.device)
        })
    }

    fn origin(&self, id: NodeId) -> Option<L::Origin> {
        self.nodes.get(&id)?.origin()
    }

    /// Add a node, which has no name until it is given one.
    fn insert(&mut self, node: Node<L::Origin>) -> NodeId {
        let id = node.id();
        self.nodes.insert(id, node);
        id
    }

    /// Add a node for something that was found in the lower layer, in `parent`.
    fn below(&mut self, parent: NodeId, origin: L::Origin, kind: Kind) -> NodeId {
        let id = common::next_id();

        self.insert(match kind {
            Kind::Dir => dir(id, parent, Some(origin), None),
            kind => Node::Below(id, origin, kind),
        })
    }

    /// Give something a name in a directory, which replaces what the
    /// directory has by a name that differs only by case, so that it is
    /// written like this from now on.
    fn name(&mut self, dir: NodeId, name: Name, id: NodeId) -> io::Result<()> {
        let result = self.try_name(dir, name, id);

        // Something new that did not get its name has none.
        if result.is_err() && !self.named.contains_key(&id) {
            self.unnamed.push(id);
        }

        result
    }

    fn try_name(&mut self, dir: NodeId, name: Name, id: NodeId) -> io::Result<()> {
        let found = self.dir(dir)?;
        let had = self
            .entry_of(found, &name)
            .map(|(had, slot)| (had.clone(), slot));

        if let Some(origin) = found.origin {
            self.lower.rely(Rely::Inside(origin))?;

            // It has been looked for, so if it is not here it is not there.
            if had.is_none() {
                self.lower.rely(Rely::Vacant(origin, name.clone()))?;
            }
        }

        // What something else has open by this name is not what it is now.
        match &had {
            Some((_, Slot::At(had))) if *had == id => {}
            Some((had, _)) => _ = self.closed(dir, had),
            None => _ = self.closed(dir, &name),
        }

        let mut replaced = None;

        if let Some((had, slot)) = had {
            self.take(dir, &had)?;

            if let Slot::At(id) = slot {
                replaced = Some(id);
            }
        }

        self.put(dir, name, Slot::At(id))?;
        self.linked(id, 1);

        if let Some(replaced) = replaced {
            self.linked(replaced, -1);
        }

        self.touched(dir)?;

        if let Some(Node::Dir(named)) = self.nodes.get_mut(&id) {
            named.parent = dir;
        }

        Ok(())
    }

    /// Take away a name in a directory, which can be written with another case
    /// than it has there.
    fn unname(&mut self, dir: NodeId, name: &[u16]) -> io::Result<()> {
        let found = self.dir(dir)?;
        let origin = found.origin;
        let had = self.entry_of(found, name).map(|(_, slot)| slot);

        match origin {
            Some(origin) => {
                self.lower.rely(Rely::Inside(origin))?;
                let name = self.stored(dir, name)?;
                self.put(dir, name, Slot::Gone)?;
            }
            None => self.forget(dir, name)?,
        }

        if let Some(Slot::At(id)) = had {
            self.linked(id, -1);
        }

        self.touched(dir)
    }

    /// Count how many more names a file has, or fewer. What is in the lower
    /// layer has to be relied on by then.
    fn linked(&mut self, id: NodeId, more: i64) {
        let origin = match self.nodes.get(&id) {
            Some(Node::File(file, origin)) => {
                file::linked(file, more);
                *origin
            }
            Some(Node::Below(_, origin, Kind::File)) => Some(*origin),
            _ => None,
        };

        if let Some(origin) = origin {
            self.lower.linked(origin, more);
        }
    }

    /// Has to come after something has been given or lost a name in a
    /// directory.
    fn touched(&mut self, dir: NodeId) -> io::Result<()> {
        let now = self.now();
        let dir = self.dir_mut(dir)?;
        dir.time = Some(now);
        dir.stamp = None;
        Ok(())
    }

    /// Take away what a directory has by a name, which can be written with
    /// another case than it has there.
    fn forget(&mut self, dir: NodeId, name: &[u16]) -> io::Result<()> {
        let name = self.stored(dir, name)?;
        self.take(dir, &name)
    }

    /// Set what a directory has by a name, which has to be written like it is
    /// there if it is.
    fn put(&mut self, dir: NodeId, name: Name, slot: Slot) -> io::Result<()> {
        if let Slot::Gone = slot {
            self.lost.push((dir, name.clone()));
        }

        let had = self.dir_mut(dir)?.entries.insert(name, slot);

        if let Slot::At(id) = slot {
            let named = self.named.entry(id).or_default();
            *named = named.saturating_add(1);
        }

        if let Some(Slot::At(id)) = had {
            self.unnamed(id);
        }

        Ok(())
    }

    /// Take away what a directory has by a name, written like it is there.
    fn take(&mut self, dir: NodeId, name: &[u16]) -> io::Result<()> {
        let had = self.dir_mut(dir)?.entries.remove(name);

        if let Some(Slot::At(id)) = had {
            self.unnamed(id);
            self.lost.push((dir, name.into()));
        }

        Ok(())
    }

    /// Has to come after something has lost a name.
    fn unnamed(&mut self, id: NodeId) {
        if let Some(named) = self.named.get_mut(&id) {
            *named = named.saturating_sub(1);

            if *named == 0 {
                self.named.remove(&id);
                self.unnamed.push(id);
            }
        }
    }

    /// What something is called in a directory, which can differ by case from
    /// `name`, as it is there.
    fn entry_of<'a>(&'a self, dir: &'a Dir<L::Origin>, name: &[u16]) -> Option<(&'a Name, Slot)> {
        let entry = if self.case_sensitive {
            dir.entries.get_key_value(name)
        } else {
            dir.entries
                .iter()
                .find(|(entry, _)| path::same_name(entry, name))
        };

        entry.map(|(name, slot)| (name, *slot))
    }

    /// What something is called in a directory, or `name` if it is not there.
    fn stored(&self, dir: NodeId, name: &[u16]) -> io::Result<Name> {
        Ok(match self.entry_of(self.dir(dir)?, name) {
            Some((stored, _)) => stored.clone(),
            None => name.into(),
        })
    }

    /// The directory that a directory is in.
    fn up(&self, id: NodeId) -> io::Result<NodeId> {
        Ok(self.dir(id)?.parent)
    }

    /// Whether `id` is `dir` or in it, however far down.
    fn within(&self, mut id: NodeId, dir: NodeId) -> io::Result<bool> {
        for _ in 0..=self.nodes.len() {
            if id == dir {
                return Ok(true);
            }

            let parent = self.up(id)?;

            if parent == id {
                return Ok(false);
            }

            id = parent;
        }

        Ok(false)
    }

    fn is_link(&self, id: NodeId) -> bool {
        matches!(
            self.nodes.get(&id),
            Some(Node::Symlink(..) | Node::Below(_, _, Kind::Symlink))
        )
    }

    /// What is called `name` in a directory, which can differ by case. `last`
    /// is whether it is what is asked for rather than something on the way
    /// there, which is looked at again in the lower layer unless something
    /// relies on it.
    fn lookup(&mut self, dir: NodeId, name: &[u16], last: bool) -> io::Result<Option<NodeId>> {
        path::check_name(name)?;
        let found = self.dir(dir)?;
        let inside = found.origin;

        match self.entry_of(found, name).map(|(_, slot)| slot) {
            Some(Slot::Gone) => Ok(None),
            Some(Slot::At(id)) => {
                let Some(origin) = self.origin(id).filter(|_| last) else {
                    return Ok(Some(id));
                };

                match self.lower.refresh(origin)? {
                    Fresh::Same => {
                        self.join(id)?;
                        Ok(Some(id))
                    }
                    Fresh::Gone => {
                        self.forget(dir, name)?;
                        Ok(None)
                    }
                    Fresh::Other(origin, kind) => {
                        let id = self.below(dir, origin, kind);
                        let name = self.stored(dir, name)?;
                        self.put(dir, name, Slot::At(id))?;
                        self.join(id)?;
                        Ok(Some(id))
                    }
                }
            }
            None => {
                let Some(inside) = inside else {
                    return Ok(None);
                };

                let Some((origin, kind)) = self.lower.lookup(inside, name)? else {
                    return Ok(None);
                };

                // Which is what it is called below, whatever case it was
                // looked up by.
                let name = self.lower.name(origin).unwrap_or(name).into();
                let id = self.below(dir, origin, kind);
                self.put(dir, name, Slot::At(id))?;
                self.join(id)?;
                Ok(Some(id))
            }
        }
    }

    /// Has to come after something was looked up in the lower layer. If it is a
    /// file that has other names there, it is what those are here.
    fn join(&mut self, id: NodeId) -> io::Result<()> {
        let Some(Node::Below(_, origin, Kind::File)) = self.nodes.get(&id) else {
            return Ok(());
        };

        let origin = *origin;

        let Some(shared) = self.lower.shared(origin) else {
            return Ok(());
        };

        let names = self.shared.entry(shared).or_default();

        let file = match names.iter().find_map(|name| self.nodes.get(name)) {
            Some(Node::File(file, _)) => Some(file.clone()),
            _ => None,
        };

        names.insert(id);

        match file {
            Some(file) => self.become_shared(id, origin, file),
            None => Ok(()),
        }
    }

    /// Have one of the names of a file in the lower layer be `file`, which is
    /// what is in that one by now.
    fn become_shared(
        &mut self,
        id: NodeId,
        origin: L::Origin,
        file: SharedFile<L::Origin>,
    ) -> io::Result<()> {
        self.lower.rely(Rely::Node(origin))?;
        self.copied(id, file, Some(origin));
        Ok(())
    }

    /// Have something in the lower layer be a file in memory from here on, also
    /// for what has it open.
    fn copied(&mut self, id: NodeId, file: SharedFile<L::Origin>, origin: Option<L::Origin>) {
        self.held.copied(id, &file);
        self.nodes.insert(id, Node::File(file, origin));
    }

    /// Put a file that has more than one name in the lower layer, where it is
    /// known as `shared`, in memory by every name of it that is known here.
    /// It is still the same file, with as many names as it had.
    fn share(
        &mut self,
        id: NodeId,
        origin: L::Origin,
        shared: FileId,
        kept: bool,
    ) -> io::Result<SharedFile<L::Origin>> {
        let file = file::copy_up(shared, origin, &self.lower, kept, Platform::Windows)?;
        let others = self.shared.entry(shared).or_default();
        others.insert(id);

        for other in others.iter().copied().collect::<Vec<_>>() {
            let Some(Node::Below(_, origin, _)) = self.nodes.get(&other) else {
                continue;
            };

            let origin = *origin;

            // What was found by that name can be gone from there by now.
            if other == id || matches!(self.lower.refresh(origin)?, Fresh::Same) {
                self.become_shared(other, origin, file.clone())?;
            } else if let Some(others) = self.shared.get_mut(&shared) {
                others.remove(&other);
            }
        }

        Ok(file)
    }

    /// Make everything that is in a directory in the lower layer known, as it
    /// is there by now.
    fn fill(&mut self, dir: NodeId) -> io::Result<()> {
        let Some(inside) = self.dir(dir)?.origin else {
            return Ok(());
        };

        let listing = self.lower.list(inside)?;
        let names = listing
            .iter()
            .map(|(name, _)| name)
            .collect::<BTreeSet<_>>();

        // What nothing relies on is whatever the lower layer has.
        let gone = self
            .dir(dir)?
            .entries
            .iter()
            .filter_map(|(name, slot)| match slot {
                Slot::At(id) => Some((name, *id)),
                Slot::Gone => None,
            })
            .filter(|(name, id)| {
                !names.contains(name)
                    && self
                        .origin(*id)
                        .is_some_and(|origin| !self.lower.kept(origin))
            })
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();

        for name in gone {
            self.take(dir, &name)?;
        }

        for (name, kind) in listing {
            // What is here can be written with another case, which is how it
            // has been given that name.
            let (had, stale) = match self.entry_of(self.dir(dir)?, &name) {
                None => (None, true),
                Some((_, Slot::Gone)) => (None, false),
                Some((had, Slot::At(id))) => {
                    let node = self.find(id)?;
                    let stale = node.kind() != kind
                        && node.origin().is_some_and(|origin| !self.lower.kept(origin));
                    (Some(had.clone()), stale)
                }
            };

            if stale {
                let origin = self.lower.found(inside, &name, kind);
                let id = self.below(dir, origin, kind);

                if let Some(had) = had {
                    self.take(dir, &had)?;
                }

                self.put(dir, name, Slot::At(id))?;
            }
        }

        Ok(())
    }

    /// What comes after `after` in a directory along with its name, in the order
    /// that names are kept in, without looking at the lower layer, so the
    /// attributes of what is there are left out. A directory that is no longer
    /// there has nothing in it, and a link is to a directory if it was made to be
    /// one.
    fn next_child(&self, dir: NodeId, after: Option<&[u16]>) -> Option<(Name, Entry)> {
        let dir = self.dir(dir).ok()?;
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);

        dir.entries
            .range::<[u16], _>((start, Bound::Unbounded))
            .find_map(|(name, slot)| match slot {
                Slot::At(id) => {
                    let node = self.nodes.get(id)?;
                    let file_type = windows::FileType::from_kind(node.kind())
                        .with_directory(self.is_dir_like(*id));
                    let mut entry = Entry::new(name.clone()).with_file_type(file_type);

                    if node.origin().is_none()
                        && let Ok(metadata) = self.metadata(*id)
                    {
                        let metadata = windows::Metadata::from(metadata);
                        entry = entry.with_attributes(metadata.file_attributes());
                    }

                    Some((name.clone(), entry))
                }
                Slot::Gone => None,
            })
    }

    /// What is in a directory.
    fn children(&mut self, dir: NodeId) -> io::Result<Vec<(Name, NodeId)>> {
        self.fill(dir)?;

        let entries = self.dir(dir)?.entries.iter();

        Ok(entries
            .filter_map(|(name, slot)| match slot {
                Slot::At(id) => Some((name.clone(), *id)),
                Slot::Gone => None,
            })
            .collect())
    }

    /// The directory that is the root of a volume, which is the one in the
    /// lower layer if it has it.
    fn root<S: AsRef<[u16]>>(&mut self, volume: &Volume<S>) -> io::Result<NodeId> {
        if let Some((_, id)) = self.roots.iter().find(|(root, _)| *root == volume) {
            return Ok(*id);
        }

        let Some(origin) = self.lower.root(volume.path::<Name>(&[]).as_wide())? else {
            return error(ErrorKind::NotFound);
        };

        let id = common::next_id();
        self.insert(dir(id, id, Some(origin), None));
        self.roots.insert(volume.owned(), id);
        Ok(id)
    }

    /// The current directory of a volume, which is the one that the lower layer
    /// has for it if it has any.
    fn current_of<S: AsRef<[u16]>>(&self, volume: &Volume<S>) -> io::Result<Arc<Location>> {
        if let Volume::Drive(drive) = volume
            && let Some(current) = self.lower.current_dir_of(*drive)?
        {
            let current = Path::new(&current);
            let (anchor, cursor) = path::read(current)?;

            // Anything else would be from a current directory in turn.
            let Anchor::Absolute(volume) = anchor else {
                return error(ErrorKind::InvalidInput);
            };

            let root = Location::root(volume.owned());
            return Ok(Arc::new(root.walk(current, cursor)));
        }

        if self.current.volume == *volume {
            return Ok(self.current.clone());
        }

        Ok(
            match self.elsewhere.iter().find(|(other, _)| *other == volume) {
                Some((_, current)) => current.clone(),
                None => Arc::new(Location::root(volume.owned())),
            },
        )
    }

    /// Make somewhere the current directory, which the one before stays for
    /// its volume.
    fn change_current(&mut self, current: Location) {
        let previous = core::mem::replace(&mut self.current, Arc::new(current));

        if previous.volume != self.current.volume {
            self.elsewhere.insert(previous.volume.clone(), previous);
        }
    }

    /// Where a symbolic link leads, if it is one.
    fn target(&self, id: NodeId) -> io::Result<Option<Arc<Path>>> {
        Ok(match self.find(id)? {
            Node::Symlink(_, link) => Some(link.target.clone()),
            Node::Below(_, origin, Kind::Symlink) => {
                Some(Arc::from(Path::new(&*self.lower.target(*origin)?)))
            }
            _ => None,
        })
    }

    /// The directory that is the root of the volume that a directory is on.
    fn root_of(&self, mut id: NodeId) -> io::Result<NodeId> {
        for _ in 0..=self.nodes.len() {
            let parent = self.up(id)?;

            if parent == id {
                return Ok(id);
            }

            id = parent;
        }

        error(ErrorKind::NotFound)
    }

    /// The volume that a root is the root of.
    fn volume_of(&self, root: NodeId) -> Option<&Volume> {
        self.roots
            .iter()
            .find(|(_, id)| **id == root)
            .map(|(volume, _)| volume)
    }

    /// Where steps that start from an anchor start: the root that they are
    /// walked from, and the names of a current directory that come first, of
    /// which the last `ups` are gone up from. `here` is the root of the volume
    /// that a root is on.
    fn anchored(
        &mut self,
        anchor: &Anchor<&[u16]>,
        ups: usize,
        here: Option<NodeId>,
        trail: &mut impl Trail,
    ) -> io::Result<(NodeId, Option<Source<'static>>)> {
        let current = match anchor {
            Anchor::Relative => self.current.clone(),
            Anchor::Current(volume) => self.current_of(volume)?,
            Anchor::Root => {
                let root = match here {
                    Some(root) => root,
                    None => self.root(&self.current.volume.clone())?,
                };

                if trail.wants()
                    && let Some(volume) = self.volume_of(root)
                {
                    trail.restart(volume);
                }

                return Ok((root, None));
            }
            Anchor::Absolute(volume) => {
                let root = self.root(volume)?;
                trail.restart(volume);
                return Ok((root, None));
            }
        };

        let root = self.root(&current.volume)?;
        trail.restart(&current.volume);
        let end = current.names.len().saturating_sub(ups);
        Ok((root, Some(Source::Names(current, 0, end))))
    }

    /// The steps of a path, and the root that they start from.
    fn start<'p>(
        &mut self,
        path: &'p Path,
        trail: &mut impl Trail,
    ) -> io::Result<(NodeId, Walking<'p>)> {
        let (anchor, cursor) = path::read(path)?;
        let ups = cursor.parents(path);
        let (root, current) = self.anchored(&anchor, ups, None, trail)?;

        let steps = Walking {
            links: Vec::new(),
            base: [
                current,
                Some(Source::Path(Units::Borrowed(path), cursor, false)),
            ],
            trailing: self.trailing(path),
            typed: ErrorKind::PermissionDenied,
        };

        Ok((root, steps))
    }

    /// Follow a symbolic link that is in `current`, on the volume that `root`
    /// is the root of. What is relative is from that directory, and the rest
    /// from where it starts.
    fn follow(
        &mut self,
        target: Arc<Path>,
        root: &mut NodeId,
        current: &mut NodeId,
        steps: &mut Walking<'_>,
        trail: &mut impl Trail,
    ) -> io::Result<()> {
        let (anchor, cursor) = path::read_target(&target)?;

        if anchor == Anchor::Relative {
            steps
                .links
                .push(Source::Path(Units::Shared(target.clone()), cursor, true));
            return Ok(());
        }

        let ups = cursor.parents(&target);
        let (start, names) = self.anchored(&anchor, ups, Some(*root), trail)?;
        *root = start;
        *current = start;
        steps
            .links
            .push(Source::Path(Units::Shared(target), cursor, false));
        steps.links.extend(names);
        Ok(())
    }

    /// Walk steps from `current`, on the volume that `root` is the root of,
    /// after `followed` links. `follow` is whether the last name is followed
    /// if it is a link, and `trail` is given the names that lead there without
    /// links. If `parent`, the last name is not walked to but given back,
    /// along with the directory that it is in.
    #[expect(clippy::too_many_arguments, reason = "where a walk is")]
    fn walk_on<'p>(
        &mut self,
        root: &mut NodeId,
        mut current: NodeId,
        mut steps: Walking<'p>,
        follow: bool,
        parent: bool,
        mut followed: usize,
        trail: &mut impl Trail,
    ) -> io::Result<Walked<'p>> {
        // Whether the last name is a link that was made to lead to something
        // other than a directory, which Windows does not follow to one.
        let mut to_file = false;
        let mut directory = steps.trailing;

        while let Some(next) = steps.next() {
            let name = match next {
                Next::Parent => {
                    current = self.up(current)?;
                    trail.pop();
                    continue;
                }
                Next::Name(name) => name,
            };

            let left = steps.names(2);

            // What the last name is in is given back whatever it is, so that
            // what is not a directory can be told apart from what is not
            // there.
            if parent && left == 0 {
                return Ok(Walked::Parent(current, name));
            }

            if !self.is_dir(current) {
                return error(ErrorKind::NotFound);
            }

            // Which Windows does not find, rather than say is not a name.
            if left > 0 && self.rules.errors && path::too_long(name.name()) {
                return error(ErrorKind::NotFound);
            }

            let last = left == usize::from(parent);

            let Some(next) = self.lookup(current, name.name(), last)? else {
                if last && !parent {
                    return Ok(Walked::Missing(current, name, directory));
                }

                return error(ErrorKind::NotFound);
            };

            // What the path ends at, before any link there is followed.
            if steps.trailing
                && !parent
                && left == 0
                && steps.links.is_empty()
                && !self.is_dir_like(next)
            {
                return error(ErrorKind::NotADirectory);
            }

            if self.is_link(next) && (follow || !last) {
                followed = followed.saturating_add(1);

                if followed > MAX_FOLLOW {
                    return Err(filesystem_loop());
                }

                let target = self.target(next)?.ok_or(ErrorKind::InvalidInput)?;

                if last && !parent {
                    let to_dir = self.is_dir_like(next);
                    to_file = self.rules.typed && !to_dir;
                    directory |= self.rules.typed && to_dir || self.trailing(&target);
                }

                self.follow(target, root, &mut current, &mut steps, trail)?;
                continue;
            }

            if trail.wants()
                && let Some((stored, _)) = self.entry_of(self.dir(current)?, name.name())
            {
                trail.push(stored);
            }

            current = next;
        }

        if parent {
            return error(ErrorKind::InvalidInput);
        }

        if to_file && self.is_dir(current) {
            return error(steps.typed);
        }

        Ok(Walked::At(current))
    }

    /// What a path leads to, which is nothing if only the last name is not
    /// there. `follow` is whether the last name is followed if it is a link,
    /// and `trail` is given where that is without links.
    fn walk(
        &mut self,
        path: &Path,
        follow: bool,
        trail: &mut impl Trail,
    ) -> io::Result<Option<NodeId>> {
        let (mut root, steps) = self.start(path, trail)?;
        let start = root;

        match self.walk_on(&mut root, start, steps, follow, false, 0, trail)? {
            Walked::At(id) => Ok(Some(id)),
            Walked::Missing(..) => Ok(None),
            Walked::Parent(..) => error(ErrorKind::InvalidInput),
        }
    }

    /// What a path leads to, or where a file is to be made if nothing is there,
    /// which is where the last link leads if there are any.
    fn walk_creating<'p>(&mut self, path: &'p Path) -> io::Result<Creating<'p>> {
        let (mut root, steps) = self.start(path, &mut ())?;
        let start = root;

        match self.walk_on(&mut root, start, steps, true, false, 0, &mut ())? {
            Walked::At(id) => Ok(Creating::At(id)),
            Walked::Missing(dir, name, false) => Ok(Creating::Missing(dir, name)),
            // No file is made where a directory is said to be, not even where
            // a link leads.
            Walked::Missing(..) => {
                let (dir, name) = self.creatable(path)?;
                Ok(Creating::Missing(dir, name))
            }
            Walked::Parent(..) => error(ErrorKind::InvalidInput),
        }
    }

    /// What a path leads to.
    fn resolve(&mut self, path: &Path, follow: bool) -> io::Result<NodeId> {
        match self.walk(path, follow, &mut ())? {
            Some(id) => Ok(id),
            None => error(ErrorKind::NotFound),
        }
    }

    /// The directory that a path leads to, to search what is in it. A link
    /// that is the last name and was made to lead to something other than a
    /// directory is not searched, as it is not one.
    fn resolve_searched(&mut self, path: &Path) -> io::Result<NodeId> {
        let (mut root, mut steps) = self.start(path, &mut ())?;
        steps.typed = ErrorKind::NotADirectory;
        let start = root;

        match self.walk_on(&mut root, start, steps, true, false, 0, &mut ())? {
            Walked::At(id) => Ok(id),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// What a path leads to, and where that is without links.
    fn resolve_traced(&mut self, path: &Path, follow: bool) -> io::Result<(Location, NodeId)> {
        let mut trail = Location::root(Volume::Drive(b'C'));

        match self.walk(path, follow, &mut trail)? {
            Some(id) => Ok((trail, id)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// The directory that the last name of a path is in, and that name.
    fn parent<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, Here<'p>)> {
        self.parent_or(path, ErrorKind::NotFound)
    }

    /// The directory that the last name of a path is in, and that name, which
    /// fails with `kind` if that is something other than a directory.
    fn parent_or<'p>(&mut self, path: &'p Path, kind: ErrorKind) -> io::Result<(NodeId, Here<'p>)> {
        let (mut root, steps) = self.start(path, &mut ())?;
        let start = root;

        match self.walk_on(&mut root, start, steps, true, true, 0, &mut ())? {
            Walked::Parent(dir, name) if self.is_dir(dir) => Ok((dir, name)),
            Walked::Parent(..) => error(kind),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// Whether a path is the null device.
    fn is_nul(&self, path: &Path) -> bool {
        self.rules.nul && path::is_nul(path)
    }

    /// Whether what a path leads to has to be a directory, or a link to one.
    fn trailing(&self, path: &Path) -> bool {
        self.rules.trailing && path::trailing(path)
    }

    /// Fails if a path has to lead to a directory, and `id` is not one.
    fn ends(&self, path: &Path, id: NodeId) -> io::Result<()> {
        if self.trailing(path) && !self.is_dir_like(id) {
            return error(ErrorKind::NotADirectory);
        }

        Ok(())
    }

    /// What is at the last name of a path, which is not followed if it is a
    /// link, the directory that it is in, and that name.
    fn entry<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, Here<'p>, NodeId)> {
        let (dir, name) = self.parent(path)?;

        match self.lookup(dir, name.name(), true)? {
            Some(id) => {
                self.ends(path, id)?;
                Ok((dir, name, id))
            }
            None => error(ErrorKind::NotFound),
        }
    }

    /// Where a file or a link is to be made, which a path that has to lead to
    /// a directory can't be.
    fn vacant_file<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, Here<'p>)> {
        let (dir, name) = self.parent(path)?;

        if let Some(id) = self.lookup(dir, name.name(), true)? {
            self.ends(path, id)?;
            return error(ErrorKind::AlreadyExists);
        }

        Ok((dir, name))
    }

    /// Where something new is to be made.
    fn vacant<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, Here<'p>)> {
        let (dir, name) = self.parent(path)?;

        if self.lookup(dir, name.name(), true)?.is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((dir, name))
    }

    /// Where a path is, made whole, without looking at what is there.
    fn locate(&self, path: &Path) -> io::Result<Location> {
        let (anchor, cursor) = path::read(path)?;
        self.locate_at(path, &anchor, cursor)
    }

    /// Where a path that has been read is.
    fn locate_at(
        &self,
        path: &Path,
        anchor: &Anchor<&[u16]>,
        cursor: Cursor,
    ) -> io::Result<Location> {
        let start = match anchor {
            Anchor::Relative => (*self.current).clone(),
            Anchor::Root => Location::root(self.current.volume.clone()),
            Anchor::Current(volume) => (*self.current_of(volume)?).clone(),
            Anchor::Absolute(volume) => Location::root(volume.owned()),
        };

        Ok(start.walk(path, cursor))
    }

    fn is_empty(&mut self, id: NodeId) -> io::Result<bool> {
        if !self.is_dir(id) {
            return Ok(false);
        }

        Ok(self.children(id)?.is_empty())
    }

    /// Whether two nodes are names of the same file, which each have one of
    /// their own if they had them in the lower layer.
    fn is_same_file(&self, a: NodeId, b: NodeId) -> io::Result<bool> {
        if a == b {
            return Ok(true);
        }

        Ok(match (self.find(a)?, self.find(b)?) {
            (Node::Below(_, a, _), Node::Below(_, b, _)) => {
                self.lower.metadata(*a)?.id() == self.lower.metadata(*b)?.id()
            }
            (Node::File(a, _), Node::File(b, _)) => Arc::ptr_eq(a, b),
            _ => false,
        })
    }

    /// Has to come after something has got or lost a name.
    fn renamed(&mut self, id: NodeId) -> io::Result<()> {
        match self.find(id)? {
            Node::File(file, _) => file::renamed(file, self.now()),
            Node::Below(_, origin, _) => {
                let origin = *origin;
                self.lower.rely(Rely::Node(origin))?;
                self.lower.rely(Rely::Touch(origin))?;
            }
            Node::Dir(Dir {
                origin: Some(origin),
                ..
            }) => {
                let origin = *origin;
                self.lower.rely(Rely::Node(origin))?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Has to come before something is replaced or removed, which relies on
    /// what is in it.
    fn emptied(&mut self, id: NodeId) -> io::Result<()> {
        if let Some(Node::Dir(Dir {
            origin: Some(origin),
            ..
        })) = self.nodes.get(&id)
        {
            let origin = *origin;
            self.lower.rely(Rely::Listing(origin))?;
        }

        Ok(())
    }

    /// Forget everything that has lost its last name, unless it is open.
    fn prune(&mut self) {
        while let Some(id) = self.unnamed.pop() {
            if self.named.contains_key(&id) {
                continue;
            }

            self.locks.remove(&id);
            self.names.remove(&id);

            if self.held.remove(id) {
                continue;
            }

            let Some(node) = self.nodes.remove(&id) else {
                continue;
            };

            self.unshare(id, &node);

            // What is in a directory goes along with it.
            if let Node::Dir(dir) = node {
                for slot in dir.entries.into_values() {
                    if let Slot::At(id) = slot {
                        self.unnamed(id);
                    }
                }
            }
        }

        while let Some((dir, name)) = self.lost.pop() {
            let there = self.dir(dir).is_ok_and(|dir| {
                let slot = dir.entries.get(&name);
                matches!(slot, Some(Slot::At(..)))
            });

            if !there {
                self.closed(dir, &name);
            }
        }
    }

    fn release(&mut self, id: NodeId) {
        if self.held.release(id)
            && let Some(node) = self.nodes.remove(&id)
        {
            self.unshare(id, &node);
        }
    }

    /// No longer have anything be open by a name in a directory, and give what
    /// was.
    fn closed(&mut self, dir: NodeId, name: &Name) -> Option<Arc<()>> {
        let names = self.names.get_mut(&dir)?;
        let open = names.remove(name);

        if names.is_empty() {
            self.names.remove(&dir);
        }

        open
    }

    /// Forget what a file in the lower layer that has more than one name there
    /// is by one of them.
    fn unshare(&mut self, id: NodeId, node: &Node<L::Origin>) {
        let origin = match node {
            Node::File(_, origin) => *origin,
            Node::Below(_, origin, _) => Some(*origin),
            _ => None,
        };

        if let Some(shared) = origin.and_then(|origin| self.lower.shared(origin))
            && let Some(names) = self.shared.get_mut(&shared)
        {
            names.remove(&id);

            if names.is_empty() {
                self.shared.remove(&shared);
            }
        }
    }

    /// Open what a path leads to by the name that it has there, which is open
    /// until what is returned is dropped.
    fn open_name(&mut self, path: &Path) -> io::Result<Open> {
        let (at, _) = self.resolve_traced(path, true)?;
        self.open_at(&at)
    }

    fn open_at(&mut self, at: &Location) -> io::Result<Open> {
        let Some((name, way)) = at.names.split_last() else {
            return Ok(None);
        };

        let mut dir = self.root(&at.volume)?;

        for name in way {
            dir = match self.lookup(dir, name, false)? {
                Some(id) => id,
                None => return error(ErrorKind::NotFound),
            };
        }

        let name = self.stored(dir, name)?;
        let names = self.names.entry(dir).or_default();
        Ok(Some(names.entry(name).or_default().clone()))
    }

    /// Whether something has what is in a directory open by a name there. It
    /// is not if it was opened by another name of it.
    fn is_open(&self, dir: NodeId, name: &Name) -> bool {
        let open = self.names.get(&dir).and_then(|names| names.get(name));
        open.is_some_and(|open| Arc::strong_count(open) > 1)
    }

    /// Whether something that is in a directory, however deep, is open by its
    /// name there.
    fn has_open(&self, dir: NodeId) -> bool {
        let mut queue = Vec::from([dir]);

        while let Some(id) = queue.pop() {
            let Ok(dir) = self.dir(id) else {
                continue;
            };

            if let Some(names) = self.names.get(&id)
                && names.values().any(|open| Arc::strong_count(open) > 1)
            {
                return true;
            }

            queue.extend(dir.entries.values().filter_map(|slot| match slot {
                Slot::At(id) => Some(*id),
                Slot::Gone => None,
            }));
        }

        false
    }

    /// Has to come after something has got another name, which it is then open
    /// by if it was by the one it had.
    fn moved_open(&mut self, from: &(NodeId, Name), to: (NodeId, Name)) {
        if let Some(open) = self.closed(from.0, &from.1)
            && Arc::strong_count(&open) > 1
        {
            let (dir, name) = to;
            self.names.entry(dir).or_default().insert(name, open);
        }
    }

    /// What a file is locked by, whichever of its names is used.
    fn lock_of(&mut self, id: NodeId) -> Arc<Locked> {
        self.locks.entry(id).or_default().clone()
    }

    /// Has to come before what is in a file is read or written, since a lock
    /// on Windows keeps everything else from doing so, except for reading it
    /// while the lock is shared.
    fn unlocked(&self, locked: &Locked, access: Access) -> io::Result<()> {
        match (locked.holders(), access) {
            (Holders::None, _) | (Holders::Shared(..), Access::Read) => return Ok(()),
            (Holders::Shared(..), Access::Write) | (Holders::Exclusive, _) => {}
        }

        if self.rules.errors {
            return Err(io::Error::from_raw_os_error(ERROR_LOCK_VIOLATION));
        }

        error(ErrorKind::ResourceBusy)
    }

    /// Where a file can be made by a path that nothing is at.
    fn creatable<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, Here<'p>)> {
        let (dir, name) = self.parent(path)?;

        // Windows does not let a directory be opened to make a file where it
        // is, which is what it does to see whether anything is there.
        match self.lookup(dir, name.name(), true)? {
            Some(id) if matches!(self.find(id)?, Node::Dir(..) | Node::Below(_, _, Kind::Dir)) => {
                error(ErrorKind::PermissionDenied)
            }
            Some(id) => {
                self.ends(path, id)?;
                error(ErrorKind::AlreadyExists)
            }
            None if self.trailing(path) => error(ErrorKind::NotADirectory),
            None => Ok((dir, name)),
        }
    }

    /// Make a file where nothing is.
    fn made(
        &mut self,
        path: &Path,
        data: MemoryData<L::Origin>,
    ) -> io::Result<SharedFile<L::Origin>> {
        let (dir, name) = self.creatable(path)?;
        self.made_at(dir, name.name(), data)
    }

    /// Make a file in a directory that has nothing by its name.
    fn made_at(
        &mut self,
        dir: NodeId,
        name: &[u16],
        data: MemoryData<L::Origin>,
    ) -> io::Result<SharedFile<L::Origin>> {
        let id = common::next_id();
        let known = self.known(id, self.dir(dir)?.device);
        let file = file::new_file(known, data, self.now(), Platform::Windows);
        let id = self.insert(Node::File(file.clone(), None));
        self.name(dir, name.into(), id)?;
        Ok(file)
    }

    /// A file that is to be written to, which is put in memory with what is
    /// in it if that is to be `kept`. One in the lower layer is copied up,
    /// which relies on it being what it was.
    fn writable(&mut self, id: NodeId, kept: bool) -> io::Result<SharedFile<L::Origin>> {
        let file = match self.find(id)? {
            Node::File(file, _) => {
                let file = file.clone();
                file::own(&file, &self.lower, kept)?;
                return Ok(file);
            }
            Node::Below(_, origin, Kind::File) => {
                let origin = *origin;
                self.lower.rely(Rely::Node(origin))?;

                if let Some(shared) = self.lower.shared(origin) {
                    return self.share(id, origin, shared, kept);
                }

                file::copy_up(
                    self.lower.made(id),
                    origin,
                    &self.lower,
                    kept,
                    Platform::Windows,
                )?
            }
            _ => return error(ErrorKind::PermissionDenied),
        };

        self.copied(id, file.clone(), None);
        Ok(file)
    }

    /// A file that is to be written to, if it is in memory.
    fn ready(&self, id: NodeId) -> io::Result<Option<SharedFile<L::Origin>>> {
        match self.find(id)? {
            Node::File(file, _) => Ok(file::ready(file)),
            Node::Below(_, _, Kind::File) => Ok(None),
            _ => error(ErrorKind::PermissionDenied),
        }
    }

    /// Read a file wherever it is.
    fn read(&self, id: NodeId) -> io::Result<File> {
        match self.find(id)? {
            Node::File(file, _) => file::open(file, &self.lower, Platform::Windows),
            Node::Below(_, origin, Kind::File) => self.lower.open(*origin),
            _ => error(ErrorKind::PermissionDenied),
        }
    }

    /// How much is in a file wherever it is.
    fn len(&self, id: NodeId) -> io::Result<u64> {
        match self.find(id)? {
            Node::File(file, _) => Ok(guard(file).len()),
            Node::Below(_, origin, Kind::File) => Ok(self.lower.metadata(*origin)?.len()),
            _ => error(ErrorKind::PermissionDenied),
        }
    }

    fn metadata(&self, id: NodeId) -> io::Result<Stat> {
        Ok(match self.find(id)? {
            Node::Dir(dir) => {
                let mut metadata = match (dir.origin, dir.time) {
                    (Some(origin), time) => {
                        let mut metadata = self.lower.metadata(origin)?;

                        if let Some(time) = time {
                            metadata.changed = time;
                            metadata.modified = time;
                        }

                        metadata
                    }
                    (None, time) => Stat {
                        only_read: dir.only_read,
                        attributes: dir.attributes,
                        ..common::dir_metadata(
                            self.known(dir.id, dir.device),
                            None,
                            None,
                            time.unwrap_or(Time::UNIX_EPOCH),
                            dir.created,
                        )
                    },
                };

                if let Some(changed) = dir.changed {
                    metadata.changed = metadata.changed.max(changed);
                }

                if let Some(stamp) = dir.stamp {
                    metadata.modified = stamp;
                }

                if let Some(birth) = dir.birth {
                    metadata.created = Some(birth);
                }

                metadata
            }
            Node::Symlink(made, link) => Stat {
                directory: self.is_dir_like(id),
                only_read: link.only_read,
                attributes: link.attributes,
                ..common::link_metadata(
                    self.known(*made, link.device),
                    0,
                    Platform::Windows,
                    None,
                    None,
                    &link.times,
                )
            },
            Node::File(file, _) => file::file_metadata(file),
            Node::Below(_, origin, _) => self.lower.metadata(*origin)?,
        })
    }

    /// Make one directory in a directory that is there, where nothing is.
    fn create_dir(&mut self, path: &Path) -> io::Result<()> {
        let (parent, name) = self.vacant(path)?;
        self.made_dir(parent, name.name()).map(drop)
    }

    /// Make a directory in one that is there.
    fn made_dir(&mut self, parent: NodeId, name: &[u16]) -> io::Result<NodeId> {
        let device = self.dir(parent)?.device;
        let id = self.insert(made_dir(common::next_id(), parent, device, self.now()));
        self.name(parent, name.into(), id)?;
        Ok(id)
    }

    /// Make the directories that lead to the last name of a path, which fails
    /// if anything else is in the way. What is not there is made on the way to
    /// where symbolic links lead as well, but not where a link leads to
    /// nothing.
    fn create_parents(&mut self, path: &Path) -> io::Result<()> {
        let (mut root, mut steps) = self.start(path, &mut ())?;
        let mut current = root;

        while let Some(next) = steps.next() {
            let name = match next {
                Next::Parent => {
                    current = self.up(current)?;
                    continue;
                }
                Next::Name(name) => name,
            };

            let left = steps.names(2);

            if left == 0 {
                return Ok(());
            }

            let last = left == 1;

            match self.lookup(current, name.name(), true)? {
                Some(id) if self.is_dir(id) => current = id,
                Some(id) if self.is_link(id) => {
                    let mut on = root;

                    let found = self.target(id).and_then(|target| {
                        let target = target.ok_or(ErrorKind::InvalidInput)?;
                        let mut at = current;
                        let mut steps = Walking::empty();
                        self.follow(target, &mut on, &mut at, &mut steps, &mut ())?;
                        self.walk_on(&mut on, at, steps, true, false, 1, &mut ())
                    });

                    match found {
                        Ok(Walked::At(id)) if self.is_dir(id) => {
                            current = id;
                            root = on;
                        }
                        Err(e) if !last && e.kind() != ErrorKind::NotFound => return Err(e),
                        // A link to nothing is not made into a directory.
                        _ => return error(ErrorKind::AlreadyExists),
                    }
                }
                Some(..) => return error(ErrorKind::AlreadyExists),
                None => current = self.made_dir(current, name.name())?,
            }
        }

        error(ErrorKind::InvalidInput)
    }
}

/// What is in the upper layer, to compare to the lower one.
pub(crate) struct Overlay<'a, L>
where
    L: Lower<Unit = u16>,
{
    state: &'a State<L>,
}

impl<L> Clone for Overlay<'_, L>
where
    L: Lower<Unit = u16>,
{
    fn clone(&self) -> Self {
        *self
    }
}

impl<L> Copy for Overlay<'_, L> where L: Lower<Unit = u16> {}

impl<'a, L> Overlay<'a, L>
where
    L: Lower<Unit = u16>,
{
    /// The root of each volume that has been looked at.
    pub(crate) fn roots(self) -> impl Iterator<Item = (&'a Volume, NodeId)> + use<'a, L> {
        self.state.roots.iter().map(|(volume, id)| (volume, *id))
    }

    pub(crate) fn node(self, id: NodeId) -> Option<&'a Node<L::Origin>> {
        self.state.nodes.get(&id)
    }

    pub(crate) fn lower(self) -> &'a L {
        &self.state.lower
    }

    pub(crate) fn metadata(self, id: NodeId) -> io::Result<Stat> {
        self.state.metadata(id)
    }

    /// Every file that is in it, which one that is only still open is not.
    pub(crate) fn files(self) -> impl Iterator<Item = &'a SharedFile<L::Origin>> + use<'a, L> {
        self.state
            .nodes
            .iter()
            .filter_map(move |(id, node)| match node {
                Node::File(file, _) if !self.state.held.removed(*id) => Some(file),
                _ => None,
            })
    }
}

impl Upper {
    pub(crate) fn case_sensitive(&self, yes: bool) {
        guard(&self.state).case_sensitive = yes;
    }

    pub(crate) fn basic(&self, yes: bool) {
        guard(&self.state).basic = yes;
    }

    pub(crate) fn fail(&self, after: usize, times: usize) -> bool {
        guard(&self.state).faults.fail(after, times)
    }

    pub(crate) fn fail_reads(&self, after: usize, times: usize, kind: ErrorKind) -> bool {
        guard(&self.state).faults.fail_reads(after, times, kind)
    }

    pub(crate) fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
        guard(&self.state).faults.later(after, Box::new(f));
    }

    pub(crate) fn before_change(
        &self,
        f: impl FnMut(&Self, OperationKind<PathBuf>) -> io::Result<()> + Send + 'static,
    ) {
        let before = Before::new(Box::new(f));
        let replaced = guard(&self.state).faults.before_change(before);
        drop(replaced);
    }

    pub(crate) fn opened(&self) -> Vec<PathBuf> {
        let mut state = guard(&self.state);
        let opened = state.opened.as_mut().map_or_default(core::mem::take);
        opened.iter().map(Location::write).collect()
    }

    pub(crate) fn looked(&self) -> usize {
        core::mem::take(&mut guard(&self.state).looked)
    }

    /// Make a volume available, if it is not already, which is empty.
    pub(crate) fn add_volume(&self, volume: Volume) {
        let mut state = guard(&self.state);

        if !state.roots.contains_key(&volume) {
            let id = common::next_id();
            let now = state.now();

            if !state.roots.is_empty() {
                state.devices = state.devices.saturating_add(1);
            }

            let device = state.devices;
            state.insert(made_dir(id, id, device, now));
            state.roots.insert(volume, id);
        }
    }

    /// Have a directory be the root of another filesystem, which is made if it
    /// is not there. What is there has to be empty, since it would be on the
    /// device that it was on.
    pub(crate) fn add_filesystem(&self, path: &Path) -> io::Result<()> {
        path::read(path)?;
        let mut state = guard(&self.state);

        let found = match state.walk(path, true, &mut ()) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            result => result?,
        };

        let id = if let Some(id) = found {
            id
        } else {
            state.create_parents(path)?;
            let (dir, name) = state.vacant(path)?;
            state.made_dir(dir, name.name())?
        };

        // It already is one.
        if state.up(id)? == id || state.is_added(id) {
            return Ok(());
        }

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        if !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        let device = state.devices.saturating_add(1);
        state.dir_mut(id)?.device = device;
        state.devices = device;
        Ok(())
    }

    pub(crate) fn put(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        path::read(path)?;
        self.change(|| self.writing(path, |path| OperationKind::Create { path }))?;

        let mut state = guard(&self.state);
        state.create_parents(path)?;

        match state.walk_creating(path)? {
            Creating::At(id) => {
                let locked = state.lock_of(id);

                match state.find(id)? {
                    Node::File(file, _) => {
                        state.unlocked(&locked, Access::Write)?;
                        file::replace(file, data, state.now());
                    }
                    _ => return error(ErrorKind::PermissionDenied),
                }
            }
            Creating::Missing(dir, name) => {
                state.made_at(dir, name.name(), file::memory(data.to_vec()))?;
            }
        }

        Ok(())
    }

    /// What a file is locked by, which is open for as long as it is locked or
    /// waited for.
    fn locked(&self, path: &Path) -> io::Result<(Arc<Locked>, Open)> {
        let mut state = guard(&self.state);

        let id = match state.walk_creating(path)? {
            Creating::At(id) if state.is_dir(id) => return error(ErrorKind::PermissionDenied),
            Creating::At(id) => {
                state.not_only_read(id)?;
                id
            }
            Creating::Missing(dir, name) => {
                let file = state.made_at(dir, name.name(), file::memory(Vec::new()))?;
                file::file_id(&file)
            }
        };

        let open = state.open_name(path)?;
        Ok((state.lock_of(id), open))
    }

    fn try_hold(&self, path: &Path, hold: Hold) -> io::Result<Option<Lock>> {
        let (locked, open) = self.locked(path)?;
        Ok(common::try_lock(locked, hold).map(|lock| crate::lock::erase((lock, open))))
    }

    fn hold(&self, path: &Path, hold: Hold) -> io::Result<Lock> {
        let (locked, open) = self.locked(path)?;
        Ok(crate::lock::erase((common::lock(locked, hold), open)))
    }

    pub(crate) fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.try_hold(path, Hold::Exclusive)
    }

    pub(crate) fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.hold(path, Hold::Exclusive)
    }

    pub(crate) fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.try_hold(path, Hold::Shared)
    }

    pub(crate) fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        self.hold(path, Hold::Shared)
    }
}

impl<L> Upper<L>
where
    L: Lower<Unit = u16>,
{
    /// One that is the upper layer on top of another, which has no volumes
    /// but those that the lower layer has.
    pub(crate) fn on(lower: L) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::new(lower))),
        }
    }

    /// Change what is done the way Windows does it.
    pub(crate) fn rules(&self, f: impl FnOnce(&mut Rules)) {
        f(&mut guard(&self.state).rules);
    }

    /// What is done the way Windows does it.
    pub(crate) fn clock(&self) -> Clock {
        guard(&self.state).clock.clone()
    }

    pub(crate) fn set_clock(&self, clock: Clock) {
        guard(&self.state).clock = clock;
    }

    pub(crate) fn current_rules(&self) -> Rules {
        guard(&self.state).rules
    }

    /// Look at what is in it, along with the lower layer.
    pub(crate) fn inspect<R>(&self, f: impl FnOnce(Overlay<'_, L>) -> R) -> R {
        f(Overlay {
            state: &guard(&self.state),
        })
    }

    /// Start over on top of `lower`, and look at what was in it before anyone
    /// else can look at it again.
    pub(crate) fn restart<R>(&self, lower: L, f: impl FnOnce(Overlay<'_, L>) -> R) -> R {
        let mut state = guard(&self.state);
        let current = state.current.clone();
        let rules = state.rules;
        let before = core::mem::replace(&mut *state, State::new(lower));
        state.current = current;
        state.rules = rules;
        f(Overlay { state: &before })
    }

    /// Has to come before anything is changed, which is by doing `operation`.
    fn change(&self, operation: impl FnOnce() -> OperationKind<PathBuf>) -> io::Result<()> {
        let due = guard(&self.state).faults.due();

        if let Some(due) = due {
            due(self);
        }

        let before = {
            let mut state = guard(&self.state);
            state.faults.check()?;
            state.faults.before()
        };

        match before {
            Some(before) => before.call(self, operation),
            None => Ok(()),
        }
    }

    /// What writing to a file is, which is to `create` it if nothing is there.
    fn writing(
        &self,
        path: &Path,
        create: impl FnOnce(PathBuf) -> OperationKind<PathBuf>,
    ) -> OperationKind<PathBuf> {
        let found = guard(&self.state).walk(path, true, &mut ());
        let path = path.to_path_buf();

        match found {
            Ok(Some(..)) => OperationKind::Write { path },
            _ => create(path),
        }
    }

    /// Has to come before anything is read.
    fn read(&self) -> io::Result<()> {
        guard(&self.state).faults.read()
    }

    /// A file in the lower layer, until it is written to and is the one in memory
    /// that it is `copied` to. It is known about as what it is here while it is
    /// still here, and as what it was last read from once it is not.
    fn below(&self, file: File, id: NodeId, copied: Copied<L::Origin>) -> File {
        let fs = self.clone();
        let file = file::following(file, Platform::Windows, move || copied.get().cloned());

        crate::file::with_metadata(file, move |file| match guard(&fs.state).metadata(id) {
            Err(e) if e.kind() == ErrorKind::NotFound => crate::file::stat(file),
            result => result,
        })
    }

    /// A file that is read through this, which fails when reads are made to.
    fn checked(&self, file: File) -> File {
        let fs = self.clone();
        file::checked(file, move |_| fs.read())
    }

    /// Like [`Upper::checked`], for one that is only open to read it, which
    /// also fails while it is locked.
    fn checked_unlocked(&self, file: File, opened: Opened<L>) -> File {
        let fs = self.clone();

        file::checked(file, move |len| {
            fs.read()?;

            if len == 0 {
                return Ok(());
            }

            file::Backing::access(&opened, Access::Read)
        })
    }

    pub(crate) fn current_dir(&self) -> PathBuf {
        guard(&self.state).current.write()
    }

    pub(crate) fn current_dir_of(&self, drive: u8) -> io::Result<PathBuf> {
        let volume = Volume::<Vec<u16>>::Drive(drive);
        Ok(guard(&self.state).current_of(&volume)?.write())
    }

    /// Which is kept the way that it is given, made whole, and becomes the
    /// current directory of its drive too.
    pub(crate) fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        let mut state = guard(&self.state);
        let id = state.resolve(path, true)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        let current = state.locate(path)?;
        state.change_current(current);
        Ok(())
    }

    /// Go along with where the lower layer is, without looking at what is
    /// there. It also has the current directories of other drives, which are
    /// asked for when they are needed.
    pub(crate) fn follow_current_dir(&self, path: &Path) -> io::Result<()> {
        let mut state = guard(&self.state);
        state.current = Arc::new(state.locate(path)?);
        Ok(())
    }

    pub(crate) fn metadata(&self, path: &Path) -> io::Result<Stat> {
        let mut state = guard(&self.state);
        let id = state.resolve(path, true)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    pub(crate) fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        let mut state = guard(&self.state);
        let (dir, name, _) = state.entry(path)?;
        Ok(state.stored(dir, name.name())?.into_vec())
    }

    pub(crate) fn symlink_metadata(&self, path: &Path) -> io::Result<Stat> {
        let mut state = guard(&self.state);
        let id = state.resolve(path, false)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    /// Whether something is a symbolic link to a directory.
    pub(crate) fn is_dir_link(&self, path: &Path) -> io::Result<bool> {
        let mut state = guard(&self.state);
        let id = state.resolve(path, false)?;
        Ok(!state.is_dir(id) && state.is_dir_like(id))
    }

    pub(crate) fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        state.faults.read()?;
        let id = state.resolve(path, false)?;

        match state.target(id)? {
            Some(target) => Ok(target.to_path_buf()),
            None if state.rules.errors => {
                Err(io::Error::from_raw_os_error(ERROR_NOT_A_REPARSE_POINT))
            }
            None => error(ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let (at, _) = guard(&self.state).resolve_traced(path, true)?;
        Ok(at.volume.canonical(&at.names))
    }

    /// A path made whole and written out, without looking at what is there.
    pub(crate) fn absolute(&self, path: &Path) -> io::Result<PathBuf> {
        path::absolute(path, |path| {
            let state = guard(&self.state);

            if state.rules.nul
                && let Some(device) = path::nul_device(path)
            {
                return Ok(device);
            }

            let (anchor, cursor) = path::read(path)?;

            let whole = match anchor {
                Anchor::Absolute(..) => path::from_root(path, cursor),
                _ => state.locate_at(path, &anchor, cursor)?.write(),
            };

            Ok(path::ended_like(whole, path))
        })
    }

    /// Start reading a directory, whose entries are looked up in the
    /// filesystem as they are read, see [`ReadDir`].
    pub(crate) fn read_dir(&self, path: &Path) -> io::Result<ReadDir<L>> {
        let mut state = guard(&self.state);
        state.faults.read()?;
        let id = state.resolve_searched(path)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        // What the lower layer has is made known once, like a directory that
        // is opened, rather than every time an entry is read.
        state.fill(id)?;
        let open = state.open_name(path)?;

        Ok(ReadDir {
            upper: self.clone(),
            dir: Some(id),
            open: Some(open),
            after: None,
        })
    }

    /// Create a directory by itself.
    pub(crate) fn create_dir(&self, path: &Path) -> io::Result<()> {
        path::read(path)?;
        self.change(|| OperationKind::CreateDir {
            path: path.to_path_buf(),
        })?;
        guard(&self.state).create_dir(path)
    }

    /// Set the times of what is at a path, which is what a symbolic link
    /// there leads to if it is to be followed.
    pub(crate) fn set_times(&self, path: &Path, times: Times, follow: bool) -> io::Result<()> {
        self.change(|| OperationKind::SetTimes {
            path: path.to_path_buf(),
            times,
        })?;
        let mut state = guard(&self.state);
        let id = state.resolve(path, follow)?;
        state.set_times(id, times)
    }

    /// Which a directory can't be.
    pub(crate) fn open(&self, path: &Path) -> io::Result<File> {
        let mut state = guard(&self.state);
        state.faults.read()?;

        if state.is_nul(path) {
            return Ok(crate::file::erase(Null));
        }

        let (at, id) = state.resolve_traced(path, true)?;
        let mut below = false;

        let file = match state.find(id)? {
            Node::File(file, _) => file::open(file, &state.lower, Platform::Windows)?,
            Node::Below(_, origin, Kind::File) => {
                below = true;
                state.lower.open(*origin)?
            }
            _ => return error(ErrorKind::PermissionDenied),
        };

        let open = state.open_at(&at)?;

        if let Some(opened) = &mut state.opened {
            opened.push(at);
        }

        let (opened, copied) = self.opening(state, id, open, path);

        let file = if below {
            self.below(file, id, copied)
        } else {
            file
        };

        Ok(self.checked_unlocked(file, opened))
    }

    /// Create a file with something in it, which can be written to after.
    pub(crate) fn create_with(&self, path: &Path, data: MemoryData<L::Origin>) -> io::Result<File> {
        self.change(|| OperationKind::Create {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        if state.is_nul(path) {
            return Ok(crate::file::erase(Null));
        }

        let file = state.made(path, data)?;
        let id = file::file_id(&file);
        let open = state.open_name(path)?;
        let (backing, _) = self.opening(state, id, open, path);
        Ok(file::handle(
            Some(file),
            false,
            false,
            Platform::Windows,
            backing,
        ))
    }

    /// Open a file as `options` say. What is in a file is copied into memory
    /// when it is written to, from the lower layer if that is where it is.
    pub(crate) fn open_with(
        &self,
        path: &Path,
        options: &windows::OpenOptions,
    ) -> io::Result<File> {
        options.check()?;

        if !options.writes() {
            return self.open(path);
        }

        path::read(path)?;
        self.read()?;
        self.change(|| {
            let create = |path| OperationKind::Create { path };

            if options.creates_new() {
                create(path.to_path_buf())
            } else if options.creates() {
                self.writing(path, create)
            } else {
                OperationKind::Write {
                    path: path.to_path_buf(),
                }
            }
        })?;
        let mut state = guard(&self.state);

        if state.is_nul(path) {
            return Ok(crate::file::erase(Null));
        }

        let data = file::memory(Vec::new());

        let made = if options.creates_new() {
            Ok(state.made(path, data)?)
        } else if options.creates() {
            match state.walk_creating(path)? {
                Creating::At(id) => Err(id),
                Creating::Missing(dir, name) => Ok(state.made_at(dir, name.name(), data)?),
            }
        } else {
            Err(state.resolve(path, true)?)
        };

        if let Err(id) = made
            && !state.is_dir(id)
        {
            state.not_only_read(id)?;
        }

        let (id, file) = match made {
            Ok(file) => (file::file_id(&file), Some(file)),
            Err(id) if options.truncates() => {
                let file = state.writable(id, false)?;
                file::truncate(&file, state.now())?;
                (id, Some(file))
            }
            Err(id) => (id, state.ready(id)?),
        };

        let open = state.open_name(path)?;
        let (backing, _) = self.opening(state, id, open, path);
        let file = file::handle(
            file,
            options.reads(),
            options.appends(),
            Platform::Windows,
            backing,
        );
        Ok(self.checked(file))
    }

    /// Open a file for as long as what is returned is kept. That locks the
    /// filesystem when it is dropped, so it takes the lock that is held.
    fn opening(
        &self,
        mut state: MutexGuard<'_, State<L>>,
        id: NodeId,
        open: Open,
        path: &Path,
    ) -> (Opened<L>, Copied<L::Origin>) {
        let locked = state.lock_of(id);
        let copied = state.held.hold(id);
        drop(state);

        let opened = Opened {
            fs: self.clone(),
            id,
            path: path.to_path_buf(),
            locked,
            _open: open,
        };

        (opened, copied)
    }

    pub(crate) fn create_new(&self, path: &Path) -> io::Result<File> {
        self.create_with(path, file::memory(Vec::new()))
    }

    /// What is not relative is made whole, and whether it is a link to a
    /// directory is by what it leads to now.
    pub(crate) fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.symlink_with(target, path, None)
    }

    /// Make a link that is to a directory or not, whatever it leads to now.
    pub(crate) fn symlink_as(&self, target: &Path, path: &Path, dir: bool) -> io::Result<()> {
        self.symlink_with(target, path, Some(dir))
    }

    fn symlink_with(&self, target: &Path, path: &Path, as_dir: Option<bool>) -> io::Result<()> {
        let (anchor, cursor) = path::read_target(target)?;
        self.change(|| OperationKind::Symlink {
            target: target.to_path_buf(),
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        let (dir, name) = match state.vacant_file(path) {
            // Where there is a directory, Windows says that access is denied
            // rather than that something is there.
            Err(e)
                if e.kind() == ErrorKind::AlreadyExists
                    && state.rules.errors
                    && path::trailing(path) =>
            {
                return error(ErrorKind::PermissionDenied);
            }
            result => result?,
        };

        if state.trailing(path) {
            return error(ErrorKind::NotADirectory);
        }

        let target: Arc<Path> = match anchor {
            Anchor::Relative => target.into(),
            anchor => state.locate_at(target, &anchor, cursor)?.write().into(),
        };

        let is_dir = as_dir.unwrap_or_else(|| {
            let found = state.root_of(dir).and_then(|mut root| {
                let mut at = dir;
                let mut steps = Walking::empty();
                state.follow(target.clone(), &mut root, &mut at, &mut steps, &mut ())?;
                state.walk_on(&mut root, at, steps, true, false, 0, &mut ())
            });

            matches!(found, Ok(Walked::At(id)) if state.is_dir(id))
        });

        let link = Link {
            target,
            device: state.dir(dir)?.device,
            dir: is_dir,
            only_read: false,
            attributes: None,
            times: LinkTimes::new(state.now()),
        };

        let id = state.insert(Node::Symlink(common::next_id(), link));
        state.name(dir, name.name().into(), id)
    }

    pub(crate) fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.change(|| OperationKind::HardLink {
            original: original.to_path_buf(),
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let id = state.resolve(original, false)?;

        if state.is_dir_like(id) {
            return error(ErrorKind::PermissionDenied);
        }

        // Which Windows looks at before what is there, and what is not a
        // directory is where what it is in is.
        if state.devices > 0 {
            let (original_dir, _) = state.parent(original)?;
            let (dir, _) = state.parent(path)?;
            state.same_filesystem(original_dir, dir)?;
        }

        let (dir, name) = state.vacant(path)?;
        state.renamed(id)?;
        state.name(dir, name.name().into(), id)
    }

    /// Set whether what is at a path can only be read, which is the link itself
    /// if it is one.
    pub(crate) fn set_only_read(&self, path: &Path, only_read: bool) -> io::Result<()> {
        self.change(|| OperationKind::SetOnlyRead {
            path: path.to_path_buf(),
            only_read,
        })?;
        let mut state = guard(&self.state);
        let id = state.resolve(path, false)?;
        state.set_only_read(id, only_read)
    }

    /// Set whether what is at a path is hidden, which is the link itself if it is
    /// one.
    pub(crate) fn set_hidden(&self, path: &Path, hidden: bool) -> io::Result<()> {
        let mut state = guard(&self.state);
        let id = state.resolve(path, false)?;
        state.set_hidden(id, hidden)
    }

    pub(crate) fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.change(|| OperationKind::Copy {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant_file(to)?;
        let id = state.resolve(from, true)?;

        let data = match state.find(id)? {
            Node::File(file, _) => guard(file).data.clone(),
            Node::Below(_, origin, Kind::File) => {
                MemoryData::Base(*origin, state.lower.metadata(*origin)?.len())
            }
            Node::Below(..) => return error(ErrorKind::InvalidInput),
            _ => return error(ErrorKind::IsADirectory),
        };

        if state.trailing(to) {
            return error(ErrorKind::NotADirectory);
        }

        // Nothing is read from one that is empty, so it can be copied while it is
        // locked.
        if state.len(id)? > 0 {
            let locked = state.lock_of(id);
            state.unlocked(&locked, Access::Read)?;
        }

        let metadata = state.metadata(id)?;

        // What it is a copy of is relied on, which goes for a copy of a copy
        // as well.
        if let MemoryData::Base(origin, _) = &data {
            state.lower.rely(Rely::Node(*origin))?;
        }

        let id = common::next_id();
        let known = state.known(id, state.dir(dir)?.device);
        let copy = file::new_file(known, data, state.now(), Platform::Windows);

        {
            let mut copy = guard(&copy);
            copy.only_read = metadata.only_read;
            copy.attributes = metadata.attributes;
        }

        let id = state.insert(Node::File(copy, None));
        state.name(dir, name.name().into(), id)
    }

    /// Which replaces anything but a directory, or a link to one.
    pub(crate) fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename_as(from, to, Replaces::Writable)
    }

    /// Rename something if nothing else is at `to`.
    pub(crate) fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename_as(from, to, Replaces::Nothing)
    }

    /// Rename something over a file, also if that can only be read.
    pub(crate) fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename_as(from, to, Replaces::Any)
    }

    fn rename_as(&self, from: &Path, to: &Path, replaces: Replaces) -> io::Result<()> {
        self.change(|| OperationKind::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let (from_dir, from_given) = state.parent(from)?;
        let Some(from_id) = state.lookup(from_dir, from_given.name(), true)? else {
            return error(ErrorKind::NotFound);
        };

        state.ends(from, from_id)?;

        // Which Windows says is not valid, rather than not there.
        let into_file = if state.rules.errors {
            ErrorKind::InvalidInput
        } else {
            ErrorKind::NotFound
        };

        let (to_dir, to_given) = state.parent_or(to, into_file)?;
        state.same_filesystem(from_dir, to_dir)?;
        let existing = state.lookup(to_dir, to_given.name(), true)?;

        let from_name = state.stored(from_dir, from_given.name())?;
        let to_name = Name::from(to_given.name());

        let existing = match existing {
            Some(id) => Some((state.stored(to_dir, to_given.name())?, id)),
            None => None,
        };

        let same = existing
            .as_ref()
            .is_some_and(|(name, _)| from_dir == to_dir && *name == from_name);

        // What is moved is not in its own way, also by another name of the same
        // file.
        if replaces == Replaces::Nothing
            && !same
            && let Some((_, id)) = &existing
            && (state.is_dir_like(*id) || !state.is_same_file(from_id, *id)?)
        {
            return error(ErrorKind::AlreadyExists);
        }

        // What something in it is open keeps where it is, also from being called
        // by another case.
        if state.rules.open
            && (from_dir != to_dir || from_name != to_name)
            && state.has_open(from_id)
        {
            return error(ErrorKind::PermissionDenied);
        }

        // The same name, which can be written with another case.
        if same {
            if to_name != from_name {
                if state.is_added(from_id) {
                    return error(ErrorKind::ResourceBusy);
                }

                state.renamed(from_id)?;
                state.unname(from_dir, &from_name)?;
                state.name(from_dir, to_name.clone(), from_id)?;
                state.moved_open(&(from_dir, from_name), (from_dir, to_name));
            }

            return Ok(());
        }

        // Into itself, which Windows denies.
        if state.is_dir(from_id) && state.within(to_dir, from_id)? {
            return error(ErrorKind::PermissionDenied);
        }

        if state.is_added(from_id) {
            return error(ErrorKind::ResourceBusy);
        }

        if let Some((_, id)) = &existing
            && state.is_dir_like(*id)
        {
            return error(ErrorKind::PermissionDenied);
        }

        // Which another name of the same file is not replaced by.
        if replaces != Replaces::Any
            && let Some((_, id)) = &existing
            && !state.is_same_file(from_id, *id)?
        {
            state.not_only_read(*id)?;
        }

        // Another name of the same file is not replaced by anything else.
        if state.rules.open
            && let Some((name, id)) = &existing
            && state.is_open(to_dir, name)
            && !state.is_same_file(from_id, *id)?
        {
            return error(ErrorKind::PermissionDenied);
        }

        state.renamed(from_id)?;

        if let Some((name, there)) = &existing {
            state.renamed(*there)?;

            if *name != to_name {
                state.unname(to_dir, name)?;
            }
        }

        state.name(to_dir, to_name.clone(), from_id)?;
        state.unname(from_dir, &from_name)?;
        state.moved_open(&(from_dir, from_name), (to_dir, to_name));
        state.prune();
        Ok(())
    }

    /// Which Windows can't do.
    #[expect(clippy::unused_self, reason = "the same as on other platforms")]
    pub(crate) fn exchange(&self, _: &Path, _: &Path) -> io::Result<()> {
        error(ErrorKind::Unsupported)
    }

    /// Which a directory, or a link to one, can't be removed by.
    pub(crate) fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.change(|| OperationKind::RemoveFile {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let (dir, name, id) = state.entry(path)?;

        if state.is_dir_like(id) {
            return error(ErrorKind::PermissionDenied);
        }

        state.renamed(id)?;
        state.unname(dir, name.name())?;
        state.prune();
        Ok(())
    }

    /// Which also removes a link to a directory.
    pub(crate) fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.change(|| OperationKind::RemoveDir {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let (dir, name, id) = state.entry(path)?;

        if !state.is_dir_like(id) {
            return error(ErrorKind::NotADirectory);
        }

        if state.is_added(id) {
            return error(ErrorKind::ResourceBusy);
        }

        // Unlike a file, which std removes anyway.
        state.not_only_read(id)?;

        if state.is_dir(id) && !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.renamed(id)?;
        state.emptied(id)?;
        state.unname(dir, name.name())?;
        state.prune();
        Ok(())
    }
}

/// What renaming something replaces.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Replaces {
    Nothing,
    /// Files that do not only allow being read.
    Writable,
    /// Files, also those that can only be read.
    Any,
}

/// A file that is open, by what it is in a filesystem, which keeps it even if it
/// loses its name, see [`Held`].
struct Opened<L>
where
    L: Lower<Unit = u16>,
{
    fs: Upper<L>,
    id: NodeId,
    /// What it was opened by, whatever it is called by now.
    path: PathBuf,
    /// Kept since the file can be open for longer than it has a name.
    locked: Arc<Locked>,
    _open: Open,
}

impl<L> Drop for Opened<L>
where
    L: Lower<Unit = u16>,
{
    fn drop(&mut self) {
        guard(&self.fs.state).release(self.id);
    }
}

impl<L> file::Backing for Opened<L>
where
    L: Lower<Unit = u16>,
{
    type Origin = L::Origin;

    fn change(&self) -> io::Result<()> {
        self.fs.change(|| OperationKind::Write {
            path: self.path.clone(),
        })
    }

    fn access(&self, access: Access) -> io::Result<()> {
        guard(&self.fs.state).unlocked(&self.locked, access)
    }

    fn now(&self) -> Time {
        guard(&self.fs.state).now()
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        self.fs.change(|| OperationKind::SetTimes {
            path: self.path.clone(),
            times,
        })?;
        guard(&self.fs.state).set_times(self.id, times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        let only_read = permissions.on_windows().readonly();
        self.fs.change(|| OperationKind::SetOnlyRead {
            path: self.path.clone(),
            only_read,
        })?;
        guard(&self.fs.state).set_only_read(self.id, only_read)
    }

    fn writable(&self) -> io::Result<SharedFile<L::Origin>> {
        guard(&self.fs.state).writable(self.id, true)
    }

    fn ready(&self) -> io::Result<Option<SharedFile<L::Origin>>> {
        guard(&self.fs.state).ready(self.id)
    }

    fn open(&self) -> io::Result<File> {
        guard(&self.fs.state).read(self.id)
    }

    fn len(&self) -> io::Result<u64> {
        guard(&self.fs.state).len(self.id)
    }

    fn metadata(&self) -> io::Result<Stat> {
        guard(&self.fs.state).metadata(self.id)
    }
}

/// The null device, which throws away what is written to it and has nothing
/// in it to read.
struct Null;

impl Io for Null {
    fn read(&self, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }

    fn read_at(&self, _: &mut [u8], _: u64) -> io::Result<usize> {
        Ok(0)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    fn seek(&self, _: io::SeekFrom) -> io::Result<u64> {
        Ok(0)
    }

    fn sync_all(&self) -> io::Result<()> {
        Ok(())
    }

    fn sync_data(&self) -> io::Result<()> {
        Ok(())
    }

    fn set_len(&self, _: u64) -> io::Result<()> {
        Ok(())
    }

    /// Which a device has nothing of that a file has.
    fn metadata(&self) -> io::Result<Stat> {
        error(ErrorKind::Unsupported)
    }

    fn set_times(&self, _: Times) -> io::Result<()> {
        error(ErrorKind::Unsupported)
    }

    fn set_permissions(&self, _: AnyPermissions) -> io::Result<()> {
        error(ErrorKind::Unsupported)
    }
}
