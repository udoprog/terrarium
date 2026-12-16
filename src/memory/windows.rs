//! A filesystem in memory which behaves like one on Windows, where paths are
//! 16-bit units that do not have to be valid UTF-16, there are volumes like
//! drives that each have a root, and each drive has a current directory.
//!
//! Paths are made whole before anything looks at them, so going up takes away
//! the name before no matter what that is. Symbolic links are to files or to
//! directories, which is decided when they are made, and they are removed like
//! what they are to.

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex};

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::platform::windows::{self, Anchor, Parsed, Step, Volume};
use crate::shared::{error, guard};
use crate::{File, Kind, Lock, Metadata};

use super::common::{self, Faults, Locked, NodeId, SharedFile};

type Name = Box<[u16]>;

/// How many reparse points Windows goes through.
const MAX_FOLLOW: usize = 63;

/// Clones refer to the same filesystem.
#[derive(Clone, Default)]
pub(crate) struct WindowsMemory {
    state: Arc<Mutex<State>>,
}

/// Where something is, from the root of a volume.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Location {
    volume: Volume,
    names: Vec<Name>,
}

impl Location {
    fn root(volume: Volume) -> Self {
        Self {
            volume,
            names: Vec::new(),
        }
    }

    fn write(&self) -> Vec<u16> {
        windows::write(&self.volume, &self.names)
    }

    /// Whether this is `other` or inside of it.
    fn starts_with(&self, other: &Self) -> bool {
        self.volume == other.volume && self.names.starts_with(&other.names)
    }

    /// Where steps lead from here, without looking at what is there.
    fn extend(&mut self, steps: Vec<Step>) {
        for step in steps {
            match step {
                Step::Name(name) => self.names.push(name),
                Step::Parent => drop(self.names.pop()),
            }
        }
    }
}

struct State {
    /// Every live node, including roots and nodes no longer reachable through
    /// a directory entry until they are pruned.
    nodes: HashMap<NodeId, Node>,
    /// The directory that is the root of each volume.
    roots: BTreeMap<Volume, NodeId>,
    /// The current directory, which is on the volume that paths that start
    /// from a root are on.
    current: Location,
    /// The current directory of each other volume that has had one.
    elsewhere: BTreeMap<Volume, Location>,
    locks: HashMap<NodeId, Arc<Locked>>,
    faults: Faults<WindowsMemory>,
    /// Every file that has been opened to read it.
    opened: Vec<Location>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made.
    basic: bool,
    /// Whether names that differ only by case are different ones.
    case_sensitive: bool,
}

enum Node {
    Dir(NodeId, BTreeMap<Name, NodeId>),
    Symlink(NodeId, Link),
    File(SharedFile),
}

struct Link {
    /// What it leads to, which is what it reads as.
    target: Box<[u16]>,
    /// Whether it is a link to a directory.
    dir: bool,
}

impl Node {
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(id, _) | Self::Symlink(id, _) => *id,
            Self::File(file) => common::file_id(file),
        }
    }

    /// Has to come after something has got or lost a name.
    fn renamed(&self) {
        if let Self::File(file) = self {
            common::renamed(file);
        }
    }
}

impl Default for State {
    fn default() -> Self {
        let root = common::next_id();
        let volume = Volume::Drive(b'C');

        Self {
            nodes: HashMap::from([(root, Node::Dir(root, BTreeMap::new()))]),
            roots: BTreeMap::from([(volume.clone(), root)]),
            current: Location::root(volume),
            elsewhere: BTreeMap::new(),
            locks: HashMap::new(),
            faults: Faults::default(),
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: false,
        }
    }
}

fn parse(path: &[u16]) -> io::Result<Parsed> {
    windows::parse(path)
}

impl State {
    fn find(&self, id: NodeId) -> io::Result<&Node> {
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
            _ => false,
        }
    }

    fn entries(&self, id: NodeId) -> io::Result<&BTreeMap<Name, NodeId>> {
        match self.find(id)? {
            Node::Dir(_, entries) => Ok(entries),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn entries_mut(&mut self, id: NodeId) -> io::Result<&mut BTreeMap<Name, NodeId>> {
        match self.nodes.get_mut(&id) {
            Some(Node::Dir(_, entries)) => Ok(entries),
            Some(..) => error(ErrorKind::NotADirectory),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Add a node, which has no name until it is given one.
    fn insert(&mut self, node: Node) -> NodeId {
        let id = node.id();
        self.nodes.insert(id, node);
        id
    }

    /// Give something a name in a directory.
    fn name(&mut self, dir: NodeId, name: Name, id: NodeId) -> io::Result<()> {
        self.entries_mut(dir)?.insert(name, id);
        Ok(())
    }

    /// What is called `name` in a directory, and what it is called there,
    /// which can differ by case.
    fn lookup(&self, dir: NodeId, name: &[u16]) -> io::Result<Option<(Name, NodeId)>> {
        let entries = self.entries(dir)?;

        let found = if self.case_sensitive {
            entries.get_key_value(name)
        } else {
            entries
                .iter()
                .find(|(entry, _)| windows::same_name(entry, name))
        };

        Ok(found.map(|(name, id)| (name.clone(), *id)))
    }

    /// The directory that is the root of a volume.
    fn root(&self, volume: &Volume) -> io::Result<NodeId> {
        self.roots
            .get(volume)
            .copied()
            .ok_or_else(|| ErrorKind::NotFound.into())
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
    fn target(&self, dir: &Location, target: &[u16]) -> io::Result<Location> {
        let parsed = windows::parse_link(target)?;

        if parsed.anchor != Anchor::Relative {
            return Ok(self.locate(parsed, Some(&dir.volume)));
        }

        let mut at = dir.clone();
        at.extend(parsed.steps);
        Ok(at)
    }

    /// What is somewhere, and where that is without links, which is there
    /// even if only the last name is not. `follow` is whether the last name
    /// is followed if it is a link.
    fn walk(&self, at: Location, follow: bool) -> io::Result<(Location, Option<NodeId>)> {
        let mut current = self.root(&at.volume)?;
        let mut out = Location::root(at.volume);
        let mut pending = at.names.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(name) = pending.pop() {
            if !self.is_dir(current) {
                return error(ErrorKind::NotFound);
            }

            let last = pending.is_empty();

            let Some((stored, next)) = self.lookup(current, &name)? else {
                if last {
                    out.names.push(name);
                    return Ok((out, None));
                }

                return error(ErrorKind::NotFound);
            };

            match self.find(next)? {
                Node::Symlink(_, link) if follow || !last => {
                    followed += 1;

                    if followed > MAX_FOLLOW {
                        return Err(io::Error::other("the name of a file cannot be resolved"));
                    }

                    // From the root again, since what is relative is made
                    // whole with where the link is.
                    let target = self.target(&out, &link.target)?;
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
    fn resolve(&self, path: &[u16], follow: bool) -> io::Result<(Location, NodeId)> {
        match self.walk(self.locate(parse(path)?, None), follow)? {
            (at, Some(id)) => Ok((at, id)),
            (_, None) => error(ErrorKind::NotFound),
        }
    }

    /// The directory that the last name of a path is in, and that name.
    fn parent(&self, path: &[u16]) -> io::Result<(Location, NodeId, Name)> {
        let mut at = self.locate(parse(path)?, None);
        let name = at.names.pop().ok_or(ErrorKind::InvalidInput)?;
        self.parent_at(at, name)
    }

    fn parent_at(&self, at: Location, name: Name) -> io::Result<(Location, NodeId, Name)> {
        match self.walk(at, true)? {
            (at, Some(dir)) if self.is_dir(dir) => Ok((at, dir, name)),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// What is at the last name of a path, which is not followed if it is a
    /// link, and where it is.
    fn entry(&self, path: &[u16]) -> io::Result<(Location, NodeId, Name, NodeId)> {
        let (at, dir, name) = self.parent(path)?;

        match self.lookup(dir, &name)? {
            Some((name, id)) => Ok((at, dir, name, id)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Where something new is to be made.
    fn vacant(&self, path: &[u16]) -> io::Result<(Location, NodeId, Name)> {
        let (at, dir, name) = self.parent(path)?;
        let (dir, name) = self.vacant_in(dir, name)?;
        Ok((at, dir, name))
    }

    fn vacant_in(&self, dir: NodeId, name: Name) -> io::Result<(NodeId, Name)> {
        if self.lookup(dir, &name)?.is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((dir, name))
    }

    fn is_empty(&self, id: NodeId) -> bool {
        self.entries(id).is_ok_and(BTreeMap::is_empty)
    }

    fn paths(&self, at: &mut Location, id: NodeId, out: &mut Vec<Vec<u16>>) {
        let Ok(entries) = self.entries(id) else {
            return;
        };

        for (name, child) in entries {
            at.names.push(name.clone());

            if self.is_dir(*child) {
                self.paths(at, *child, out);
            } else {
                out.push(at.write());
            }

            at.names.pop();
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

    fn metadata(&mut self, id: NodeId) -> io::Result<Metadata> {
        self.looked = self.looked.saturating_add(1);

        Ok(match self.find(id)? {
            Node::Dir(id, _) => common::dir_metadata(*id),
            Node::Symlink(id, _) => common::link_metadata(*id, 0),
            Node::File(file) => common::file_metadata(file),
        })
    }

    #[cfg(unix)]
    fn file(&self, id: NodeId) -> io::Result<&SharedFile> {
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
                    let id = self.insert(Node::Dir(common::next_id(), BTreeMap::new()));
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

impl WindowsMemory {
    /// Make a volume available, if it is not already, which is empty.
    pub(crate) fn add_volume(&self, volume: Volume) {
        let mut state = guard(&self.state);

        if !state.roots.contains_key(&volume) {
            let id = common::next_id();
            state.nodes.insert(id, Node::Dir(id, BTreeMap::new()));
            state.roots.insert(volume, id);
        }
    }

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

    /// Has to come before anything is changed.
    fn change(&self) -> io::Result<()> {
        let due = guard(&self.state).faults.due();

        if let Some(due) = due {
            due(self);
        }

        guard(&self.state).faults.check()
    }

    pub(crate) fn put(&self, path: &[u16], data: &[u8]) -> io::Result<()> {
        let parsed = parse(path)?;
        self.change()?;

        let mut state = guard(&self.state);
        let mut parent = state.locate(parsed, None);
        parent.names.pop().ok_or(ErrorKind::InvalidInput)?;
        state.create_dirs(parent)?;

        if let (_, Some(id)) = state.walk(state.locate(parse(path)?, None), true)? {
            match state.find(id)? {
                Node::File(file) => common::replace(file, data),
                _ => return error(ErrorKind::PermissionDenied),
            }
        } else {
            let (_, dir, name) = state.vacant(path)?;
            let (_, file) = common::new_file(data.to_vec());
            let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
            state.name(dir, name, id)?;
        }

        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_capabilities(&self, path: &[u16], names: &[&str]) -> io::Result<()> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        common::set_capabilities(state.file(id)?, names)
    }

    #[cfg(unix)]
    pub(crate) fn set_executable(&self, path: &[u16], executable: bool) -> io::Result<()> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        common::set_executable(state.file(id)?, executable);
        Ok(())
    }

    pub(crate) fn list(&self, dir: &[u16]) -> Vec<Vec<u16>> {
        let state = guard(&self.state);

        let Ok((mut at, id)) = state.resolve(dir, true) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        state.paths(&mut at, id, &mut out);
        out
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

    pub(crate) fn metadata(&self, path: &[u16]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        state.metadata(id)
    }

    pub(crate) fn symlink_metadata(&self, path: &[u16]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;
        state.metadata(id)
    }

    pub(crate) fn read_link(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;

        match state.find(id)? {
            Node::Symlink(_, link) => Ok(link.target.to_vec()),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn canonicalize(&self, path: &[u16]) -> io::Result<Vec<u16>> {
        let (at, _) = guard(&self.state).resolve(path, true)?;
        Ok(windows::canonical(&at.volume, &at.names))
    }

    pub(crate) fn read_dir(&self, path: &[u16]) -> io::Result<Vec<(Name, Kind)>> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        let mut out = Vec::new();

        for (name, id) in state.entries(id)? {
            let kind = match state.find(*id)? {
                Node::Dir(..) => Kind::Dir,
                Node::Symlink(..) => Kind::Symlink,
                Node::File(..) => Kind::File,
            };

            out.push((name.clone(), kind));
        }

        Ok(out)
    }

    #[cfg(unix)]
    pub(crate) fn capabilities(&self, path: &[u16]) -> io::Result<Capabilities> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;

        Ok(match state.find(id)? {
            Node::File(file) => guard(file).capabilities,
            _ => Capabilities::NONE,
        })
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
            Node::File(file) => file.clone(),
            _ => return error(ErrorKind::PermissionDenied),
        };

        state.opened.push(at);
        Ok(common::reader(file))
    }

    /// Create a file, with `set` done to it first.
    fn create_file(
        &self,
        path: &[u16],
        set: impl FnOnce(&mut common::PlainMemoryFile),
    ) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name) = state.vacant(path)?;

        let (_, mut file) = common::new_file(Vec::new());
        set(&mut file);
        let file = Arc::new(Mutex::new(file));
        let id = state.insert(Node::File(file.clone()));
        state.name(dir, name, id)?;

        let fs = self.clone();
        Ok(common::writer(file, move || fs.change()))
    }

    pub(crate) fn create(&self, path: &[u16]) -> io::Result<File> {
        self.create_file(path, |_| {})
    }

    #[cfg(unix)]
    pub(crate) fn create_executable(&self, path: &[u16]) -> io::Result<File> {
        self.create_file(path, |file| file.executable = true)
    }

    /// What is not relative is made whole, and whether it is a link to a
    /// directory is by what it leads to now.
    pub(crate) fn symlink(&self, target: &[u16], path: &[u16]) -> io::Result<()> {
        let parsed = windows::parse_link(target)?;
        self.change()?;
        let mut state = guard(&self.state);
        let (at, dir, name) = state.vacant(path)?;

        let target: Box<[u16]> = match parsed.anchor {
            Anchor::Relative => target.into(),
            _ => state.locate(parsed, None).write().into(),
        };

        let leads = state.target(&at, &target);
        let leads = leads.and_then(|leads| state.walk(leads, true));
        let is_dir = leads.is_ok_and(|(_, id)| id.is_some_and(|id| state.is_dir(id)));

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
        state.find(id)?.renamed();
        state.name(dir, name, id)
    }

    pub(crate) fn copy(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name) = state.vacant(to)?;
        let (_, id) = state.resolve(from, true)?;

        let (_, copy) = match state.find(id)? {
            Node::File(file) => common::copy_file(file)?,
            _ => return error(ErrorKind::IsADirectory),
        };

        let id = state.insert(Node::File(Arc::new(Mutex::new(copy))));
        state.name(dir, name, id)
    }

    /// Which replaces anything but a directory, or a link to one.
    pub(crate) fn rename(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (mut from_path, from_dir, from_name) = state.parent(from)?;
        let from_entry = state.lookup(from_dir, &from_name)?;
        let (mut to_path, to_dir, to_name) = state.parent(to)?;
        let existing = state.lookup(to_dir, &to_name)?;

        let Some((from_name, from_id)) = from_entry else {
            return error(ErrorKind::NotFound);
        };

        // The same name, which can be written with another case.
        if let Some((name, _)) = &existing
            && from_dir == to_dir
            && *name == from_name
        {
            if to_name != from_name {
                let entries = state.entries_mut(from_dir)?;
                entries.remove(&from_name);
                entries.insert(to_name, from_id);
                state.find(from_id)?.renamed();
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

        state.find(from_id)?.renamed();

        if let Some((name, id)) = &existing {
            state.find(*id)?.renamed();
            state.entries_mut(to_dir)?.remove(name);
        }

        state.entries_mut(from_dir)?.remove(&from_name);
        state.name(to_dir, to_name, from_id)?;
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

        state.find(id)?.renamed();
        state.entries_mut(dir)?.remove(&name);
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

        if state.is_dir(id) && !state.is_empty(id) {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.entries_mut(dir)?.remove(&name);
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

        state.touch(id);
        state.entries_mut(dir)?.remove(&name);
        state.prune();
        Ok(())
    }

    fn locked(&self, path: &[u16]) -> io::Result<Arc<Locked>> {
        let mut state = guard(&self.state);

        let id = if let (_, Some(id)) = state.walk(state.locate(parse(path)?, None), true)? {
            id
        } else {
            let (_, dir, name) = state.vacant(path)?;
            let (_, file) = common::new_file(Vec::new());
            let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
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
