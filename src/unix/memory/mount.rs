//! Virtual mount abstraction shared by [`ProcFs`](crate::unix::ProcFs) and
//! [`SysFs`](crate::unix::SysFs) inside [`unix::Memory`](crate::unix::Memory).

use core::fmt::Write as _;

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

impl Mount {
    fn tag(&self) -> u64 {
        match self {
            Self::Proc(..) => 1,
            Self::Sys(..) => 2,
        }
    }

    pub(crate) fn lookup(&self, components: &[Name]) -> Option<VirtualEntry> {
        match self {
            Self::Proc(procfs) => procfs.lookup(components),
            Self::Sys(sysfs) => sysfs.lookup(components),
        }
    }

    pub(crate) fn next_child(&self, dir: &[Name], after: Option<&[u8]>) -> Option<(Name, Kind)> {
        match self {
            Self::Proc(procfs) => procfs.next_child(dir, after),
            Self::Sys(sysfs) => sysfs.next_child(dir, after),
        }
    }

    pub(crate) fn read(&self, components: &[Name]) -> Option<Vec<u8>> {
        match self {
            Self::Proc(procfs) => procfs.read(components),
            Self::Sys(sysfs) => sysfs.read(components),
        }
    }

    pub(crate) fn metadata(&self, components: &[Name], device: u64, time: Time) -> Option<Stat> {
        let entry = self.lookup(components)?;
        let ino = virtual_ino(self.tag(), components);
        Some(virtual_metadata(device, ino, &entry, time))
    }
}

/// Deterministic inode number for a virtual path inside a mount, disjoint from
/// sequential [`NodeId`] values via the top bit.
fn virtual_ino(tag: u64, components: &[Name]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ tag;

    for component in components {
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);

        for &byte in component {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }

    hash | (1 << 63)
}

/// Build metadata for a virtual entry.
///
/// Virtual files report `len == 0` (matching Linux procfs and cgroup v2 files),
/// while opening and reading them yields the full synthesized content.
pub(crate) fn virtual_metadata(device: u64, ino: u64, entry: &VirtualEntry, time: Time) -> Stat {
    let id = FileId::new(device, ino);
    let owner = Some(Owner::process());

    match entry {
        VirtualEntry::Dir => Stat {
            kind: Kind::Dir,
            directory: false,
            len: 0,
            mode: Some(0o555),
            owner,
            nlink: Some(1),
            blocks: Some(0),
            only_read: false,
            attributes: None,
            changed: time,
            modified: time,
            created: Some(time),
            id,
        },
        VirtualEntry::File => Stat {
            kind: Kind::File,
            directory: false,
            len: 0,
            mode: Some(0o444),
            owner,
            nlink: Some(1),
            blocks: Some(0),
            only_read: false,
            attributes: None,
            changed: time,
            modified: time,
            created: Some(time),
            id,
        },
        VirtualEntry::Symlink(target) => {
            let len = target.as_bytes().len() as u64;
            Stat {
                kind: Kind::Symlink,
                directory: false,
                len,
                mode: Some(0o777),
                owner,
                nlink: Some(1),
                blocks: Some(blocks(len)),
                only_read: false,
                attributes: None,
                changed: time,
                modified: time,
                created: Some(time),
                id,
            }
        }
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

/// Look up a component slice inside a raw file override map, synthesizing
/// intermediate directories.
pub(crate) fn raw_lookup(
    raw: &BTreeMap<Vec<Name>, Vec<u8>>,
    path: &[Name],
) -> Option<VirtualEntry> {
    if raw.contains_key(path) {
        return Some(VirtualEntry::File);
    }

    if path.is_empty() {
        return (!raw.is_empty()).then_some(VirtualEntry::Dir);
    }

    let is_prefix = raw
        .keys()
        .any(|key| key.len() > path.len() && key.get(..path.len()) == Some(path));
    is_prefix.then_some(VirtualEntry::Dir)
}

/// Merge immediate children of `dir` from `raw` into `entries`, keeping raw
/// files on top while avoiding overriding an existing structured non-directory
/// with a synthetic raw directory.
pub(crate) fn raw_children(
    raw: &BTreeMap<Vec<Name>, Vec<u8>>,
    dir: &[Name],
    entries: &mut BTreeMap<Name, Kind>,
) {
    let depth = dir.len();

    for key in raw.keys() {
        if key.len() <= depth || key.get(..depth) != Some(dir) {
            continue;
        }

        let Some(name) = key.get(depth) else {
            continue;
        };

        if key.len() == depth.saturating_add(1) {
            entries.insert(name.clone(), Kind::File);
        } else {
            entries.entry(name.clone()).or_insert(Kind::Dir);
        }
    }
}
