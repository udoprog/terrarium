//! A filesystem in memory which behaves like one on Unix, where paths are
//! bytes, there is one root, and going up is done by what is there.
//!
//! It can be the upper layer of an overlay, where a directory that came from
//! the lower layer looks up what it does not have there, see [`Lower`].
//! Whatever has a name is a node in memory, and something from the lower
//! layer that is not a directory stays there, see [`Node::Below`].

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex, MutexGuard};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use core::iter::FusedIterator;
use core::ops::Bound;

use terrarium_core::backend::AnyPermissions;

use crate::Capabilities;
use crate::clock::Clock;
use crate::metadata::{Owner, Stat};
use crate::operation::OperationKind;
use crate::shared::mode;
use crate::shared::{MAX_FOLLOW, Platform, error, filesystem_loop, guard};
#[cfg(feature = "memory")]
use crate::shared::{no_quota, no_quotas};
use crate::time::{Time, Times};
use crate::unix::path::{self, Last, Step};
use crate::unix::{Path, PathBuf};
use crate::{File, FileId, Kind, Lock, unix};

use crate::memory::common::{self, Before, Faults, Hold, LinkTimes, Locked, NodeId};
use crate::memory::file::{self, Access, Copied, Held, MemoryData, SharedFile};
use crate::memory::lower::{Fresh, Lower, NoLower, Rely};

#[cfg(feature = "memory")]
use super::mount::{Content, Mount, Mounted, VirtualEntry, VirtualPath};
use super::rules::{Rules, TrailingSeparators};
#[cfg(feature = "memory")]
use super::settings::{self, QuotaConfig, Settings};
#[cfg(feature = "memory")]
use crate::unix::procfs::ProcFs;
#[cfg(feature = "memory")]
use crate::unix::sysfs::SysFs;
#[cfg(feature = "memory")]
use crate::unix::{DiskQuota, StatFs, StatVfs};

type Name = Box<[u8]>;

/// Clones refer to the same filesystem.
pub(crate) struct Upper<L = NoLower<u8>>
where
    L: Lower<Unit = u8>,
{
    state: Arc<Mutex<State<L>>>,
}

impl<L> Clone for Upper<L>
where
    L: Lower<Unit = u8>,
{
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

enum DirTarget {
    Node(NodeId),
    #[cfg(feature = "memory")]
    Virtual(VirtualPath),
}

/// A directory that is being read. It keeps no listing of its own: every entry
/// is looked up in the filesystem when it is read, after the name that was
/// read last, so what is added or removed in the meantime is seen as it would
/// be by reading the directory again from there.
pub(crate) struct ReadDir<L>
where
    L: Lower<Unit = u8>,
{
    upper: Upper<L>,
    /// The directory, until everything in it has been read.
    dir: Option<DirTarget>,
    /// The name that was read last.
    after: Option<Name>,
}

impl<L> Iterator for ReadDir<L>
where
    L: Lower<Unit = u8>,
{
    type Item = io::Result<(Name, crate::unix::FileType)>;

    fn next(&mut self) -> Option<Self::Item> {
        let dir = self.dir.as_ref()?;
        let next = guard(&self.upper.state).next_child_target(dir, self.after.as_deref());

        let Some((name, kind)) = next else {
            self.dir = None;
            return None;
        };

        self.after = Some(name.clone());
        Some(Ok((name, crate::unix::FileType::from_kind(kind))))
    }
}

impl<L> FusedIterator for ReadDir<L> where L: Lower<Unit = u8> {}

/// The longest that a name can be, in bytes.
const NAME_MAX: usize = 255;

impl Default for Upper {
    fn default() -> Self {
        let memory = Self::on(NoLower::default(), Rules::default());
        guard(&memory.state).opened = Some(Vec::new());
        memory
    }
}

struct State<L>
where
    L: Lower<Unit = u8>,
{
    /// Every live node, including the root and nodes no longer reachable
    /// through a directory entry until they are pruned.
    nodes: HashMap<NodeId, Node<L::Origin>>,
    root: NodeId,
    /// Whether the root has been looked for in the lower layer.
    rooted: bool,
    /// The current directory, written from the root without links.
    current: Arc<Path>,
    /// The same, which it still is once it is called something else.
    current_id: NodeId,
    /// Relative components inside a virtual mount when the current directory
    /// lies below a mountpoint.
    #[cfg(feature = "memory")]
    current_virtual: Option<Vec<Name>>,
    /// Virtual mounts attached to mountpoint directories.
    #[cfg(feature = "memory")]
    mounts: HashMap<NodeId, Mounted>,
    /// What filesystems have been set up to be, by the device that they are on.
    #[cfg(feature = "memory")]
    settings: HashMap<u64, Settings>,
    locks: HashMap<NodeId, Arc<Locked>>,
    /// How many names here lead to a [`Node::Below`] that has been given or lost
    /// any since it was found, which is by one.
    names: HashMap<NodeId, u64>,
    /// How many names lead to each node, other than the root.
    named: HashMap<NodeId, usize>,
    /// What has lost its last name since it was last pruned, which can have
    /// another one by now.
    unnamed: Vec<NodeId>,
    /// What each of the names of a file that has more than one in the lower
    /// layer is here, by what the file is known as there. It is in memory either
    /// by all of them or by none.
    shared: HashMap<FileId, HashSet<NodeId>>,
    /// What is open, which stays for as long as it is, even without a name.
    held: Held<L::Origin>,
    faults: Faults<Upper<L>, PathBuf>,
    /// Every file that has been opened to read it, if that is kept, which it
    /// only is where it can be taken again.
    opened: Option<Vec<PathBuf>>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made, and things can't be exchanged.
    basic: bool,
    /// How many other filesystems have been added, which are each on a device
    /// of their own from 1 up. What is below is only ever on its own.
    devices: u64,
    /// How it treats what platforms differ on.
    rules: Rules,
    /// Where the time comes from, unless the lower layer has a clock.
    clock: Clock,
    lower: L,
}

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
    /// have one name, and itself for the root.
    parent: NodeId,
    /// The device that the filesystem that it is in is on, which is another
    /// one than what it is in is on if it is the root of that filesystem.
    device: u64,
    /// What it is called in the directory that it is in, if it was given that
    /// name here.
    name: Name,
    /// The directory in the lower layer that what is not here is looked up in.
    pub(crate) origin: Option<O>,
    pub(crate) entries: BTreeMap<Name, Slot>,
    /// Its permission bits, unless it is in the lower layer, if it was given
    /// them rather than those that a directory gets.
    pub(crate) mode: Option<u32>,
    /// Who it belongs to, unless it is in the lower layer.
    owner: Option<Owner>,
    /// When something was last given or lost a name in it, unless it is in
    /// the lower layer and nothing has been since, when it is the time there.
    pub(crate) time: Option<Time>,
    /// When it was set to have been last modified, unless something has been
    /// given or lost a name in it since.
    pub(crate) stamp: Option<Time>,
    /// When something else about it was last changed, such as its name or
    /// permission bits, unless `time` is later.
    changed: Option<Time>,
    /// When it was made, unless it is in the lower layer.
    pub(crate) created: Option<Time>,
    /// When it was set to have been created.
    pub(crate) birth: Option<Time>,
}

pub(crate) struct Link {
    /// What it leads to, which is what it reads as.
    pub(crate) target: Arc<Path>,
    /// The device that it is on.
    device: u64,
    owner: Owner,
    /// How many names it has.
    nlink: u64,
    /// When it was made, and when it was last changed.
    pub(crate) times: LinkTimes,
}

/// What a name in a directory is.
#[derive(Clone, Copy)]
pub(crate) enum Slot {
    At(NodeId),
    /// There is nothing by that name, whatever the lower layer has.
    Gone,
}

impl<O> Node<O>
where
    O: Copy,
{
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(dir) => dir.id,
            Self::Symlink(id, ..) | Self::Below(id, ..) => *id,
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

/// A directory that is made in `parent`, which is on `device`, with `mode` if it
/// is given one.
fn made_dir<O>(parent: NodeId, device: u64, mode: Option<u32>, now: Time) -> Node<O> {
    let mut node = dir(common::next_id(), parent, None, Some(now));

    if let Node::Dir(created) = &mut node {
        created.device = device;
        created.mode = mode;
    }

    node
}

/// A directory, which has a time unless it is in the lower layer.
fn dir<O>(id: NodeId, parent: NodeId, origin: Option<O>, time: Option<Time>) -> Node<O> {
    Node::Dir(Dir {
        id,
        parent,
        device: 0,
        name: Name::default(),
        owner: origin.is_none().then(Owner::process),
        time,
        stamp: None,
        changed: None,
        created: time,
        birth: None,
        origin,
        entries: BTreeMap::new(),
        mode: None,
    })
}

/// What is left of the steps of a walk: where the symbolic links that have
/// been followed lead, the last one first, then the current directory, and
/// then the path. Nothing is allocated unless a link is followed, and what it
/// leads to is shared rather than copied.
struct Walking<'p> {
    links: Vec<(Arc<Path>, usize)>,
    current: Option<(Arc<Path>, usize)>,
    path: &'p Path,
    /// Whether a file is made if nothing is where the steps lead, which can't
    /// be where a link says that a directory is.
    creating: bool,
}

/// Where the name of a step is.
enum Here<'p> {
    Path(&'p [u8]),
    Shared(Arc<Path>, usize, usize),
}

impl Here<'_> {
    fn name(&self) -> &[u8] {
        match self {
            Self::Path(name) => name,
            Self::Shared(path, start, end) => path.as_bytes().get(*start..*end).unwrap_or_default(),
        }
    }

    /// Whether anything comes after the name where a link leads, which is only
    /// separators if it is the last one.
    fn trailing(&self) -> bool {
        match self {
            Self::Path(..) => false,
            Self::Shared(path, _, end) => *end < path.as_bytes().len(),
        }
    }
}

enum Next<'p> {
    Name(Here<'p>),
    Parent,
    Current,
}

/// A resolved location: either a node in `State::nodes` or a virtual entry
/// strictly beneath a virtual mountpoint.
#[derive(Clone)]
enum Location {
    Node(NodeId),
    #[cfg(feature = "memory")]
    Virtual(VirtualPath),
}

impl Location {
    #[cfg_attr(
        not(feature = "memory"),
        allow(
            clippy::unnecessary_wraps,
            reason = "Virtual variant exists when feature \"memory\" is enabled"
        )
    )]
    fn node(&self) -> Option<NodeId> {
        match self {
            Self::Node(id) => Some(*id),
            #[cfg(feature = "memory")]
            Self::Virtual(..) => None,
        }
    }
}

/// Where a walk ends up.
enum Walked<'p> {
    At(Location),
    /// Only the last name is not there, which is this one in this directory.
    Missing(NodeId, Here<'p>),
    /// Only the last name is not there, and its parent lies inside a read-only
    /// virtual mount.
    #[cfg(feature = "memory")]
    MissingVirtual,
}

impl<'p> Walking<'p> {
    /// The steps of a path, which start from `current` if it is relative.
    fn new(path: &'p Path, current: &Arc<Path>) -> Self {
        Self {
            links: Vec::new(),
            current: (!path::is_absolute(path)).then(|| (current.clone(), 0)),
            path,
            creating: false,
        }
    }

    /// The steps of a path that start from where it is.
    fn from_here(path: &'p Path) -> Self {
        Self {
            links: Vec::new(),
            current: None,
            path,
            creating: false,
        }
    }

    fn shared((path, at): &mut (Arc<Path>, usize)) -> Option<Next<'p>> {
        let (start, end) = path::part(path::tail(path, *at))?;
        let (start, end) = (at.saturating_add(start), at.saturating_add(end));
        *at = end;

        Some(match path::step(path::tail(path, start))?.0 {
            Step::Name(..) => Next::Name(Here::Shared(path.clone(), start, end)),
            Step::Parent => Next::Parent,
            Step::Current => Next::Current,
        })
    }

    fn next(&mut self) -> Option<Next<'p>> {
        while let Some(link) = self.links.last_mut() {
            match Self::shared(link) {
                Some(next) => return Some(next),
                None => _ = self.links.pop(),
            }
        }

        if let Some(current) = &mut self.current {
            match Self::shared(current) {
                Some(next) => return Some(next),
                None => self.current = None,
            }
        }

        let (step, rest) = path::step(self.path)?;
        self.path = rest;

        Some(match step {
            Step::Name(name) => Next::Name(Here::Path(name)),
            Step::Parent => Next::Parent,
            Step::Current => Next::Current,
        })
    }

    /// Whether there are steps left.
    fn more(&self) -> bool {
        let shared = |(path, at): &(Arc<Path>, usize)| path::part(path::tail(path, *at)).is_some();
        self.links.iter().any(shared)
            || self.current.as_ref().is_some_and(shared)
            || path::part(self.path).is_some()
    }

    /// Follow a symbolic link, which leads on from where it is.
    fn follow(&mut self, target: Arc<Path>) {
        self.links.push((target, 0));
    }
}

/// What a walk writes down of the path that it takes without links, if
/// anything.
trait Trail {
    /// Whether it writes anything down.
    fn wants(&self) -> bool;
    fn push(&mut self, name: &[u8]);
    fn pop(&mut self);
    fn clear(&mut self);
}

impl Trail for () {
    fn wants(&self) -> bool {
        false
    }

    fn push(&mut self, _: &[u8]) {}
    fn pop(&mut self) {}
    fn clear(&mut self) {}
}

/// A path written from the root, which is empty for the root.
impl Trail for PathBuf {
    fn wants(&self) -> bool {
        true
    }

    fn push(&mut self, name: &[u8]) {
        path::push_name(self, name);
    }

    fn pop(&mut self) {
        path::pop_name(self);
    }

    fn clear(&mut self) {
        path::clear(self);
    }
}

impl<L> State<L>
where
    L: Lower<Unit = u8>,
{
    fn new(lower: L, rules: Rules) -> Self {
        let root = common::next_id();
        let clock = Clock::system();
        let now = lower.now().unwrap_or_else(|| clock.now());

        Self {
            nodes: HashMap::from([(root, dir(root, root, None, Some(now)))]),
            root,
            rooted: false,
            current: Arc::from(Path::new("/")),
            current_id: root,
            #[cfg(feature = "memory")]
            current_virtual: None,
            #[cfg(feature = "memory")]
            mounts: HashMap::new(),
            #[cfg(feature = "memory")]
            settings: HashMap::new(),
            locks: HashMap::new(),
            names: HashMap::new(),
            named: HashMap::new(),
            unnamed: Vec::new(),
            shared: HashMap::new(),
            held: Held::new(),
            faults: Faults::default(),
            opened: None,
            looked: 0,
            basic: false,
            devices: 0,
            rules,
            clock,
            lower,
        }
    }

    /// The time that a change gets.
    fn now(&self) -> Time {
        self.lower.now().unwrap_or_else(|| self.clock.now())
    }

    /// Set the times of something that is there.
    fn set_times(&mut self, id: NodeId, times: Times) -> io::Result<()> {
        if times.created.is_some() && !self.rules.set_created {
            return error(ErrorKind::Unsupported);
        }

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
                dir.changed = None;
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

    /// Set the permission bits of something that is there.
    fn set_mode(&mut self, id: NodeId, mode: u32) -> io::Result<()> {
        let mode = mode & mode::BITS;
        let now = self.now();

        match self.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => file::set_mode(file, mode, now),
            Some(Node::Dir(dir)) => {
                match dir.origin {
                    Some(origin) => self.lower.set_mode(origin, mode)?,
                    None => dir.mode = Some(mode),
                }

                dir.changed = Some(now);
            }
            Some(Node::Below(_, origin, _)) => self.lower.set_mode(*origin, mode)?,
            _ => return error(ErrorKind::NotFound),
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

    /// Whether `id` is a virtual mountpoint directory.
    #[cfg(feature = "memory")]
    fn is_mount(&self, id: NodeId) -> bool {
        self.mounts.contains_key(&id)
    }

    #[cfg(not(feature = "memory"))]
    #[allow(clippy::unused_self, reason = "matches feature = \"memory\" signature")]
    fn is_mount(&self, _: NodeId) -> bool {
        false
    }

    /// Whether `location` is a virtual mountpoint or lies inside one.
    fn is_virtual_dir(&self, location: &Location) -> bool {
        match location.node() {
            Some(id) => self.is_mount(id),
            None => true,
        }
    }

    /// Return the mutable node ID for `location`, or `PermissionDenied` if it
    /// is a virtual mountpoint or inside a virtual mount.
    fn mutable_node(&self, location: &Location) -> io::Result<NodeId> {
        match location.node() {
            Some(id) if !self.is_mount(id) => Ok(id),
            _ => error(ErrorKind::PermissionDenied),
        }
    }

    /// Whether `location` refers to a directory.
    fn is_location_dir(&self, location: &Location) -> bool {
        match location {
            Location::Node(id) => self.is_dir(*id),
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => self
                .mounts
                .get(&vp.mount)
                .and_then(|mount| mount.lookup(&vp.components))
                .is_some_and(|entry| entry.kind() == Kind::Dir),
        }
    }

    /// The device ID of a directory `location`.
    fn location_dir_device(&self, location: &Location) -> io::Result<u64> {
        match location {
            Location::Node(id) => Ok(self.dir(*id)?.device),
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => Ok(self.dir(vp.mount)?.device),
        }
    }

    /// Fails unless two directory locations are on the same filesystem.
    fn same_filesystem_loc(&self, a: &Location, b: &Location) -> io::Result<()> {
        if self.location_dir_device(a)? != self.location_dir_device(b)? {
            return error(ErrorKind::CrossesDevices);
        }

        Ok(())
    }

    /// Look up `name` inside a virtual mount directory (`Location::Node(mount)`
    /// or `Location::Virtual(vp)`).
    #[cfg(feature = "memory")]
    fn mount_child(&self, dir: &Location, name: &[u8]) -> Option<(VirtualPath, VirtualEntry)> {
        let (mount_id, mut components) = match dir {
            Location::Node(id) if self.mounts.contains_key(id) => (*id, Vec::new()),
            Location::Virtual(vp) => (vp.mount, vp.components.clone()),
            Location::Node(..) => return None,
        };

        components.push(Name::from(name));
        let entry = self.mounts.get(&mount_id)?.lookup(&components)?;
        Some((
            VirtualPath {
                mount: mount_id,
                components,
            },
            entry,
        ))
    }

    /// What is in a virtual entry, and what is known about it.
    #[cfg(feature = "memory")]
    fn virtual_metadata(&mut self, vp: &VirtualPath) -> io::Result<(Content, Stat)> {
        let device = self.dir(vp.mount)?.device;
        let now = || self.lower.now().unwrap_or_else(|| self.clock.now());

        self.mounts
            .get_mut(&vp.mount)
            .and_then(|mount| mount.metadata(&vp.components, device, now))
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    /// What is known about what is at `location`.
    fn location_metadata(&mut self, location: &Location) -> io::Result<Stat> {
        match location {
            Location::Node(id) => {
                let metadata = self.metadata(*id)?;

                // A mountpoint has the times of what is mounted there.
                #[cfg(feature = "memory")]
                if let Some(mount) = self.mounts.get_mut(id) {
                    let now = || self.lower.now().unwrap_or_else(|| self.clock.now());

                    if let Some((_, seen)) = mount.observe(&[], now) {
                        return Ok(Stat {
                            changed: seen.modified,
                            modified: seen.modified,
                            ..metadata
                        });
                    }
                }

                Ok(metadata)
            }
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => Ok(self.virtual_metadata(vp)?.1),
        }
    }

    /// What is mounted where `location` is, if it is in a virtual mount.
    #[cfg(feature = "memory")]
    fn mounted(&self, location: &Location) -> Option<&Mounted> {
        self.mounts.get(match location {
            Location::Node(id) => id,
            Location::Virtual(vp) => &vp.mount,
        })
    }

    /// The device of the filesystem that `location`, which is not a symbolic
    /// link, is on.
    #[cfg(feature = "memory")]
    fn location_device(&self, location: &Location) -> io::Result<u64> {
        if let Location::Node(id) = location
            && let Node::File(file, _) = self.find(*id)?
        {
            return Ok(unix::Metadata::from(file::file_metadata(file)).dev());
        }

        self.location_dir_device(location)
    }

    /// How many bytes the files on a device take, or only those of a user. One
    /// with several names is one node, and one that is only still open is there
    /// until it is closed.
    #[cfg(feature = "memory")]
    fn used(&self, device: u64, uid: Option<u32>) -> u64 {
        self.nodes
            .values()
            .filter_map(|node| match node {
                Node::File(file, _) => Some(file::file_metadata(file)),
                _ => None,
            })
            .filter(|stat| uid.is_none_or(|uid| stat.owner.is_some_and(|owner| owner.uid == uid)))
            .filter(|stat| unix::Metadata::from(*stat).dev() == device)
            .fold(0, |used, stat| {
                used.saturating_add(settings::allocated(stat.len()))
            })
    }

    /// Whether something is the root of a filesystem that has been added, which
    /// it is busy being.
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

    /// The root, which is the one in the lower layer if there is one.
    fn root(&mut self) -> io::Result<NodeId> {
        if !self.rooted {
            let origin = self.lower.root(b"/")?;
            self.dir_mut(self.root)?.origin = origin;
            self.rooted = true;
        }

        Ok(self.root)
    }

    /// Give something a name in a directory, which replaces what the
    /// directory has by a name that differs only by case where case does not
    /// matter, so that it is written like this from now on.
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
        let had = self.entry_of(found, &name);
        let had = had.map(|(had, slot)| (had.clone(), slot));

        if let Some(origin) = found.origin {
            self.lower.rely(Rely::Inside(origin))?;

            // It has been looked for, so if it is not here it is not there.
            if had.is_none() {
                self.lower.rely(Rely::Vacant(origin, name.clone()))?;
            }
        }

        if let Some((had, _)) = &had {
            self.take(dir, had)?;
        }

        self.put(dir, name.clone(), Slot::At(id))?;
        self.linked(id, 1);

        if let Some((_, Slot::At(replaced))) = had {
            self.linked(replaced, -1);
        }

        self.touched(dir)?;

        if let Some(Node::Dir(named)) = self.nodes.get_mut(&id) {
            named.parent = dir;
            named.name = name;
        }

        Ok(())
    }

    /// Take away a name in a directory, which can be written with another case
    /// than it has there.
    fn unname(&mut self, dir: NodeId, name: &[u8]) -> io::Result<()> {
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

    /// Count how many more names something has, or fewer. What is in the lower
    /// layer has to be relied on by then.
    fn linked(&mut self, id: NodeId, more: i64) {
        match self.nodes.get_mut(&id) {
            Some(Node::File(file, origin)) => {
                file::linked(file, more);

                if let Some(origin) = origin {
                    self.lower.linked(*origin, more);
                }
            }
            Some(Node::Symlink(_, link)) => {
                link.nlink = link.nlink.saturating_add_signed(more);
            }
            Some(Node::Below(_, origin, _)) => {
                let names = self.names.entry(id).or_insert(1);
                *names = names.saturating_add_signed(more);
                self.lower.linked(*origin, more);
            }
            Some(Node::Dir(..)) | None => {}
        }
    }

    /// Has to come after something has been given or lost a name in a
    /// directory.
    fn touched(&mut self, dir: NodeId) -> io::Result<()> {
        let now = self.now();
        let dir = self.dir_mut(dir)?;
        dir.time = Some(now);
        dir.changed = None;
        dir.stamp = None;
        Ok(())
    }

    /// Take away what a directory has by a name, which can be written with
    /// another case than it has there.
    fn forget(&mut self, dir: NodeId, name: &[u8]) -> io::Result<()> {
        let name = self.stored(dir, name)?;
        self.take(dir, &name)
    }

    /// Set what a directory has by a name, which has to be written like it is
    /// there if it is.
    fn put(&mut self, dir: NodeId, name: Name, slot: Slot) -> io::Result<()> {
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
    fn take(&mut self, dir: NodeId, name: &[u8]) -> io::Result<()> {
        let had = self.dir_mut(dir)?.entries.remove(name);

        if let Some(Slot::At(id)) = had {
            self.unnamed(id);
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
    fn entry_of<'a>(&'a self, dir: &'a Dir<L::Origin>, name: &[u8]) -> Option<(&'a Name, Slot)> {
        let entry = match self.rules.folding() {
            None => dir.entries.get_key_value(name),
            Some(folding) => dir
                .entries
                .iter()
                .find(|(entry, _)| path::same_name(entry, name, folding)),
        };

        entry.map(|(name, slot)| (name, *slot))
    }

    /// What something is called in a directory, or `name` if it is not there.
    fn stored(&self, dir: NodeId, name: &[u8]) -> io::Result<Name> {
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

            if id == self.root {
                return Ok(false);
            }

            id = self.up(id)?;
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
    fn lookup(&mut self, dir: NodeId, name: &[u8], last: bool) -> io::Result<Option<NodeId>> {
        if name.len() > NAME_MAX {
            return error(ErrorKind::InvalidFilename);
        }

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
        self.names.remove(&id);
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
    /// It is still the same file, with as many names as it had and who it
    /// belonged to.
    fn share(
        &mut self,
        id: NodeId,
        origin: L::Origin,
        shared: FileId,
        kept: bool,
    ) -> io::Result<SharedFile<L::Origin>> {
        let metadata = self.lower.metadata(origin)?;
        let file = file::copy_up(shared, origin, &self.lower, kept, Platform::Unix)?;
        guard(&file).owner = metadata.owner;
        let names = metadata.nlink.unwrap_or_default();
        file::linked(&file, 0_i64.saturating_add_unsigned(names));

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
            // Where case does not matter, what is here can be written with
            // another case, which is how it has been given that name.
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

    /// The name and kind of what comes after `after` in a directory target.
    fn next_child_target(&self, dir: &DirTarget, after: Option<&[u8]>) -> Option<(Name, Kind)> {
        match dir {
            DirTarget::Node(id) => self.next_child(*id, after),
            #[cfg(feature = "memory")]
            DirTarget::Virtual(vp) => self
                .mounts
                .get(&vp.mount)?
                .next_child(&vp.components, after),
        }
    }

    /// The name and kind of what comes after `after` in a directory, in the
    /// order that names are kept in, without looking at the lower layer. A
    /// directory that is no longer there has nothing in it.
    fn next_child(&self, dir: NodeId, after: Option<&[u8]>) -> Option<(Name, Kind)> {
        let dir = self.dir(dir).ok()?;
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);

        dir.entries
            .range::<[u8], _>((start, Bound::Unbounded))
            .find_map(|(name, slot)| match slot {
                Slot::At(id) => Some((name.clone(), self.nodes.get(id)?.kind())),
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

    /// What a path leads to, which is nothing if only the last name is not
    /// there. `follow` is whether the last one is followed if it is a link,
    /// and `trail` is given the names that lead there without links.
    fn walk_location(
        &mut self,
        path: &Path,
        follow: bool,
        trail: &mut impl Trail,
    ) -> io::Result<Option<Location>> {
        let root = self.root()?;
        trail.clear();

        // Separators after the last name say that it is a directory, which
        // a link there is followed to see.
        let directory = path::trailing(path);
        let walking = Walking::new(path, &self.current);

        match self.walk_from(Location::Node(root), walking, follow || directory, 0, trail)? {
            Walked::At(loc) if directory && !self.is_location_dir(&loc) => {
                error(ErrorKind::NotADirectory)
            }
            Walked::At(loc) => Ok(Some(loc)),
            Walked::Missing(..) => Ok(None),
            #[cfg(feature = "memory")]
            Walked::MissingVirtual => Ok(None),
        }
    }

    /// What a path leads to, or where a file is to be made if nothing is there,
    /// which is where the last link leads if there are any. Fails for a path
    /// that says that it is a directory.
    fn walk_creating<'p>(&mut self, path: &'p Path) -> io::Result<Walked<'p>> {
        self.creatable(path, false)?;
        let root = self.root()?;
        let mut steps = Walking::new(path, &self.current);
        steps.creating = true;
        self.walk_from(Location::Node(root), steps, true, 0, &mut ())
    }

    /// Step one level up from `current`, updating `trail`.
    fn step_parent(
        &self,
        root: NodeId,
        current: &mut Location,
        trail: &mut impl Trail,
    ) -> io::Result<()> {
        match current {
            Location::Node(id) => {
                if *id != root {
                    trail.pop();
                    *id = self.up(*id)?;
                }
            }
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => {
                trail.pop();
                vp.components.pop();

                if vp.components.is_empty() {
                    let mount = vp.mount;
                    *current = Location::Node(mount);
                }
            }
        }

        Ok(())
    }

    /// Follow a symlink `target`, resetting `current` and `trail` when absolute.
    fn follow_symlink(
        root: NodeId,
        current: &mut Location,
        steps: &mut Walking<'_>,
        followed: &mut usize,
        trail: &mut impl Trail,
        target: Arc<Path>,
    ) -> io::Result<()> {
        *followed = followed.saturating_add(1);

        if *followed > MAX_FOLLOW {
            return Err(filesystem_loop());
        }

        path::check(&target)?;

        if path::is_absolute(&target) {
            *current = Location::Node(root);
            trail.clear();
        }

        steps.follow(target);
        Ok(())
    }

    /// Like [`Self::walk_location`], for steps that start from `start` unless
    /// they are from the root, after `followed` links.
    fn walk_from<'p>(
        &mut self,
        start: Location,
        mut steps: Walking<'p>,
        follow: bool,
        mut followed: usize,
        trail: &mut impl Trail,
    ) -> io::Result<Walked<'p>> {
        let root = self.root()?;

        // Whether a link that is followed to make a file says that it leads to
        // a directory.
        let mut directory = false;

        let mut current = if steps.current.is_some() || path::is_absolute(steps.path) {
            Location::Node(root)
        } else {
            start
        };

        while let Some(step) = steps.next() {
            if !self.is_location_dir(&current) {
                return error(ErrorKind::NotADirectory);
            }

            let name = match step {
                Next::Current => continue,
                Next::Parent => {
                    self.step_parent(root, &mut current, trail)?;
                    continue;
                }
                Next::Name(name) => name,
            };

            let last = !steps.more();

            if steps.creating && last && name.trailing() {
                if !self.macos_separators() {
                    return error(ErrorKind::IsADirectory);
                }

                directory = true;
            }

            #[cfg(feature = "memory")]
            if self.is_virtual_dir(&current) {
                let Some((vp, entry)) = self.mount_child(&current, name.name()) else {
                    return if last && !directory {
                        Ok(Walked::MissingVirtual)
                    } else {
                        error(ErrorKind::NotFound)
                    };
                };

                if let VirtualEntry::Symlink(target) = entry
                    && (follow || !last)
                {
                    Self::follow_symlink(
                        root,
                        &mut current,
                        &mut steps,
                        &mut followed,
                        trail,
                        target,
                    )?;
                    continue;
                }

                if trail.wants() {
                    trail.push(name.name());
                }

                current = Location::Virtual(vp);
                continue;
            }

            let Some(current_id) = current.node() else {
                return error(ErrorKind::NotFound);
            };

            let Some(next) = self.lookup(current_id, name.name(), last)? else {
                return if last && !directory {
                    Ok(Walked::Missing(current_id, name))
                } else {
                    error(ErrorKind::NotFound)
                };
            };

            if self.is_link(next) && (follow || !last) {
                let target = self.target(next)?.ok_or(ErrorKind::InvalidInput)?;
                Self::follow_symlink(root, &mut current, &mut steps, &mut followed, trail, target)?;
                continue;
            }

            if trail.wants()
                && let Some((stored, _)) = self.entry_of(self.dir(current_id)?, name.name())
            {
                trail.push(stored);
            }

            current = Location::Node(next);
        }

        if directory && !self.is_location_dir(&current) {
            return error(ErrorKind::NotADirectory);
        }

        Ok(Walked::At(current))
    }

    /// What a path leads to.
    fn resolve_location(&mut self, path: &Path, follow: bool) -> io::Result<Location> {
        path::check(path)?;

        match self.walk_location(path, follow, &mut ())? {
            Some(loc) => Ok(loc),
            None => error(ErrorKind::NotFound),
        }
    }

    /// What a path leads to, and where that is without links, written from the
    /// root, which is empty for the root.
    fn resolve_traced_location(
        &mut self,
        path: &Path,
        follow: bool,
    ) -> io::Result<(PathBuf, Location)> {
        path::check(path)?;
        let mut trail = PathBuf::default();

        match self.walk_location(path, follow, &mut trail)? {
            Some(loc) => Ok((trail, loc)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// The directory location that the last part of a path is in, what that
    /// part is, and whether separators come after it.
    fn ending_location<'p>(&mut self, path: &'p Path) -> io::Result<(Location, Last<'p>, bool)> {
        let (leading, last, slash) = path::last(path)?;

        let dir = if path::is_empty(leading) {
            self.walk_location(Path::new("."), true, &mut ())?
        } else {
            self.walk_location(leading, true, &mut ())?
        };

        let Some(dir) = dir else {
            return error(ErrorKind::NotFound);
        };

        if !self.is_location_dir(&dir) {
            return error(ErrorKind::NotADirectory);
        }

        Ok((dir, last, slash))
    }

    /// The directory location that the last name of a path is in, and that
    /// name, which fails with `other` if it is not a name.
    fn parent_location<'p>(
        &mut self,
        path: &'p Path,
        other: ErrorKind,
    ) -> io::Result<(Location, &'p [u8], bool)> {
        match self.ending_location(path)? {
            (dir, Last::Name(name), slash) => Ok((dir, name, slash)),
            _ => error(other),
        }
    }

    /// Whether something is called `name` in a directory location.
    fn is_taken(&mut self, dir: &Location, name: &[u8]) -> io::Result<bool> {
        #[cfg(feature = "memory")]
        if self.is_virtual_dir(dir) {
            return Ok(self.mount_child(dir, name).is_some());
        }

        match dir.node() {
            Some(id) => Ok(self.lookup(id, name, true)?.is_some()),
            None => Ok(false),
        }
    }

    /// Where something new is to be made, which a path that says that it is
    /// a directory can't be.
    fn vacant<'p>(&mut self, path: &'p Path) -> io::Result<(NodeId, &'p [u8])> {
        let (dir, name, slash) = self.parent_location(path, ErrorKind::AlreadyExists)?;

        if self.is_taken(&dir, name)? {
            return error(ErrorKind::AlreadyExists);
        }

        if slash {
            return error(ErrorKind::NotFound);
        }

        Ok((self.mutable_node(&dir)?, name))
    }

    /// Whether paths that end with separators are treated like on macOS.
    fn macos_separators(&self) -> bool {
        self.rules.trailing_separators == TrailingSeparators::MacOs
    }

    /// Where what a path leads to is, written from the root without links,
    /// where its last name is a symbolic link that is followed since the
    /// path says that it is a directory. Like on macOS, it is then what the
    /// link leads to that is removed or renamed.
    fn through(&mut self, path: &Path) -> io::Result<Option<PathBuf>> {
        if !self.macos_separators() || !path::trailing(path) {
            return Ok(None);
        }

        let (dir, Last::Name(name), _) = self.ending_location(path)? else {
            return Ok(None);
        };

        let is_symlink = match &dir {
            Location::Node(id) if !self.is_mount(*id) => self
                .lookup(*id, name, true)?
                .is_some_and(|entry| self.is_link(entry)),
            #[cfg(feature = "memory")]
            _ => self
                .mount_child(&dir, name)
                .is_some_and(|(_, entry)| matches!(entry, VirtualEntry::Symlink(..))),
            #[cfg(not(feature = "memory"))]
            _ => false,
        };

        if !is_symlink {
            return Ok(None);
        }

        let (trail, _) = self.resolve_traced_location(path, true)?;
        Ok(Some(path::rooted(trail)))
    }

    /// Where a file can be made by opening it, which is not where a path says
    /// that a directory is, whether or not something is there. Where it is
    /// to be made only if nothing is there, `.` and `..` are something.
    ///
    /// It can be in a virtual mount, where nothing can be made, since what is
    /// there already is found first.
    fn creatable<'p>(
        &mut self,
        path: &'p Path,
        exclusive: bool,
    ) -> io::Result<(Location, &'p [u8])> {
        let dots = if exclusive {
            ErrorKind::AlreadyExists
        } else {
            ErrorKind::IsADirectory
        };

        match self.parent_location(path, dots)? {
            // Like on macOS, what is written as a directory is looked
            // through to see that it is one, and nothing is made where
            // nothing is.
            (_, _, true) if self.macos_separators() => {
                match self.walk_location(path, true, &mut ())? {
                    None => error(ErrorKind::NotFound),
                    Some(..) if exclusive => error(ErrorKind::AlreadyExists),
                    Some(..) => error(ErrorKind::IsADirectory),
                }
            }
            (_, _, true) => error(ErrorKind::IsADirectory),
            (dir, name, false) => Ok((dir, name)),
        }
    }

    fn is_empty(&mut self, id: NodeId) -> io::Result<bool> {
        if !self.is_dir(id) {
            return Ok(false);
        }

        Ok(self.children(id)?.is_empty())
    }

    /// Whether two things are names of the same file.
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
        let now = self.now();

        match self.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => file::renamed(file, now),
            Some(Node::Symlink(_, link)) => link.times.changed = now,
            Some(Node::Below(_, origin, _)) => {
                self.lower.rely(Rely::Node(*origin))?;
                self.lower.rely(Rely::Touch(*origin))?;
            }
            Some(Node::Dir(dir)) => {
                if let Some(origin) = dir.origin {
                    self.lower.rely(Rely::Node(origin))?;
                }

                dir.changed = Some(now);
            }
            None => return error(ErrorKind::NotFound),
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

    /// Everything that has a name.
    fn live(&self) -> HashSet<NodeId> {
        let mut live = HashSet::new();
        let mut queue = Vec::from([self.root]);

        while let Some(id) = queue.pop() {
            if !live.insert(id) {
                continue;
            }

            if let Ok(dir) = self.dir(id) {
                queue.extend(dir.entries.values().filter_map(|slot| match slot {
                    Slot::At(id) => Some(*id),
                    Slot::Gone => None,
                }));
            }
        }

        live
    }

    /// Forget everything that has lost its last name, unless it is open. What
    /// nothing relies on in the lower layer has not lost its name here but
    /// there, where something else can have it by now.
    fn prune(&mut self) {
        while let Some(id) = self.unnamed.pop() {
            if self.named.contains_key(&id) {
                continue;
            }

            self.locks.remove(&id);

            // What is in a directory goes along with it.
            if let Some(Node::Dir(dir)) = self.nodes.get_mut(&id) {
                let mut inside = Vec::new();

                dir.entries.retain(|_, slot| match slot {
                    Slot::At(id) => {
                        inside.push(*id);
                        false
                    }
                    Slot::Gone => true,
                });

                for id in inside {
                    self.unnamed(id);
                }
            }

            if self.held.remove(id) {
                let origin = self.nodes.get(&id).and_then(Node::origin);

                if origin.is_none_or(|origin| self.lower.kept(origin)) {
                    continue;
                }
            }

            self.drop_node(id);
        }
    }

    fn drop_node(&mut self, id: NodeId) {
        self.names.remove(&id);

        if let Some(node) = self.nodes.remove(&id) {
            self.unshare(id, &node);
        }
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

    fn release(&mut self, id: NodeId) {
        if self.held.release(id) {
            self.drop_node(id);
        }
    }

    /// Has to come after a directory has been renamed, which the current one
    /// goes along with if it is that one or in it.
    fn follow_current(&mut self) {
        let mut names = Vec::new();
        let mut id = self.current_id;

        while id != self.root {
            // It has been removed.
            let Ok(dir) = self.dir(id) else {
                return;
            };

            names.push(&*dir.name);
            id = dir.parent;
        }

        names.reverse();
        #[cfg(feature = "memory")]
        if let Some(extra) = &self.current_virtual {
            names.extend(extra.iter().map(|name| &**name));
        }

        self.current = path::from_names(&names).into();
    }

    /// Who a directory that is made here belongs to, which is who has the one
    /// in the lower layer if that is what it becomes.
    fn dir_owner(&self, dir: &Dir<L::Origin>) -> io::Result<Option<Owner>> {
        // Nothing is in the lower layer if the root is not.
        if self.dir(self.root)?.origin.is_none() {
            return Ok(dir.owner);
        }

        let mut names = Vec::new();
        let mut at = dir;

        let origin = loop {
            if let Some(origin) = at.origin {
                break origin;
            }

            names.push(&*at.name);

            // Which is not there if it has been removed while it is open.
            at = match self.dir(at.parent) {
                Ok(parent) if names.len() <= self.nodes.len() => parent,
                _ => return Ok(dir.owner),
            };
        };

        names.reverse();

        let used = || {
            let live = self.live();
            live.into_iter().filter_map(|id| self.origin(id)).collect()
        };

        let becomes = self.lower.becomes(origin, &names, used)?;
        Ok(becomes.map_or(dir.owner, |metadata| metadata.owner))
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
                    (None, time) => common::dir_metadata(
                        self.known(dir.id, dir.device),
                        Some(dir.mode.unwrap_or(mode::DIR)),
                        self.dir_owner(dir)?,
                        time.unwrap_or(Time::UNIX_EPOCH),
                        dir.created,
                    ),
                };

                if let Some(changed) = dir.changed {
                    metadata.changed = changed;
                }

                if let Some(stamp) = dir.stamp {
                    metadata.modified = stamp;
                }

                if let Some(birth) = dir.birth {
                    metadata.created = Some(birth);
                }

                metadata
            }
            Node::Symlink(id, link) => common::link_metadata(
                self.known(*id, link.device),
                link.target.as_bytes().len() as u64,
                Platform::Unix,
                Some(link.owner),
                Some(link.nlink),
                &link.times,
            ),
            Node::File(file, _) => file::file_metadata(file),
            Node::Below(_, origin, _) => self.lower.metadata(*origin)?,
        })
    }

    fn file(&self, id: NodeId) -> io::Result<&SharedFile<L::Origin>> {
        match self.find(id)? {
            Node::File(file, _) => Ok(file),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Make a file where nothing is.
    fn made(
        &mut self,
        path: &Path,
        data: MemoryData<L::Origin>,
    ) -> io::Result<SharedFile<L::Origin>> {
        let (dir, name) = self.creatable(path, true)?;

        if self.is_taken(&dir, name)? {
            return error(ErrorKind::AlreadyExists);
        }

        let dir = self.mutable_node(&dir)?;
        self.made_at(dir, name, data)
    }

    /// Make a file in a directory that has nothing by its name.
    fn made_at(
        &mut self,
        dir: NodeId,
        name: &[u8],
        data: MemoryData<L::Origin>,
    ) -> io::Result<SharedFile<L::Origin>> {
        let id = common::next_id();
        let known = self.known(id, self.dir(dir)?.device);
        let file = file::new_file(known, data, self.now(), Platform::Unix);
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

                let file = file::copy_up(
                    self.lower.made(id),
                    origin,
                    &self.lower,
                    kept,
                    Platform::Unix,
                )?;

                // It is another file from here on, which takes the names that
                // lead to it here along.
                let names = self.names.remove(&id).unwrap_or(1);
                file::linked(&file, 0_i64.saturating_add_unsigned(names));
                self.lower
                    .linked(origin, 0_i64.saturating_sub_unsigned(names));
                file
            }
            _ => return error(ErrorKind::IsADirectory),
        };

        self.copied(id, file.clone(), None);
        Ok(file)
    }

    /// A file that is to be written to, if it is in memory.
    fn ready(&self, id: NodeId) -> io::Result<Option<SharedFile<L::Origin>>> {
        match self.find(id)? {
            Node::File(file, _) => Ok(file::ready(file)),
            Node::Below(_, _, Kind::File) => Ok(None),
            _ => error(ErrorKind::IsADirectory),
        }
    }

    /// Read a file wherever it is.
    fn read(&self, id: NodeId) -> io::Result<File> {
        match self.find(id)? {
            Node::File(file, _) => file::open(file, &self.lower, Platform::Unix),
            Node::Below(_, origin, Kind::File) => self.lower.open(*origin),
            _ => error(ErrorKind::IsADirectory),
        }
    }

    /// How much is in a file wherever it is.
    fn len(&self, id: NodeId) -> io::Result<u64> {
        match self.find(id)? {
            Node::File(file, _) => Ok(guard(file).len()),
            Node::Below(_, origin, Kind::File) => Ok(self.lower.metadata(*origin)?.len()),
            _ => error(ErrorKind::IsADirectory),
        }
    }

    /// Make one directory, with `mode` if it is given one, in a directory
    /// that is there, where nothing is.
    fn create_dir(&mut self, path: &Path, mode: Option<u32>) -> io::Result<()> {
        let (dir, name, slash) = self.parent_location(path, ErrorKind::AlreadyExists)?;

        if self.is_virtual_dir(&dir) && self.is_taken(&dir, name)? {
            return error(ErrorKind::AlreadyExists);
        }

        let parent = self.mutable_node(&dir)?;

        if let Some(id) = self.lookup(parent, name, true)? {
            // Like on macOS, what is written as a directory has to be one, and
            // is made where a link there leads if nothing is there.
            if slash
                && self.macos_separators()
                && self.walk_location(path, true, &mut ())?.is_none()
            {
                let at = self.dangling(path, id)?;
                return self.create_dir(&at, mode);
            }

            return error(ErrorKind::AlreadyExists);
        }

        let device = self.dir(parent)?.device;
        let id = self.insert(made_dir(parent, device, mode, self.now()));
        self.name(parent, name.into(), id)
    }

    /// Where the link `id`, which is the last name of `path`, leads to, with a
    /// separator after it, written from the root unless what it leads to is
    /// relative to where the link is.
    fn dangling(&mut self, path: &Path, id: NodeId) -> io::Result<PathBuf> {
        let target = self.target(id)?.ok_or(ErrorKind::InvalidInput)?;
        let mut at = Vec::new();

        if !path::is_absolute(&target) {
            let (leading, ..) = path::last(path)?;
            let leading = if path::is_empty(leading) {
                Path::new(".")
            } else {
                leading
            };
            let (dir, _) = self.resolve_traced_location(leading, true)?;
            at.extend_from_slice(path::rooted(dir).as_bytes());
            at.push(b'/');
        }

        at.extend_from_slice(target.as_bytes());
        at.push(b'/');
        Ok(PathBuf::from(at))
    }

    /// Follow a symlink encountered during [`Self::create_dirs`].
    fn create_dirs_follow(
        &mut self,
        current: Location,
        target: &Path,
        last: bool,
        taken: ErrorKind,
    ) -> io::Result<Location> {
        let found = path::check(target).and_then(|()| {
            let steps = Walking::from_here(target);

            Ok(match self.walk_from(current, steps, true, 1, &mut ())? {
                Walked::At(loc) => Some(loc),
                Walked::Missing(..) => None,
                #[cfg(feature = "memory")]
                Walked::MissingVirtual => None,
            })
        });

        match found {
            Ok(Some(loc)) if self.is_location_dir(&loc) => Ok(loc),
            Ok(Some(..)) => error(taken),
            Ok(None) => error(ErrorKind::AlreadyExists),
            Err(e) if last || e.kind() == ErrorKind::NotFound => error(ErrorKind::AlreadyExists),
            Err(e) => Err(e),
        }
    }

    /// Make the directories that a path leads through. Those that are not
    /// there are made, on the way to where symbolic links lead as well, but
    /// not where a link leads to nothing.
    fn create_dirs(&mut self, path: &Path) -> io::Result<()> {
        let root = self.root()?;
        let mut current = Location::Node(root);
        let mut steps = Walking::new(path, &self.current);
        let directory = path::trailing(path) && self.macos_separators();

        while let Some(step) = steps.next() {
            let name = match step {
                Next::Current => continue,
                Next::Parent => {
                    self.step_parent(root, &mut current, &mut ())?;
                    continue;
                }
                Next::Name(name) => name,
            };

            let name = name.name();
            let last = !steps.more();

            // Something other than a directory is in the way, which is what
            // was asked for if it is the last, unless it is written as a
            // directory and that is looked at like on macOS.
            let taken = if last && !directory {
                ErrorKind::AlreadyExists
            } else {
                ErrorKind::NotADirectory
            };

            #[cfg(feature = "memory")]
            if self.is_virtual_dir(&current) {
                current = match self.mount_child(&current, name) {
                    Some((vp, VirtualEntry::Dir)) => Location::Virtual(vp),
                    Some((_, VirtualEntry::Symlink(target))) => {
                        self.create_dirs_follow(current, &target, last, taken)?
                    }
                    Some((_, VirtualEntry::File)) => return error(taken),
                    None => return error(ErrorKind::PermissionDenied),
                };

                continue;
            }

            let Some(current_id) = current.node() else {
                return error(ErrorKind::PermissionDenied);
            };

            match self.lookup(current_id, name, true)? {
                Some(id) if self.is_dir(id) => current = Location::Node(id),
                Some(id) if self.is_link(id) => {
                    let target = self.target(id)?.ok_or(ErrorKind::InvalidInput)?;
                    current =
                        self.create_dirs_follow(Location::Node(current_id), &target, last, taken)?;
                }
                Some(..) => return error(taken),
                None => {
                    let device = self.dir(current_id)?.device;
                    let id = self.insert(made_dir(current_id, device, None, self.now()));
                    self.name(current_id, name.into(), id)?;
                    current = Location::Node(id);
                }
            }
        }

        Ok(())
    }
}

/// What is in the upper layer, to compare to the lower one.
pub(crate) struct Overlay<'a, L>
where
    L: Lower<Unit = u8>,
{
    state: &'a State<L>,
}

impl<L> Clone for Overlay<'_, L>
where
    L: Lower<Unit = u8>,
{
    fn clone(&self) -> Self {
        *self
    }
}

impl<L> Copy for Overlay<'_, L> where L: Lower<Unit = u8> {}

impl<'a, L> Overlay<'a, L>
where
    L: Lower<Unit = u8>,
{
    pub(crate) fn root(self) -> NodeId {
        self.state.root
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
    pub(crate) fn rules(&self) -> Rules {
        guard(&self.state).rules
    }

    pub(crate) fn set_rules(&self, f: impl FnOnce(&mut Rules)) {
        f(&mut guard(&self.state).rules);
    }

    pub(crate) fn clock(&self) -> Clock {
        guard(&self.state).clock.clone()
    }

    pub(crate) fn set_clock(&self, clock: Clock) {
        guard(&self.state).clock = clock;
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

    pub(crate) fn looked(&self) -> usize {
        core::mem::take(&mut guard(&self.state).looked)
    }

    pub(crate) fn put(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        path::check(path)?;
        let (leading, _) = path::split_last(path)?;
        self.change(|| self.writing(path, |path| OperationKind::Create { path }))?;

        let mut state = guard(&self.state);
        state.create_dirs(leading)?;

        match state.walk_creating(path)? {
            Walked::At(Location::Node(id)) => match state.find(id)? {
                Node::File(file, _) => file::replace(file, data, state.now()),
                _ => return error(ErrorKind::IsADirectory),
            },
            #[cfg(feature = "memory")]
            Walked::At(Location::Virtual(..)) | Walked::MissingVirtual => {
                return error(ErrorKind::PermissionDenied);
            }
            Walked::Missing(dir, name) => {
                state.made_at(dir, name.name(), file::memory(data.to_vec()))?;
            }
        }

        Ok(())
    }

    /// Have a directory be the root of another filesystem, which is made if it
    /// is not there. What is there has to be empty, since it would be on the
    /// device that it was on.
    pub(crate) fn add_filesystem(&self, path: &Path) -> io::Result<()> {
        path::check(path)?;
        let mut state = guard(&self.state);

        state.create_dirs(path).or_else(|e| match e.kind() {
            // Something other than a directory is there.
            ErrorKind::AlreadyExists => error(ErrorKind::NotADirectory),
            _ => Err(e),
        })?;

        let Some(id) = state.resolve_location(path, true)?.node() else {
            return error(ErrorKind::PermissionDenied);
        };

        if state.is_mount(id) {
            return error(ErrorKind::ResourceBusy);
        }

        // It already is one.
        if id == state.root || state.is_added(id) {
            return Ok(());
        }

        if !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        let device = state.devices.saturating_add(1);
        state.dir_mut(id)?.device = device;
        state.devices = device;
        Ok(())
    }

    /// Attach a read-only virtual mount at `path`, creating it and missing
    /// parent directories.
    #[cfg(feature = "memory")]
    fn add_mount(&self, path: &Path, mount: Mount) -> io::Result<()> {
        path::check(path)?;
        let mut state = guard(&self.state);

        state.create_dirs(path).or_else(|e| match e.kind() {
            ErrorKind::AlreadyExists => error(ErrorKind::NotADirectory),
            _ => Err(e),
        })?;

        let id = match state.resolve_location(path, true)? {
            Location::Node(id) => id,
            Location::Virtual(..) => return error(ErrorKind::PermissionDenied),
        };

        if id == state.root || state.is_added(id) {
            return error(ErrorKind::ResourceBusy);
        }

        if !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        let device = state.devices.saturating_add(1);
        let dir = state.dir_mut(id)?;
        dir.device = device;
        dir.mode = Some(0o555);
        state.devices = device;
        state.mounts.insert(id, Mounted::new(mount));
        Ok(())
    }

    /// Mount a structured virtual procfs at `path`.
    #[cfg(feature = "memory")]
    pub(crate) fn add_procfs(&self, path: &Path) -> io::Result<ProcFs> {
        let procfs = ProcFs::new();
        self.add_mount(path, Mount::Proc(procfs.clone()))?;
        Ok(procfs)
    }

    /// Mount a structured virtual sysfs at `path`.
    #[cfg(feature = "memory")]
    pub(crate) fn add_sysfs(&self, path: &Path) -> io::Result<SysFs> {
        let sysfs = SysFs::new();
        self.add_mount(path, Mount::Sys(sysfs.clone()))?;
        Ok(sysfs)
    }

    pub(crate) fn set_capabilities(
        &self,
        path: &Path,
        capabilities: Capabilities,
    ) -> io::Result<()> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;
        let id = state.mutable_node(&loc)?;
        let now = state.now();
        file::set_capabilities(state.file(id)?, capabilities, now);
        Ok(())
    }

    pub(crate) fn set_owner(&self, path: &Path, owner: Owner) -> io::Result<()> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;
        let id = state.mutable_node(&loc)?;
        let now = state.now();

        match state.nodes.get_mut(&id) {
            Some(Node::File(file, _)) => file::set_owner(file, owner, now),
            Some(Node::Dir(dir)) => {
                dir.owner = Some(owner);
                dir.changed = Some(now);
            }
            _ => return error(ErrorKind::NotFound),
        }

        Ok(())
    }

    /// Change what the filesystem that a path is on is set up to be, which can't
    /// be done to a virtual mount.
    #[cfg(feature = "memory")]
    fn set_up(&self, path: &Path, f: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;
        state.mutable_node(&loc)?;
        let device = state.location_device(&loc)?;
        f(state.settings.entry(device).or_default());
        Ok(())
    }

    #[cfg(feature = "memory")]
    pub(crate) fn set_capacity(&self, path: &Path, bytes: u64) -> io::Result<()> {
        self.set_up(path, |settings| settings.capacity = bytes)
    }

    #[cfg(feature = "memory")]
    pub(crate) fn set_reserved(&self, path: &Path, bytes: u64) -> io::Result<()> {
        self.set_up(path, |settings| settings.reserved = bytes)
    }

    #[cfg(feature = "memory")]
    pub(crate) fn set_fs_type(&self, path: &Path, fs_type: u64) -> io::Result<()> {
        self.set_up(path, |settings| settings.fs_type = fs_type)
    }

    #[cfg(feature = "memory")]
    pub(crate) fn set_user_quota(
        &self,
        path: &Path,
        uid: u32,
        quota: Option<QuotaConfig>,
    ) -> io::Result<()> {
        self.set_up(path, |settings| {
            match quota {
                Some(quota) => settings.quotas.insert(uid, quota),
                None => settings.quotas.remove(&uid),
            };
        })
    }

    #[cfg(feature = "memory")]
    pub(crate) fn statvfs(&self, path: &Path) -> io::Result<StatVfs> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;

        if state.mounted(&loc).is_some() {
            return Ok(settings::NO_ROOM);
        }

        let device = state.location_device(&loc)?;
        let used = state.used(device, None);

        Ok(match state.settings.get(&device) {
            Some(settings) => settings.statvfs(used),
            None => Settings::default().statvfs(used),
        })
    }

    #[cfg(feature = "memory")]
    pub(crate) fn statfs(&self, path: &Path) -> io::Result<StatFs> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;

        if let Some(mounted) = state.mounted(&loc) {
            return Ok(StatFs::new(mounted.fs_type()));
        }

        let device = state.location_device(&loc)?;

        Ok(StatFs::new(match state.settings.get(&device) {
            Some(settings) => settings.fs_type,
            None => Settings::default().fs_type,
        }))
    }

    #[cfg(feature = "memory")]
    pub(crate) fn user_quota(&self, path: &Path, uid: u32) -> io::Result<DiskQuota> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;

        if state.mounted(&loc).is_some() {
            return Err(no_quotas());
        }

        let device = state.location_device(&loc)?;
        let settings = state.settings.get(&device);

        match settings.and_then(|settings| settings.quotas.get(&uid)) {
            Some(quota) => Ok(quota.disk_quota(state.used(device, Some(uid)))),
            None => Err(no_quota()),
        }
    }

    fn locked(&self, path: &Path) -> io::Result<Arc<Locked>> {
        path::check(path)?;
        let mut state = guard(&self.state);

        let id = match state.walk_creating(path)? {
            Walked::At(Location::Node(id)) if state.is_dir(id) => {
                return error(ErrorKind::IsADirectory);
            }
            Walked::At(Location::Node(id)) => id,
            #[cfg(feature = "memory")]
            Walked::At(loc @ Location::Virtual(..)) => {
                if state.is_location_dir(&loc) {
                    return error(ErrorKind::IsADirectory);
                }

                return error(ErrorKind::PermissionDenied);
            }
            #[cfg(feature = "memory")]
            Walked::MissingVirtual => return error(ErrorKind::PermissionDenied),
            Walked::Missing(dir, name) => {
                let file = state.made_at(dir, name.name(), file::memory(Vec::new()))?;
                file::file_id(&file)
            }
        };

        Ok(state.locks.entry(id).or_default().clone())
    }

    pub(crate) fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        Ok(common::try_lock(self.locked(path)?, Hold::Exclusive))
    }

    pub(crate) fn lock(&self, path: &Path) -> io::Result<Lock> {
        Ok(common::lock(self.locked(path)?, Hold::Exclusive))
    }

    pub(crate) fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        Ok(common::try_lock(self.locked(path)?, Hold::Shared))
    }

    pub(crate) fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        Ok(common::lock(self.locked(path)?, Hold::Shared))
    }
}

impl<L> Upper<L>
where
    L: Lower<Unit = u8>,
{
    /// One that is the upper layer on top of another, which treats what
    /// platforms differ on as `rules` say.
    pub(crate) fn on(lower: L, rules: Rules) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::new(lower, rules))),
        }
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
        let rules = state.rules;
        let before = core::mem::replace(&mut *state, State::new(lower, rules));
        f(Overlay { state: &before })
    }

    pub(crate) fn opened(&self) -> Vec<PathBuf> {
        let mut state = guard(&self.state);
        state.opened.as_mut().map_or_default(core::mem::take)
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
        let found = guard(&self.state).walk_location(path, true, &mut ());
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
    /// still here, and as what it was last read from once it is not, which is
    /// when what is staged has been applied or it is gone there.
    fn below(&self, file: File, id: NodeId, copied: Copied<L::Origin>) -> File {
        let fs = self.clone();
        let file = file::following(file, Platform::Unix, move || copied.get().cloned());

        crate::file::with_metadata(file, move |file| {
            let state = guard(&fs.state);

            match state.metadata(id) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    Ok(state.lower.opened(crate::file::stat(file)?))
                }
                result => result,
            }
        })
    }

    /// What is known about something that is open, which is what it is here
    /// while it is still here, and what it was when it was opened once it is
    /// not, like in [`Self::below`].
    fn described(
        &self,
        opened: Stat,
        location: Location,
    ) -> impl Fn() -> io::Result<Stat> + Send + Sync + use<L> {
        let fs = self.clone();

        move || match guard(&fs.state).location_metadata(&location) {
            Ok(metadata) if metadata.kind() != opened.kind() => Ok(opened),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(opened),
            result => result,
        }
    }

    /// A file that is read through this, which fails when reads are made to.
    fn checked(&self, file: File) -> File {
        let fs = self.clone();
        file::checked(file, move |_| fs.read())
    }

    pub(crate) fn current_dir(&self) -> PathBuf {
        guard(&self.state).current.to_path_buf()
    }

    pub(crate) fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (at, loc) = state.resolve_traced_location(path, true)?;

        if !state.is_location_dir(&loc) {
            return error(ErrorKind::NotADirectory);
        }

        state.current = path::rooted(at).into();

        match loc {
            Location::Node(id) => {
                state.current_id = id;
                #[cfg(feature = "memory")]
                {
                    state.current_virtual = None;
                }
            }
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => {
                state.current_id = vp.mount;
                state.current_virtual = Some(vp.components);
            }
        }

        Ok(())
    }

    pub(crate) fn metadata(&self, path: &Path) -> io::Result<Stat> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;
        state.looked = state.looked.saturating_add(1);

        state.location_metadata(&loc)
    }

    pub(crate) fn file_name(&self, path: &Path) -> io::Result<Vec<u8>> {
        let mut state = guard(&self.state);
        state.resolve_location(path, false)?;
        let (dir, name, _) = state.parent_location(path, ErrorKind::InvalidInput)?;

        match dir.node() {
            Some(id) if !state.is_mount(id) => Ok(state.stored(id, name)?.into_vec()),
            // Names in a virtual mount are only found as they are written.
            _ => Ok(name.to_vec()),
        }
    }

    pub(crate) fn symlink_metadata(&self, path: &Path) -> io::Result<Stat> {
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, false)?;
        state.looked = state.looked.saturating_add(1);

        state.location_metadata(&loc)
    }

    pub(crate) fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let mut state = guard(&self.state);
        state.faults.read()?;

        match state.resolve_location(path, false)? {
            Location::Node(id) => match state.target(id)? {
                Some(target) => Ok(target.to_path_buf()),
                None => error(ErrorKind::InvalidInput),
            },
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => {
                match state
                    .mounts
                    .get(&vp.mount)
                    .and_then(|mount| mount.lookup(&vp.components))
                {
                    Some(VirtualEntry::Symlink(target)) => Ok(target.to_path_buf()),
                    Some(..) => error(ErrorKind::InvalidInput),
                    None => error(ErrorKind::NotFound),
                }
            }
        }
    }

    pub(crate) fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let (at, _) = guard(&self.state).resolve_traced_location(path, true)?;
        Ok(path::rooted(at))
    }

    /// Start reading a directory, whose entries are looked up in the
    /// filesystem as they are read, see [`ReadDir`].
    pub(crate) fn read_dir(&self, path: &Path) -> io::Result<ReadDir<L>> {
        let mut state = guard(&self.state);
        state.faults.read()?;
        let loc = state.resolve_location(path, true)?;

        if !state.is_location_dir(&loc) {
            return error(ErrorKind::NotADirectory);
        }

        let target = match loc {
            Location::Node(id) => {
                #[cfg(feature = "memory")]
                if state.mounts.contains_key(&id) {
                    DirTarget::Virtual(VirtualPath {
                        mount: id,
                        components: Vec::new(),
                    })
                } else {
                    // What the lower layer has is made known once, like a directory
                    // that is opened, rather than every time an entry is read.
                    state.fill(id)?;
                    DirTarget::Node(id)
                }

                #[cfg(not(feature = "memory"))]
                {
                    state.fill(id)?;
                    DirTarget::Node(id)
                }
            }
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => DirTarget::Virtual(vp),
        };

        Ok(ReadDir {
            upper: self.clone(),
            dir: Some(target),
            after: None,
        })
    }

    pub(crate) fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);

        let Some(id) = state.resolve_location(path, true)?.node() else {
            return Ok(Capabilities::NONE);
        };

        let node = state.find(id)?;

        match (node, node.origin()) {
            (Node::File(file, _), _) => Ok(guard(file).capabilities),
            (_, Some(origin)) => state.lower.capabilities(origin),
            _ => Ok(Capabilities::NONE),
        }
    }

    /// Ask the lower layer about what a path leads to there, or about the closest
    /// directory that it is in if it is only here.
    #[cfg(feature = "staged")]
    pub(crate) fn closest<R>(
        &self,
        path: &Path,
        f: impl FnOnce(&L, L::Origin) -> io::Result<R>,
    ) -> io::Result<R> {
        let mut state = guard(&self.state);
        let (at, loc) = state.resolve_traced_location(path, true)?;

        let Some(mut id) = loc.node() else {
            return error(ErrorKind::Unsupported);
        };

        if let Node::File(_, origin) = state.find(id)? {
            if let Some(origin) = *origin {
                return f(&state.lower, origin);
            }

            // Files do not know what they are in, since they can have several
            // names.
            let (dir, ..) = state.ending_location(&path::rooted(at))?;
            id = dir.node().ok_or(ErrorKind::Unsupported)?;
        }

        loop {
            if let Some(origin) = state.origin(id) {
                return f(&state.lower, origin);
            }

            // Which is always in the lower layer if anything is.
            if id == state.root {
                return error(ErrorKind::Unsupported);
            }

            id = state.up(id)?;
        }
    }

    /// Create a directory by itself, with `mode` less the umask.
    pub(crate) fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        path::check(path)?;
        // What the umask leaves of the default is what is given anyway.
        let given = (mode != 0o777).then_some(mode);

        self.change(|| {
            let path = path.to_path_buf();

            match given {
                Some(mode) => OperationKind::CreateDirWithMode { path, mode },
                None => OperationKind::CreateDir { path },
            }
        })?;

        let mode = given.map(mode::dir);
        guard(&self.state).create_dir(path, mode)
    }

    pub(crate) fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.change(|| OperationKind::SetMode {
            path: path.to_path_buf(),
            mode: mode & mode::BITS,
        })?;
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, true)?;
        let id = state.mutable_node(&loc)?;
        state.set_mode(id, mode)
    }

    /// Set the times of what is at a path, which is what a symbolic link
    /// there leads to if it is to be followed.
    pub(crate) fn set_times(&self, path: &Path, times: Times, follow: bool) -> io::Result<()> {
        self.change(|| OperationKind::SetTimes {
            path: path.to_path_buf(),
            times,
        })?;
        let mut state = guard(&self.state);
        let loc = state.resolve_location(path, follow)?;
        let id = state.mutable_node(&loc)?;
        state.set_times(id, times)
    }

    pub(crate) fn open(&self, path: &Path) -> io::Result<File> {
        let mut state = guard(&self.state);
        state.faults.read()?;
        let (at, loc) = state.resolve_traced_location(path, true)?;

        #[cfg(feature = "memory")]
        if let Location::Virtual(vp) = loc {
            let (content, stat) = state.virtual_metadata(&vp)?;
            let described = self.described(stat, Location::Virtual(vp));

            let file = match content {
                Content::File(bytes) => crate::file::from_reader(bytes, Platform::Unix, described),
                Content::Dir(..) => file::directory(described),
                Content::Symlink(..) => return error(ErrorKind::NotFound),
            };

            if let Some(opened) = &mut state.opened {
                opened.push(path::rooted(at));
            }

            drop(state);
            return Ok(self.checked(file));
        }

        let Some(id) = loc.node() else {
            return error(ErrorKind::NotFound);
        };

        if state.is_mount(id) {
            let stat = state.location_metadata(&loc)?;

            if let Some(opened) = &mut state.opened {
                opened.push(path::rooted(at));
            }

            drop(state);
            return Ok(self.checked(file::directory(self.described(stat, loc))));
        }

        let mut below = false;

        let file = match state.find(id)? {
            Node::File(file, _) => file::open(file, &state.lower, Platform::Unix)?,
            Node::Below(_, origin, Kind::File) => {
                below = true;
                state.lower.open(*origin)?
            }
            Node::Dir(..) => file::directory(self.described(state.metadata(id)?, loc)),
            _ => return error(ErrorKind::IsADirectory),
        };

        if let Some(opened) = &mut state.opened {
            opened.push(path::rooted(at));
        }

        let (opened, copied) = self.opening(state, id, path);

        let file = if below {
            self.below(file, id, copied)
        } else {
            file
        };

        Ok(self.checked(file::owned(file, opened)))
    }

    /// Create a file with something in it, which can be written to after.
    pub(crate) fn create_with(&self, path: &Path, data: MemoryData<L::Origin>) -> io::Result<File> {
        self.change(|| OperationKind::Create {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let file = state.made(path, data)?;

        guard(&file).mode = Some(mode::FILE);

        let (backing, _) = self.opening(state, file::file_id(&file), path);
        Ok(file::handle(
            Some(file),
            false,
            false,
            Platform::Unix,
            backing,
        ))
    }

    /// Open a file as `options` say. What is in a file is copied into memory
    /// when it is written to, from the lower layer if that is where it is.
    pub(crate) fn open_with(&self, path: &Path, options: &unix::OpenOptions) -> io::Result<File> {
        options.check()?;

        if !options.writes() {
            return self.open(path);
        }

        path::check(path)?;
        self.read()?;
        self.change(|| {
            let create = |path| match options.given_mode() & mode::BITS {
                0o666 => OperationKind::Create { path },
                mode => OperationKind::CreateWithMode { path, mode },
            };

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

        let data = file::memory(Vec::new());

        let made = if options.creates_new() {
            Ok(state.made(path, data)?)
        } else if options.creates() {
            match state.walk_creating(path)? {
                Walked::At(Location::Node(id)) => Err(id),
                #[cfg(feature = "memory")]
                Walked::At(loc @ Location::Virtual(..)) => {
                    if state.is_location_dir(&loc) {
                        return error(ErrorKind::IsADirectory);
                    }

                    return error(ErrorKind::PermissionDenied);
                }
                #[cfg(feature = "memory")]
                Walked::MissingVirtual => return error(ErrorKind::PermissionDenied),
                Walked::Missing(dir, name) => Ok(state.made_at(dir, name.name(), data)?),
            }
        } else {
            match state.resolve_location(path, true)? {
                Location::Node(id) => Err(id),
                #[cfg(feature = "memory")]
                loc @ Location::Virtual(..) => {
                    if state.is_location_dir(&loc) {
                        return error(ErrorKind::IsADirectory);
                    }

                    return error(ErrorKind::PermissionDenied);
                }
            }
        };

        let (id, file) = match made {
            Ok(file) => {
                guard(&file).mode = Some(options.given_mode() & mode::BITS & !mode::UMASK);
                (file::file_id(&file), Some(file))
            }
            Err(id) if options.truncates() => {
                let file = state.writable(id, false)?;
                file::truncate(&file, state.now())?;
                (id, Some(file))
            }
            Err(id) => (id, state.ready(id)?),
        };

        let (backing, _) = self.opening(state, id, path);
        let file = file::handle(
            file,
            options.reads(),
            options.appends(),
            Platform::Unix,
            backing,
        );
        Ok(self.checked(file))
    }

    /// Open something for as long as what is returned is kept. That locks the
    /// filesystem when it is dropped, so it takes the lock that is held.
    fn opening(
        &self,
        mut state: MutexGuard<'_, State<L>>,
        id: NodeId,
        path: &Path,
    ) -> (Opened<L>, Copied<L::Origin>) {
        let copied = state.held.hold(id);
        drop(state);

        let opened = Opened {
            fs: self.clone(),
            id,
            path: path.to_path_buf(),
        };

        (opened, copied)
    }

    pub(crate) fn create_new(&self, path: &Path) -> io::Result<File> {
        self.create_with(path, file::memory(Vec::new()))
    }

    pub(crate) fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        path::check(target)?;
        self.change(|| OperationKind::Symlink {
            target: target.to_path_buf(),
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(path)?;
        let link = Link {
            target: target.into(),
            device: state.dir(dir)?.device,
            owner: Owner::process(),
            nlink: 0,
            times: LinkTimes::new(state.now()),
        };

        let id = state.insert(Node::Symlink(common::next_id(), link));
        state.name(dir, name.into(), id)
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

        let orig_loc = state.resolve_location(original, false)?;

        if state.is_location_dir(&orig_loc) {
            return error(ErrorKind::PermissionDenied);
        }

        let (to_dir, name, slash) = state.parent_location(path, ErrorKind::AlreadyExists)?;

        // Which Linux looks at before which filesystems they are on.
        if state.is_taken(&to_dir, name)? {
            return error(ErrorKind::AlreadyExists);
        }

        // Check cross-device before read-only virtual mount rejection.
        if state.devices > 0 {
            let (original_dir, ..) = state.ending_location(original)?;
            state.same_filesystem_loc(&original_dir, &to_dir)?;
        }

        if state.is_virtual_dir(&to_dir) {
            return error(ErrorKind::PermissionDenied);
        }

        let (Some(id), Some(dir)) = (orig_loc.node(), to_dir.node()) else {
            return error(ErrorKind::PermissionDenied);
        };

        if slash {
            return error(ErrorKind::NotFound);
        }

        state.renamed(id)?;
        state.name(dir, name.into(), id)
    }

    pub(crate) fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        path::check(to)?;
        self.change(|| OperationKind::Copy {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        // Like what is real, it fails if something is there before what is
        // copied is looked at, and is then made only if nothing is.
        if state.walk_location(to, false, &mut ())?.is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        let from_loc = state.resolve_location(from, true)?;

        if state.is_location_dir(&from_loc) {
            return error(ErrorKind::IsADirectory);
        }

        let (dir, name) = state.creatable(to, true)?;
        let dir = state.mutable_node(&dir)?;

        let (data, mode) = match from_loc {
            Location::Node(id) => match state.find(id)? {
                Node::File(file, _) => {
                    let data = guard(file).data.clone();
                    (data, file::file_metadata(file).mode)
                }
                Node::Below(_, origin, Kind::File) => {
                    let metadata = state.lower.metadata(*origin)?;
                    (MemoryData::Base(*origin, metadata.len()), metadata.mode)
                }
                Node::Below(..) => return error(ErrorKind::InvalidInput),
                _ => return error(ErrorKind::IsADirectory),
            },
            #[cfg(feature = "memory")]
            Location::Virtual(vp) => {
                let Some(Content::File(bytes)) = state
                    .mounts
                    .get(&vp.mount)
                    .and_then(|mount| mount.read(&vp.components))
                else {
                    return error(ErrorKind::NotFound);
                };
                (MemoryData::Memory(bytes), Some(0o444))
            }
        };

        // What it is a copy of is relied on, which goes for a copy of a copy
        // as well.
        if let MemoryData::Base(origin, _) = &data {
            state.lower.rely(Rely::Node(*origin))?;
        }

        let id = common::next_id();
        let known = state.known(id, state.dir(dir)?.device);
        let copy = file::new_file(known, data, state.now(), Platform::Unix);

        guard(&copy).mode = mode;

        let id = state.insert(Node::File(copy, None));
        state.name(dir, name.into(), id)
    }

    pub(crate) fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.change(|| OperationKind::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        // Neither can be `.` or `..`, which are busy being what they are, or
        // which can't be renamed at all.
        let dots = if state.rules.reject_renaming_dots {
            ErrorKind::InvalidInput
        } else {
            ErrorKind::ResourceBusy
        };

        let followed = state.through(from)?;
        let from = followed.as_deref().unwrap_or(from);
        let (from_dir, from_given, from_slash) = state.parent_location(from, dots)?;
        let (to_dir, to_given, to_slash) = state.parent_location(to, dots)?;

        // Which Linux looks at before what is there.
        state.same_filesystem_loc(&from_dir, &to_dir)?;

        if state.is_virtual_dir(&from_dir) || state.is_virtual_dir(&to_dir) {
            return error(ErrorKind::PermissionDenied);
        }

        let (Some(from_dir), Some(to_dir)) = (from_dir.node(), to_dir.node()) else {
            return error(ErrorKind::PermissionDenied);
        };

        let from_entry = state.lookup(from_dir, from_given, true)?;
        let existing = state.lookup(to_dir, to_given, true)?;

        let Some(from_id) = from_entry else {
            return error(ErrorKind::NotFound);
        };

        let dir = state.is_dir(from_id);

        // Only a directory can be written as one. Like on macOS, that is
        // what is there, and where nothing is, it is what is moved.
        if state.macos_separators() {
            match existing {
                _ if from_slash && !dir => return error(ErrorKind::NotADirectory),
                Some(there) if to_slash && !state.is_dir(there) => {
                    return error(ErrorKind::NotADirectory);
                }
                None if to_slash && !dir => return error(ErrorKind::NotFound),
                _ => {}
            }
        } else if (from_slash || to_slash) && !dir {
            return error(ErrorKind::NotADirectory);
        }

        let from_name = state.stored(from_dir, from_given)?;
        let to_name = Name::from(to_given);

        let existing = match existing {
            Some(id) => Some((state.stored(to_dir, to_given)?, id)),
            None => None,
        };

        // The same name, which can be written with another case.
        if let Some((name, _)) = &existing
            && from_dir == to_dir
            && *name == from_name
        {
            if to_name != from_name {
                if state.is_added(from_id) {
                    return error(ErrorKind::ResourceBusy);
                }

                state.renamed(from_id)?;
                state.unname(from_dir, &from_name)?;
                state.name(from_dir, to_name, from_id)?;
                state.follow_current();
            }

            return Ok(());
        }

        // What is replaced can keep its name, where it differs only by case
        // from the one that is given.
        let to_name = match &existing {
            Some((name, _)) if state.rules.keep_replaced_case => name.clone(),
            _ => to_name,
        };

        // Into itself.
        if dir && state.within(to_dir, from_id)? {
            return error(ErrorKind::InvalidInput);
        }

        let busy = state.is_added(from_id)
            || existing
                .as_ref()
                .is_some_and(|(_, there)| state.is_added(*there));

        if let Some((_, there)) = existing {
            match (dir, state.is_dir(there)) {
                // Both are names of the same file, which then keeps them.
                (false, false) if state.is_same_file(from_id, there)? => return Ok(()),
                (false, true) => return error(ErrorKind::IsADirectory),
                (true, true) if !busy && !state.is_empty(there)? => {
                    return error(ErrorKind::DirectoryNotEmpty);
                }
                (true, false) => return error(ErrorKind::NotADirectory),
                _ => {}
            }
        }

        if busy {
            return error(ErrorKind::ResourceBusy);
        }

        state.renamed(from_id)?;

        if let Some((name, there)) = &existing {
            state.renamed(*there)?;
            state.emptied(*there)?;

            if *name != to_name {
                state.unname(to_dir, name)?;
            }
        }

        state.name(to_dir, to_name, from_id)?;
        state.unname(from_dir, &from_name)?;
        state.follow_current();
        state.prune();
        Ok(())
    }

    pub(crate) fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.change(|| OperationKind::Exchange {
            a: a.to_path_buf(),
            b: b.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        // Both lead somewhere before either has to be there, and neither can
        // be `.` or `..`.
        let (a_dir, a_given, a_slash) = state.parent_location(a, ErrorKind::ResourceBusy)?;
        let (b_dir, b_given, b_slash) = state.parent_location(b, ErrorKind::ResourceBusy)?;
        state.same_filesystem_loc(&a_dir, &b_dir)?;

        if state.is_virtual_dir(&a_dir) || state.is_virtual_dir(&b_dir) {
            return error(ErrorKind::PermissionDenied);
        }

        let (Some(a_dir), Some(b_dir)) = (a_dir.node(), b_dir.node()) else {
            return error(ErrorKind::PermissionDenied);
        };

        let Some(a_id) = state.lookup(a_dir, a_given, true)? else {
            return error(ErrorKind::NotFound);
        };

        let Some(b_id) = state.lookup(b_dir, b_given, true)? else {
            return error(ErrorKind::NotFound);
        };

        // What is written as a directory has to be one, without following it.
        if (a_slash && !state.is_dir(a_id)) || (b_slash && !state.is_dir(b_id)) {
            return error(ErrorKind::NotADirectory);
        }

        let a_name = state.stored(a_dir, a_given)?;
        let b_name = state.stored(b_dir, b_given)?;

        if a_dir == b_dir && a_name == b_name {
            return Ok(());
        }

        // Either into the other.
        if state.within(a_dir, b_id)? || state.within(b_dir, a_id)? {
            return error(ErrorKind::InvalidInput);
        }

        if state.is_added(a_id) || state.is_added(b_id) {
            return error(ErrorKind::ResourceBusy);
        }

        state.renamed(a_id)?;
        state.renamed(b_id)?;
        state.name(a_dir, a_name, b_id)?;
        state.name(b_dir, b_name, a_id)?;
        state.follow_current();
        Ok(())
    }

    pub(crate) fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.change(|| OperationKind::RemoveFile {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        let dirs = if state.rules.deny_unlinking_dirs {
            ErrorKind::PermissionDenied
        } else {
            ErrorKind::IsADirectory
        };

        // `.` and `..` are directories.
        let (dir, name, slash) = state.parent_location(path, dirs)?;

        #[cfg(feature = "memory")]
        if state.is_virtual_dir(&dir) {
            return match state.mount_child(&dir, name) {
                None => error(ErrorKind::NotFound),
                Some((_, VirtualEntry::Dir)) => error(dirs),
                Some((_, VirtualEntry::Symlink(..) | VirtualEntry::File)) if slash => {
                    if state.through(path)?.is_some() {
                        error(dirs)
                    } else {
                        error(ErrorKind::NotADirectory)
                    }
                }
                Some((_, VirtualEntry::Symlink(..) | VirtualEntry::File)) => {
                    error(ErrorKind::PermissionDenied)
                }
            };
        }

        let Some(dir) = dir.node() else {
            return error(ErrorKind::PermissionDenied);
        };

        let Some(id) = state.lookup(dir, name, true)? else {
            return error(ErrorKind::NotFound);
        };

        if state.is_dir(id) {
            return error(dirs);
        }

        if slash {
            // A link written as a directory is followed like on macOS, to
            // what is a directory, or fails to be one.
            if state.through(path)?.is_some() {
                return error(dirs);
            }

            // What is written as a directory is not, which a link to one is
            // not either where it is not followed.
            return error(ErrorKind::NotADirectory);
        }

        state.renamed(id)?;
        state.unname(dir, name)?;
        state.prune();
        Ok(())
    }

    pub(crate) fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.change(|| OperationKind::RemoveDir {
            path: path.to_path_buf(),
        })?;
        let mut state = guard(&self.state);

        // A link written as a directory is followed like on macOS, so that it
        // is what it leads to that is removed.
        let followed = state.through(path)?;
        let path = followed.as_deref().unwrap_or(path);

        // `.` can't remove what it is in, `..` has that in it, and the root
        // is busy being the root.
        let (dir, name) = match state.ending_location(path)? {
            (dir, Last::Name(name), _) => (dir, name),
            (_, Last::Current, _) => return error(ErrorKind::InvalidInput),
            (_, Last::Parent, _) => return error(ErrorKind::DirectoryNotEmpty),
            (_, Last::Root, _) => return error(ErrorKind::ResourceBusy),
        };

        #[cfg(feature = "memory")]
        if state.is_virtual_dir(&dir) {
            return match state.mount_child(&dir, name) {
                None => error(ErrorKind::NotFound),
                Some((_, VirtualEntry::Dir)) => error(ErrorKind::PermissionDenied),
                Some(..) => error(ErrorKind::NotADirectory),
            };
        }

        let Some(dir) = dir.node() else {
            return error(ErrorKind::PermissionDenied);
        };

        let Some(id) = state.lookup(dir, name, true)? else {
            return error(ErrorKind::NotFound);
        };

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        if state.is_added(id) {
            return error(ErrorKind::ResourceBusy);
        }

        if !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.renamed(id)?;
        state.emptied(id)?;
        state.unname(dir, name)?;
        state.prune();
        Ok(())
    }
}

/// Something that is open, by what it is in a filesystem, which keeps it even
/// if it loses its name, see [`Held`].
struct Opened<L>
where
    L: Lower<Unit = u8>,
{
    fs: Upper<L>,
    id: NodeId,
    /// What it was opened by, whatever it is called by now.
    path: PathBuf,
}

impl<L> Drop for Opened<L>
where
    L: Lower<Unit = u8>,
{
    fn drop(&mut self) {
        guard(&self.fs.state).release(self.id);
    }
}

impl<L> file::Backing for Opened<L>
where
    L: Lower<Unit = u8>,
{
    type Origin = L::Origin;

    fn change(&self) -> io::Result<()> {
        self.fs.change(|| OperationKind::Write {
            path: self.path.clone(),
        })
    }

    /// A lock on Unix only keeps out other locks.
    fn access(&self, _: Access) -> io::Result<()> {
        Ok(())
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
        let set = |mode: Option<u32>| {
            let current = unix::Permissions::from_mode(mode.unwrap_or_default());
            permissions.on_unix(current).mode()
        };

        self.fs.change(|| {
            let current = guard(&self.fs.state).metadata(self.id);

            OperationKind::SetMode {
                path: self.path.clone(),
                mode: set(current.ok().and_then(|stat| stat.mode)),
            }
        })?;

        // Looked up again, since it can have been changed right before.
        let mut state = guard(&self.fs.state);
        let mode = set(state.metadata(self.id)?.mode);
        state.set_mode(self.id, mode)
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
