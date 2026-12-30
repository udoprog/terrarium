//! What [`ProcFs`](crate::unix::ProcFs) and [`SysFs`](crate::unix::SysFs) have
//! in common, which is that they have entries be nodes in the
//! [`unix::Memory`](crate::unix::Memory) that they are mounted in.

use core::fmt::Write as _;
use core::ops::Bound;
use std::io::{self, ErrorKind};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::memory::common::NodeId;
use crate::memory::file::Elsewhere;
use crate::shared::error;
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

    /// What is at a path from here.
    pub(crate) fn inside(self, path: &[Name]) -> Option<Self> {
        let mut at = self;

        for name in path {
            at = match at {
                Self::Dir(mut entries) => entries.remove(name)?,
                Self::Symlink(..) | Self::File(..) => return None,
            };
        }

        Some(at)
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

    /// Has to come after what `tree` has at `path` has changed. What is in a
    /// directory that is still there is only looked at for the names `inside`.
    /// Nothing in the mount has changed if it fails.
    pub(crate) fn changed(
        &self,
        tree: &dyn Tree,
        path: &[Name],
        inside: &[&[u8]],
    ) -> io::Result<()> {
        self.upper.set_entries(self.dir, tree, path, inside)
    }

    #[cfg(test)]
    pub(crate) fn set_failing(&self, after: Option<usize>) {
        self.upper.set_failing(after);
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.upper.count()
    }
}

/// Change what is configured, and what is in the mount along with it, see
/// [`MountPoint::changed`]. `swap` has something be a value and gives what it was,
/// which is also how it is changed back if the mount can't be.
pub(crate) fn update<S, T>(
    mount: Option<&MountPoint>,
    state: &mut S,
    path: &[Name],
    inside: &[&[u8]],
    value: T,
    swap: impl Fn(&mut S, T) -> T,
) -> io::Result<T>
where
    S: Tree,
{
    let had = swap(state, value);

    if let Some(mount) = mount
        && let Err(error) = mount.changed(state, path, inside)
    {
        swap(state, had);
        return Err(error);
    }

    Ok(had)
}

/// Have a map have a value for a key, or none, and give the one that it had.
pub(crate) fn swap<K, V>(map: &mut BTreeMap<K, V>, key: &K, value: Option<V>) -> Option<V>
where
    K: Clone + Ord,
{
    match value {
        Some(value) => map.insert(key.clone(), value),
        None => map.remove(key),
    }
}

/// What a mount is configured to have in it.
///
/// A raw file replaces a structured entry, along with everything in it. A
/// structured entry goes before a directory that is only there since raw files
/// are in it, so those are nowhere if the entry is not a directory.
pub(crate) trait Tree {
    fn raw(&self) -> &Raw;

    /// The structured entry at a path, along with everything in it.
    fn structured(&self, path: &[Name]) -> Option<Entry>;

    /// Whether the structured entry at a path is a directory, if there is one.
    fn structured_dir(&self, path: &[Name]) -> Option<bool> {
        let entry = self.structured(path)?;
        Some(matches!(entry, Entry::Dir(..)))
    }
}

/// Everything in a map that is at `path` or below it, by where it is from there.
/// What something is in comes before it.
pub(crate) fn below<'a, T>(
    map: &'a BTreeMap<Vec<Name>, T>,
    path: &'a [Name],
) -> impl Iterator<Item = (&'a [Name], &'a T)> {
    map.range::<[Name], _>((Bound::Included(path), Bound::Unbounded))
        .map_while(move |(at, value)| Some((at.strip_prefix(path)?, value)))
}

/// Whether there is to be a directory at a path, given that what it is in is one.
pub(super) fn is_dir(tree: &dyn Tree, path: &[Name]) -> bool {
    if tree.raw().contains_key(path) {
        return false;
    }

    let structured = tree.structured_dir(path);
    structured.unwrap_or_else(|| below(tree.raw(), path).next().is_some())
}

/// What is to be at a path, given that what it is in is a directory.
pub(super) fn entry(tree: &dyn Tree, path: &[Name]) -> Option<Entry> {
    let mut entry = tree.structured(path);

    for (path, data) in below(tree.raw(), path) {
        place(&mut entry, path, data);
    }

    entry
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

/// The names in a path from where something is mounted. Fails if there is a `.`,
/// `..` or NUL byte, or if a name or the path is longer than Linux has them.
pub(crate) fn relative(path: &Path) -> io::Result<Vec<Name>> {
    let bytes = path.as_bytes();

    if bytes.contains(&0) || bytes.len() > PATH_MAX {
        return error(ErrorKind::InvalidInput);
    }

    let names = bytes.split(|byte| *byte == b'/');

    names
        .filter(|name| !name.is_empty())
        .map(|name| match name {
            b"." | b".." => error(ErrorKind::InvalidInput),
            name if name.len() > NAME_MAX => error(ErrorKind::InvalidInput),
            name => Ok(Name::from(name)),
        })
        .collect()
}

/// Like [`relative`], for a file, which can't be where something is mounted.
pub(crate) fn raw_path(path: &Path) -> io::Result<Vec<Name>> {
    let names = relative(path)?;

    if names.is_empty() {
        return error(ErrorKind::InvalidInput);
    }

    Ok(names)
}
