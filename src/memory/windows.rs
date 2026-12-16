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
use std::sync::{Arc, Mutex};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::path::windows::{self, Anchor, Parsed, Volume};
use crate::shared::{error, guard};
use crate::{File, Kind, Lock, Metadata};

use super::common::{self, Faults, Locked, NodeId};
use super::file::{self, MemoryData, SharedFile};
use super::lower::{Fresh, Lower, NoLower, Rely};

type Name = Box<[u16]>;

/// How many reparse points Windows goes through.
const MAX_FOLLOW: usize = 63;

/// Clones refer to the same filesystem.
pub(crate) struct WindowsMemory<L = NoLower<u16>>
where
    L: Lower<Unit = u16>,
{
    state: Arc<Mutex<State<L>>>,
}

impl<L> Clone for WindowsMemory<L>
where
    L: Lower<Unit = u16>,
{
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

impl Default for WindowsMemory {
    /// Only drive C is there to begin with.
    fn default() -> Self {
        let memory = Self::on(NoLower::default());
        memory.add_volume(Volume::Drive(b'C'));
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

    pub(crate) fn write(&self) -> Vec<u16> {
        windows::write(&self.volume, &self.names)
    }

    /// Whether this is `other` or inside of it.
    pub(crate) fn starts_with(&self, other: &Self) -> bool {
        self.volume == other.volume && self.names.starts_with(&other.names)
    }

    /// Where steps lead from here, without looking at what is there.
    fn extend(&mut self, steps: Vec<windows::Step>) {
        for step in steps {
            match step {
                windows::Step::Name(name) => self.names.push(name),
                windows::Step::Parent => drop(self.names.pop()),
            }
        }
    }
}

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
    /// from a root are on.
    current: Location,
    /// The current directory of each other volume that has had one.
    elsewhere: BTreeMap<Volume, Location>,
    locks: HashMap<NodeId, Arc<Locked>>,
    faults: Faults<WindowsMemory<L>>,
    /// Every file that has been opened to read it.
    opened: Vec<Location>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made.
    basic: bool,
    /// Whether names that differ only by case are different ones.
    case_sensitive: bool,
    lower: L,
}

/// Something that has a name, where `O` is what something in the lower layer
/// is.
pub(crate) enum Node<O> {
    Dir(Dir<O>),
    Symlink(NodeId, Link),
    File(SharedFile<O>),
    /// A file or symbolic link in the lower layer, which is whatever it is
    /// there.
    Below(NodeId, O, Kind),
}

pub(crate) struct Dir<O> {
    pub(crate) id: NodeId,
    /// The directory in the lower layer that what is not here is looked up in.
    pub(crate) origin: Option<O>,
    pub(crate) entries: BTreeMap<Name, Slot>,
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
    pub(crate) target: Box<[u16]>,
    /// Whether it is a link to a directory.
    pub(crate) dir: bool,
}

impl<O> Node<O>
where
    O: Copy,
{
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(dir) => dir.id,
            Self::Symlink(id, _) | Self::Below(id, ..) => *id,
            Self::File(file) => file::file_id(file),
        }
    }

    /// What it is in the lower layer.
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

fn dir<O>(id: NodeId, origin: Option<O>) -> Node<O> {
    Node::Dir(Dir {
        id,
        origin,
        entries: BTreeMap::new(),
    })
}

fn parse(path: &[u16]) -> io::Result<Parsed> {
    windows::parse(path)
}

impl<L> State<L>
where
    L: Lower<Unit = u16>,
{
    fn new(lower: L) -> Self {
        Self {
            nodes: HashMap::new(),
            roots: BTreeMap::new(),
            current: Location::root(Volume::Drive(b'C')),
            elsewhere: BTreeMap::new(),
            locks: HashMap::new(),
            faults: Faults::default(),
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: false,
            lower,
        }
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

    fn origin(&self, id: NodeId) -> Option<L::Origin> {
        self.nodes.get(&id)?.origin()
    }

    /// Add a node, which has no name until it is given one.
    fn insert(&mut self, node: Node<L::Origin>) -> NodeId {
        let id = node.id();
        self.nodes.insert(id, node);
        id
    }

    /// Add a node for something that was found in the lower layer.
    fn below(&mut self, origin: L::Origin, kind: Kind) -> NodeId {
        let id = common::next_id();

        self.insert(match kind {
            Kind::Dir => dir(id, Some(origin)),
            kind => Node::Below(id, origin, kind),
        })
    }

    /// Give something a name in a directory.
    fn name(&mut self, dir: NodeId, name: Name, id: NodeId) -> io::Result<()> {
        let found = self.dir(dir)?;

        if let Some(origin) = found.origin {
            let vacant = !found.entries.contains_key(&name);
            self.lower.rely(Rely::Inside(origin))?;

            // It has been looked for, so if it is not here it is not there.
            if vacant {
                self.lower.rely(Rely::Vacant(origin, name.clone()))?;
            }
        }

        self.dir_mut(dir)?.entries.insert(name, Slot::At(id));
        Ok(())
    }

    /// Take away a name in a directory.
    fn unname(&mut self, dir: NodeId, name: &Name) -> io::Result<()> {
        match self.dir(dir)?.origin {
            Some(origin) => {
                self.lower.rely(Rely::Inside(origin))?;
                self.dir_mut(dir)?.entries.insert(name.clone(), Slot::Gone);
            }
            None => {
                self.dir_mut(dir)?.entries.remove(name);
            }
        }

        Ok(())
    }

    /// What is called `name` in a directory, and what it is called there,
    /// which can differ by case. `last` is whether it is what is asked for
    /// rather than something on the way there, which is looked at again in
    /// the lower layer unless something relies on it.
    fn lookup(
        &mut self,
        dir: NodeId,
        name: &[u16],
        last: bool,
    ) -> io::Result<Option<(Name, NodeId)>> {
        let found = self.dir(dir)?;
        let inside = found.origin;

        let entry = if self.case_sensitive {
            found.entries.get_key_value(name)
        } else {
            found
                .entries
                .iter()
                .find(|(entry, _)| windows::same_name(entry, name))
        };

        match entry.map(|(name, slot)| (name.clone(), *slot)) {
            Some((_, Slot::Gone)) => Ok(None),
            Some((stored, Slot::At(id))) => {
                let Some(origin) = self.origin(id).filter(|_| last) else {
                    return Ok(Some((stored, id)));
                };

                match self.lower.refresh(origin)? {
                    Fresh::Same => Ok(Some((stored, id))),
                    Fresh::Gone => {
                        self.dir_mut(dir)?.entries.remove(&stored);
                        Ok(None)
                    }
                    Fresh::Other(origin, kind) => {
                        let id = self.below(origin, kind);
                        let slot = Slot::At(id);
                        self.dir_mut(dir)?.entries.insert(stored.clone(), slot);
                        Ok(Some((stored, id)))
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

                let id = self.below(origin, kind);
                let name = Name::from(name);
                self.dir_mut(dir)?
                    .entries
                    .insert(name.clone(), Slot::At(id));
                Ok(Some((name, id)))
            }
        }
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
            self.dir_mut(dir)?.entries.remove(&name);
        }

        for (name, kind) in listing {
            let stale = match self.dir(dir)?.entries.get(&name) {
                None => true,
                Some(Slot::Gone) => false,
                Some(Slot::At(id)) => {
                    let node = self.find(*id)?;
                    node.kind() != kind
                        && node.origin().is_some_and(|origin| !self.lower.kept(origin))
                }
            };

            if stale {
                let origin = self.lower.found(inside, &name, kind);
                let id = self.below(origin, kind);
                self.dir_mut(dir)?.entries.insert(name, Slot::At(id));
            }
        }

        Ok(())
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
    fn root(&mut self, volume: &Volume) -> io::Result<NodeId> {
        if let Some(id) = self.roots.get(volume) {
            return Ok(*id);
        }

        let Some(origin) = self.lower.root(&windows::write::<Name>(volume, &[]))? else {
            return error(ErrorKind::NotFound);
        };

        let id = self.below(origin, Kind::Dir);
        self.roots.insert(volume.clone(), id);
        Ok(id)
    }

    /// The current directory of a volume.
    fn current_of(&self, volume: &Volume) -> Location {
        if *volume == self.current.volume {
            return self.current.clone();
        }

        match self.elsewhere.get(volume) {
            Some(current) => current.clone(),
            None => Location::root(volume.clone()),
        }
    }

    /// Where a path is. `here` is the volume that a root is on, which is the
    /// current one unless it is what a link leads to.
    fn locate(&self, parsed: Parsed, here: Option<&Volume>) -> Location {
        let mut at = match parsed.anchor {
            Anchor::Relative => self.current.clone(),
            Anchor::Root => Location::root(here.unwrap_or(&self.current.volume).clone()),
            Anchor::Current(volume) => self.current_of(&volume),
            Anchor::Absolute(volume) => Location::root(volume),
        };

        at.extend(parsed.steps);
        at
    }

    /// Where a link that is in `dir` leads.
    fn leads(&self, dir: &Location, target: &[u16]) -> io::Result<Location> {
        let parsed = windows::parse_link(target)?;

        if parsed.anchor != Anchor::Relative {
            return Ok(self.locate(parsed, Some(&dir.volume)));
        }

        let mut at = dir.clone();
        at.extend(parsed.steps);
        Ok(at)
    }

    /// Where a symbolic link leads, if it is one.
    fn target(&self, id: NodeId) -> io::Result<Option<Box<[u16]>>> {
        Ok(match self.find(id)? {
            Node::Symlink(_, link) => Some(link.target.clone()),
            Node::Below(_, origin, Kind::Symlink) => Some(self.lower.target(*origin)?),
            _ => None,
        })
    }

    /// What is somewhere, and where that is without links, which is there
    /// even if only the last name is not. `follow` is whether the last name
    /// is followed if it is a link.
    fn walk(&mut self, at: Location, follow: bool) -> io::Result<(Location, Option<NodeId>)> {
        let mut current = self.root(&at.volume)?;
        let mut out = Location::root(at.volume);
        let mut pending = at.names.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(name) = pending.pop() {
            if !self.is_dir(current) {
                return error(ErrorKind::NotFound);
            }

            let last = pending.is_empty();

            let Some((stored, next)) = self.lookup(current, &name, last)? else {
                if last {
                    out.names.push(name);
                    return Ok((out, None));
                }

                return error(ErrorKind::NotFound);
            };

            match self.target(next)? {
                Some(target) if follow || !last => {
                    followed += 1;

                    if followed > MAX_FOLLOW {
                        return Err(io::Error::other("the name of a file cannot be resolved"));
                    }

                    // From the root again, since what is relative is made
                    // whole with where the link is.
                    let target = self.leads(&out, &target)?;
                    pending.extend(target.names.into_iter().rev());
                    current = self.root(&target.volume)?;
                    out = Location::root(target.volume);
                }
                _ => {
                    out.names.push(stored);
                    current = next;
                }
            }
        }

        Ok((out, Some(current)))
    }

    /// What a path leads to, and where that is without links.
    fn resolve(&mut self, path: &[u16], follow: bool) -> io::Result<(Location, NodeId)> {
        let at = self.locate(parse(path)?, None);

        match self.walk(at, follow)? {
            (at, Some(id)) => Ok((at, id)),
            (_, None) => error(ErrorKind::NotFound),
        }
    }

    /// The directory that the last name of a path is in, and that name.
    fn parent(&mut self, path: &[u16]) -> io::Result<(Location, NodeId, Name)> {
        let mut at = self.locate(parse(path)?, None);
        let name = at.names.pop().ok_or(ErrorKind::InvalidInput)?;
        self.parent_at(at, name)
    }

    fn parent_at(&mut self, at: Location, name: Name) -> io::Result<(Location, NodeId, Name)> {
        match self.walk(at, true)? {
            (at, Some(dir)) if self.is_dir(dir) => Ok((at, dir, name)),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// What is at the last name of a path, which is not followed if it is a
    /// link, and where it is.
    fn entry(&mut self, path: &[u16]) -> io::Result<(Location, NodeId, Name, NodeId)> {
        let (at, dir, name) = self.parent(path)?;

        match self.lookup(dir, &name, true)? {
            Some((name, id)) => Ok((at, dir, name, id)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Where something new is to be made.
    fn vacant(&mut self, path: &[u16]) -> io::Result<(Location, NodeId, Name)> {
        let (at, dir, name) = self.parent(path)?;
        let (dir, name) = self.vacant_in(dir, name)?;
        Ok((at, dir, name))
    }

    fn vacant_in(&mut self, dir: NodeId, name: Name) -> io::Result<(NodeId, Name)> {
        if self.lookup(dir, &name, true)?.is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((dir, name))
    }

    fn is_empty(&mut self, id: NodeId) -> io::Result<bool> {
        if !self.is_dir(id) {
            return Ok(false);
        }

        Ok(self.children(id)?.is_empty())
    }

    fn paths(&self, at: &mut Location, id: NodeId, out: &mut Vec<Vec<u16>>) {
        let Ok(dir) = self.dir(id) else {
            return;
        };

        for (name, slot) in &dir.entries {
            let Slot::At(child) = slot else {
                continue;
            };

            at.names.push(name.clone());

            if self.is_dir(*child) {
                self.paths(at, *child, out);
            } else {
                out.push(at.write());
            }

            at.names.pop();
        }
    }

    /// Has to come after something has got or lost a name.
    fn renamed(&mut self, id: NodeId) -> io::Result<()> {
        match self.find(id)? {
            Node::File(file) => file::renamed(file),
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

    /// Has to come before something is removed with everything in it.
    fn touch(&mut self, id: NodeId) -> io::Result<()> {
        self.renamed(id)?;

        if self.is_dir(id) {
            self.emptied(id)?;

            for (_, child) in self.children(id)? {
                self.touch(child)?;
            }
        }

        Ok(())
    }

    fn prune(&mut self) {
        let mut live = HashSet::new();
        let mut queue = self.roots.values().copied().collect::<Vec<_>>();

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

        self.nodes.retain(|id, _| live.contains(id));
        self.locks.retain(|id, _| live.contains(id));
    }

    fn metadata(&self, id: NodeId) -> io::Result<Metadata> {
        Ok(match self.find(id)? {
            Node::Dir(dir) => match dir.origin {
                Some(origin) => self.lower.metadata(origin)?,
                None => common::dir_metadata(self.lower.made(dir.id)),
            },
            Node::Symlink(id, _) => common::link_metadata(self.lower.made(*id), 0),
            Node::File(file) => file::file_metadata(file),
            Node::Below(_, origin, _) => self.lower.metadata(*origin)?,
        })
    }

    #[cfg(unix)]
    fn file(&self, id: NodeId) -> io::Result<&SharedFile<L::Origin>> {
        match self.find(id)? {
            Node::File(file) => Ok(file),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Make the directories that lead somewhere, like `create_dir_all` does,
    /// which fails if anything else is in the way.
    fn create_dirs(&mut self, at: Location) -> io::Result<()> {
        self.root(&at.volume)?;
        let count = at.names.len();
        let mut here = Location::root(at.volume);

        for (n, name) in at.names.into_iter().enumerate() {
            here.names.push(name);
            let last = n + 1 == count;

            // What is not there, even on the way to where a link leads, is
            // made, unless something else is called that.
            let found = match self.walk(here.clone(), true) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok((here.clone(), None)),
                found => found,
            };

            match found {
                Ok((found, Some(id))) if self.is_dir(id) => here = found,
                Ok((_, Some(..))) => return error(ErrorKind::AlreadyExists),
                Ok((_, None)) => {
                    let mut parent = here.clone();
                    let name = parent.names.pop().ok_or(ErrorKind::InvalidInput)?;
                    let (_, dir, name) = self.parent_at(parent, name)?;
                    let (dir, name) = self.vacant_in(dir, name)?;
                    let id = self.insert(self::dir(common::next_id(), None));
                    self.name(dir, name, id)?;
                }
                Err(e) if last => match self.walk(here, false) {
                    Ok((_, Some(..))) => return error(ErrorKind::AlreadyExists),
                    _ => return Err(e),
                },
                Err(e) => return Err(e),
            }
        }

        Ok(())
    }
}

/// What is in the upper layer, to compare to the lower one.
pub(crate) struct Overlay<'a, L>(&'a State<L>)
where
    L: Lower<Unit = u16>;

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
        self.0.roots.iter().map(|(volume, id)| (volume, *id))
    }

    pub(crate) fn node(self, id: NodeId) -> Option<&'a Node<L::Origin>> {
        self.0.nodes.get(&id)
    }

    pub(crate) fn lower(self) -> &'a L {
        &self.0.lower
    }

    pub(crate) fn metadata(self, id: NodeId) -> io::Result<Metadata> {
        self.0.metadata(id)
    }

    /// Every file that is in it.
    pub(crate) fn files(self) -> impl Iterator<Item = &'a SharedFile<L::Origin>> + use<'a, L> {
        self.0.nodes.values().filter_map(|node| match node {
            Node::File(file) => Some(file),
            _ => None,
        })
    }
}

impl WindowsMemory {
    pub(crate) fn case_sensitive(&self, yes: bool) {
        guard(&self.state).case_sensitive = yes;
    }

    pub(crate) fn basic(&self, yes: bool) {
        guard(&self.state).basic = yes;
    }

    pub(crate) fn fail(&self, after: usize, times: usize) -> bool {
        guard(&self.state).faults.fail(after, times)
    }

    pub(crate) fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
        guard(&self.state).faults.later(after, Box::new(f));
    }

    pub(crate) fn opened(&self) -> Vec<Vec<u16>> {
        let opened = core::mem::take(&mut guard(&self.state).opened);
        opened.iter().map(Location::write).collect()
    }

    pub(crate) fn looked(&self) -> usize {
        core::mem::take(&mut guard(&self.state).looked)
    }

    /// Make a volume available, if it is not already, which is empty.
    pub(crate) fn add_volume(&self, volume: Volume) {
        let mut state = guard(&self.state);

        if !state.roots.contains_key(&volume) {
            let id = state.insert(dir(common::next_id(), None));
            state.roots.insert(volume, id);
        }
    }

    pub(crate) fn put(&self, path: &[u16], data: &[u8]) -> io::Result<()> {
        let parsed = parse(path)?;
        self.change()?;

        let mut state = guard(&self.state);
        let mut parent = state.locate(parsed, None);
        parent.names.pop().ok_or(ErrorKind::InvalidInput)?;
        state.create_dirs(parent)?;
        let at = state.locate(parse(path)?, None);

        if let (_, Some(id)) = state.walk(at, true)? {
            match state.find(id)? {
                Node::File(file) => file::replace(file, data),
                _ => return error(ErrorKind::PermissionDenied),
            }
        } else {
            let (_, dir, name) = state.vacant(path)?;
            let id = common::next_id();
            let file = file::new_file(state.lower.made(id), file::memory(data.to_vec()));
            let id = state.insert(Node::File(file));
            state.name(dir, name, id)?;
        }

        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_capabilities(&self, path: &[u16], names: &[&str]) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        file::set_capabilities(state.file(id)?, names)
    }

    #[cfg(unix)]
    pub(crate) fn set_executable(&self, path: &[u16], executable: bool) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        file::set_executable(state.file(id)?, executable);
        Ok(())
    }

    pub(crate) fn list(&self, dir: &[u16]) -> Vec<Vec<u16>> {
        let mut state = guard(&self.state);

        let Ok((mut at, id)) = state.resolve(dir, true) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        state.paths(&mut at, id, &mut out);
        out
    }

    fn locked(&self, path: &[u16]) -> io::Result<Arc<Locked>> {
        let mut state = guard(&self.state);
        let at = state.locate(parse(path)?, None);

        let id = if let (_, Some(id)) = state.walk(at, true)? {
            id
        } else {
            let (_, dir, name) = state.vacant(path)?;
            let id = common::next_id();
            let file = file::new_file(state.lower.made(id), file::memory(Vec::new()));
            let id = state.insert(Node::File(file));
            state.name(dir, name, id)?;
            id
        };

        Ok(state.locks.entry(id).or_default().clone())
    }

    pub(crate) fn try_lock(&self, path: &[u16]) -> io::Result<Option<Lock>> {
        Ok(common::try_lock(self.locked(path)?))
    }

    pub(crate) fn lock(&self, path: &[u16]) -> io::Result<Lock> {
        Ok(common::lock(self.locked(path)?))
    }
}

impl<L> WindowsMemory<L>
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

    /// Look at what is in it, along with the lower layer.
    pub(crate) fn inspect<R>(&self, f: impl FnOnce(Overlay<'_, L>) -> R) -> R {
        f(Overlay(&guard(&self.state)))
    }

    /// Start over on top of `lower`, and look at what was in it before anyone
    /// else can look at it again.
    pub(crate) fn restart<R>(&self, lower: L, f: impl FnOnce(Overlay<'_, L>) -> R) -> R {
        let mut state = guard(&self.state);
        let current = state.current.clone();
        let before = core::mem::replace(&mut *state, State::new(lower));
        state.current = current;
        f(Overlay(&before))
    }

    /// Has to come before anything is changed.
    fn change(&self) -> io::Result<()> {
        let due = guard(&self.state).faults.due();

        if let Some(due) = due {
            due(self);
        }

        guard(&self.state).faults.check()
    }

    pub(crate) fn current_dir(&self) -> Vec<u16> {
        guard(&self.state).current.write()
    }

    /// Which is kept the way that it is given, made whole, and becomes the
    /// current directory of its drive too.
    pub(crate) fn set_current_dir(&self, path: &[u16]) -> io::Result<()> {
        let parsed = parse(path)?;
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        let current = state.locate(parsed, None);
        let previous = core::mem::replace(&mut state.current, current);

        if previous.volume != state.current.volume {
            state.elsewhere.insert(previous.volume.clone(), previous);
        }

        Ok(())
    }

    /// Go along with where the lower layer is, without looking at what is
    /// there.
    pub(crate) fn follow_current_dir(&self, path: &[u16]) -> io::Result<()> {
        let parsed = parse(path)?;
        let mut state = guard(&self.state);
        let current = state.locate(parsed, None);
        let previous = core::mem::replace(&mut state.current, current);

        if previous.volume != state.current.volume {
            state.elsewhere.insert(previous.volume.clone(), previous);
        }

        Ok(())
    }

    pub(crate) fn metadata(&self, path: &[u16]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    pub(crate) fn symlink_metadata(&self, path: &[u16]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    /// Whether something is a symbolic link to a directory.
    pub(crate) fn is_dir_link(&self, path: &[u16]) -> io::Result<bool> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;
        Ok(!state.is_dir(id) && state.is_dir_like(id))
    }

    pub(crate) fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;

        match state.target(id)? {
            Some(target) => Ok(target.into()),
            None => error(ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        let (at, _) = guard(&self.state).resolve(path, true)?;
        Ok(windows::canonical(&at.volume, &at.names))
    }

    pub(crate) fn read_dir(&self, path: &[u16]) -> io::Result<Vec<(Name, Kind)>> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        let mut out = Vec::new();

        for (name, id) in state.children(id)? {
            out.push((name, state.find(id)?.kind()));
        }

        Ok(out)
    }

    #[cfg(unix)]
    pub(crate) fn capabilities(&self, path: &[u16]) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        let node = state.find(id)?;

        match (node, node.origin()) {
            (Node::File(file), _) => Ok(guard(file).capabilities),
            (_, Some(origin)) => state.lower.capabilities(origin),
            _ => Ok(Capabilities::NONE),
        }
    }

    pub(crate) fn create_dir_all(&self, path: &[u16]) -> io::Result<()> {
        let parsed = parse(path)?;
        self.change()?;
        let mut state = guard(&self.state);
        let at = state.locate(parsed, None);
        state.create_dirs(at)
    }

    /// Which a directory can't be.
    pub(crate) fn open(&self, path: &[u16]) -> io::Result<File> {
        let mut state = guard(&self.state);
        let (at, id) = state.resolve(path, true)?;

        let file = match state.find(id)? {
            Node::File(file) => file::open(file, &state.lower)?,
            Node::Below(_, origin, Kind::File) => state.lower.open(*origin)?,
            _ => return error(ErrorKind::PermissionDenied),
        };

        state.opened.push(at);
        Ok(file)
    }

    /// Create a file with something in it, which can be written to after.
    pub(crate) fn create_with(
        &self,
        path: &[u16],
        data: MemoryData<L::Origin>,
        #[cfg(unix)] executable: bool,
    ) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name) = state.vacant(path)?;

        let id = common::next_id();
        let file = file::new_file(state.lower.made(id), data);

        #[cfg(unix)]
        {
            guard(&file).executable = executable;
        }

        let id = state.insert(Node::File(file.clone()));
        state.name(dir, name, id)?;

        let fs = self.clone();
        Ok(file::writer(file, move || fs.change()))
    }

    pub(crate) fn create(&self, path: &[u16]) -> io::Result<File> {
        self.create_with(
            path,
            file::memory(Vec::new()),
            #[cfg(unix)]
            false,
        )
    }

    #[cfg(unix)]
    pub(crate) fn create_executable(&self, path: &[u16]) -> io::Result<File> {
        self.create_with(path, file::memory(Vec::new()), true)
    }

    /// What is not relative is made whole, and whether it is a link to a
    /// directory is by what it leads to now.
    pub(crate) fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        self.symlink_with(target, path, None)
    }

    /// Make a link that is to a directory or not, whatever it leads to now.
    pub(crate) fn symlink_as(&self, target: &[u16], path: &[u16], dir: bool) -> io::Result<()> {
        self.symlink_with(target, path, Some(dir))
    }

    fn symlink_with(&self, target: &[u16], path: &[u16], as_dir: Option<bool>) -> io::Result<()> {
        let parsed = windows::parse_link(target)?;
        self.change()?;
        let mut state = guard(&self.state);
        let (at, dir, name) = state.vacant(path)?;

        let target: Box<[u16]> = match parsed.anchor {
            Anchor::Relative => target.into(),
            _ => state.locate(parsed, None).write().into(),
        };

        let is_dir = as_dir.unwrap_or_else(|| {
            let leads = state.leads(&at, &target);
            let leads = leads.and_then(|leads| state.walk(leads, true));
            leads.is_ok_and(|(_, id)| id.is_some_and(|id| state.is_dir(id)))
        });

        let link = Link {
            target,
            dir: is_dir,
        };

        let id = state.insert(Node::Symlink(common::next_id(), link));
        state.name(dir, name, id)
    }

    pub(crate) fn hard_link(&self, original: &[u16], path: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let (_, id) = state.resolve(original, false)?;

        if state.is_dir_like(id) {
            return error(ErrorKind::PermissionDenied);
        }

        let (_, dir, name) = state.vacant(path)?;
        state.renamed(id)?;
        state.name(dir, name, id)
    }

    pub(crate) fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name) = state.vacant(to)?;
        let (_, id) = state.resolve(from, true)?;

        let (data, metadata) = match state.find(id)? {
            Node::File(file) => {
                let data = guard(file).data.clone();
                (data, file::file_metadata(file))
            }
            Node::Below(_, origin, Kind::File) => {
                let metadata = state.lower.metadata(*origin)?;
                (MemoryData::Base(*origin, metadata.size), metadata)
            }
            Node::Below(..) => return error(ErrorKind::InvalidInput),
            _ => return error(ErrorKind::IsADirectory),
        };

        // What it is a copy of is relied on, which goes for a copy of a copy
        // as well.
        if let MemoryData::Base(origin, _) = &data {
            state.lower.rely(Rely::Node(*origin))?;
        }

        let id = common::next_id();
        let copy = file::new_file(state.lower.made(id), data);

        #[cfg(unix)]
        {
            guard(&copy).executable = metadata.executable;
        }

        #[cfg(not(unix))]
        let _ = metadata;

        let id = state.insert(Node::File(copy));
        state.name(dir, name, id)
    }

    /// Which replaces anything but a directory, or a link to one.
    pub(crate) fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (mut from_path, from_dir, from_name) = state.parent(from)?;
        let from_entry = state.lookup(from_dir, &from_name, true)?;
        let (mut to_path, to_dir, to_name) = state.parent(to)?;
        let existing = state.lookup(to_dir, &to_name, true)?;

        let Some((from_name, from_id)) = from_entry else {
            return error(ErrorKind::NotFound);
        };

        // The same name, which can be written with another case.
        if let Some((name, _)) = &existing
            && from_dir == to_dir
            && *name == from_name
        {
            if to_name != from_name {
                state.renamed(from_id)?;
                state.unname(from_dir, &from_name)?;
                state.name(from_dir, to_name, from_id)?;
            }

            return Ok(());
        }

        from_path.names.push(from_name.clone());

        to_path.names.push(match &existing {
            Some((name, _)) => name.clone(),
            None => to_name.clone(),
        });

        if state.is_dir(from_id) && to_path.starts_with(&from_path) {
            return error(ErrorKind::InvalidInput);
        }

        if let Some((_, id)) = &existing
            && state.is_dir_like(*id)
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

        state.name(to_dir, to_name, from_id)?;
        state.unname(from_dir, &from_name)?;
        state.prune();
        Ok(())
    }

    /// Which Windows can't do.
    #[expect(clippy::unused_self, reason = "the same as on other platforms")]
    pub(crate) fn exchange(&self, _: &[u16], _: &[u16]) -> io::Result<()> {
        error(ErrorKind::Unsupported)
    }

    /// Which a directory, or a link to one, can't be removed by.
    pub(crate) fn remove_file(&self, path: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if state.is_dir_like(id) {
            return error(ErrorKind::PermissionDenied);
        }

        state.renamed(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }

    /// Which also removes a link to a directory.
    pub(crate) fn remove_dir(&self, path: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if !state.is_dir_like(id) {
            return error(ErrorKind::NotADirectory);
        }

        if state.is_dir(id) && !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.renamed(id)?;
        state.emptied(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }

    /// Which removes a link to a directory rather than what is in it.
    pub(crate) fn remove_dir_all(&self, path: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if !state.is_dir_like(id) {
            return error(ErrorKind::NotADirectory);
        }

        state.touch(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }
}
