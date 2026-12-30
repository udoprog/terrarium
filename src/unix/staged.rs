//! Changes that are staged on top of a filesystem that behaves like on Unix,
//! where paths are bytes.
//!
//! What is staged is the upper layer of an overlay, which is a [`Upper`]
//! on top of the filesystem below, see [`Staging`]. That is what everything
//! that looks at the filesystem goes by, and it is how things are now. Nothing
//! is recorded about how it got there.
//!
//! What is done to the filesystem below when applying is worked out by
//! comparing the two, see [`plan`]. This means that what happens on the way,
//! like writing to a temporary file that is then moved over another one, is
//! not repeated. What it was for is: anything that takes the place of
//! something is made beside it and moved over it, which Unix does at once, see
//! [`Emit`]. A file that has more than one name below is written to where it is
//! instead, since its other names would be left with what was in it, and there
//! is no way to tell where they are.
//!
//! Nothing below is read in order to move, link or copy it, and only what is
//! different from it is in the upper layer. Something from below refers to
//! what was found there, see [`Seen`], which is where it was found and not a
//! path: it is found as a name in a directory that was found. That is also what
//! is looked up in a directory that has been moved, so nothing that is staged
//! has to be told about where something is when something else is moved.
//!
//! What was found below is kept, and everything that what is staged relies on
//! is compared to what is there before anything is applied, and again right
//! before each step that relies on it, since applying takes a while. What
//! nothing relies on is whatever the filesystem below has by now.

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};

use core::cmp::Ordering;
use core::hash::{Hash, Hasher};
use core::ops::{Bound, Deref};

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::Capabilities;
use crate::memory::NodeId;
use crate::memory::file::{self as file, MemoryData, SharedFile};
use crate::memory::lower::{Fresh, Lower, Rely};
use crate::metadata::Stat;
use crate::shared::mode;
use crate::shared::{Platform, error, guard};
use crate::time::{Time, Times};
use crate::unix;
use crate::unix::filesystem::Dispatch;
use crate::unix::filesystem::sealed::Sealed;
use crate::unix::memory::{CaseFolding, Dir, Node, Overlay, Rules, Slot, Upper};
use crate::unix::path::{self};
use crate::unix::{DiskQuota, Path, PathBuf, StatFs, StatVfs};
use crate::{File, FileId, Kind, Lock};

use crate::staged::common::{
    self, Change, Contents, Diff, Elsewhere, Failure, Id, OperationKind, Reason, Source, absent,
    is_same_thing, is_unchanged,
};
use crate::staged::types::{self, Below};

/// What temporary names start with, unless something else is asked for.
const TEMPORARY_PREFIX: &str = ".terrarium-";

/// What the base says, the way that everything here goes by.
fn stat(metadata: io::Result<unix::Metadata>) -> io::Result<Stat> {
    metadata.map(Stat::from)
}

/// A name as a directory has it.
type Units = Box<[u8]>;

/// A name in where something is. Where the base ignores case, it is the same
/// as any that differs from it only by case, since that is how the base finds
/// things. How it is written is kept, which is how it is called when anything
/// is done to it.
#[derive(Clone, Debug)]
struct Name {
    units: Units,
    folding: Option<CaseFolding>,
}

impl Name {
    fn folds(&self, other: &Self) -> Option<CaseFolding> {
        self.folding.or(other.folding)
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        match self.folds(other) {
            Some(folding) => path::same_name(&self.units, &other.units, folding),
            None => self.units == other.units,
        }
    }
}

impl Eq for Name {}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.folds(other) {
            Some(folding) => {
                path::fold(&self.units, folding).cmp(&path::fold(&other.units, folding))
            }
            None => self.units.cmp(&other.units),
        }
    }
}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if let Some(folding) = self.folding {
            path::fold(&self.units, folding).hash(state);
        } else {
            self.units.hash(state);
        }
    }
}

impl Deref for Name {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.units
    }
}

impl AsRef<[u8]> for Name {
    fn as_ref(&self) -> &[u8] {
        &self.units
    }
}

/// Where something is, as the names that lead there from the root.
type Loc = Vec<Name>;
type Key = NodeId;
type Shared = SharedFile<Found>;

/// The permission bits that the owner of a directory needs to put something
/// in it, which are to write to it and to go through it.
const OWNER_FILLS: u32 = 0o300;

/// The permission bit that the owner of a file needs to write to it.
const OWNER_WRITES: u32 = 0o200;

/// Write where something is as a path.
fn write(loc: &[Name]) -> PathBuf {
    path::from_names(loc)
}

/// Whether two places are written the same, which they can be found by
/// without being.
fn spelled(a: &[Name], b: &[Name]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.units == b.units)
}

/// The names of a place as they are written.
fn written(loc: &[Name]) -> impl Iterator<Item = &Units> {
    loc.iter().map(|name| &name.units)
}

/// Whether the last names of two places are written the same.
fn same_last(a: &[Name], b: &[Name]) -> bool {
    a.last().map(|name| &name.units) == b.last().map(|name| &name.units)
}

/// Where something is, and everything that it is in.
fn ancestors(loc: &[Name]) -> impl Iterator<Item = &[Name]> {
    (0..=loc.len()).rev().filter_map(|n| loc.get(..n))
}

/// The directory that something is in.
fn parent(loc: &[Name]) -> Option<&[Name]> {
    loc.split_last().map(|(_, parent)| parent)
}

fn names(base: &Paths, dir: &[Name]) -> io::Result<BTreeSet<Units>> {
    let entries = base.read_dir(write(dir))?;
    entries
        .map(|entry| entry.map(crate::unix::DirEntry::into_file_name))
        .collect()
}

/// The filesystem below.
type Paths = unix::Filesystem;

/// Something that has been found below, see [`Seen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Found {
    index: usize,
}

/// What was found below, and where. This is what the filesystem below is
/// compared to when applying.
///
/// Where it is found is what it is called in the directory that it was found
/// in, and not a path, since that is what it is called no matter where that
/// directory has been moved to by what is staged. Where it is is only worked
/// out when the filesystem below has to be looked at, see
/// [`Staging::base_path`].
struct Seen {
    /// The directory that it was found in. Only the root is not in one.
    parent: Option<Found>,
    name: Units,
    kind: Kind,
    /// What it was found to be, which is only looked at once something has
    /// looked it up rather than listed it.
    metadata: Option<Stat>,
    /// Whether anything that is staged relies on it being as it was found.
    /// Until then it is whatever the filesystem below has, and is kept up to
    /// date with it.
    depended: bool,
    /// What was in it, if what is staged relies on that.
    listing: Option<BTreeSet<Units>>,
    /// What was found not to be in it, where something has been made.
    vacant: BTreeSet<Units>,
}

impl Seen {
    fn new(parent: Option<Found>, name: Units, kind: Kind, metadata: Option<Stat>) -> Self {
        Self {
            parent,
            name,
            kind,
            metadata,
            depended: false,
            listing: None,
            vacant: BTreeSet::new(),
        }
    }
}

/// The lower layer of what is staged, which is the filesystem below along with
/// everything that has been found in it.
pub(crate) struct Staging {
    base: Paths,
    /// Everything that has been found. What was found is kept even if it has
    /// been found again since, since what relies on it still has to hold.
    seen: Vec<Seen>,
    /// What anything that has not been found is, which nothing refers to.
    nothing: Seen,
    /// When files and symbolic links below were last changed.
    touched: HashMap<Id, Time>,
    /// How many more names things below have than they had, or fewer.
    links: HashMap<Id, i64>,
    /// The times that things below are set to have.
    stamps: HashMap<Id, Times>,
    /// The permission bits that things below are to have.
    modes: HashMap<Id, u32>,
    /// How the filesystem below treats what platforms differ on.
    rules: Rules,
}

impl Staging {
    fn new(base: Paths) -> Self {
        Self {
            rules: Sealed::rules(&base).into(),
            base,
            seen: Vec::new(),
            nothing: Seen::new(None, Box::default(), Kind::File, None),
            touched: HashMap::new(),
            links: HashMap::new(),
            stamps: HashMap::new(),
            modes: HashMap::new(),
        }
    }

    fn seen(&self, found: Found) -> &Seen {
        self.seen.get(found.index).unwrap_or(&self.nothing)
    }

    /// A name in where something is, which is the same as any that differs
    /// from it only by case if the base ignores case.
    fn name(&self, name: &[u8]) -> Name {
        Name {
            units: name.into(),
            folding: self.rules.folding(),
        }
    }

    /// Something in a directory.
    fn join(&self, loc: &[Name], name: &[u8]) -> Loc {
        let mut out = loc.to_vec();
        out.push(self.name(name));
        out
    }

    /// What the base calls the last name of a path, if it ignores case and it
    /// is written there the same as `name` but for case.
    fn stored_name(&self, path: &Path, name: &[u8]) -> Option<Vec<u8>> {
        let folding = self.rules.folding()?;
        let stored = self.base.file_name(path).ok()?;
        path::same_name(&stored, name, folding).then_some(stored)
    }

    /// What a directory has by a name, which can be written with another case
    /// where case does not matter below.
    fn entry<'e>(
        &self,
        entries: &'e BTreeMap<Units, Slot>,
        name: &[u8],
    ) -> Option<(&'e Units, Slot)> {
        let entry = entries.get_key_value(name).or_else(|| {
            let folding = self.rules.folding()?;
            let mut entries = entries.iter();
            entries.find(|(entry, _)| path::same_name(entry, name, folding))
        });

        entry.map(|(name, slot)| (name, *slot))
    }

    /// Add to the names in a directory those that it does not have by another
    /// case.
    fn merge_names(
        &self,
        names: &mut BTreeSet<Units>,
        entries: &BTreeMap<Units, Slot>,
        more: BTreeSet<Units>,
    ) {
        names.extend(
            more.into_iter()
                .filter(|name| self.entry(entries, name).is_none()),
        );
    }

    fn seen_mut(&mut self, found: Found) -> &mut Seen {
        self.seen.get_mut(found.index).unwrap_or(&mut self.nothing)
    }

    /// Remember something that was found.
    fn remember(
        &mut self,
        parent: Option<Found>,
        name: Units,
        kind: Kind,
        metadata: Option<Stat>,
    ) -> Found {
        let found = Found {
            index: self.seen.len(),
        };
        self.seen.push(Seen::new(parent, name, kind, metadata));
        found
    }

    /// Where something that was found is below, which is where it was found.
    fn base_path(&self, found: Found) -> Loc {
        let mut names = Vec::new();
        let mut at = self.seen(found);

        while let Some(parent) = at.parent {
            names.push(self.name(&at.name));
            at = self.seen(parent);
        }

        names.reverse();
        names
    }

    /// Where something is below, written from the root, which is written
    /// directly rather than from its names, with nothing more allocated.
    fn written(&self, found: Found, name: Option<&[u8]>) -> PathBuf {
        let mut len = name.map_or(0, |name| name.len().saturating_add(1));
        let mut at = self.seen(found);

        while let Some(parent) = at.parent {
            len = len.saturating_add(at.name.len()).saturating_add(1);
            at = self.seen(parent);
        }

        if len == 0 {
            return PathBuf::from(Path::new("/"));
        }

        let mut out = alloc::vec![b'/'; len];
        let mut left = out.as_mut_slice();

        // The last name first, each of which has a separator before it.
        let mut put = |name: &[u8]| {
            let all = core::mem::take(&mut left);
            let start = all.len().saturating_sub(name.len());

            if let Some((before, end)) = all.split_at_mut_checked(start)
                && end.len() == name.len()
            {
                end.copy_from_slice(name);
                left = before
                    .split_last_mut()
                    .map_or(&mut [], |(_, before)| before);
            }
        };

        if let Some(name) = name {
            put(name);
        }

        let mut at = self.seen(found);

        while let Some(parent) = at.parent {
            put(&at.name);
            at = self.seen(parent);
        }

        PathBuf::from(out)
    }

    fn look(&self, found: Found) -> io::Result<Option<Stat>> {
        absent(stat(self.base.symlink_metadata(self.written(found, None))))
    }

    /// Rely on something being what it was found to be.
    fn depend(&mut self, found: Found) -> io::Result<()> {
        if self.seen(found).metadata.is_none() {
            let metadata = self.look(found)?.ok_or(ErrorKind::NotFound)?;
            self.seen_mut(found).metadata = Some(metadata);
        }

        self.seen_mut(found).depended = true;
        Ok(())
    }

    /// What is known about something by now. What something relies on is
    /// what it was found to be, unless the filesystem below still has it.
    fn current(&self, found: Found) -> io::Result<Stat> {
        let seen = self.seen(found);

        let mut metadata = match (seen.depended, seen.metadata) {
            // It was brought up to date when it was looked up.
            (false, Some(metadata)) => metadata,
            (true, Some(was)) => match self.look(found)? {
                Some(now) if is_same_thing(&was, &now) => now,
                _ => was,
            },
            (_, None) => self.look(found)?.ok_or(ErrorKind::NotFound)?,
        };

        if metadata.kind() != Kind::Dir
            && let Some(touched) = self.touched.get(&metadata.id())
        {
            metadata.changed = metadata.changed().max(*touched);
        }

        if let Some(stamp) = self.stamps.get(&metadata.id()) {
            metadata.modified = stamp.modified.unwrap_or(metadata.modified);
            metadata.created = stamp.created.or(metadata.created);
        }

        if let Some(mode) = self.modes.get(&metadata.id()) {
            metadata.mode = Some(*mode);
        }

        Ok(self.opened(metadata))
    }
}

impl Lower for Staging {
    type Origin = Found;
    type Unit = u8;

    fn made(&self, id: NodeId) -> FileId {
        FileId::new_staged(id.number)
    }

    fn now(&self) -> Option<Time> {
        Some(Sealed::now(&self.base))
    }

    fn root(&mut self, root: &[u8]) -> io::Result<Option<Found>> {
        let metadata = stat(self.base.symlink_metadata(root))?;

        if metadata.kind() != Kind::Dir {
            return error(ErrorKind::NotADirectory);
        }

        Ok(Some(self.remember(
            None,
            Units::default(),
            Kind::Dir,
            Some(metadata),
        )))
    }

    fn lookup(&mut self, dir: Found, name: &[u8]) -> io::Result<Option<(Found, Kind)>> {
        let path = self.written(dir, Some(name));

        let Some(metadata) = absent(stat(self.base.symlink_metadata(&path)))? else {
            return Ok(None);
        };

        // What it is called there, which can differ by case.
        let name = match self.stored_name(&path, name) {
            Some(stored) => stored.into(),
            None => name.into(),
        };

        let found = self.remember(Some(dir), name, metadata.kind(), Some(metadata));
        Ok(Some((found, metadata.kind())))
    }

    fn name(&self, node: Found) -> Option<&[u8]> {
        Some(&self.seen(node).name)
    }

    fn list(&mut self, dir: Found) -> io::Result<Vec<(Units, Kind)>> {
        let path = self.written(dir, None);
        match absent(self.base.read_dir(&path))? {
            Some(entries) => entries
                .map(|entry| entry.and_then(crate::unix::read_dir::parts))
                .collect(),
            None => Ok(Vec::new()),
        }
    }

    fn found(&mut self, dir: Found, name: &[u8], kind: Kind) -> Found {
        self.remember(Some(dir), name.into(), kind, None)
    }

    fn refresh(&mut self, node: Found) -> io::Result<Fresh<Found>> {
        if self.seen(node).depended {
            return Ok(Fresh::Same);
        }

        let Some(now) = self.look(node)? else {
            return Ok(Fresh::Gone);
        };

        let seen = self.seen(node);

        let same = match &seen.metadata {
            Some(was) => is_same_thing(was, &now),
            None => seen.kind == now.kind(),
        };

        if same {
            self.seen_mut(node).metadata = Some(now);
            return Ok(Fresh::Same);
        }

        let (parent, mut name) = (seen.parent, seen.name.clone());

        // What is there now can be called by another case.
        if let Some(stored) = self.stored_name(&self.written(node, None), &name) {
            name = stored.into();
        }

        let found = self.remember(parent, name, now.kind(), Some(now));
        Ok(Fresh::Other(found, now.kind()))
    }

    fn kept(&self, node: Found) -> bool {
        self.seen(node).depended
    }

    fn rely(&mut self, rely: Rely<Found, u8>) -> io::Result<()> {
        match rely {
            Rely::Node(found) => self.depend(found)?,
            Rely::Touch(found) => {
                if self.seen(found).kind != Kind::Dir {
                    let id = self.current(found)?.id();
                    self.touched.insert(id, Sealed::now(&self.base));
                }
            }
            Rely::Listing(found) => {
                let seen = self.seen(found);

                if seen.kind == Kind::Dir && seen.listing.is_none() {
                    let listing = absent(names(&self.base, &self.base_path(found)))?;
                    self.seen_mut(found).listing = Some(listing.unwrap_or_default());
                }
            }
            // What is staged in a directory relies on it, and on everything
            // that it is in, being the directories that they were. Otherwise
            // what is in it would be lost if there was something else there by
            // now.
            Rely::Inside(found) => {
                let mut at = Some(found);

                while let Some(found) = at {
                    self.depend(found)?;
                    at = self.seen(found).parent;
                }
            }
            Rely::Vacant(found, name) => {
                self.seen_mut(found).vacant.insert(name);
            }
        }

        Ok(())
    }

    fn metadata(&self, node: Found) -> io::Result<Stat> {
        self.current(node)
    }

    fn shared(&self, node: Found) -> Option<FileId> {
        let metadata = self.seen(node).metadata?;
        let shared = metadata.kind() == Kind::File && metadata.nlink.is_some_and(|n| n > 1);
        shared.then(|| metadata.id())
    }

    fn linked(&mut self, node: Found, more: i64) {
        if let Some(metadata) = self.seen(node).metadata {
            let links = self.links.entry(metadata.id()).or_default();
            *links = links.saturating_add(more);
        }
    }

    fn opened(&self, mut metadata: Stat) -> Stat {
        if let Some(more) = self.links.get(&metadata.id()) {
            let nlink = metadata.nlink;
            metadata.nlink = nlink.map(|nlink| nlink.saturating_add_signed(*more));
        }

        metadata
    }

    /// Which is what [`Planner::node`] does with a directory that is made where
    /// there is one that nothing else refers to.
    fn becomes(
        &self,
        dir: Found,
        names: &[&[u8]],
        used: impl FnOnce() -> Vec<Found>,
    ) -> io::Result<Option<Stat>> {
        // It was looked for when it was made, which is most of them.
        if let Some(first) = names.first()
            && self.seen(dir).vacant.contains(*first)
        {
            return Ok(None);
        }

        let mut at = self.base_path(dir);
        let mut on_the_way = Vec::new();
        let mut last = None;

        for name in names {
            at.push(self.name(name));

            match absent(stat(self.base.symlink_metadata(write(&at))))? {
                Some(metadata) if metadata.kind() == Kind::Dir => last = Some(metadata),
                _ => return Ok(None),
            }

            on_the_way.push(at.clone());
        }

        let used = used()
            .into_iter()
            .any(|found| on_the_way.contains(&self.base_path(found)));
        Ok(last.filter(|_| !used))
    }

    fn target(&self, node: Found) -> io::Result<Box<[u8]>> {
        Ok(self
            .base
            .read_link(self.written(node, None))?
            .into_vec()
            .into())
    }

    fn leads_to_dir(&self, _: Found) -> bool {
        false
    }

    fn open(&self, node: Found) -> io::Result<File> {
        self.base.open(self.written(node, None))
    }

    fn capabilities(&self, node: Found) -> io::Result<Capabilities> {
        self.base.capabilities(self.written(node, None))
    }

    /// What it is set to relies on what it was, which is checked before it is
    /// set.
    fn set_mode(&mut self, node: Found, mode: u32) -> io::Result<()> {
        self.depend(node)?;
        let id = self.current(node)?.id();
        self.touched.insert(id, Sealed::now(&self.base));
        self.modes.insert(id, mode);
        Ok(())
    }

    /// What it is set to relies on what it was, which is checked before it is
    /// set.
    fn set_times(&mut self, node: Found, times: Times) -> io::Result<()> {
        self.depend(node)?;
        let id = self.current(node)?.id();
        self.touched.insert(id, Sealed::now(&self.base));
        let stamp = self.stamps.entry(id).or_default();
        *stamp = stamp.and(times);
        Ok(())
    }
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
    /// Nothing is staged, so it is what the filesystem below has here.
    Implicit(Loc),
}

/// What is staged, as the upper layer has it, along with what was found
/// below.
struct State<'a> {
    overlay: Overlay<'a, Staging>,
    lower: &'a Staging,
    seen: &'a [Seen],
    base: &'a Paths,
    /// The root, if anything has been looked up.
    root: Option<Key>,
}

impl<'a> State<'a> {
    fn new(overlay: Overlay<'a, Staging>) -> Self {
        let lower = overlay.lower();
        let root = overlay.root();
        let root = overlay.node(root).and_then(Node::origin).map(|_| root);

        Self {
            overlay,
            lower,
            seen: &lower.seen,
            base: &lower.base,
            root,
        }
    }

    fn get(&self, key: Key) -> Option<&'a Node<Found>> {
        self.overlay.node(key)
    }

    fn node(&self, key: Key) -> io::Result<&'a Node<Found>> {
        self.get(key).ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn seen(&self, found: Found) -> &'a Seen {
        self.lower.seen(found)
    }

    fn base_path(&self, found: Found) -> Loc {
        self.lower.base_path(found)
    }

    fn origin(&self, key: Key) -> Option<Found> {
        self.get(key)?.origin()
    }

    /// Where something in the base is, with its last name written the way
    /// that the base has it.
    fn stored(&self, mut loc: Loc) -> Loc {
        if let Some(last) = loc.last()
            && let Some(name) = self.lower.stored_name(&write(&loc), last)
        {
            let name = self.lower.name(&name);
            loc.pop();
            loc.push(name);
        }

        loc
    }

    fn thing(&self, key: Key) -> io::Result<Thing> {
        Ok(Thing {
            key,
            kind: self.node(key)?.kind(),
        })
    }

    fn metadata(&self, thing: Thing) -> io::Result<Stat> {
        self.overlay.metadata(thing.key)
    }

    fn contents(&self, thing: Thing) -> io::Result<Contents<PathBuf>> {
        let source = match self.node(thing.key)? {
            Node::Below(_, found, _)
            | Node::Dir(Dir {
                origin: Some(found),
                ..
            }) => Source::Base(self.lower.written(*found, None)),
            Node::Symlink(_, link) => Source::Symlink(link.target.to_path_buf()),
            Node::File(file, _) => match &guard(file).data {
                MemoryData::Memory(data) => Source::Memory(data.clone()),
                MemoryData::Base(found, _) => Source::Base(self.lower.written(*found, None)),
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
    fn target(&self, contents: &Contents<PathBuf>) -> io::Result<PathBuf> {
        match &contents.source {
            Source::Symlink(target) => Ok(target.clone()),
            Source::Base(path) => self.base.read_link(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Whether two things are the same. Anything that can't be read is taken
    /// to be different.
    fn is_same(&self, x: &Contents<PathBuf>, y: &Contents<PathBuf>) -> bool {
        let (a, b) = (&x.metadata, &y.metadata);

        if a.kind() == b.kind() && a.mode != b.mode {
            return false;
        }

        match (a.kind(), b.kind()) {
            (Kind::Dir, Kind::Dir) => true,
            (Kind::Symlink, Kind::Symlink) => {
                matches!((self.target(x), self.target(y)), (Ok(a), Ok(b)) if a == b)
            }
            (Kind::File, Kind::File) => {
                // Unless it is that file with something else written to it.
                let written =
                    |contents: &Contents<PathBuf>| matches!(contents.source, Source::Memory(..));

                if a.id() == b.id() && !written(x) && !written(y) {
                    return true;
                }

                let open = |contents: &Contents<PathBuf>| {
                    common::open(contents, Platform::Unix, |path: &PathBuf| {
                        self.base.open(path)
                    })
                };

                a.len() == b.len()
                    && open(x)
                        .and_then(|x| common::has_same_data(x, open(y)?))
                        .unwrap_or(false)
            }
            _ => a.id() == b.id(),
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
                Place::Implicit(loc) => Place::Implicit(self.lower.join(&loc, name)),
                Place::Node(key) => match self.get(key) {
                    Some(Node::Dir(dir)) => match self.lower.entry(&dir.entries, name) {
                        Some((_, Slot::At(key))) => Place::Node(key),
                        Some((_, Slot::Gone)) => return Place::Gone,
                        None => match dir.origin {
                            Some(origin) => {
                                Place::Implicit(self.lower.join(&self.base_path(origin), name))
                            }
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
        fn visit(
            state: &State<'_>,
            loc: &[Name],
            key: Key,
            out: &mut Vec<(Loc, Key, Option<Loc>)>,
        ) {
            let Some(Node::Dir(dir)) = state.get(key) else {
                return;
            };

            let inside = dir.origin.map(|origin| state.base_path(origin));

            for (name, slot) in &dir.entries {
                if let Slot::At(child) = slot {
                    let loc = state.lower.join(loc, name);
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
                (Some(inside), Some(name)) => spelled(&self.lower.join(&inside, name), &origin),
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

    fn changes(&self) -> io::Result<Vec<Change<PathBuf>>> {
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
                (Some(origin), Some(base)) => spelled(origin, base),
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

            if same && let (Some(after), Some(base)) = (after, &base) {
                out.extend(self.mode_change(&loc, base, None, after)?);
            }

            if !same {
                let base = base.filter(|base| !kept.contains(base));

                let before = match base {
                    Some(base) => absent(stat(self.base.symlink_metadata(write(&base))))?
                        .map(|metadata| (self.stored(base), metadata)),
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
                    // It is what is in them that matters, other than that it
                    // is given the name that it has here, which goes with the
                    // permission bits that it has here.
                    Some((base, metadata)) if is_new && metadata.kind() == Kind::Dir => {
                        if same_last(&base, &loc) {
                            out.extend(self.mode_change(&loc, &base, Some(metadata), after)?);
                        } else {
                            let contents = self.contents(after)?;
                            let moved = Diff::Moved(base.clone());
                            out.push((loc.clone(), moved, None, Some(contents)));
                        }

                        let more = absent(self::names(self.base, &base))?.unwrap_or_default();
                        let none = BTreeMap::new();
                        self.lower
                            .merge_names(&mut names, entries.unwrap_or(&none), more);
                        inside = Some(base);
                    }
                    before => {
                        let from = origin.filter(|_| moved.contains(&loc));
                        self.changed(&loc, after, before, from, &mut out)?;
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

                    let inside = inside.as_ref().map(|dir| self.lower.join(dir, &name));
                    queue.push((self.lower.join(&loc, &name), child, inside));
                }
            }
        }

        // In the order of how they are written.
        out.sort_by(|a, b| written(&a.0).cmp(written(&b.0)));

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

impl State<'_> {
    /// What has changed where `after` is, which the base has `before` at, and
    /// `from` where it was moved from. What the base has there by another case
    /// is not replaced but gone, since what is there is called something else.
    fn changed(
        &self,
        loc: &Loc,
        after: Thing,
        before: Option<(Loc, Stat)>,
        from: Option<Loc>,
        out: &mut Vec<Out>,
    ) -> io::Result<()> {
        let before = match before {
            Some((base, metadata)) if !same_last(&base, loc) => {
                let before = base_contents(&base, metadata);
                out.push((base, Diff::Removed, Some(before), None));
                None
            }
            before => before,
        };

        let before = before.map(|(base, metadata)| base_contents(&base, metadata));
        let contents = self.contents(after)?;

        let change = match (from, &before) {
            (Some(from), _) => Some(Diff::Moved(from)),
            (_, Some(before))
                if self.is_same(before, &contents)
                    && !self.restamped(after, &before.metadata, &contents.metadata) =>
            {
                None
            }
            (_, Some(..)) => Some(Diff::Changed),
            (_, None) => Some(Diff::Created),
        };

        if let Some(change) = change {
            out.push((loc.clone(), change, before, Some(contents)));
        }

        Ok(())
    }

    /// That something which is where it is in the base has other permission
    /// bits than what is there, which is `before` if it has been looked at.
    fn mode_change(
        &self,
        loc: &[Name],
        base: &[Name],
        before: Option<Stat>,
        after: Thing,
    ) -> io::Result<Option<Out>> {
        let metadata = self.metadata(after)?;

        let before = match before {
            Some(before) => Some(before),
            // Only what has been given others can have them.
            None if !self.lower.modes.contains_key(&metadata.id())
                && !self.is_stamped(after, &metadata) =>
            {
                None
            }
            None => absent(stat(self.base.symlink_metadata(write(base))))?,
        };

        let Some(before) = before.filter(|before| {
            before.mode != metadata.mode || self.restamped(after, before, &metadata)
        }) else {
            return Ok(None);
        };

        let before = base_contents(base, before);
        let after = self.contents(after)?;
        Ok(Some((
            loc.to_vec(),
            Diff::Changed,
            Some(before),
            Some(after),
        )))
    }
}

impl State<'_> {
    /// The times that something has been set to have.
    fn stamps(&self, thing: Thing, metadata: &Stat) -> Times {
        match self.get(thing.key) {
            Some(Node::Dir(dir)) => Times {
                modified: dir.stamp,
                created: dir.birth,
            },
            Some(Node::File(file, _)) => file::stamps(&guard(file)),
            Some(Node::Symlink(_, link)) => link.times.stamps,
            Some(Node::Below(..)) => self
                .lower
                .stamps
                .get(&metadata.id())
                .copied()
                .unwrap_or_default(),
            _ => Times::default(),
        }
    }

    /// Whether something has been set to have times.
    fn is_stamped(&self, thing: Thing, metadata: &Stat) -> bool {
        !self.stamps(thing, metadata).is_empty()
    }

    /// Whether something has been set to have other times than what it takes
    /// the place of has.
    fn restamped(&self, thing: Thing, before: &Stat, after: &Stat) -> bool {
        let stamps = self.stamps(thing, after);
        !stamps
            .other_than(before.modified(), before.created())
            .is_empty()
    }
}

/// How something differs from what is in the base, what was there, and what
/// is there now.
type Out = (
    Loc,
    Diff<Loc>,
    Option<Contents<PathBuf>>,
    Option<Contents<PathBuf>>,
);

/// What is in the base somewhere.
fn base_contents(loc: &[Name], metadata: Stat) -> Contents<PathBuf> {
    Contents {
        metadata,
        source: Source::Base(write(loc)),
    }
}

/// Something to do to the base.
struct Planned {
    operation: OperationKind<PathBuf>,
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
    Write(Shared),
    SetMode,
    SetTimes,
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
    Dir {
        mode: Option<u32>,
    },
    File(Shared),
    Symlink(PathBuf),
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
fn plan(state: &State<'_>, temporary_prefix: &[u8]) -> Vec<Planned> {
    let mut planner = Planner {
        state,
        temporary_prefix,
        base: state.base,
        origins: HashSet::new(),
        registry: HashMap::new(),
        placements: Vec::new(),
        occupants: Vec::new(),
        moves: BTreeMap::new(),
        inplace: HashSet::new(),
        files: HashMap::new(),
        symlinks: HashMap::new(),
        writes: Vec::new(),
        modes: Vec::new(),
        moded: HashSet::new(),
        times: Vec::new(),
        timed: HashSet::new(),
    };

    for (index, seen) in state.seen.iter().enumerate() {
        if seen.depended {
            let found = Found { index };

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
        planner.mode(&[], origin);
        planner.stamp(&[], key);
        planner.dir(&[], key, Some(&state.base_path(origin)));
    }

    planner.finish()
}

struct Planner<'a> {
    state: &'a State<'a>,
    temporary_prefix: &'a [u8],
    base: &'a Paths,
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
    symlinks: HashMap<NodeId, Loc>,
    /// What is written to where it is once everything is in place, and what
    /// it was found to be.
    writes: Vec<(Loc, Shared, Found)>,
    /// What is given other permission bits once everything is in place, and
    /// what it was found to be if it was in the base.
    modes: Vec<(Loc, u32, Option<Found>)>,
    /// What in the base is given other permission bits.
    moded: HashSet<Id>,
    /// What is set to have other times once everything is in place, and what
    /// it was found to be if it was in the base.
    times: Vec<(Loc, Times, Option<Found>)>,
    /// What in the base is set to have other times.
    timed: HashSet<Id>,
}

impl Planner<'_> {
    /// Give something in the base the permission bits that it is to have, once
    /// everything is in place, if they are other than those it has.
    fn mode(&mut self, at: &[Name], origin: Found) {
        let Some(was) = self.state.seen(origin).metadata else {
            return;
        };

        let Some(mode) = self.state.lower.modes.get(&was.id()) else {
            return;
        };

        if Some(*mode) != was.mode && self.moded.insert(was.id()) {
            self.modes.push((at.to_vec(), *mode, Some(origin)));
        }
    }

    /// Give something in the base the permission bits and modified time that
    /// it is to have.
    fn restamp(&mut self, at: &[Name], origin: Found) {
        self.mode(at, origin);
        self.time(at, origin);
    }

    /// Set the times of something in the base, once everything is in place,
    /// if it is set to other times than it has.
    fn time(&mut self, at: &[Name], origin: Found) {
        let Some(was) = self.state.seen(origin).metadata else {
            return;
        };

        let Some(stamp) = self.state.lower.stamps.get(&was.id()) else {
            return;
        };

        let stamp = stamp.other_than(was.modified(), was.created());

        if !stamp.is_empty() && self.timed.insert(was.id()) {
            self.times.push((at.to_vec(), stamp, Some(origin)));
        }
    }

    /// What a file that is not in the base is made from, which is where it is
    /// first if it has more than one name.
    fn file(&mut self, at: &[Name], file: &Shared) -> What {
        let id = Arc::as_ptr(file).cast::<()>() as usize;

        if let Some(first) = self.files.get(&id) {
            return What::Link(first.clone());
        }

        self.files.insert(id, at.to_vec());

        let held = guard(file);

        self.set_times(at, file::stamps(&held), None);

        let MemoryData::Base(origin, _) = &held.data else {
            return What::File(file.clone());
        };

        // What is copied has the permission bits of what it is a copy of.
        if let Some(mode) = held.mode
            && self
                .state
                .seen(*origin)
                .metadata
                .is_none_or(|metadata| metadata.mode != Some(mode))
        {
            self.modes.push((at.to_vec(), mode, None));
        }

        What::Copy(*origin)
    }

    /// Write to a file in the base that has other names there once everything is
    /// in place, by the first of those that it has here. Those that are not
    /// known here have what is written as well, which they would not if it was
    /// replaced.
    fn write(&mut self, at: &[Name], file: &Shared, origin: Found) {
        let id = Arc::as_ptr(file).cast::<()>() as usize;

        if self.files.insert(id, at.to_vec()).is_some() {
            return;
        }

        let held = guard(file);
        let was = self.state.seen(origin).metadata;

        // It has the times that it is set to have, and not those that it gets
        // by being written to.
        let mut times = file::stamps(&held);
        times.created = held
            .created
            .filter(|created| was.is_some_and(|was| was.created() != Some(*created)));
        self.set_times(at, times, None);

        if let Some(mode) = held.mode
            && was.is_none_or(|was| was.mode != Some(mode) || mode & OWNER_WRITES == 0)
        {
            self.modes.push((at.to_vec(), mode, None));
        }

        self.writes.push((at.to_vec(), file.clone(), origin));
    }

    /// Set the times of a directory, once everything is in place, if they
    /// were set since anything was last given or lost a name in it, or when
    /// it was created was set.
    fn stamp(&mut self, at: &[Name], key: Key) {
        if let Some(Node::Dir(dir)) = self.state.get(key) {
            let stamp = Times {
                modified: dir.stamp,
                created: dir.birth,
            };

            self.set_times(at, stamp, dir.origin);
        }
    }

    /// Set the times of something once everything is in place, unless there
    /// are none to set.
    fn set_times(&mut self, at: &[Name], times: Times, found: Option<Found>) {
        if !times.is_empty() {
            self.times.push((at.to_vec(), times, found));
        }
    }

    fn occupy(&mut self, virt: Option<&Loc>) {
        self.occupants.extend(virt.cloned());
    }

    /// Take the place of what is at `virt` in the base, unless that is what
    /// was at `from` written with another case, which is then only given
    /// another name.
    fn occupy_other(&mut self, virt: Option<&Loc>, from: &[Name]) {
        if virt.is_none_or(|virt| virt != from) {
            self.occupy(virt);
        }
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

        let Some(Node::Dir(dir)) = state.get(key) else {
            return;
        };

        let mut all = dir.entries.keys().cloned().collect::<BTreeSet<_>>();

        // What is not staged in a directory that is made new is not there.
        if dir.origin.is_none()
            && let Some(inside) = inside
        {
            let more = absent(names(self.base, inside))
                .ok()
                .flatten()
                .unwrap_or_default();
            state.lower.merge_names(&mut all, &dir.entries, more);
        }

        for name in all {
            let at = state.lower.join(path, &name);
            let virt = inside.map(|inside| state.lower.join(inside, &name));

            match dir.entries.get(&name) {
                Some(Slot::At(child)) => {
                    self.stamp(&at, *child);
                    self.node(at, *child, virt, dir.origin);
                }
                _ => self.occupy(virt.as_ref()),
            }
        }
    }

    fn relocate(&mut self, at: &[Name], origin: Found, parent: Option<Found>, virt: Option<Loc>) {
        let from = self.state.base_path(origin);
        let kind = self.state.seen(origin).kind;
        self.moves
            .entry(from.clone())
            .or_default()
            .push(at.to_vec());
        self.place(at.to_vec(), parent, What::Base(from, kind), virt);
    }

    fn node(&mut self, at: Loc, key: Key, virt: Option<Loc>, parent: Option<Found>) {
        let state = self.state;

        let what = match state.get(key) {
            Some(Node::Dir(dir)) => {
                if let Some(origin) = dir.origin {
                    self.mode(&at, origin);
                    let from = state.base_path(origin);

                    if virt.as_ref().is_some_and(|virt| spelled(virt, &from)) {
                        self.inplace.insert(from.clone());
                    } else {
                        self.occupy_other(virt.as_ref(), &from);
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
                        absent(stat(self.base.symlink_metadata(write(virt))))
                            .ok()
                            .flatten()
                            .is_some_and(|metadata| metadata.kind() == Kind::Dir)
                    });

                if let Some(merge) = merge {
                    let merge = state.stored(merge.clone());

                    // Which is given the name that it has here, if the base
                    // has it by another case.
                    if !same_last(&merge, &at) {
                        self.moves
                            .entry(merge.clone())
                            .or_default()
                            .push(at.clone());
                        let what = What::Base(merge.clone(), Kind::Dir);
                        self.place(at.clone(), parent, what, Some(merge.clone()));
                    }

                    // It has the permission bits that it is shown with.
                    let mode = dir.mode.unwrap_or(mode::DIR);

                    if absent(stat(self.base.symlink_metadata(write(&merge))))
                        .ok()
                        .flatten()
                        .is_some_and(|metadata| metadata.mode != Some(mode))
                    {
                        self.modes.push((at.clone(), mode, None));
                    }

                    self.dir(&at, key, Some(&merge));
                    return;
                }

                self.occupy(virt.as_ref());
                let what = What::Dir { mode: dir.mode };
                self.place(at.clone(), parent, what, virt);
                self.dir(&at, key, None);
                return;
            }
            Some(node @ (Node::Below(_, origin, _) | Node::File(_, Some(origin)))) => {
                match node {
                    Node::File(file, _) => self.write(&at, file, *origin),
                    _ => self.restamp(&at, *origin),
                }

                let from = state.base_path(*origin);

                if virt.as_ref().is_some_and(|virt| spelled(virt, &from)) {
                    self.inplace.insert(from);
                } else {
                    self.occupy_other(virt.as_ref(), &from);
                    self.relocate(&at, *origin, parent, virt);
                }

                return;
            }
            Some(Node::File(file, None)) => self.file(&at, file),
            Some(Node::Symlink(id, link)) => {
                if let Some(first) = self.symlinks.get(id) {
                    What::Link(first.clone())
                } else {
                    self.symlinks.insert(*id, at.clone());
                    self.set_times(&at, link.times.stamps, None);
                    What::Symlink(link.target.to_path_buf())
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
    /// `replaced` is what in the base something is put in the place of, and
    /// whether that is a directory.
    fn removed_early(
        &self,
        deletes: &BTreeSet<Loc>,
        replaced: &BTreeMap<&[Name], bool>,
        loc: &[Name],
    ) -> bool {
        for above in ancestors(loc) {
            if self.moves.contains_key(above) || self.inplace.contains(above) {
                return false;
            }

            if deletes.contains(above) {
                let in_dir = above.len() != loc.len();
                return replaced.get(above).is_some_and(|dir| in_dir || *dir);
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
        let mut evacuate = Vec::new();

        // Where everything is moved to, and from where.
        let targets = renames
            .iter()
            .map(|(from, to)| (to.as_slice(), from.as_slice()))
            .collect::<BTreeSet<_>>();

        // Whether anything else is moved from `loc`, from something that it is
        // in, or from inside of it.
        let moved_from = |loc: &[Name], from: &[Name]| {
            ancestors(loc).any(|above| above != from && renames.contains_key(above))
                || renames
                    .range::<[Name], _>((Bound::Included(loc), Bound::Unbounded))
                    .take_while(|(other, _)| other.starts_with(loc))
                    .any(|(other, _)| other != from)
        };

        // The same for what anything else is moved to.
        let moved_to = |loc: &[Name], from: &[Name]| {
            let targets = |loc| targets.range((loc, <&[Name]>::default())..);

            ancestors(loc).any(|above| {
                targets(above)
                    .take_while(|(to, _)| *to == above)
                    .any(|(_, other)| *other != from)
            }) || targets(loc)
                .take_while(|(to, _)| to.starts_with(loc))
                .any(|(_, other)| *other != from)
        };

        for (from, to) in renames {
            let conflict = moved_from(from, from)
                || moved_to(from, from)
                || moved_from(to, from)
                || ancestors(from).skip(1).any(|above| deletes.contains(above))
                || spare
                    .range(from.clone()..)
                    .next()
                    .is_some_and(|spare| spare.starts_with(from))
                // Something else is put where it is, or inside of it.
                || ancestors(from).any(|above| above != to.as_slice() && placed.contains(above))
                // Other than what is put in it when it is only given another
                // case.
                || placed
                    .range(from.clone()..)
                    .take_while(|loc| loc.starts_with(from))
                    .any(|loc| loc != to && !(from == to && loc.starts_with(to)));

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

        let mut replaced = BTreeMap::new();

        for placement in &self.placements {
            if let Some(virt) = &placement.virt {
                *replaced.entry(virt.as_slice()).or_default() |=
                    matches!(placement.what, What::Dir { .. } | What::Base(_, Kind::Dir));
            }
        }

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
            .filter(|loc| self.removed_early(&deletes, &replaced, loc))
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
            temporary_prefix: self.temporary_prefix,
            count: 0,
            removed: HashSet::new(),
            ops: Vec::new(),
            replace: Vec::new(),
            writes: self.writes,
            modes: self.modes,
            times: self.times,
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
    state: &'a State<'a>,
    base: &'a Paths,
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
    temporary_prefix: &'a [u8],
    count: u64,
    /// What in the base has been removed or replaced already.
    removed: HashSet<Loc>,
    ops: Vec<Planned>,
    replace: Vec<Planned>,
    /// What is written to where it is, which is done after everything that
    /// relies on what was in it.
    writes: Vec<(Loc, Shared, Found)>,
    /// What is given other permission bits, which is done last so that
    /// nothing that is done before relies on them.
    modes: Vec<(Loc, u32, Option<Found>)>,
    /// What is set to have been modified at another time, which is done
    /// after everything that would change it.
    times: Vec<(Loc, Times, Option<Found>)>,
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

        let metadata = absent(stat(self.base.symlink_metadata(write(&virt))))
            .ok()
            .flatten()?;
        Some((virt, metadata.kind() == Kind::Dir))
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
            What::Dir { mode } => {
                // A directory is created with no more than its permission
                // bits, so that nobody else can put anything in it or go
                // through it, but with what its owner needs to put what goes
                // in it there.
                self.put(&path, parent, occupant, Vec::new(), true, |path| {
                    let operation = match mode {
                        Some(mode) => OperationKind::CreateDirWithMode {
                            path,
                            mode: mode | OWNER_FILLS,
                        },
                        None => OperationKind::CreateDir { path },
                    };

                    (operation, Action::CreateDir)
                });

                // It then gets exactly them, which the umask could have taken
                // some of away, at once unless they keep its owner from
                // putting anything there, in which case once everything in it
                // is there.
                if let Some(mode) = mode {
                    if mode & OWNER_FILLS == OWNER_FILLS {
                        let operation = OperationKind::SetMode {
                            path: write(&path),
                            mode,
                        };
                        self.push(operation, Action::SetMode, Vec::new());
                    } else {
                        self.modes.push((path, mode, None));
                    }
                }

                return None;
            }
            What::File(file) => {
                let mode = guard(&file).mode;

                // A file that is not to have what creating one gives it is
                // created with no more than its permission bits, so that
                // nobody else can open it before it has them.
                let mode = mode.filter(|&mode| mode != mode::FILE);

                self.put(&path, parent, occupant, Vec::new(), false, |path| {
                    let operation = match mode {
                        Some(mode) => OperationKind::CreateWithMode { path, mode },
                        None => OperationKind::Create { path },
                    };

                    (operation, Action::Create(file))
                });

                // It then gets exactly them, which the umask could have taken
                // some of away.
                if let Some(mode) = mode {
                    self.modes.push((path, mode, None));
                }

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
                        let mut step = self.move_step(from, &path, parent.clone(), true);
                        self.watch(&virt, &path, &mut step.watch);
                        self.replace.push(step);
                        self.recase(&virt, &path, parent);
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

        for (loc, file, found) in core::mem::take(&mut self.writes) {
            let mut watch = Vec::from([(loc.clone(), found)]);

            // It gets the permission bits that it is to have after.
            if let Some(mode) = self.state.seen(found).metadata.and_then(|was| was.mode)
                && mode & OWNER_WRITES == 0
            {
                let operation = OperationKind::SetMode {
                    path: write(&loc),
                    mode: mode | OWNER_WRITES,
                };
                self.push(operation, Action::SetMode, core::mem::take(&mut watch));
            }

            let operation = OperationKind::Write { path: write(&loc) };
            self.push(operation, Action::Write(file), watch);
        }

        // Before permission bits, which could keep what is in a directory from
        // being reached.
        let mut times = core::mem::take(&mut self.times);
        times.sort_by_key(|(loc, ..)| core::cmp::Reverse(loc.len()));

        for (loc, times, found) in times {
            let operation = OperationKind::SetTimes {
                path: write(&loc),
                times,
            };
            let watch = found.map(|found| (loc, found)).into_iter().collect();
            self.push(operation, Action::SetTimes, watch);
        }

        // What is in a directory goes first, since it could no longer be
        // reached once the directory has its.
        let mut modes = core::mem::take(&mut self.modes);
        modes.sort_by_key(|(loc, ..)| core::cmp::Reverse(loc.len()));

        for (loc, mode, found) in modes {
            let operation = OperationKind::SetMode {
                path: write(&loc),
                mode,
            };
            let watch = found.map(|found| (loc, found)).into_iter().collect();
            self.push(operation, Action::SetMode, watch);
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

    fn push(
        &mut self,
        operation: OperationKind<PathBuf>,
        action: Action,
        watch: Vec<(Loc, Found)>,
    ) {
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
            let mut name = self.temporary_prefix.to_vec();
            name.extend_from_slice(alloc::format!("{}", self.count).as_bytes());
            let loc = self.state.lower.join(dir, &name);
            self.count = self.count.saturating_add(1);

            if !self.taken.contains(&loc)
                && !self.placed.contains(&loc)
                && absent(stat(self.base.symlink_metadata(write(&loc))))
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
        make: impl FnOnce(PathBuf) -> (OperationKind<PathBuf>, Action),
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
        watch.extend(parent.clone());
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

        self.recase(&virt, loc, parent);
    }

    /// Give what has replaced what was at `virt` in the base the name that it
    /// has at `loc`, where that differs only by case from the one that the
    /// base has there and the base keeps that name when something is moved
    /// over it.
    fn recase(&mut self, virt: &[Name], loc: &[Name], parent: Option<(Loc, Found)>) {
        if !self.state.lower.rules.keep_replaced_case {
            return;
        }

        let stored = self.state.stored(virt.to_vec());

        let (Some(name), Some(dir)) = (stored.last(), self::parent(loc)) else {
            return;
        };

        if same_last(&stored, loc) {
            return;
        }

        let mut from = dir.to_vec();
        from.push(name.clone());

        self.replace.push(Planned {
            operation: OperationKind::Rename {
                from: write(&from),
                to: write(loc),
            },
            action: Action::Rename,
            watch: parent.into_iter().collect(),
            replaces: false,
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

        let Some(metadata) = absent(stat(self.base.symlink_metadata(write(loc))))
            .ok()
            .flatten()
        else {
            return;
        };

        let now = self.now(loc);
        let mut watch = Vec::new();
        self.watch(loc, &now, &mut watch);

        if metadata.kind() == Kind::Dir {
            for name in absent(names(self.base, loc))
                .ok()
                .flatten()
                .unwrap_or_default()
            {
                self.remove_tree(&self.state.lower.join(loc, &name));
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
    state: &'a State<'a>,
    base: &'a Paths,
    /// What has been given other names, so that [`Stat::changed`] no longer
    /// is what it was.
    renamed: HashSet<Id>,
    /// The times that what has been set to have other times has.
    stamped: HashMap<Id, Times>,
}

impl<'a> Apply<'a> {
    fn new(state: &'a State) -> Self {
        Self {
            state,
            base: state.base,
            renamed: HashSet::new(),
            stamped: HashMap::new(),
        }
    }

    /// Make sure that what depends on something finds it as it was.
    fn check(&self, loc: &[Name], found: Found) -> Result<(), Reason<PathBuf>> {
        let seen = self.state.seen(found);

        let (true, Some(mut was)) = (seen.depended, seen.metadata) else {
            return Ok(());
        };

        if let Some(stamp) = self.stamped.get(&was.id()) {
            was.modified = stamp.modified.unwrap_or(was.modified);
            was.created = stamp.created.or(was.created);
        }

        let path = write(loc);
        let now = absent(stat(self.base.symlink_metadata(&path))).map_err(Reason::Failed)?;
        let renamed = self.renamed.contains(&was.id());

        if !is_unchanged(&was, now.as_ref(), renamed) {
            return Err(Reason::Changed(path));
        }

        // Permission bits that are set rely on what they were.
        if self.state.lower.modes.contains_key(&was.id())
            && now.is_some_and(|now| now.mode != was.mode)
        {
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

            let loc = self.state.base_path(Found { index });

            if matches!(self.check(&loc, Found { index }), Err(Reason::Changed(..))) {
                changed.push(loc.clone());
            }

            // Which is also changed if it has been given another case.
            if seen.parent.is_some()
                && !self.state.lower.rules.case_sensitive
                && self
                    .base
                    .file_name(write(&loc))
                    .is_ok_and(|name| *name != *seen.name)
            {
                changed.push(loc.clone());
            }

            if let Some(had) = &seen.listing
                && absent(names(self.base, &loc)).is_ok_and(|names| names.as_ref() != Some(had))
            {
                changed.push(loc.clone());
            }

            for name in &seen.vacant {
                let loc = self.state.lower.join(&loc, name);

                if absent(stat(self.base.symlink_metadata(write(&loc))))
                    .is_ok_and(|found| found.is_some())
                {
                    changed.push(loc);
                }
            }
        }

        changed.into_iter().min()
    }

    fn step(&mut self, step: &Planned) -> Result<(), Reason<PathBuf>> {
        for (loc, found) in &step.watch {
            self.check(loc, *found)?;
        }

        let path = step.operation.path();

        match step.action {
            Action::RemoveDir => {
                // What is left was not there when this was staged.
                let left = absent(self.base.read_dir(path)).map_err(Reason::Failed)?;

                let first = left
                    .and_then(|mut entries| entries.next())
                    .transpose()
                    .map_err(Reason::Failed)?;
                if first.is_some() {
                    return Err(Reason::Changed(path.clone()));
                }
            }
            Action::RemoveFile | Action::Write(..) | Action::SetMode | Action::SetTimes => {}
            _ if step.replaces => {}
            _ => {
                // Everything that was in the way has been taken care of.
                let found =
                    absent(stat(self.base.symlink_metadata(path))).map_err(Reason::Failed)?;

                if let Some(found) = found
                    && !self.is_itself(&step.operation, &found)?
                {
                    return Err(Reason::Changed(path.clone()));
                }
            }
        }

        self.perform(step).map_err(Reason::Failed)?;

        if let OperationKind::SetTimes { times, .. } = &step.operation {
            for (_, found) in &step.watch {
                if let Some(was) = self.state.seen(*found).metadata {
                    let stamp = self.stamped.entry(was.id()).or_default();
                    *stamp = stamp.and(*times);
                }
            }
        }

        // Copying something does nothing to it.
        if !matches!(step.action, Action::Copy) {
            let touched = step
                .watch
                .iter()
                .filter_map(|(_, found)| self.state.seen(*found).metadata);
            let touched = touched.filter(|metadata| metadata.kind() == Kind::File);
            self.renamed.extend(touched.map(|metadata| metadata.id()));
        }

        Ok(())
    }

    /// Whether what was found where something is moved to is what is moved,
    /// which it is given a name that differs only by case where case does not
    /// matter.
    fn is_itself(
        &self,
        operation: &OperationKind<PathBuf>,
        found: &Stat,
    ) -> Result<bool, Reason<PathBuf>> {
        let OperationKind::Rename { from, to } = operation else {
            return Ok(false);
        };

        let Some(folding) = self.state.lower.rules.folding() else {
            return Ok(false);
        };

        if !path::same_name(from.as_bytes(), to.as_bytes(), folding) {
            return Ok(false);
        }

        let moved = stat(self.base.symlink_metadata(from)).map_err(Reason::Failed)?;
        Ok(moved.id() == found.id())
    }

    fn perform(&mut self, step: &Planned) -> io::Result<()> {
        let base = self.base;

        match (&step.action, &step.operation) {
            (Action::CreateDir, OperationKind::CreateDir { path }) => base.create_dir_all(path),
            (Action::CreateDir, OperationKind::CreateDirWithMode { path, mode }) => {
                base.create_dir_with(path, unix::DirBuilder::new().mode(*mode))
            }
            (Action::Create(file), OperationKind::Create { path }) => {
                // Never more open than what was shown, whatever the umask is.
                let mut options = unix::OpenOptions::new();
                options.write(true).create_new(true);

                if let Some(mode) = guard(file).mode {
                    options.mode(mode);
                }

                let mut out = base.open_with(path, &options)?;
                common::write_out(file, &mut out)
            }
            (Action::Create(file), OperationKind::CreateWithMode { path, mode }) => {
                let mut options = unix::OpenOptions::new();
                options.write(true).create_new(true).mode(*mode);
                let mut out = base.open_with(path, &options)?;
                common::write_out(file, &mut out)
            }
            (Action::Write(file), OperationKind::Write { path }) => {
                let mut out = base.open_with(path, unix::OpenOptions::new().write(true))?;
                common::write_out(file, &mut out)?;
                out.set_len(guard(file).len())
            }
            (Action::SetMode, OperationKind::SetMode { path, mode }) => {
                base.set_permissions(path, unix::Permissions::from_mode(*mode))
            }
            (Action::SetTimes, OperationKind::SetTimes { path, times }) => {
                base.set_times_nofollow(path, (*times).into())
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
                    && let Some(over) = absent(stat(base.symlink_metadata(to)))?
                    && over.kind() != Kind::Dir
                    && stat(base.symlink_metadata(from))?.id() == over.id()
                {
                    let name = path::split_last(to).ok().map(|(_, name)| name);

                    if self.state.lower.rules.case_sensitive
                        || base.file_name(to)?.as_slice() == name.unwrap_or_default()
                    {
                        return base.remove_file(from);
                    }

                    // Unless it is to be called by another case, which it is
                    // once the other name is gone. Nothing is lost in between,
                    // since what is moved is another name of it.
                    base.remove_file(to)?;
                }

                base.rename(from, to)
            }
            (Action::RemoveFile, OperationKind::RemoveFile { path }) => base.remove_file(path),
            (Action::RemoveDir, OperationKind::RemoveDir { path }) => base.remove_dir(path),
            _ => error(ErrorKind::InvalidInput),
        }
    }
}

/// A filesystem on top of another one which behaves like on Unix, where
/// changes are staged in memory until they are applied, the way that is done
/// on Unix. Paths are bytes, which are given as they are to the filesystem
/// below, a [`unix::Filesystem`]. [`Staged`] is this one on Unix, with paths.
///
/// Clones refer to the same changes. Locks are not staged, they are those of
/// the filesystem below and have to be in a directory that it has.
///
/// What is staged gets its times from the [`Clock`] of the filesystem below if
/// that one is in memory, whichever clock it has by then, and otherwise from
/// that of the system.
///
/// A file that is written to is replaced at once when it is applied, unless it
/// has more than one name below. It is then written to where it is, so that
/// every name has what is written, and has a part of it if that is
/// interrupted. What is written is lost if every name that has been used here
/// is removed or replaced before it is applied.
///
/// [`Clock`]: crate::Clock
/// [`Staged`]: crate::Staged
///
/// # Examples
///
/// ```
/// use std::io::Write;
/// use terrarium::unix;
///
/// let base = unix::Memory::new();
/// let staged = unix::Staged::new(base.clone());
/// staged.create_new(b"/file")?.write_all(b"hello")?;
/// assert!(base.metadata(b"/file").is_err());
/// staged.apply()?;
/// assert_eq!(base.metadata(b"/file")?.len(), 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Staged {
    memory: Upper<Staging>,
    base: Paths,
    temporary_prefix: Arc<[u8]>,
}

impl crate::unix::filesystem::sealed::Sealed for Staged {
    fn rules(&self) -> terrarium_core::backend::unix::Rules {
        Sealed::rules(&self.base)
    }

    fn now(&self) -> Time {
        Sealed::now(&self.base)
    }
}

impl Staged {
    /// Construct one with nothing staged, on top of `base`, which has to behave
    /// like on Unix.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base);
    /// assert!(staged.operations().is_empty());
    /// ```
    #[must_use]
    pub fn new(base: impl Into<unix::Filesystem>) -> Self {
        let base = base.into();

        Self {
            memory: Upper::on(Staging::new(base.clone()), Sealed::rules(&base).into()),
            base,
            temporary_prefix: TEMPORARY_PREFIX.as_bytes().into(),
        }
    }

    /// Use `prefix` followed by a number for temporary names, instead of
    /// `.terrarium-`.
    ///
    /// Anything under such a name is left behind if applying is interrupted.
    /// Most of it is new, but what has to be moved out of the way first, such as
    /// one of two files that are swapped, might not be anywhere else.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `prefix` has a `/` or a NUL
    /// in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.create_new(b"/file")?;
    /// let staged = unix::Staged::new(base).with_temporary_prefix(b".example-")?;
    /// staged.remove_file(b"/file")?;
    /// staged.create_new(b"/file")?.write_all(b"hello")?;
    /// assert_eq!(staged.operations()[0].path(), unix::Path::new("/.example-0"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn with_temporary_prefix(mut self, prefix: impl AsRef<Path>) -> io::Result<Self> {
        let prefix = prefix.as_ref().as_bytes();
        if prefix.iter().any(|unit| matches!(unit, b'/' | 0)) {
            return error(ErrorKind::InvalidInput);
        }

        self.temporary_prefix = prefix.into();
        Ok(self)
    }

    /// Where a path is from the root, which is where the filesystem below is
    /// if it is relative.
    fn whole<'p>(&self, path: &'p Path) -> io::Result<Cow<'p, Path>> {
        if path::is_empty(path) {
            return error(ErrorKind::NotFound);
        }

        if path::is_absolute(path) {
            return Ok(Cow::Borrowed(path));
        }

        Ok(Cow::Owned(
            self.base.current_dir()?.join_name(path.as_bytes()),
        ))
    }

    /// The filesystem below.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_dir_all(b"/dir")?;
    /// assert!(staged.base().metadata(b"/dir").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn base(&self) -> &unix::Filesystem {
        &self.base
    }

    /// Stage a file of `size` bytes, which `read` reads when what is in it is
    /// needed. That is when it is applied, as well as when it is read before then.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::AlreadyExists`] if something is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use std::sync::Arc;
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.create_from(b"/file", 5, Arc::new(|| Ok::<_, std::io::Error>(b"hello".to_vec())))?;
    /// let mut data = String::new();
    /// staged.open(b"/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_from(
        &self,
        path: impl AsRef<Path>,
        size: u64,
        read: Elsewhere,
    ) -> io::Result<()> {
        let path = path.as_ref();
        let path = self.whole(path)?;
        let data = MemoryData::Elsewhere(read, size);

        self.memory.create_with(&path, data)?;

        Ok(())
    }

    /// What applying everything that is staged would do to each path, in order.
    /// This is worked out by comparing what is staged to what is in the filesystem
    /// below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// something that is staged can't be read.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::ChangeKind;
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.create_new(b"/file")?.write_all(b"hello")?;
    /// let changes = staged.changes()?;
    /// assert_eq!(changes[0].path, unix::Path::new("/file"));
    /// assert_eq!(changes[0].change, ChangeKind::Created);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn changes(&self) -> io::Result<Vec<types::Change<PathBuf>>> {
        let changes = self
            .memory
            .inspect(|overlay| State::new(overlay).changes())?;
        let (open, read_link) = (self.base.clone(), self.base.clone());
        let below = Below::new(
            Platform::Unix,
            move |path: &PathBuf| open.open(path),
            move |path: &PathBuf| read_link.read_link(path),
        );
        let changes = changes.into_iter();
        Ok(changes
            .map(|change| types::Change::new(change, &below))
            .collect())
    }

    /// Everything that applying what is staged would do, in order. This is worked
    /// out by comparing what is staged to what is in the filesystem below, and is
    /// not what was done to get there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.create_dir_all(b"/dir")?;
    /// let operations = staged.operations();
    /// assert_eq!(operations[0].name(), "create_dir");
    /// assert_eq!(operations[0].path(), unix::Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn operations(&self) -> Vec<types::Operation<PathBuf>> {
        self.memory.inspect(|overlay| {
            plan(&State::new(overlay), &self.temporary_prefix)
                .into_iter()
                .map(|step| types::Operation::new(step.operation).map(PathBuf::from))
                .collect()
        })
    }

    /// Do everything that has been staged, in the order that makes it possible.
    ///
    /// This stops at the first thing that can't be done. If something that is
    /// depended on has been changed by something else, nothing is done at all
    /// unless that happens while this is running. Nothing is staged after this,
    /// whether it fails or not, and files that still are open can't be written to
    /// and might not show what is written to them by path after.
    ///
    /// # Errors
    ///
    /// Returns an error with what could not be done, what was done before it, and
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_new(b"/file")?.write_all(b"hello")?;
    /// staged.apply()?;
    /// assert_eq!(base.metadata(b"/file")?.len(), 5);
    /// assert!(staged.operations().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn apply(&self) -> Result<(), types::ApplyError<PathBuf>> {
        // Held until the end, so that nobody sees half of it.
        let fresh = Staging::new(self.base.clone());
        self.memory
            .restart(fresh, |overlay| apply(overlay, &self.temporary_prefix))
            .map_err(|failure| types::ApplyError::new(failure).map(PathBuf::from))
    }

    /// Every file that it remembers having opened.
    #[cfg(test)]
    pub(crate) fn opened(&self) -> Vec<PathBuf> {
        self.memory.opened()
    }

    /// The current directory, which is that of the filesystem below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// assert_eq!(staged.current_dir()?, base.current_dir());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn current_dir(&self) -> io::Result<PathBuf> {
        self.base.current_dir()
    }

    /// Change the current directory, which is that of the filesystem below, so it
    /// has to be there.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `path` is not a directory below.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.create_dir_all(b"/dir")?;
    /// let staged = unix::Staged::new(base.clone());
    /// staged.set_current_dir(b"/dir")?;
    /// assert_eq!(base.current_dir(), unix::Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        self.base.set_current_dir(path)
    }

    /// The capabilities that a file gives what runs it, which are those of the file
    /// below if it is one. What is made by staging has none.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::{Capabilities, unix};
    ///
    /// let base = unix::Memory::new();
    /// let raw = Capabilities::parse(["net_raw"]).unwrap();
    /// base.put(b"/program", b"binary")?;
    /// base.set_capabilities(b"/program", raw)?;
    /// let staged = unix::Staged::new(base);
    /// assert_eq!(staged.capabilities(b"/program")?, raw);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn capabilities(&self, path: impl AsRef<Path>) -> io::Result<Capabilities> {
        let path = path.as_ref();
        self.memory.capabilities(&self.whole(path)?)
    }

    /// How much room there is on the filesystem that a path is on, following
    /// symbolic links, which is `statvfs` in C.
    ///
    /// This is what the filesystem below says. What is staged is not counted, since
    /// it is not written there yet, and something new is on the filesystem of the
    /// closest directory that it is in which is below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_new(b"/file")?;
    /// assert_eq!(staged.statvfs(b"/file")?, base.statvfs(b"/")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statvfs(&self, path: impl AsRef<Path>) -> io::Result<StatVfs> {
        self.below(path.as_ref(), |base, path| base.statvfs(path))
    }

    /// What is known about the filesystem that a path is on, following symbolic
    /// links, which is `statfs` in C on Linux. It is that of the filesystem below,
    /// which is found like [`Staged::statvfs`] does.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_new(b"/file")?;
    /// assert_eq!(staged.statfs(b"/file")?, base.statfs(b"/")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
        self.below(path.as_ref(), |base, path| base.statfs(path))
    }

    /// The quota that a user has on the filesystem that a path is on, following
    /// symbolic links, which is `quotactl_fd` in C on Linux with `Q_GETQUOTA` and
    /// `USRQUOTA`. It is that of the filesystem below, which is found like
    /// [`Staged::statvfs`] does, and what is staged is not counted.
    ///
    /// # Errors
    ///
    /// Having no quota is an error, see [`unix::Filesystem::user_quota`]. It can
    /// fail for other reasons as well.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZero;
    ///
    /// use terrarium::unix::{self, QuotaConfig};
    ///
    /// let base = unix::Memory::new();
    /// base.set_user_quota(b"/", 1000, QuotaConfig::new().with_hard_limit(NonZero::new(1 << 20)))?;
    /// let staged = unix::Staged::new(base);
    /// assert_eq!(staged.user_quota(b"/", 1000)?.hard_limit(), NonZero::new(1 << 20));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn user_quota(&self, path: impl AsRef<Path>, uid: u32) -> io::Result<DiskQuota> {
        self.below(path.as_ref(), |base, path| base.user_quota(path, uid))
    }

    /// Ask the filesystem below about where a path is there, or the closest
    /// directory that it is in if it is staged.
    fn below<T>(
        &self,
        path: &Path,
        f: impl FnOnce(&Paths, &Path) -> io::Result<T>,
    ) -> io::Result<T> {
        self.memory.closest(&self.whole(path)?, |lower, found| {
            f(&lower.base, &lower.written(found, None))
        })
    }

    /// What is known about what a path leads to, following symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.symlink(b"file", b"/link")?;
    /// assert!(staged.metadata(b"/link")?.is_file());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        let path = path.as_ref();
        self.memory
            .metadata(&self.whole(path)?)
            .map(unix::Metadata::from)
    }

    /// What is known about what is at a path, which is not followed if it is a
    /// symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.symlink(b"file", b"/link")?;
    /// assert!(staged.symlink_metadata(b"/link")?.is_symlink());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<unix::Metadata> {
        let path = path.as_ref();
        self.memory
            .symlink_metadata(&self.whole(path)?)
            .map(unix::Metadata::from)
    }

    /// Whether a path leads to a regular file, following symbolic links, like
    /// [`std::path::Path::is_file`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Staged::new(memory);
    /// fs.symlink(b"file", b"/link")?;
    /// assert!(fs.is_file(b"/link"));
    /// assert!(!fs.is_file(b"/missing"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_file(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    /// Whether a path leads to a directory, following symbolic links, like
    /// [`std::path::Path::is_dir`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::metadata`] to find out
    /// why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Staged::new(memory);
    /// fs.create_dir_all(b"/dir")?;
    /// assert!(fs.is_dir(b"/dir"));
    /// assert!(!fs.is_dir(b"/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_dir(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    /// Whether what is at a path is a symbolic link, wherever it leads, like
    /// [`std::path::Path::is_symlink`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::symlink_metadata`] to
    /// find out why.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Staged::new(memory);
    /// fs.symlink(b"missing", b"/link")?;
    /// assert!(fs.is_symlink(b"/link"));
    /// assert!(!fs.is_symlink(b"/file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn is_symlink(&self, path: impl AsRef<Path>) -> bool {
        self.symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_symlink())
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::exists`].
    ///
    /// This is `false` if it can't be looked up. Use [`Self::try_exists`] to tell
    /// that apart from there being nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Staged::new(memory);
    /// fs.symlink(b"missing", b"/link")?;
    /// assert!(fs.exists(b"/file"));
    /// assert!(!fs.exists(b"/link"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.metadata(path).is_ok()
    }

    /// Whether a path leads to anything, following symbolic links, like
    /// [`std::path::Path::try_exists`]. It is `false` for a link that leads to
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if it can't be found out whether there is anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let memory = unix::Memory::new();
    /// memory.put(b"/file", b"hello")?;
    /// let fs = unix::Staged::new(memory);
    /// assert!(fs.try_exists(b"/file")?);
    /// assert!(!fs.try_exists(b"/missing")?);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_exists(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        crate::metadata::found(self.metadata(path))
    }

    /// What the last name of a path is called in the directory that it is in,
    /// which can differ by case from how `path` writes it where the base
    /// ignores case. It is not followed if it is a symbolic link.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or
    /// with [`io::ErrorKind::InvalidInput`] if the path does not end in a name.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.case_sensitive(false);
    /// base.put(b"/README.txt", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.create_dir_all(b"/New")?;
    /// assert_eq!(staged.file_name(b"/readme.txt")?, b"README.txt");
    /// assert_eq!(staged.file_name(b"/NEW")?, b"New");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn file_name(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let path = path.as_ref();
        self.memory.file_name(&self.whole(path)?)
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::InvalidInput`] if it is not a symbolic link.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.symlink(b"target", b"/link")?;
    /// assert_eq!(staged.read_link(b"/link")?, unix::Path::new("target"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        let path = path.as_ref();
        self.memory.read_link(&self.whole(path)?)
    }

    /// Where a path leads, from the root and without symbolic links.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// nothing is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.create_dir_all(b"/dir")?;
    /// staged.symlink(b"dir", b"/link")?;
    /// assert_eq!(staged.canonicalize(b"/link")?, unix::Path::new("/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn canonicalize(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        let path = path.as_ref();
        self.memory.canonicalize(&self.whole(path)?)
    }

    /// A path from the root, like [`std::path::absolute`] on Unix, which goes by
    /// what the path says and the current directory rather than by what is there.
    /// So symbolic links stay in it, as does `..`, since that goes up from where
    /// a link leads.
    ///
    /// # Errors
    ///
    /// With [`io::ErrorKind::InvalidInput`] if the path is empty. It also fails if
    /// the current directory is needed and can't be had.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// staged.base().create_dir_all(b"/dir")?;
    /// staged.set_current_dir(b"/dir")?;
    /// assert_eq!(staged.absolute(b"./link//../file")?, unix::Path::new("/dir/link/../file"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn absolute(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        terrarium_core::backend::unix::absolute(path.as_ref(), || self.current_dir())
    }

    /// The name and kind of everything in a directory, in order.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `path` is not a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/dir/below", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.create_dir_all(b"/dir/staged")?;
    /// let entries = staged.read_dir(b"/dir")?;
    /// let entries: Vec<_> = entries.map(|entry| entry.map(|entry| (entry.file_name().to_vec(), entry.file_type().unwrap().is_dir()))).collect::<std::io::Result<_>>()?;
    /// assert_eq!(entries, [(b"below".to_vec(), false), (b"staged".to_vec(), true)]);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<unix::ReadDir> {
        let path = path.as_ref();
        let entries = self.memory.read_dir(&self.whole(path)?)?;
        Ok(crate::unix::read_dir::erase(
            path,
            entries,
            self.clone().into(),
        ))
    }

    /// Stage a directory along with those that lead to it, unless it is already
    /// there.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// something other than a directory is in the way.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_dir_all(b"/a/b")?;
    /// assert!(staged.metadata(b"/a/b").is_ok());
    /// assert!(base.metadata(b"/a/b").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::create_dir_all(self, path.as_ref())
    }

    /// Stage a directory as `builder` says, like
    /// [`std::fs::DirBuilder::create`]. Only the directory is staged unless the
    /// builder is recursive, and it is an error if it is there already. What
    /// is staged gets the permission bits of the builder less `0o022`, and is
    /// created with them when it is applied.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, with
    /// [`io::ErrorKind::NotFound`] if what it is to be in is not there and the
    /// builder is not recursive, and with [`io::ErrorKind::AlreadyExists`] if
    /// something is there and the builder is not recursive.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_dir_with(b"/private", unix::DirBuilder::new().mode(0o700))?;
    /// assert_eq!(staged.metadata(b"/private")?.permissions().mode(), 0o700);
    /// staged.apply()?;
    /// assert_eq!(base.metadata(b"/private")?.permissions().mode(), 0o700);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn create_dir_with(
        &self,
        path: impl AsRef<Path>,
        builder: &unix::DirBuilder,
    ) -> io::Result<()> {
        Dispatch::create_dir_with(self, path.as_ref(), builder)
    }

    /// Stage a directory by itself, with `mode` less `0o022`, which is what
    /// directories are staged along with those that lead to them by.
    pub(crate) fn create_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.memory.create_dir(&self.whole(path)?, mode)
    }

    /// Stage what may be done with what a path leads to, following symbolic
    /// links, like [`std::fs::set_permissions`]. When applied, they are only
    /// set if what was there still has those that it had.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/secret", b"hello")?;
    /// let staged = unix::Staged::new(base.clone());
    /// let private = unix::Permissions::from_mode(0o600);
    /// staged.set_permissions(b"/secret", private)?;
    /// assert_eq!(staged.metadata(b"/secret")?.permissions(), private);
    /// assert_ne!(base.metadata(b"/secret")?.permissions(), private);
    /// staged.apply()?;
    /// assert_eq!(base.metadata(b"/secret")?.permissions(), private);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_permissions(
        &self,
        path: impl AsRef<Path>,
        permissions: unix::Permissions,
    ) -> io::Result<()> {
        let path = path.as_ref();
        self.memory.set_mode(&self.whole(path)?, permissions.mode())
    }

    /// Stage the times of what a path leads to, following symbolic links,
    /// like [`std::fs::set_times`]. They are set once everything else is
    /// applied, and what they are set on relies on what it was.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, and
    /// [`io::ErrorKind::Unsupported`] if it is to be set when it was created
    /// and the filesystem below can't do that.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base.clone());
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// staged.set_times(b"/file", times)?;
    /// assert_eq!(staged.metadata(b"/file")?.modified(), time);
    /// assert_ne!(base.metadata(b"/file")?.modified(), time);
    /// staged.apply()?;
    /// assert_eq!(base.metadata(b"/file")?.modified(), time);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_times(&self, path: impl AsRef<Path>, times: unix::FileTimes) -> io::Result<()> {
        let path = path.as_ref();
        self.memory
            .set_times(&self.whole(path)?, times.try_into()?, true)
    }

    /// Stage the times of what is at a path, which is not followed if it is
    /// a symbolic link, like [`std::fs::set_times_nofollow`].
    ///
    /// # Errors
    ///
    /// Like [`Self::set_times`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// base.symlink(b"file", b"/link")?;
    /// let staged = unix::Staged::new(base.clone());
    /// let time = unix::SystemTime::from_secs(1);
    /// let times = unix::FileTimes::new().set_modified(time);
    /// staged.set_times_nofollow(b"/link", times)?;
    /// staged.apply()?;
    /// assert_eq!(base.symlink_metadata(b"/link")?.modified(), time);
    /// assert_ne!(base.metadata(b"/link")?.modified(), time);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_times_nofollow(
        &self,
        path: impl AsRef<Path>,
        times: unix::FileTimes,
    ) -> io::Result<()> {
        let path = path.as_ref();
        self.memory
            .set_times(&self.whole(path)?, times.try_into()?, false)
    }

    /// Open a file to read it, which is what is staged or what is below. A
    /// directory can be opened to sync it, though not read, as on Unix.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// let mut data = String::new();
    /// staged.open(b"/file")?.read_to_string(&mut data)?;
    /// assert_eq!(data, "hello");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        self.memory.open(&self.whole(path)?)
    }

    /// Open a file as `options` say, see [`unix::OpenOptions`]. Writing to a file
    /// that is in the filesystem below stages a copy of it with what is
    /// written, which is read from below when it is first written to.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::InvalidInput`] if the options make no sense.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/log", b"one\n")?;
    /// let staged = unix::Staged::new(base.clone());
    /// staged.open_with(b"/log", unix::OpenOptions::new().append(true))?.write_all(b"two\n")?;
    /// assert_eq!(staged.metadata(b"/log")?.len(), 8);
    /// assert_eq!(base.metadata(b"/log")?.len(), 4);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn open_with(
        &self,
        path: impl AsRef<Path>,
        options: &unix::OpenOptions,
    ) -> io::Result<File> {
        let path = path.as_ref();
        self.memory.open_with(&self.whole(path)?, options)
    }

    /// Stage a file that is empty, to write to it. Nothing can be there already.
    /// What is written is kept in memory until it is applied.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::AlreadyExists`] if something is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Write;
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// let staged = unix::Staged::new(base.clone());
    /// staged.create_new(b"/file")?.write_all(b"hello")?;
    /// assert_eq!(staged.metadata(b"/file")?.len(), 5);
    /// assert!(base.metadata(b"/file").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn create_new(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        self.memory.create_new(&self.whole(path)?)
    }

    /// Stage a symbolic link at `path` that leads to `target`, which does not have
    /// to be there.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::AlreadyExists`] if something is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.symlink(b"file", b"/link")?;
    /// assert_eq!(staged.metadata(b"/link")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn symlink(&self, target: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        let target = target.as_ref();
        let path = path.as_ref();
        self.memory.symlink(target, &self.whole(path)?)
    }

    /// Give what is at `original` another name, which is `path`. Nothing is read to
    /// do that, even if it is below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// `original` can't have another name.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.hard_link(b"/file", b"/other")?;
    /// assert_eq!(staged.metadata(b"/file")?.id(), staged.metadata(b"/other")?.id());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn hard_link(&self, original: impl AsRef<Path>, path: impl AsRef<Path>) -> io::Result<()> {
        let original = original.as_ref();
        let path = path.as_ref();
        let original = self.whole(original)?;
        self.memory.hard_link(&original, &self.whole(path)?)
    }

    /// Stage a new file at `to` with what is in the file at `from`. Nothing is read
    /// to do that, even if it is below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::AlreadyExists`] if something is at `to`.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base);
    /// staged.copy(b"/file", b"/copy")?;
    /// assert_eq!(staged.metadata(b"/copy")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn copy(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let from = from.as_ref();
        let to = to.as_ref();
        self.memory.copy(&self.whole(from)?, &self.whole(to)?)
    }

    /// Move what is at `from` to `to`, replacing what is there unless that is a
    /// directory which is not empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/a", b"one")?;
    /// let staged = unix::Staged::new(base.clone());
    /// staged.rename(b"/a", b"/b")?;
    /// assert!(staged.metadata(b"/a").is_err());
    /// assert!(base.metadata(b"/a").is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let from = from.as_ref();
        let to = to.as_ref();
        self.memory.rename(&self.whole(from)?, &self.whole(to)?)
    }

    /// Exchange what is at two paths, which is done at once when it is applied.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or if
    /// either is not there.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/a", b"a")?;
    /// base.put(b"/b", b"bb")?;
    /// let staged = unix::Staged::new(base);
    /// staged.exchange(b"/a", b"/b")?;
    /// assert_eq!(staged.metadata(b"/a")?.len(), 2);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn exchange(&self, a: impl AsRef<Path>, b: impl AsRef<Path>) -> io::Result<()> {
        let a = a.as_ref();
        let b = b.as_ref();
        self.memory.exchange(&self.whole(a)?, &self.whole(b)?)
    }

    /// Stage removing something that is not a directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/file", b"hello")?;
    /// let staged = unix::Staged::new(base.clone());
    /// staged.remove_file(b"/file")?;
    /// assert!(staged.metadata(b"/file").is_err());
    /// assert!(base.metadata(b"/file").is_ok());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        self.memory.remove_file(&self.whole(path)?)
    }

    /// Stage removing a directory that is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::DirectoryNotEmpty`] if something is in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.create_dir_all(b"/dir")?;
    /// let staged = unix::Staged::new(base);
    /// staged.remove_dir(b"/dir")?;
    /// assert_eq!(staged.operations()[0].name(), "remove_dir");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        self.memory.remove_dir(&self.whole(path)?)
    }

    /// Stage removing a directory along with everything in it, which does not
    /// follow symbolic links in it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed, or with
    /// [`io::ErrorKind::NotADirectory`] if it is not a directory.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let base = unix::Memory::new();
    /// base.put(b"/dir/sub/file", b"hello")?;
    /// let staged = unix::Staged::new(base.clone());
    /// staged.remove_dir_all(b"/dir")?;
    /// assert!(staged.metadata(b"/dir").is_err());
    /// assert_eq!(base.metadata(b"/dir/sub/file")?.len(), 5);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        Dispatch::remove_dir_all(self, path.as_ref())
    }

    /// Lock a file below, which is made if it is not there, unless it is locked
    /// already. Locks are not staged, so the directory that it is in has to be
    /// there below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// let lock = staged.try_lock(b"/lock")?;
    /// assert!(lock.is_some());
    /// assert!(staged.try_lock(b"/lock")?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        let path = path.as_ref();
        self.base.try_lock(path)
    }

    /// Lock a file below, which is made if it is not there, waiting until nothing
    /// else holds it. Locks are not staged, so the directory that it is in has to
    /// be there below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// let lock = staged.lock(b"/lock")?;
    /// assert!(staged.try_lock(b"/lock")?.is_none());
    /// drop(lock);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        let path = path.as_ref();
        self.base.lock(path)
    }

    /// Share a lock on a file below, which is made if it is not there, unless
    /// something holds it with [`Self::lock`]. Locks are not staged, so the directory
    /// that it is in has to be there below.
    ///
    /// This needs permission to both read and write the file below.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// let one = staged.try_lock_shared(b"/lock")?;
    /// let two = staged.try_lock_shared(b"/lock")?;
    /// assert!(one.is_some() && two.is_some());
    /// assert!(staged.try_lock(b"/lock")?.is_none());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn try_lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Option<Lock>> {
        let path = path.as_ref();
        self.base.try_lock_shared(path)
    }

    /// Share a lock on a file below, which is made if it is not there, waiting until
    /// nothing holds it with [`Self::lock`]. Locks are not staged, so the directory
    /// that it is in has to be there below.
    ///
    /// This needs permission to both read and write the file below.
    ///
    /// The system on macOS lets those that wait at the same time have it one after
    /// the other, each once the one before it has let go, although they could share
    /// it.
    ///
    /// # Errors
    ///
    /// Returns an error if the filesystem operation cannot be completed.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let staged = unix::Staged::new(unix::Memory::new());
    /// let one = staged.lock_shared(b"/lock")?;
    /// let two = staged.lock_shared(b"/lock")?;
    /// drop(one);
    /// assert!(staged.try_lock(b"/lock")?.is_none());
    /// drop(two);
    /// assert!(staged.try_lock(b"/lock")?.is_some());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn lock_shared(&self, path: impl AsRef<Path>) -> io::Result<Lock> {
        let path = path.as_ref();
        self.base.lock_shared(path)
    }
}

/// Make the filesystem below what is staged.
fn apply(overlay: Overlay<'_, Staging>, temporary_prefix: &[u8]) -> Result<(), Failure<PathBuf>> {
    for file in overlay.files() {
        guard(file).applied = true;
    }

    let staged = State::new(overlay);
    let planned = plan(&staged, temporary_prefix);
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
