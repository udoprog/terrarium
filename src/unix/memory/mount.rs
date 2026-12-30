//! Virtual mount abstraction shared by [`ProcFs`](crate::unix::ProcFs) and
//! [`SysFs`](crate::unix::SysFs) inside [`unix::Memory`](crate::unix::Memory).

use core::fmt::Write as _;
use core::ops::Bound;
use core::time::Duration;
use std::collections::HashMap;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::memory::common::NodeId;
use crate::metadata::{Owner, Stat, blocks};
use crate::time::Time;
use crate::unix::Path;
use crate::unix::procfs::ProcFs;
use crate::unix::sysfs::SysFs;
use crate::{FileId, Kind};

pub(crate) type Name = Box<[u8]>;

/// Raw files by where they are below the mountpoint.
pub(crate) type Raw = BTreeMap<Vec<Name>, Arc<Vec<u8>>>;

/// A read-only virtual filesystem mounted at a directory node in `Upper`.
#[derive(Clone)]
pub(crate) enum Mount {
    Proc(ProcFs),
    Sys(SysFs),
}

/// What a virtual path resolves to inside a [`Mount`].
#[derive(Clone, Debug)]
pub(crate) enum VirtualEntry {
    Dir,
    File,
    Symlink(Arc<Path>),
}

impl VirtualEntry {
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Dir => Kind::Dir,
            Self::File => Kind::File,
            Self::Symlink(..) => Kind::Symlink,
        }
    }
}

/// A location strictly beneath a virtual mountpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VirtualPath {
    /// Mountpoint directory node in `State::nodes` and key in `State::mounts`.
    pub(crate) mount: NodeId,
    /// Relative path components below the mountpoint (empty for the mount root).
    pub(crate) components: Vec<Name>,
}

/// What a virtual entry holds, which is what tells whether it has changed.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Content {
    Dir(BTreeMap<Name, Kind>),
    File(Arc<Vec<u8>>),
    Symlink(Arc<Path>),
}

/// What a virtual filesystem is made of, where raw files take precedence over
/// structured entries, which take precedence over the directories that raw
/// files are in. Nothing is found below something that is not a directory.
pub(crate) trait Tree {
    fn raw(&self) -> &Raw;
    fn lookup_structured(&self, path: &[Name]) -> Option<VirtualEntry>;
    fn read_structured(&self, path: &[Name]) -> Option<Vec<u8>>;
    fn structured_children(&self, dir: &[Name], entries: &mut BTreeMap<Name, Kind>);

    /// What is at `path`, without looking at what it is in.
    fn entry(&self, path: &[Name]) -> Option<VirtualEntry> {
        let raw = self.raw();

        if raw.contains_key(path) {
            return Some(VirtualEntry::File);
        }

        self.lookup_structured(path).or_else(|| {
            raw.keys()
                .any(|key| key.len() > path.len() && key.starts_with(path))
                .then_some(VirtualEntry::Dir)
        })
    }

    fn lookup(&self, path: &[Name]) -> Option<VirtualEntry> {
        for len in 1..path.len() {
            let VirtualEntry::Dir = self.entry(path.get(..len)?)? else {
                return None;
            };
        }

        self.entry(path)
    }

    fn children(&self, dir: &[Name]) -> BTreeMap<Name, Kind> {
        let mut entries = BTreeMap::new();

        if !matches!(self.lookup(dir), Some(VirtualEntry::Dir)) {
            return entries;
        }

        self.structured_children(dir, &mut entries);

        for key in self.raw().keys() {
            match key.strip_prefix(dir) {
                Some([name]) => {
                    entries.insert(name.clone(), Kind::File);
                }
                Some([name, ..]) => {
                    entries.entry(name.clone()).or_insert(Kind::Dir);
                }
                _ => {}
            }
        }

        entries
    }

    fn read(&self, path: &[Name]) -> Option<Content> {
        Some(match self.lookup(path)? {
            VirtualEntry::Dir => Content::Dir(self.children(path)),
            VirtualEntry::File => Content::File(match self.raw().get(path) {
                Some(raw) => raw.clone(),
                None => Arc::new(self.read_structured(path)?),
            }),
            VirtualEntry::Symlink(target) => Content::Symlink(target),
        })
    }
}

impl Mount {
    fn tag(&self) -> u64 {
        match self {
            Self::Proc(..) => 1,
            Self::Sys(..) => 2,
        }
    }

    /// What type of filesystem Linux says that it is.
    fn fs_type(&self) -> u64 {
        match self {
            Self::Proc(..) => 0x9fa0,
            Self::Sys(..) => 0x6265_6572,
        }
    }

    fn with_tree<T>(&self, f: impl FnOnce(&dyn Tree) -> T) -> T {
        match self {
            Self::Proc(procfs) => procfs.with_tree(f),
            Self::Sys(sysfs) => sysfs.with_tree(f),
        }
    }
}

/// When a virtual entry was first seen, and when it was last seen to hold
/// something else.
#[derive(Clone, Copy)]
pub(crate) struct Seen {
    pub(crate) created: Time,
    pub(crate) modified: Time,
}

/// A [`Mount`] along with the times of what has been looked at in it.
///
/// What it is configured through knows of no clock, so an entry gets its time
/// when it is looked at, and keeps it for as long as it holds the same.
pub(crate) struct Mounted {
    mount: Mount,
    seen: HashMap<Vec<Name>, (Content, Seen)>,
}

impl Mounted {
    pub(crate) fn new(mount: Mount) -> Self {
        Self {
            mount,
            seen: HashMap::new(),
        }
    }

    pub(crate) fn fs_type(&self) -> u64 {
        self.mount.fs_type()
    }

    pub(crate) fn lookup(&self, path: &[Name]) -> Option<VirtualEntry> {
        self.mount.with_tree(|tree| tree.lookup(path))
    }

    pub(crate) fn next_child(&self, dir: &[Name], after: Option<&[u8]>) -> Option<(Name, Kind)> {
        let entries = self.mount.with_tree(|tree| tree.children(dir));
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);

        entries
            .range::<[u8], _>((start, Bound::Unbounded))
            .next()
            .map(|(name, kind)| (name.clone(), *kind))
    }

    pub(crate) fn read(&self, path: &[Name]) -> Option<Content> {
        self.mount.with_tree(|tree| tree.read(path))
    }

    /// What is at `path` along with its times, where `now` is only called if
    /// it is new or holds something else than when it was last looked at.
    pub(crate) fn observe(
        &mut self,
        path: &[Name],
        now: impl FnOnce() -> Time,
    ) -> Option<(Content, Seen)> {
        let content = self.read(path)?;

        if let Some((was, seen)) = self.seen.get_mut(path) {
            if *was != content {
                // The length is always zero, so the time has to differ even if
                // the clock is frozen or has been set back.
                let next = seen.modified.checked_add(Duration::from_nanos(1));
                seen.modified = now().max(next.unwrap_or(seen.modified));
                *was = content.clone();
            }

            return Some((content, *seen));
        }

        let now = now();

        let seen = Seen {
            created: now,
            modified: now,
        };

        self.seen.insert(path.to_vec(), (content.clone(), seen));
        Some((content, seen))
    }

    /// Like [`Self::observe`], with what is known about the entry.
    pub(crate) fn metadata(
        &mut self,
        path: &[Name],
        device: u64,
        now: impl FnOnce() -> Time,
    ) -> Option<(Content, Stat)> {
        let (content, seen) = self.observe(path, now)?;
        let id = FileId::new(device, virtual_ino(self.mount.tag(), path));
        let stat = virtual_metadata(id, &content, seen);
        Some((content, stat))
    }
}

/// Deterministic inode number for a virtual path inside a mount. The top bit
/// keeps it apart from sequential [`NodeId`] values, but two paths can still
/// hash to the same number, however unlikely.
fn virtual_ino(tag: u64, components: &[Name]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ tag;

    let mut add = |byte: u8| {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };

    for component in components {
        // This is never in a name, so names can't run into each other.
        add(b'/');
        component.iter().copied().for_each(&mut add);
    }

    hash | (1 << 63)
}

/// Build metadata for a virtual entry.
///
/// Virtual files report `len == 0` (matching Linux procfs and cgroup v2 files),
/// while opening and reading them yields the full synthesized content.
fn virtual_metadata(id: FileId, content: &Content, seen: Seen) -> Stat {
    let (kind, mode, len) = match content {
        Content::Dir(..) => (Kind::Dir, 0o555, 0),
        Content::File(..) => (Kind::File, 0o444, 0),
        Content::Symlink(target) => (Kind::Symlink, 0o777, target.as_bytes().len() as u64),
    };

    Stat {
        kind,
        directory: false,
        len,
        mode: Some(mode),
        owner: Some(Owner::process()),
        nlink: Some(1),
        blocks: Some(blocks(len)),
        only_read: false,
        attributes: None,
        changed: seen.modified,
        modified: seen.modified,
        created: Some(seen.created),
        id,
    }
}

/// Format CPU indices in ascending Linux range-list notation (for example
/// `"0-3,5,7-8"`), deduplicating and sorting inputs.
pub(crate) fn format_cpu_list(cpus: &[usize]) -> String {
    let sorted: BTreeSet<usize> = cpus.iter().copied().collect();
    let mut ranges: Vec<(usize, usize)> = Vec::new();

    for cpu in sorted {
        match ranges.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(cpu) => *last = cpu,
            _ => ranges.push((cpu, cpu)),
        }
    }

    let mut out = String::new();

    for (index, (first, last)) in ranges.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }

        if first == last {
            let _ = write!(out, "{first}");
        } else {
            let _ = write!(out, "{first}-{last}");
        }
    }

    out
}

/// Split a mount-relative path into clean name components, rejecting `.`, `..`,
/// and embedded NUL bytes.
pub(crate) fn split_relative(path: &Path) -> Option<Vec<Name>> {
    let bytes = path.as_bytes();

    if bytes.contains(&0) {
        return None;
    }

    let mut components = Vec::new();

    for part in bytes.split(|&byte| byte == b'/') {
        if part.is_empty() {
            continue;
        }

        if part == b"." || part == b".." {
            return None;
        }

        components.push(Name::from(part));
    }

    Some(components)
}
