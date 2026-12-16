//! A filesystem in memory which behaves like one on Unix, where paths are
//! bytes, there is one root, and going up is done by what is there.
//!
//! It can be the upper layer of an overlay, where a directory that came from
//! the lower layer looks up what it does not have there, see [`Lower`].
//! Whatever has a name is a node in memory, and something from the lower
//! layer that is not a directory stays there, see [`Node::Below`].

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::path::unix::{self, Parsed, Step};
use crate::shared::{MAX_FOLLOW, error, guard};
use crate::{File, Kind, Lock, Metadata};

use super::common::{self, Faults, Locked, NodeId};
use super::file::{self, MemoryData, SharedFile};
use super::lower::{Fresh, Lower, NoLower, Rely};

type Name = Box<[u8]>;

/// Clones refer to the same filesystem.
pub(crate) struct UnixMemory<L = NoLower<u8>>
where
    L: Lower<Unit = u8>,
{
    state: Arc<Mutex<State<L>>>,
}

impl<L> Clone for UnixMemory<L>
where
    L: Lower<Unit = u8>,
{
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

impl Default for UnixMemory {
    fn default() -> Self {
        Self::on(NoLower::default())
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
    /// The names that lead to the current directory from the root.
    current: Vec<Name>,
    locks: HashMap<NodeId, Arc<Locked>>,
    faults: Faults<UnixMemory<L>>,
    /// Every file that has been opened to read it.
    opened: Vec<Vec<Name>>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made, and things can't be exchanged.
    basic: bool,
    /// Whether names that differ only by case are different ones.
    case_sensitive: bool,
    lower: L,
}

/// Something that has a name, where `O` is what something in the lower layer
/// is.
pub(crate) enum Node<O> {
    Dir(Dir<O>),
    /// What it leads to, which is what it reads as.
    Symlink(NodeId, Box<[u8]>),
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

/// The steps that lead to something from the root.
fn steps(names: &[Name]) -> Vec<Step> {
    names.iter().cloned().map(Step::Name).collect()
}

impl<L> State<L>
where
    L: Lower<Unit = u8>,
{
    fn new(lower: L) -> Self {
        let root = common::next_id();

        Self {
            nodes: HashMap::from([(root, dir(root, None))]),
            root,
            rooted: false,
            current: Vec::new(),
            locks: HashMap::new(),
            faults: Faults::default(),
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: true,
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

    /// The root, which is the one in the lower layer if there is one.
    fn root(&mut self) -> io::Result<NodeId> {
        if !self.rooted {
            let origin = self.lower.root(b"/")?;
            self.dir_mut(self.root)?.origin = origin;
            self.rooted = true;
        }

        Ok(self.root)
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
        name: &[u8],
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
                .find(|(entry, _)| unix::same_name(entry, name))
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

    /// The steps from the root of a path.
    fn steps(&self, parsed: Parsed) -> Vec<Step> {
        let mut out = if parsed.absolute {
            Vec::new()
        } else {
            steps(&self.current)
        };

        out.extend(parsed.steps);
        out
    }

    /// Where a symbolic link leads, if it is one.
    fn target(&self, id: NodeId) -> io::Result<Option<Box<[u8]>>> {
        Ok(match self.find(id)? {
            Node::Symlink(_, target) => Some(target.clone()),
            Node::Below(_, origin, Kind::Symlink) => Some(self.lower.target(*origin)?),
            _ => None,
        })
    }

    /// What steps from the root lead to, and the names that lead there
    /// without links, which are there even if only the last one is not.
    /// `follow` is whether the last one is followed if it is a link.
    fn walk(&mut self, steps: Vec<Step>, follow: bool) -> io::Result<(Vec<Name>, Option<NodeId>)> {
        let root = self.root()?;
        let mut current = root;
        let mut out = Vec::new();
        let mut trail = Vec::new();
        let mut pending = steps.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(step) = pending.pop() {
            if !self.is_dir(current) {
                return error(ErrorKind::NotADirectory);
            }

            let name = match step {
                Step::Current => continue,
                Step::Parent => {
                    if let Some(previous) = trail.pop() {
                        current = previous;
                        out.pop();
                    }

                    continue;
                }
                Step::Name(name) => name,
            };

            let last = pending.is_empty();

            let Some((stored, next)) = self.lookup(current, &name, last)? else {
                if last {
                    out.push(name);
                    return Ok((out, None));
                }

                return error(ErrorKind::NotFound);
            };

            match self.target(next)? {
                Some(target) if follow || !last => {
                    followed += 1;

                    if followed > MAX_FOLLOW {
                        return Err(io::Error::other("too many levels of symbolic links"));
                    }

                    let parsed = unix::parse(&target)?;
                    pending.extend(parsed.steps.into_iter().rev());

                    // What is relative is from the directory that the link
                    // is in, which is where this is.
                    if parsed.absolute {
                        current = root;
                        out.clear();
                        trail.clear();
                    }
                }
                _ => {
                    out.push(stored);
                    trail.push(current);
                    current = next;
                }
            }
        }

        Ok((out, Some(current)))
    }

    /// What a path leads to, and its names without links.
    fn resolve(&mut self, path: &[u8], follow: bool) -> io::Result<(Vec<Name>, NodeId)> {
        let steps = self.steps(unix::parse(path)?);

        match self.walk(steps, follow)? {
            (names, Some(id)) => Ok((names, id)),
            (_, None) => error(ErrorKind::NotFound),
        }
    }

    /// The directory that the last name of a path is in, and that name.
    fn parent(&mut self, path: &[u8]) -> io::Result<(Vec<Name>, NodeId, Name)> {
        let (parsed, name) = unix::parse(path)?.split_last()?;
        let steps = self.steps(parsed);
        self.parent_of(steps, name)
    }

    fn parent_of(&mut self, steps: Vec<Step>, name: Name) -> io::Result<(Vec<Name>, NodeId, Name)> {
        let (names, Some(dir)) = self.walk(steps, true)? else {
            return error(ErrorKind::NotFound);
        };

        if !self.is_dir(dir) {
            return error(ErrorKind::NotADirectory);
        }

        Ok((names, dir, name))
    }

    /// What is at the last name of a path, which is not followed if it is a
    /// link, and where it is.
    fn entry(&mut self, path: &[u8]) -> io::Result<(Vec<Name>, NodeId, Name, NodeId)> {
        let (names, dir, name) = self.parent(path)?;

        match self.lookup(dir, &name, true)? {
            Some((name, id)) => Ok((names, dir, name, id)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Where something new is to be made.
    fn vacant(&mut self, path: &[u8]) -> io::Result<(NodeId, Name)> {
        let (_, dir, name) = self.parent(path)?;
        self.vacant_in(dir, name)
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

    /// Whether two things are names of the same file.
    fn is_same_file(&self, a: NodeId, b: NodeId) -> io::Result<bool> {
        if a == b {
            return Ok(true);
        }

        Ok(match (self.find(a)?, self.find(b)?) {
            (Node::Below(_, a, _), Node::Below(_, b, _)) => {
                self.lower.metadata(*a)?.id == self.lower.metadata(*b)?.id
            }
            _ => false,
        })
    }

    fn paths(&self, names: &mut Vec<Name>, id: NodeId, out: &mut Vec<Vec<u8>>) {
        let Ok(dir) = self.dir(id) else {
            return;
        };

        for (name, slot) in &dir.entries {
            let Slot::At(child) = slot else {
                continue;
            };

            names.push(name.clone());

            if self.is_dir(*child) {
                self.paths(names, *child, out);
            } else {
                out.push(unix::write(names));
            }

            names.pop();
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

        self.nodes.retain(|id, _| live.contains(id));
        self.locks.retain(|id, _| live.contains(id));
    }

    fn metadata(&self, id: NodeId) -> io::Result<Metadata> {
        Ok(match self.find(id)? {
            Node::Dir(dir) => match dir.origin {
                Some(origin) => self.lower.metadata(origin)?,
                None => common::dir_metadata(self.lower.made(dir.id)),
            },
            Node::Symlink(id, target) => {
                common::link_metadata(self.lower.made(*id), target.len() as u64)
            }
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

    /// Make the directories that steps lead through.
    fn create_dirs(&mut self, steps: Vec<Step>) -> io::Result<()> {
        let count = steps.len();
        let mut at = Vec::new();

        for (n, step) in steps.into_iter().enumerate() {
            match step {
                Step::Parent => {
                    at.pop();
                    continue;
                }
                Step::Current => continue,
                Step::Name(name) => at.push(name),
            }

            let last = n + 1 == count;

            // Where it is can be somewhere else than the path says, after a
            // symbolic link.
            // What is not there, even on the way to where a link leads, is
            // made, unless something else is called that.
            let found = match self.walk(self::steps(&at), true) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok((Vec::new(), None)),
                found => found,
            };

            match found {
                Ok((found, Some(id))) if self.is_dir(id) => at = found,
                Ok((_, Some(..))) if last => return error(ErrorKind::AlreadyExists),
                Ok((_, Some(..))) => return error(ErrorKind::NotADirectory),
                Ok((_, None)) => {
                    let mut parent = at.clone();
                    let name = parent.pop().ok_or(ErrorKind::InvalidInput)?;
                    let (_, dir, name) = self.parent_of(self::steps(&parent), name)?;
                    let (dir, name) = self.vacant_in(dir, name)?;
                    let id = self.insert(self::dir(common::next_id(), None));
                    self.name(dir, name, id)?;
                }
                Err(e) if last => match self.walk(self::steps(&at), false) {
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
    L: Lower<Unit = u8>;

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
        self.0.root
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

impl UnixMemory {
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

    pub(crate) fn opened(&self) -> Vec<Vec<u8>> {
        let opened = core::mem::take(&mut guard(&self.state).opened);
        opened.iter().map(|names| unix::write(names)).collect()
    }

    pub(crate) fn looked(&self) -> usize {
        core::mem::take(&mut guard(&self.state).looked)
    }

    pub(crate) fn put(&self, path: &[u8], data: &[u8]) -> io::Result<()> {
        let (parent, _) = unix::parse(path)?.split_last()?;
        self.change()?;

        let mut state = guard(&self.state);
        let steps = state.steps(parent);
        state.create_dirs(steps)?;
        let steps = state.steps(unix::parse(path)?);

        if let (_, Some(id)) = state.walk(steps, true)? {
            match state.find(id)? {
                Node::File(file) => file::replace(file, data),
                _ => return error(ErrorKind::IsADirectory),
            }
        } else {
            let (dir, name) = state.vacant(path)?;
            let id = common::next_id();
            let file = file::new_file(state.lower.made(id), file::memory(data.to_vec()));
            let id = state.insert(Node::File(file));
            state.name(dir, name, id)?;
        }

        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_executable(&self, path: &[u8], executable: bool) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        file::set_executable(state.file(id)?, executable);
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_capabilities(&self, path: &[u8], names: &[&str]) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        file::set_capabilities(state.file(id)?, names)
    }

    pub(crate) fn list(&self, dir: &[u8]) -> Vec<Vec<u8>> {
        let mut state = guard(&self.state);

        let Ok((mut names, id)) = state.resolve(dir, true) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        state.paths(&mut names, id, &mut out);
        out
    }

    fn locked(&self, path: &[u8]) -> io::Result<Arc<Locked>> {
        let mut state = guard(&self.state);
        let steps = state.steps(unix::parse(path)?);

        let id = if let (_, Some(id)) = state.walk(steps, true)? {
            id
        } else {
            let (dir, name) = state.vacant(path)?;
            let id = common::next_id();
            let file = file::new_file(state.lower.made(id), file::memory(Vec::new()));
            let id = state.insert(Node::File(file));
            state.name(dir, name, id)?;
            id
        };

        Ok(state.locks.entry(id).or_default().clone())
    }

    pub(crate) fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        Ok(common::try_lock(self.locked(path)?))
    }

    pub(crate) fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        Ok(common::lock(self.locked(path)?))
    }
}

impl<L> UnixMemory<L>
where
    L: Lower<Unit = u8>,
{
    /// One that is the upper layer on top of another.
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
        let before = core::mem::replace(&mut *state, State::new(lower));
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

    pub(crate) fn current_dir(&self) -> Vec<u8> {
        unix::write(&guard(&self.state).current)
    }

    pub(crate) fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (names, id) = state.resolve(path, true)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        state.current = names;
        Ok(())
    }

    pub(crate) fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    pub(crate) fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;
        state.looked = state.looked.saturating_add(1);
        state.metadata(id)
    }

    /// Which nothing is on Unix, see [`FilesystemSealed::is_dir_link`].
    ///
    /// [`FilesystemSealed::is_dir_link`]: crate::filesystem::sealed::FilesystemSealed::is_dir_link
    pub(crate) fn is_dir_link(&self, path: &[u8]) -> io::Result<bool> {
        guard(&self.state).resolve(path, false)?;
        Ok(false)
    }

    /// Which is the same as [`Self::symlink`], since links on Unix are to
    /// whatever they lead to.
    pub(crate) fn symlink_as(&self, target: &[u8], path: &[u8], _: bool) -> io::Result<()> {
        self.symlink(target, path)
    }

    pub(crate) fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;

        match state.target(id)? {
            Some(target) => Ok(target.into()),
            None => error(ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        let (names, _) = guard(&self.state).resolve(path, true)?;
        Ok(unix::write(&names))
    }

    pub(crate) fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Name, Kind)>> {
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
    pub(crate) fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        let node = state.find(id)?;

        match (node, node.origin()) {
            (Node::File(file), _) => Ok(guard(file).capabilities),
            (_, Some(origin)) => state.lower.capabilities(origin),
            _ => Ok(Capabilities::NONE),
        }
    }

    pub(crate) fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        let parsed = unix::parse(path)?;
        self.change()?;
        let mut state = guard(&self.state);
        let steps = state.steps(parsed);
        state.create_dirs(steps)
    }

    pub(crate) fn open(&self, path: &[u8]) -> io::Result<File> {
        let mut state = guard(&self.state);
        let (names, id) = state.resolve(path, true)?;

        let file = match state.find(id)? {
            Node::File(file) => file::open(file, &state.lower)?,
            Node::Below(_, origin, Kind::File) => state.lower.open(*origin)?,
            _ => return error(ErrorKind::IsADirectory),
        };

        state.opened.push(names);
        Ok(file)
    }

    /// Create a file with something in it, which can be written to after.
    pub(crate) fn create_with(
        &self,
        path: &[u8],
        data: MemoryData<L::Origin>,
        #[cfg(unix)] executable: bool,
    ) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(path)?;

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

    pub(crate) fn create(&self, path: &[u8]) -> io::Result<File> {
        self.create_with(
            path,
            file::memory(Vec::new()),
            #[cfg(unix)]
            false,
        )
    }

    #[cfg(unix)]
    pub(crate) fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        self.create_with(path, file::memory(Vec::new()), true)
    }

    pub(crate) fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        unix::parse(target)?;
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(path)?;
        let id = state.insert(Node::Symlink(common::next_id(), target.into()));
        state.name(dir, name, id)
    }

    pub(crate) fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let (_, id) = state.resolve(original, false)?;

        if state.is_dir(id) {
            return error(ErrorKind::PermissionDenied);
        }

        let (dir, name) = state.vacant(path)?;
        state.renamed(id)?;
        state.name(dir, name, id)
    }

    pub(crate) fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(to)?;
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

    pub(crate) fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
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

        let dir = state.is_dir(from_id);
        from_path.push(from_name.clone());

        to_path.push(match &existing {
            Some((name, _)) => name.clone(),
            None => to_name.clone(),
        });

        if dir && to_path.starts_with(&from_path) {
            return error(ErrorKind::InvalidInput);
        }

        if let Some((_, there)) = existing {
            match (dir, state.is_dir(there)) {
                // Both are names of the same file, which then keeps them.
                (false, false) if state.is_same_file(from_id, there)? => return Ok(()),
                (false, true) => return error(ErrorKind::IsADirectory),
                (true, true) if !state.is_empty(there)? => {
                    return error(ErrorKind::DirectoryNotEmpty);
                }
                (true, false) => return error(ErrorKind::NotADirectory),
                _ => {}
            }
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
        state.prune();
        Ok(())
    }

    pub(crate) fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        // Both lead somewhere before either has to be there.
        let (mut a_path, a_dir, a_name) = state.parent(a)?;
        let (mut b_path, b_dir, b_name) = state.parent(b)?;

        let Some((a_name, a_id)) = state.lookup(a_dir, &a_name, true)? else {
            return error(ErrorKind::NotFound);
        };

        let Some((b_name, b_id)) = state.lookup(b_dir, &b_name, true)? else {
            return error(ErrorKind::NotFound);
        };

        if a_dir == b_dir && a_name == b_name {
            return Ok(());
        }

        a_path.push(a_name.clone());
        b_path.push(b_name.clone());

        if a_path.starts_with(&b_path) || b_path.starts_with(&a_path) {
            return error(ErrorKind::InvalidInput);
        }

        state.renamed(a_id)?;
        state.renamed(b_id)?;
        state.name(a_dir, a_name, b_id)?;
        state.name(b_dir, b_name, a_id)
    }

    pub(crate) fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if state.is_dir(id) {
            return error(ErrorKind::IsADirectory);
        }

        state.renamed(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }

    pub(crate) fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        if !state.is_empty(id)? {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.renamed(id)?;
        state.emptied(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }

    pub(crate) fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        // A symbolic link is removed rather than what it leads to.
        if state.find(id)?.kind() == Kind::File {
            return error(ErrorKind::NotADirectory);
        }

        state.touch(id)?;
        state.unname(dir, &name)?;
        state.prune();
        Ok(())
    }
}
