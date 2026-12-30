//! What [`ProcFs`](crate::unix::ProcFs) and [`SysFs`](crate::unix::SysFs) have
//! in common, which is that they have entries be nodes in the
//! [`unix::Memory`](crate::unix::Memory) that they are mounted in.

use core::fmt::Write as _;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::memory::common::NodeId;
use crate::memory::file::Elsewhere;
use crate::unix::Path;

use super::upper::{NAME_MAX, Upper};

pub(crate) type Name = Box<[u8]>;

/// Raw files by where they are below the mountpoint.
pub(crate) type Raw = BTreeMap<Vec<Name>, Arc<Vec<u8>>>;

/// The permission bits of a directory in a mount.
pub(super) const DIR: u32 = 0o555;
/// The permission bits of a file in a mount.
pub(super) const FILE: u32 = 0o444;

/// How long a path can be, without the NUL byte after it.
const PATH_MAX: usize = 4095;

/// What is mounted on a device.
#[derive(Clone, Copy)]
pub(super) enum Mount {
    Proc,
    Sys,
}

impl Mount {
    /// What type of filesystem Linux says that it is.
    pub(super) fn fs_type(self) -> u64 {
        match self {
            Self::Proc => 0x9fa0,
            Self::Sys => 0x6265_6572,
        }
    }
}

/// What something in a mount is to be.
pub(crate) enum Entry {
    Dir(BTreeMap<Name, Self>),
    Symlink(Arc<Path>),
    /// A file, whose content is made each time that it is opened.
    File(Elsewhere),
}

impl Entry {
    /// A file with what `read` makes.
    pub(crate) fn file(read: impl Fn() -> Vec<u8> + Send + Sync + 'static) -> Self {
        Self::File(Arc::new(move || Ok(read())))
    }

    pub(crate) fn symlink(target: &Path) -> Self {
        Self::Symlink(Arc::from(target))
    }

    /// A directory with nothing in it.
    pub(crate) fn empty() -> Self {
        Self::Dir(BTreeMap::new())
    }
}

/// Where something is mounted, by which what is there is changed.
#[derive(Clone)]
pub(crate) struct MountPoint {
    upper: Upper,
    dir: NodeId,
}

impl MountPoint {
    pub(super) fn new(upper: Upper, dir: NodeId) -> Self {
        Self { upper, dir }
    }

    /// Have what is called `name` be `entry` along with the raw files that are
    /// there or in it, or nothing if there is neither.
    ///
    /// A raw file replaces an entry, along with everything in it. An entry goes
    /// before a directory that is only there since raw files are in it, so
    /// those are nowhere if the entry is not a directory.
    pub(crate) fn set(&self, name: &[u8], mut entry: Option<Entry>, raw: &Raw) {
        let name = Name::from(name);

        // What something is in comes before what is in it.
        for (path, data) in raw.range(Vec::from([name.clone()])..) {
            match path.split_first() {
                Some((first, rest)) if *first == name => place(&mut entry, rest, data),
                _ => break,
            }
        }

        // It is only not there if the whole filesystem has been replaced, when
        // there is nobody to see what is in it.
        let _ = self.upper.set_entry(self.dir, name, entry);
    }
}

/// Put a raw file at `path` in `entry`, unless something on the way there is not
/// a directory.
fn place(entry: &mut Option<Entry>, path: &[Name], data: &Arc<Vec<u8>>) {
    let data = data.clone();
    let file = Entry::file(move || data.to_vec());

    let Some((last, leading)) = path.split_last() else {
        *entry = Some(file);
        return;
    };

    let mut at = entry.get_or_insert_with(Entry::empty);

    for name in leading {
        let Entry::Dir(entries) = at else {
            return;
        };

        at = entries.entry(name.clone()).or_insert_with(Entry::empty);
    }

    if let Entry::Dir(entries) = at {
        entries.insert(last.clone(), file);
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
/// embedded NUL bytes, and names and paths that are longer than Linux has them.
pub(crate) fn split_relative(path: &Path) -> Option<Vec<Name>> {
    let bytes = path.as_bytes();

    if bytes.contains(&0) || bytes.len() > PATH_MAX {
        return None;
    }

    let mut components = Vec::new();

    for part in bytes.split(|&byte| byte == b'/') {
        if part.is_empty() {
            continue;
        }

        if part == b"." || part == b".." || part.len() > NAME_MAX {
            return None;
        }

        components.push(Name::from(part));
    }

    Some(components)
}
