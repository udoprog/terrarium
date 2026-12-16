//! Changes that are staged on top of a filesystem that behaves like on Unix,
//! where paths are bytes.
//!
//! What has been staged is a graph of nodes held in memory, which is how things
//! are now and what everything that looks at the filesystem goes by. Nothing is
//! recorded about how it got there.
//!
//! What is done to the base when applying is worked out by comparing that graph
//! to the base, see [`plan`]. This means that what happens on the way, like
//! writing to a temporary file that is then moved over another one, is not
//! repeated. What it was for is: anything that takes the place of something is
//! made beside it and moved over it, which Unix does at once, see [`Emit`].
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
use std::io::{self, ErrorKind};
use std::sync::Mutex;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::memory_node::MemoryData;
use crate::platform::unix::{self, Step};
use crate::shared::{MAX_FOLLOW, error, guard, now};
use crate::{File, Kind, Lock, Metadata};

use super::common::{
    self, Change, Contents, Diff, Elsewhere, Failure, Id, OperationKind, Reason, Source, Writer,
    absent, file_metadata, fresh, is_same_thing, is_unchanged, unchanging,
};

type Name = Box<[u8]>;
/// Where something is, as the names that lead there from the root.
type Loc = Vec<Name>;
type Key = u64;
type Shared = common::Shared<Found>;
type Operation = OperationKind<Vec<u8>>;

/// The filesystem below, with paths as bytes.
pub(crate) trait Base: Send + Sync {
    fn current_dir(&self) -> io::Result<Vec<u8>>;
    fn set_current_dir(&self, path: &[u8]) -> io::Result<()>;
    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata>;
    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Name, Kind)>>;
    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>>;
    #[cfg(unix)]
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities>;
    fn open(&self, path: &[u8]) -> io::Result<File>;
    fn create(&self, path: &[u8]) -> io::Result<File>;
    #[cfg(unix)]
    fn create_executable(&self, path: &[u8]) -> io::Result<File>;
    fn create_dir_all(&self, path: &[u8]) -> io::Result<()>;
    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()>;
    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()>;
    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()>;
    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()>;
    fn remove_file(&self, path: &[u8]) -> io::Result<()>;
    fn remove_dir(&self, path: &[u8]) -> io::Result<()>;
    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>>;
    fn lock(&self, path: &[u8]) -> io::Result<Lock>;
}

#[cfg(feature = "memory")]
impl Base for crate::memory::unix::UnixMemory {
    fn current_dir(&self) -> io::Result<Vec<u8>> {
        Ok(Self::current_dir(self))
    }

    fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        Self::set_current_dir(self, path)
    }

    fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        Self::symlink_metadata(self, path)
    }

    fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Name, Kind)>> {
        Self::read_dir(self, path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        Self::read_link(self, path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        Self::capabilities(self, path)
    }

    fn open(&self, path: &[u8]) -> io::Result<File> {
        Self::open(self, path)
    }

    fn create(&self, path: &[u8]) -> io::Result<File> {
        Self::create(self, path)
    }

    #[cfg(unix)]
    fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        Self::create_executable(self, path)
    }

    fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        Self::create_dir_all(self, path)
    }

    fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        Self::symlink(self, target, path)
    }

    fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        Self::hard_link(self, original, path)
    }

    fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        Self::copy(self, from, to)
    }

    fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        Self::rename(self, from, to)
    }

    fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        Self::remove_file(self, path)
    }

    fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        Self::remove_dir(self, path)
    }

    fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        Self::try_lock(self, path)
    }

    fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        Self::lock(self, path)
    }
}

/// Write where something is as a path.
fn write(loc: &[Name]) -> Vec<u8> {
    unix::write(loc)
}

/// Something in a directory.
fn join(loc: &[Name], name: &[u8]) -> Loc {
    let mut out = loc.to_vec();
    out.push(name.into());
    out
}

/// Where something is, and everything that it is in.
fn ancestors(loc: &[Name]) -> impl Iterator<Item = &[Name]> {
    (0..=loc.len()).rev().filter_map(|n| loc.get(..n))
}

/// The directory that something is in.
fn parent(loc: &[Name]) -> Option<&[Name]> {
    loc.split_last().map(|(_, parent)| parent)
}

fn names(base: &dyn Base, dir: &[Name]) -> io::Result<BTreeSet<Name>> {
    let entries = base.read_dir(&write(dir))?;
    Ok(entries.into_iter().map(|(name, _)| name).collect())
}

/// Changes on top of a filesystem that behaves like on Unix.
#[derive(Clone)]
pub(crate) struct UnixStaged {
    base: Arc<dyn Base>,
    state: Arc<Mutex<State>>,
}

/// Something that has been found in the base, see [`Seen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Found(usize);

/// What was found in the base, and where. This is what the base is compared to
/// when applying.
///
/// Where it is found is what it is called in the directory that it was found
/// in, and not a path, since that is what it is called no matter where that
/// directory has been moved to by what is staged. Where it is is only worked
/// out when the base has to be looked at, see [`State::base_path`].
struct Seen {
    /// The directory that it was found in. Only the root is not in one.
    parent: Option<Found>,
    name: Name,
    metadata: Metadata,
    /// Whether anything that is staged depends on it being as it was found.
    /// Until then it is whatever the base has, and is kept up to date with it.
    depended: bool,
    /// What was in it, if what is staged depends on that.
    listing: Option<BTreeSet<Name>>,
    /// What was found not to be in it, where something has been made.
    vacant: BTreeSet<Name>,
}

struct State {
    base: Arc<dyn Base>,
    /// Every node. Those that something replaced or removed are kept until it
    /// is applied, since a file that is open for writing can still refer to
    /// them.
    nodes: HashMap<Key, Node>,
    next: Key,
    /// The directory that is the root.
    root: Option<Key>,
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
    Symlink(Id, Vec<u8>),
    /// A file or symbolic link in the base, wherever it is now.
    Base(Found),
}

struct Dir {
    id: Id,
    /// A directory in the base that what is not here is looked up in.
    origin: Option<Found>,
    entries: BTreeMap<Name, Slot>,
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
    /// Nothing is staged, so it is what the base has here.
    Implicit(Loc),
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
    fn new(base: Arc<dyn Base>) -> Self {
        Self {
            base,
            nodes: HashMap::new(),
            next: 0,
            root: None,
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
    fn found(&mut self, parent: Option<Found>, name: Name, metadata: Metadata) -> Found {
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

    /// Where something that was found in the base is there, which is where it
    /// was found.
    fn base_path(&self, found: Found) -> Loc {
        let mut names = Vec::new();
        let mut at = self.seen(found);

        while let Some(parent) = at.parent {
            names.push(at.name.clone());
            at = self.seen(parent);
        }

        names.reverse();
        names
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

    fn ensure_root(&mut self) -> io::Result<Key> {
        if let Some(key) = self.root {
            return Ok(key);
        }

        let metadata = self.base.symlink_metadata(b"/")?;

        if metadata.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        let found = self.found(None, Name::default(), metadata);
        let key = self.insert(Node::Dir(Dir::new(metadata.id, Some(found))));
        self.root = Some(key);
        Ok(key)
    }

    /// What is in a directory by that name, which is looked up in the base if
    /// that is the only place that it can be.
    ///
    /// What nothing depends on is looked up again if it is what was asked for,
    /// since it is whatever the base has by now. What is on the way to it is
    /// not, which is what keeps this from depending on how deep it is.
    fn child(&mut self, dir: Key, name: &[u8], last: bool) -> io::Result<Option<Thing>> {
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

            let path = write(&self.base_path(origin));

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
                    self.dir_mut(dir)?.entries.insert(name.into(), slot);
                    Ok(Some(thing))
                }
            };
        }

        let Some(inside) = inside else {
            return Ok(None);
        };

        let path = write(&join(&self.base_path(inside), name));

        let Some(metadata) = absent(self.base.symlink_metadata(&path))? else {
            return Ok(None);
        };

        let thing = self.insert_base(inside, name, metadata);
        let slot = Slot::At(thing.key);
        self.dir_mut(dir)?.entries.insert(name.into(), slot);
        Ok(Some(thing))
    }

    /// Make a node for what was found in a directory in the base.
    fn insert_base(&mut self, inside: Found, name: &[u8], metadata: Metadata) -> Thing {
        let found = self.found(Some(inside), name.into(), metadata);

        let node = match metadata.kind {
            Kind::Dir => Node::Dir(Dir::new(metadata.id, Some(found))),
            _ => Node::Base(found),
        };

        Thing {
            key: self.insert(node),
            kind: metadata.kind,
        }
    }

    /// The directory that is somewhere without any symbolic links on the way.
    fn dir_key(&mut self, loc: &[Name]) -> io::Result<Key> {
        let mut key = self.ensure_root()?;

        for (n, name) in loc.iter().enumerate() {
            let Some(thing) = self.child(key, name, n + 1 == loc.len())? else {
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

    /// The directory that something is in, and what it is called there. Also
    /// gives what device that is on.
    fn parent_info(&mut self, loc: &[Name]) -> io::Result<(Key, Name, u64)> {
        // Only the root does not have one.
        let Some((name, parent)) = loc.split_last() else {
            return error(ErrorKind::ResourceBusy);
        };

        let key = self.dir_key(parent)?;
        self.depend(key);
        Ok((key, name.clone(), self.device(key)?))
    }

    fn metadata(&self, thing: Thing) -> io::Result<Metadata> {
        Ok(match self.node(thing.key)? {
            Node::Dir(dir) => match dir.origin {
                Some(found) => self.current(found)?,
                None => unchanging(Kind::Dir, dir.id, 0),
            },
            Node::Symlink(id, target) => unchanging(Kind::Symlink, *id, target.len() as u64),
            Node::File(file) => file_metadata(&guard(file)),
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

        let now = absent(self.base.symlink_metadata(&write(&self.base_path(found))))?;

        Ok(match now {
            Some(now) if is_same_thing(&seen.metadata, &now) => now,
            _ => seen.metadata,
        })
    }

    /// The steps to something from the root.
    fn steps(&self, path: &[u8]) -> io::Result<Vec<Step>> {
        if path.is_empty() {
            return error(ErrorKind::NotFound);
        }

        let parsed = unix::parse(path)?;

        if parsed.absolute {
            return Ok(parsed.steps);
        }

        let mut steps = unix::parse(&self.base.current_dir()?)?.steps;
        steps.extend(parsed.steps);
        Ok(steps)
    }

    /// Where something is without any symbolic links on the way, and what is
    /// there, which can be nothing as long as the directory that it is in is
    /// there. `follow` is whether the last one is followed if it is a symbolic
    /// link.
    ///
    /// Going up is going back to where the way there came from, which is the
    /// directory that a link that was followed leads to rather than the one
    /// that it is in.
    fn walk(&mut self, steps: Vec<Step>, follow: bool) -> io::Result<(Loc, Option<Thing>)> {
        let root = self.ensure_root()?;
        let mut current = self.thing(root)?;
        let mut out = Loc::new();
        let mut trail = Vec::new();
        let mut pending = steps.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(step) = pending.pop() {
            if current.kind != Kind::Dir {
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

            let Some(next) = self.child(current.key, &name, last)? else {
                if last {
                    out.push(name);
                    return Ok((out, None));
                }

                return error(ErrorKind::NotFound);
            };

            if next.kind == Kind::Symlink && (follow || !last) {
                followed += 1;

                if followed > MAX_FOLLOW {
                    return Err(io::Error::other("too many levels of symbolic links"));
                }

                let target = unix::parse(&self.link_target(next)?)?;
                pending.extend(target.steps.into_iter().rev());

                // What is relative is from the directory that the link is in,
                // which is where this is.
                if target.absolute {
                    current = self.thing(root)?;
                    out.clear();
                    trail.clear();
                }
            } else {
                out.push(name);
                trail.push(current);
                current = next;
            }
        }

        Ok((out, Some(current)))
    }

    fn resolve(&mut self, path: &[u8], follow: bool) -> io::Result<(Loc, Option<Thing>)> {
        let steps = self.steps(path)?;
        self.walk(steps, follow)
    }

    /// Like [`Self::resolve`], for something that has to be there.
    fn find(&mut self, path: &[u8], follow: bool) -> io::Result<(Loc, Thing)> {
        match self.resolve(path, follow)? {
            (loc, Some(thing)) => Ok((loc, thing)),
            _ => error(ErrorKind::NotFound),
        }
    }

    /// Resolve where something new is to be created.
    fn vacant(&mut self, path: &[u8]) -> io::Result<Loc> {
        match self.resolve(path, false)? {
            (loc, None) => Ok(loc),
            _ => error(ErrorKind::AlreadyExists),
        }
    }

    fn link_target(&self, thing: Thing) -> io::Result<Vec<u8>> {
        match self.node(thing.key)? {
            Node::Symlink(_, target) => Ok(target.clone()),
            Node::Base(found) if thing.kind == Kind::Symlink => {
                self.base.read_link(&write(&self.base_path(*found)))
            }
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// What is in a directory.
    fn children(&self, key: Key) -> io::Result<BTreeMap<Name, Kind>> {
        let dir = self.dir(key)?;
        let mut out = BTreeMap::new();

        if let Some(origin) = dir.origin
            && let Some(entries) = absent(self.base.read_dir(&write(&self.base_path(origin))))?
        {
            out.extend(entries);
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
    fn set(&mut self, dir: Key, name: Name, slot: Slot) -> io::Result<()> {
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
    fn vacate(&mut self, dir: Key, name: Name) -> io::Result<()> {
        self.depend_inside(dir)?;
        let dir = self.dir_mut(dir)?;

        if dir.origin.is_some() {
            dir.entries.insert(name, Slot::Gone);
        } else {
            dir.entries.remove(&name);
        }

        Ok(())
    }

    /// Stage something where nothing is.
    fn make(&mut self, loc: &[Name], make: impl FnOnce(Id) -> Node) -> io::Result<Key> {
        let (dir, name, device) = self.parent_info(loc)?;
        let key = self.insert(make(fresh(device)));
        self.set(dir, name, Slot::At(key))?;
        Ok(key)
    }

    fn create_dir_all(&mut self, path: &[u8]) -> io::Result<()> {
        if let Ok((_, Some(thing))) = self.resolve(path, true)
            && thing.kind == Kind::Dir
        {
            return Ok(());
        }

        let mut steps = self.steps(path)?;
        steps.retain(|step| *step != Step::Current);

        for n in 1..=steps.len() {
            let last = n == steps.len();
            let at = steps.get(..n).unwrap_or_default().to_vec();
            let (real, thing) = self.walk(at.clone(), false)?;

            let Some(mut thing) = thing else {
                self.make(&real, |id| Node::Dir(Dir::new(id, None)))?;
                continue;
            };

            if thing.kind == Kind::Symlink {
                thing = match self.walk(at, true) {
                    Ok((_, Some(thing))) => thing,
                    Err(e) if e.kind() != ErrorKind::NotFound && !last => return Err(e),
                    _ => return error(ErrorKind::AlreadyExists),
                };
            }

            if thing.kind != Kind::Dir {
                return error(if last {
                    ErrorKind::AlreadyExists
                } else {
                    ErrorKind::NotADirectory
                });
            }
        }

        Ok(())
    }

    fn create(&mut self, path: &[u8], data: MemoryData<Found>) -> io::Result<Shared> {
        let loc = self.vacant(path)?;
        let mut made = None;

        self.make(&loc, |id| {
            let file = common::new_file(id, data);
            made = Some(file.clone());
            Node::File(file)
        })?;

        match made {
            Some(file) => Ok(file),
            None => error(ErrorKind::Other),
        }
    }

    fn symlink(&mut self, target: &[u8], path: &[u8]) -> io::Result<()> {
        let loc = self.vacant(path)?;
        let target = target.to_vec();
        self.make(&loc, |id| Node::Symlink(id, target))?;
        Ok(())
    }

    fn hard_link(&mut self, original: &[u8], path: &[u8]) -> io::Result<()> {
        let (original, thing) = self.find(original, false)?;

        if thing.kind == Kind::Dir {
            return error(ErrorKind::PermissionDenied);
        }

        let loc = self.vacant(path)?;
        let (_, _, a) = self.parent_info(&original)?;
        let (dir, name, b) = self.parent_info(&loc)?;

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

    fn copy(&mut self, from: &[u8], to: &[u8]) -> io::Result<()> {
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
            let copy = common::new_file(id, data);

            #[cfg(unix)]
            {
                guard(&copy).executable = metadata.executable;
            }

            Node::File(copy)
        })?;

        Ok(())
    }

    fn rename(&mut self, from: &[u8], to: &[u8]) -> io::Result<()> {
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

    fn exchange(&mut self, a: &[u8], b: &[u8]) -> io::Result<()> {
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
    fn remove(&mut self, loc: &[Name], thing: Thing) -> io::Result<()> {
        let (dir, name, _) = self.parent_info(loc)?;
        self.depend(thing.key);
        self.observe_names(thing.key)?;
        self.touch(thing.key);
        self.vacate(dir, name)
    }

    fn remove_file(&mut self, path: &[u8]) -> io::Result<()> {
        let (loc, thing) = self.find(path, false)?;

        if thing.kind == Kind::Dir {
            return error(ErrorKind::IsADirectory);
        }

        self.remove(&loc, thing)
    }

    fn remove_dir(&mut self, path: &[u8]) -> io::Result<()> {
        let (loc, thing) = self.find(path, false)?;

        if thing.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        if !self.children(thing.key)?.is_empty() {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        self.remove(&loc, thing)
    }

    fn remove_dir_all(&mut self, path: &[u8]) -> io::Result<()> {
        let (loc, thing) = self.find(path, false)?;

        // A symbolic link is removed rather than what it leads to.
        if !matches!(thing.kind, Kind::Dir | Kind::Symlink) {
            return error(ErrorKind::NotADirectory);
        }

        let (dir, name, _) = self.parent_info(&loc)?;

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

    fn contents(&self, thing: Thing) -> io::Result<Contents<Vec<u8>>> {
        let source = match self.node(thing.key)? {
            Node::Base(found)
            | Node::Dir(Dir {
                origin: Some(found),
                ..
            }) => Source::Base(write(&self.base_path(*found))),
            Node::Symlink(_, target) => Source::Symlink(target.clone()),
            Node::File(file) => match &guard(file).data {
                MemoryData::Memory(data) => Source::Memory(data.clone()),
                MemoryData::Base(found, _) => Source::Base(write(&self.base_path(*found))),
                MemoryData::Elsewhere(read, _) => Source::Elsewhere(read.clone()),
            },
            Node::Dir(..) => Source::Dir,
        };

        Ok(Contents {
            metadata: self.metadata(thing)?,
            source,
        })
    }

    /// Where a symbolic link leads.
    fn target(&self, contents: &Contents<Vec<u8>>) -> io::Result<Vec<u8>> {
        match &contents.source {
            Source::Symlink(target) => Ok(target.clone()),
            Source::Base(path) => self.base.read_link(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Whether two things are the same. Anything that can't be read is taken
    /// to be different.
    fn is_same(&self, x: &Contents<Vec<u8>>, y: &Contents<Vec<u8>>) -> bool {
        let (a, b) = (&x.metadata, &y.metadata);

        match (a.kind, b.kind) {
            (Kind::Dir, Kind::Dir) => true,
            (Kind::Symlink, Kind::Symlink) => {
                matches!((self.target(x), self.target(y)), (Ok(a), Ok(b)) if a == b)
            }
            (Kind::File, Kind::File) => {
                if a.id == b.id {
                    return true;
                }

                #[cfg(unix)]
                if a.executable != b.executable {
                    return false;
                }

                let open = |contents: &Contents<Vec<u8>>| {
                    common::open(contents, |path: &Vec<u8>| self.base.open(path))
                };

                a.size == b.size
                    && open(x)
                        .and_then(|x| common::has_same_data(x, open(y)?))
                        .unwrap_or(false)
            }
            _ => a.id == b.id,
        }
    }

    /// What is going to be somewhere, going only by what is staged. The base
    /// does not have to have what this says that it does.
    fn place(&self, loc: &[Name]) -> Place {
        let mut at = match self.root {
            Some(key) => Place::Node(key),
            None => Place::Implicit(Loc::new()),
        };

        for name in loc {
            at = match at {
                Place::Gone => return Place::Gone,
                Place::Implicit(loc) => Place::Implicit(join(&loc, name)),
                Place::Node(key) => match self.nodes.get(&key) {
                    Some(Node::Dir(dir)) => match dir.entries.get(name) {
                        Some(Slot::At(key)) => Place::Node(*key),
                        Some(Slot::Gone) => return Place::Gone,
                        None => match dir.origin {
                            Some(origin) => Place::Implicit(join(&self.base_path(origin), name)),
                            None => return Place::Gone,
                        },
                    },
                    _ => return Place::Gone,
                },
            };
        }

        at
    }

    /// Every node that is staged, in the order of where they are, with where in
    /// the base the directory that the one that they are in was found.
    fn explicit(&self) -> Vec<(Loc, Key, Option<Loc>)> {
        fn visit(state: &State, loc: &[Name], key: Key, out: &mut Vec<(Loc, Key, Option<Loc>)>) {
            let Some(Node::Dir(dir)) = state.nodes.get(&key) else {
                return;
            };

            let inside = dir.origin.map(|origin| state.base_path(origin));

            for (name, slot) in &dir.entries {
                if let Slot::At(child) = slot {
                    let loc = join(loc, name);
                    out.push((loc.clone(), *child, inside.clone()));
                    visit(state, &loc, *child, out);
                }
            }
        }

        let mut out = Vec::new();

        if let Some(key) = self.root {
            visit(self, &[], key, &mut out);
        }

        out
    }

    /// Tell where something was moved to, and where in the base something is
    /// that still is somewhere.
    fn moved(&self) -> (HashSet<Loc>, HashSet<Loc>) {
        let mut moved = HashSet::new();
        let mut kept = HashSet::new();
        let mut elsewhere = Vec::new();

        for (loc, key, inside) in self.explicit() {
            let Some(origin) = self.origin(key) else {
                continue;
            };

            let origin = self.base_path(origin);

            // Where it would be if it had not been moved by itself.
            let home = match (inside, loc.last()) {
                (Some(inside), Some(name)) => join(&inside, name) == origin,
                _ => false,
            };

            if home {
                kept.insert(origin);
            } else {
                elsewhere.push((loc, origin));
            }
        }

        // What has ended up where it was goes first.
        elsewhere.sort_by_key(|(loc, base)| loc != base);

        for (loc, base) in elsewhere {
            // If there is a node there it is one of those that are looked at here.
            let there = matches!(self.place(&base), Place::Implicit(other) if other == base);

            // Only one of the names of a file is the one that was moved.
            if !there && kept.insert(base.clone()) {
                moved.insert(loc);
            }
        }

        (moved, kept)
    }

    fn changes(&self) -> io::Result<Vec<Change<Vec<u8>>>> {
        type Out = (
            Loc,
            Diff<Loc>,
            Option<Contents<Vec<u8>>>,
            Option<Contents<Vec<u8>>>,
        );

        let (moved, kept) = self.moved();
        let mut out = Vec::<Out>::new();

        // Each place along with the one in the base that has what it replaces.
        let mut queue = Vec::new();

        if let Some(key) = self.root {
            queue.push((Loc::new(), Some(key), Some(Loc::new())));
        }

        while let Some((loc, after, base)) = queue.pop() {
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
                    Some(base) => absent(self.base.symlink_metadata(&write(&base)))?
                        .map(|metadata| (base, metadata)),
                    None => None,
                };

                let Some(after) = after else {
                    if let Some((base, metadata)) = before {
                        let before = base_contents(&base, metadata);
                        out.push((base, Diff::Removed, Some(before), None));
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
                        let before = before.map(|(base, metadata)| base_contents(&base, metadata));
                        let contents = self.contents(after)?;

                        let change = match (origin, &before) {
                            (Some(from), _) if moved.contains(&loc) => Some(Diff::Moved(from)),
                            (_, Some(before)) if self.is_same(before, &contents) => None,
                            (_, Some(..)) => Some(Diff::Changed),
                            (_, None) => Some(Diff::Created),
                        };

                        if let Some(change) = change {
                            out.push((loc.clone(), change, before, Some(contents)));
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

                    let inside = inside.as_ref().map(|dir| join(dir, &name));
                    queue.push((join(&loc, &name), child, inside));
                }
            }
        }

        out.sort_by(|a, b| a.0.cmp(&b.0));

        let out = out.into_iter().map(|(loc, change, before, after)| Change {
            path: write(&loc),
            diff: match change {
                Diff::Created => Diff::Created,
                Diff::Changed => Diff::Changed,
                Diff::Removed => Diff::Removed,
                Diff::Moved(from) => Diff::Moved(write(&from)),
            },
            before,
            after,
        });

        Ok(out.collect())
    }
}

/// What is in the base somewhere.
fn base_contents(loc: &[Name], metadata: Metadata) -> Contents<Vec<u8>> {
    Contents {
        metadata,
        source: Source::Base(write(loc)),
    }
}

/// Something to do to the base.
struct Planned {
    operation: Operation,
    action: Action,
    /// What has to be as it was found before this is done, and where it is by
    /// then.
    watch: Vec<(Loc, Found)>,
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

/// Something that is somewhere when everything is done.
struct Placement {
    path: Loc,
    /// What the directory that it is in was found to be, if it was in the base.
    parent: Option<Found>,
    what: What,
    /// Where in the base what it takes the place of is, if anything.
    virt: Option<Loc>,
}

enum What {
    Dir,
    File(Shared),
    Symlink(Vec<u8>),
    /// What is here in the base, which is moved.
    Base(Loc, Kind),
    /// A copy of something in the base.
    Copy(Found),
    /// Another name for something that is made.
    Link(Loc),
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

    if let Some(key) = state.root
        && let Some(origin) = state.origin(key)
    {
        planner.dir(&[], key, Some(&state.base_path(origin)));
    }

    planner.finish()
}

struct Planner<'a> {
    state: &'a State,
    base: &'a dyn Base,
    /// Everything in the base that something that is staged refers to.
    origins: HashSet<Loc>,
    /// What was found in the base, for what is depended on.
    registry: HashMap<Loc, Found>,
    placements: Vec<Placement>,
    /// Where something in the base is in the way of what is staged, or is not
    /// part of it.
    occupants: Vec<Loc>,
    /// Where each thing in the base goes, if it is not where it is.
    moves: BTreeMap<Loc, Vec<Loc>>,
    /// What stays where it is.
    inplace: HashSet<Loc>,
    /// Where each file that is made is first.
    files: HashMap<usize, Loc>,
    /// Where each symbolic link that is made is first.
    symlinks: HashMap<Id, Loc>,
}

impl Planner<'_> {
    fn occupy(&mut self, virt: Option<&Loc>) {
        self.occupants.extend(virt.cloned());
    }

    fn place(&mut self, path: Loc, parent: Option<Found>, what: What, virt: Option<Loc>) {
        self.placements.push(Placement {
            path,
            parent,
            what,
            virt,
        });
    }

    /// What is in a directory when everything is done. `inside` is where what is
    /// not here is, in the base.
    fn dir(&mut self, path: &[Name], key: Key, inside: Option<&[Name]>) {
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
            let at = join(path, &name);
            let virt = inside.map(|inside| join(inside, &name));

            match dir.entries.get(&name) {
                Some(Slot::At(child)) => self.node(at, *child, virt, dir.origin),
                _ => self.occupy(virt.as_ref()),
            }
        }
    }

    fn relocate(&mut self, at: &[Name], origin: Found, parent: Option<Found>, virt: Option<Loc>) {
        let from = self.state.base_path(origin);
        let kind = self.state.seen(origin).metadata.kind;
        self.moves
            .entry(from.clone())
            .or_default()
            .push(at.to_vec());
        self.place(at.to_vec(), parent, What::Base(from, kind), virt);
    }

    fn node(&mut self, at: Loc, key: Key, virt: Option<Loc>, parent: Option<Found>) {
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
                        absent(self.base.symlink_metadata(&write(virt)))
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
    fn home(&self, loc: &[Name]) -> bool {
        self.inplace.contains(loc)
            || matches!(self.state.place(loc), Place::Implicit(other) if other == loc)
    }

    /// Whether what is somewhere in the base is removed before what is copied
    /// from it is, which is when it, or something that it is in, is replaced
    /// by or with a directory. What is replaced otherwise is replaced after
    /// copies are made, and what is removed is removed last.
    fn removed_early(&self, deletes: &BTreeSet<Loc>, loc: &[Name]) -> bool {
        for above in ancestors(loc) {
            if self.moves.contains_key(above) || self.inplace.contains(above) {
                return false;
            }

            if deletes.contains(above) {
                let in_dir = above.len() != loc.len();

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
        renames: &BTreeMap<Loc, Loc>,
        deletes: &BTreeSet<Loc>,
        spare: &BTreeSet<Loc>,
        placed: &BTreeSet<Loc>,
    ) -> Vec<Loc> {
        let related = |a: &[Name], b: &[Name]| a.starts_with(b) || b.starts_with(a);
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
                || ancestors(from).any(|above| above != to.as_slice() && placed.contains(above))
                || placed
                    .range(from.clone()..)
                    .take_while(|loc| loc.starts_with(from))
                    .any(|loc| loc != to);

            if conflict {
                evacuate.push(from.clone());
            }
        }

        evacuate.extend(spare.iter().cloned());

        // Those that are deepest go first, since what is in them has to be out
        // before they are.
        evacuate.sort_by_key(|loc| core::cmp::Reverse(loc.len()));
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
            .filter(|loc| !self.moves.contains_key(*loc))
            .cloned()
            .collect::<BTreeSet<_>>();

        // What is removed along with something that it is in is not removed on
        // its own, unless something between them is moved somewhere else.
        let all = deletes.clone();

        deletes.retain(|loc| {
            !ancestors(loc)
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
            .filter(|loc| self.removed_early(&deletes, loc))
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
    path: Loc,
    parent: Option<(Loc, Found)>,
    occupant: Option<(Loc, bool)>,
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
    base: &'a dyn Base,
    registry: &'a HashMap<Loc, Found>,
    moves: &'a BTreeMap<Loc, Vec<Loc>>,
    /// The one of the names of what is moved that it is moved to.
    renames: &'a BTreeMap<Loc, Loc>,
    /// What is removed from the base, along with what is in it.
    deletes: &'a BTreeSet<Loc>,
    /// What something is copied from, which is removed once it has been.
    spare: &'a BTreeSet<Loc>,
    /// Everywhere that something is put, which is not used for something
    /// temporary.
    placed: BTreeSet<Loc>,
    /// Where things in the base are by now, if they have been moved.
    located: BTreeMap<Loc, Loc>,
    /// Where what is put in place is until it replaces something.
    pending: HashMap<Loc, Loc>,
    taken: HashSet<Loc>,
    count: u64,
    /// What in the base has been removed or replaced already.
    removed: HashSet<Loc>,
    ops: Vec<Planned>,
    replace: Vec<Planned>,
}

impl Emit<'_> {
    /// Move what has to be out of the way first, to somewhere that is not in
    /// anything that is moved or removed.
    fn evacuate(&mut self, evacuate: &[Loc]) {
        let around = evacuate
            .iter()
            .chain(self.deletes.iter())
            .cloned()
            .collect::<HashSet<_>>();

        for from in evacuate {
            let top = ancestors(from)
                .filter(|above| around.contains(*above))
                .last()
                .unwrap_or(from);

            let temporary = self.temporary(parent(top).unwrap_or(top));
            self.rename(from, temporary, None);
        }
    }

    /// What in the base something takes the place of, if anything, and whether
    /// that is a directory.
    fn occupant(&self, virt: Option<Loc>) -> Option<(Loc, bool)> {
        let virt = virt?;

        if !self.deletes.contains(&virt) || self.spare.contains(&virt) {
            return None;
        }

        let metadata = absent(self.base.symlink_metadata(&write(&virt)))
            .ok()
            .flatten()?;
        Some((virt, metadata.kind == Kind::Dir))
    }

    /// Put something in place, or tell what has to wait until everything else
    /// is.
    fn place(&mut self, placement: Placement) -> Option<Late> {
        let Placement {
            path,
            parent: inside,
            what,
            virt,
        } = placement;

        let parent = parent(&path).map(<[Name]>::to_vec).zip(inside);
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
                        let mut step = self.move_step(from, &path, parent, true);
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
                let from = write(&from);

                self.put(&path, parent, occupant, watch, false, |to| {
                    (OperationKind::Copy { from, to }, Action::Copy)
                });
            }
            What::Base(from, _) => {
                let original = self.now(&from);
                self.watch(&from, &original, &mut watch);
                let original = write(&original);

                self.put(&path, parent, occupant, watch, false, |path| {
                    (OperationKind::HardLink { original, path }, Action::HardLink)
                });
            }
            What::Link(original) => {
                let original = self.pending.get(&original).cloned().unwrap_or(original);
                let original = write(&original);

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

        for loc in self.deletes {
            self.remove_tree(loc);
        }

        for loc in self.spare {
            let now = self.now(loc);
            let mut watch = Vec::new();
            self.watch(loc, &now, &mut watch);
            let operation = OperationKind::RemoveFile { path: write(&now) };
            self.push(operation, Action::RemoveFile, watch);
        }

        self.ops
    }

    /// Where something in the base is by now.
    fn now(&self, loc: &[Name]) -> Loc {
        for above in ancestors(loc) {
            if let Some(to) = self.located.get(above) {
                let mut out = to.clone();
                out.extend(loc.iter().skip(above.len()).cloned());
                return out;
            }
        }

        loc.to_vec()
    }

    /// Watch what was found somewhere in the base while it is at `at`.
    fn watch(&self, loc: &[Name], at: &[Name], watch: &mut Vec<(Loc, Found)>) {
        if let Some(found) = self.registry.get(loc) {
            watch.push((at.to_vec(), *found));
        }
    }

    fn push(&mut self, operation: Operation, action: Action, watch: Vec<(Loc, Found)>) {
        self.ops.push(Planned {
            operation,
            action,
            watch,
            replaces: false,
        });
    }

    /// Somewhere in a directory that nothing is going to be at.
    fn temporary(&mut self, dir: &[Name]) -> Loc {
        loop {
            let name = alloc::format!(".terrarium-{}", self.count);
            let loc = join(dir, name.as_bytes());
            self.count = self.count.saturating_add(1);

            if !self.taken.contains(&loc)
                && !self.placed.contains(&loc)
                && absent(self.base.symlink_metadata(&write(&loc)))
                    .ok()
                    .flatten()
                    .is_none()
            {
                self.taken.insert(loc.clone());
                return loc;
            }
        }
    }

    /// Move something that was found at `from` in the base, from wherever it is
    /// by now.
    fn rename(&mut self, from: &[Name], to: Loc, parent: Option<(Loc, Found)>) {
        let step = self.move_step(from, &to, parent, false);
        self.located.insert(from.to_vec(), to);
        self.ops.push(step);
    }

    /// Move something that was found at `from` in the base, from where it is
    /// by now, which is where it has to be when this is done.
    fn move_step(
        &self,
        from: &[Name],
        to: &[Name],
        parent: Option<(Loc, Found)>,
        replaces: bool,
    ) -> Planned {
        let source = self.now(from);
        let mut watch = Vec::new();
        watch.extend(parent);
        self.watch(from, &source, &mut watch);

        Planned {
            operation: OperationKind::Rename {
                from: write(&source),
                to: write(to),
            },
            action: Action::Rename,
            watch,
            replaces,
        }
    }

    /// Put something somewhere. If something in the base is there, which is
    /// `occupant` along with whether it is a directory, it is replaced.
    ///
    /// Something that is not a directory is made somewhere else and moved over
    /// what it replaces later. Otherwise there is no way to do that at once, so
    /// what is there is removed first.
    fn put(
        &mut self,
        loc: &[Name],
        parent: Option<(Loc, Found)>,
        occupant: Option<(Loc, bool)>,
        mut watch: Vec<(Loc, Found)>,
        is_dir: bool,
        make: impl FnOnce(Vec<u8>) -> (Operation, Action),
    ) {
        watch.extend(parent.clone());

        let Some((virt, occupant_is_dir)) = occupant else {
            let (operation, action) = make(write(loc));
            self.push(operation, action, watch);
            return;
        };

        if is_dir || occupant_is_dir {
            self.remove_tree(&virt);
            let (operation, action) = make(write(loc));
            self.push(operation, action, watch);
            return;
        }

        let temporary = self.temporary(parent_of(loc));
        let (operation, action) = make(write(&temporary));
        self.push(operation, action, watch);
        self.pending.insert(loc.to_vec(), temporary.clone());
        self.removed.insert(virt.clone());

        let mut watch = Vec::new();
        watch.extend(parent);
        self.watch(&virt, loc, &mut watch);

        self.replace.push(Planned {
            operation: OperationKind::Rename {
                from: write(&temporary),
                to: write(loc),
            },
            action: Action::Rename,
            watch,
            replaces: true,
        });
    }

    /// Remove what is somewhere in the base, except what is moved somewhere.
    fn remove_tree(&mut self, loc: &[Name]) {
        if self.moves.contains_key(loc) || self.spare.contains(loc) {
            return;
        }

        if !self.removed.insert(loc.to_vec()) {
            return;
        }

        let Some(metadata) = absent(self.base.symlink_metadata(&write(loc)))
            .ok()
            .flatten()
        else {
            return;
        };

        let now = self.now(loc);
        let mut watch = Vec::new();
        self.watch(loc, &now, &mut watch);

        if metadata.kind == Kind::Dir {
            for name in absent(names(self.base, loc))
                .ok()
                .flatten()
                .unwrap_or_default()
            {
                self.remove_tree(&join(loc, &name));
            }

            let path = write(&now);
            self.push(OperationKind::RemoveDir { path }, Action::RemoveDir, watch);
        } else {
            let path = write(&now);
            self.push(
                OperationKind::RemoveFile { path },
                Action::RemoveFile,
                watch,
            );
        }
    }
}

/// The directory that something is in, or the root.
fn parent_of(loc: &[Name]) -> &[Name] {
    parent(loc).unwrap_or(loc)
}

/// Whether something in the base has changed since it was found.
struct Apply<'a> {
    state: &'a State,
    base: &'a dyn Base,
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

    /// Make sure that what depends on something finds it as it was.
    fn check(&self, loc: &[Name], found: Found) -> Result<(), Reason<Vec<u8>>> {
        let seen = self.state.seen(found);

        if !seen.depended {
            return Ok(());
        }

        let path = write(loc);
        let now = absent(self.base.symlink_metadata(&path)).map_err(Reason::Failed)?;
        let renamed = self.renamed.contains(&seen.metadata.id);

        if !is_unchanged(&seen.metadata, now.as_ref(), renamed) {
            return Err(Reason::Changed(path));
        }

        Ok(())
    }

    /// The first thing that has been changed in the base since what depends on
    /// it found it. What can't be looked at is left for the step to fail on.
    fn conflict(&self) -> Option<Loc> {
        let mut changed = Vec::new();

        for (index, seen) in self.state.seen.iter().enumerate() {
            if !seen.depended {
                continue;
            }

            let loc = self.state.base_path(Found(index));

            if matches!(self.check(&loc, Found(index)), Err(Reason::Changed(..))) {
                changed.push(loc.clone());
            }

            if let Some(had) = &seen.listing
                && absent(names(self.base, &loc)).is_ok_and(|names| names.as_ref() != Some(had))
            {
                changed.push(loc.clone());
            }

            for name in &seen.vacant {
                let loc = join(&loc, name);

                if absent(self.base.symlink_metadata(&write(&loc)))
                    .is_ok_and(|found| found.is_some())
                {
                    changed.push(loc);
                }
            }
        }

        changed.into_iter().min()
    }

    fn step(&mut self, step: &Planned) -> Result<(), Reason<Vec<u8>>> {
        for (loc, found) in &step.watch {
            self.check(loc, *found)?;
        }

        let path = step.operation.path();

        match step.action {
            Action::RemoveDir => {
                // What is left was not there when this was staged.
                let left = absent(self.base.read_dir(path)).map_err(Reason::Failed)?;

                if left.is_some_and(|left| !left.is_empty()) {
                    return Err(Reason::Changed(path.clone()));
                }
            }
            Action::RemoveFile => {}
            _ if step.replaces => {}
            _ => {
                // Everything that was in the way has been taken care of.
                let found = absent(self.base.symlink_metadata(path)).map_err(Reason::Failed)?;

                if found.is_some() {
                    return Err(Reason::Changed(path.clone()));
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

        match (&step.action, &step.operation) {
            (Action::CreateDir, OperationKind::CreateDir { path }) => base.create_dir_all(path),
            #[cfg(unix)]
            (Action::Create(file), OperationKind::Create { path, executable }) => {
                let mut out = match executable {
                    true => base.create_executable(path)?,
                    false => base.create(path)?,
                };

                common::write_out(file, &mut out)
            }
            #[cfg(not(unix))]
            (Action::Create(file), OperationKind::Create { path }) => {
                let mut out = base.create(path)?;
                common::write_out(file, &mut out)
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

impl UnixStaged {
    pub(crate) fn new(base: Arc<dyn Base>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::new(base.clone()))),
            base,
        }
    }

    /// Stage a file that is read from somewhere else.
    pub(crate) fn create_from(&self, path: &[u8], size: u64, read: Elsewhere) -> io::Result<()> {
        guard(&self.state).create(path, MemoryData::Elsewhere(read, size))?;
        Ok(())
    }

    /// Stage a file that is read from somewhere else, and is executable.
    #[cfg(unix)]
    pub(crate) fn create_from_executable(
        &self,
        path: &[u8],
        size: u64,
        read: Elsewhere,
    ) -> io::Result<()> {
        let file = guard(&self.state).create(path, MemoryData::Elsewhere(read, size))?;
        guard(&file).executable = true;
        Ok(())
    }

    pub(crate) fn changes(&self) -> io::Result<Vec<Change<Vec<u8>>>> {
        guard(&self.state).changes()
    }

    pub(crate) fn operations(&self) -> Vec<Operation> {
        let state = guard(&self.state);
        plan(&state)
            .into_iter()
            .map(|step| step.operation)
            .collect()
    }

    pub(crate) fn apply(&self) -> Result<(), Failure<Vec<u8>>> {
        // Held until the end, so that nobody sees half of it.
        let mut state = guard(&self.state);
        let staged = core::mem::replace(&mut *state, State::new(self.base.clone()));

        for node in staged.nodes.values() {
            if let Node::File(file) = node {
                guard(file).applied = true;
            }
        }

        let planned = plan(&staged);
        let mut apply = Apply::new(&staged);

        if let Some(loc) = apply.conflict() {
            let at = planned
                .iter()
                .position(|step| step.watch.iter().any(|(watched, _)| *watched == loc))
                .unwrap_or_default();

            return match planned.into_iter().nth(at) {
                Some(step) => Err(Failure {
                    operation: step.operation,
                    applied: Vec::new(),
                    reason: Reason::Changed(write(&loc)),
                }),
                None => Ok(()),
            };
        }

        let mut applied = Vec::new();

        for step in planned {
            if let Err(reason) = apply.step(&step) {
                return Err(Failure {
                    operation: step.operation,
                    applied,
                    reason,
                });
            }

            applied.push(step.operation);
        }

        Ok(())
    }

    pub(crate) fn current_dir(&self) -> io::Result<Vec<u8>> {
        self.base.current_dir()
    }

    pub(crate) fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        self.base.set_current_dir(path)
    }

    #[cfg(unix)]
    pub(crate) fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        let mut state = guard(&self.state);
        let thing = state.find(path, true)?.1;

        match state.origin(thing.key) {
            Some(origin) => self.base.capabilities(&write(&state.base_path(origin))),
            // It is new, even if it is a copy of something that has them.
            None => Ok(Capabilities::NONE),
        }
    }

    pub(crate) fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, true)?;
        state.metadata(thing)
    }

    pub(crate) fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        state.metadata(thing)
    }

    pub(crate) fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        let mut state = guard(&self.state);
        let (_, thing) = state.find(path, false)?;
        state.link_target(thing)
    }

    pub(crate) fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        Ok(write(&guard(&self.state).find(path, true)?.0))
    }

    pub(crate) fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Name, Kind)>> {
        let mut state = guard(&self.state);
        let (_, dir) = state.find(path, true)?;

        if dir.kind != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        Ok(state.children(dir.key)?.into_iter().collect())
    }

    pub(crate) fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        guard(&self.state).create_dir_all(path)
    }

    pub(crate) fn open(&self, path: &[u8]) -> io::Result<File> {
        let contents = {
            let mut state = guard(&self.state);
            let (_, thing) = state.find(path, true)?;
            state.contents(thing)?
        };

        common::open(&contents, |path| self.base.open(path))
    }

    pub(crate) fn create(&self, path: &[u8]) -> io::Result<File> {
        let data = MemoryData::Memory(Arc::default());
        let file = guard(&self.state).create(path, data)?;
        Ok(File::from_writer(Writer { file }))
    }

    #[cfg(unix)]
    pub(crate) fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        let data = MemoryData::Memory(Arc::default());
        let file = guard(&self.state).create(path, data)?;
        guard(&file).executable = true;
        Ok(File::from_writer(Writer { file }))
    }

    pub(crate) fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        guard(&self.state).symlink(target, path)
    }

    pub(crate) fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        guard(&self.state).hard_link(original, path)
    }

    pub(crate) fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        guard(&self.state).copy(from, to)
    }

    pub(crate) fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        guard(&self.state).rename(from, to)
    }

    pub(crate) fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        guard(&self.state).exchange(a, b)
    }

    pub(crate) fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        guard(&self.state).remove_file(path)
    }

    pub(crate) fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        guard(&self.state).remove_dir(path)
    }

    pub(crate) fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        guard(&self.state).remove_dir_all(path)
    }

    pub(crate) fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        self.base.try_lock(path)
    }

    pub(crate) fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        self.base.lock(path)
    }
}
