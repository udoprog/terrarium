//! What the filesystems that stage changes have in common, which is nothing
//! about paths: files that are made in memory, what is done to the base, and
//! what is compared.

use std::io::{self, ErrorKind, Read, Write};

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::memory::file::{MemoryData, SharedFile};
use crate::metadata::Stat;
use crate::shared::{Platform, error, guard};
use crate::{File, FileId, Kind};

pub(crate) use crate::operation::OperationKind;

pub use crate::memory::file::Elsewhere;

pub(crate) type Id = FileId;

/// How something differs from what is in the base.
pub(crate) enum Diff<P> {
    Created,
    Changed,
    Removed,
    Moved(P),
}

/// What something is, or is going to be.
#[derive(Clone)]
pub(crate) enum Source<P> {
    Dir,
    Symlink(P),
    Memory(Arc<Vec<u8>>),
    /// What is at this path in the base.
    Base(P),
    Elsewhere(Elsewhere),
}

impl<P> Source<P> {
    #[cfg_attr(
        not(any(unix, windows)),
        expect(
            dead_code,
            reason = "only the paths of this platform are written as those of std"
        )
    )]
    pub(crate) fn map<Q>(self, f: impl FnOnce(P) -> Q) -> Source<Q> {
        match self {
            Self::Dir => Source::Dir,
            Self::Symlink(target) => Source::Symlink(f(target)),
            Self::Memory(data) => Source::Memory(data),
            Self::Base(path) => Source::Base(f(path)),
            Self::Elsewhere(read) => Source::Elsewhere(read),
        }
    }
}

/// One side of a change.
pub(crate) struct Contents<P> {
    pub(crate) metadata: Stat,
    pub(crate) source: Source<P>,
}

/// What applying would change at a path.
pub(crate) struct Change<P> {
    pub(crate) path: P,
    pub(crate) diff: Diff<P>,
    pub(crate) before: Option<Contents<P>>,
    pub(crate) after: Option<Contents<P>>,
}

/// Why something was not applied.
pub(crate) enum Reason<P> {
    Changed(P),
    Failed(io::Error),
}

/// What was not applied, and what was.
pub(crate) struct Failure<P> {
    pub(crate) operation: OperationKind<P>,
    pub(crate) applied: Vec<OperationKind<P>>,
    pub(crate) reason: Reason<P>,
}

/// Treat something that can't be there as not being there.
pub(crate) fn absent<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether two things that were found are the same thing, whatever has been
/// done to it.
pub(crate) fn is_same_thing(a: &Stat, b: &Stat) -> bool {
    (a.kind(), a.id()) == (b.kind(), b.id())
}

/// Whether something that was found still is as it was, where `renamed` is
/// whether it has been given another name since, which changes it.
pub(crate) fn is_unchanged(was: &Stat, found: Option<&Stat>, renamed: bool) -> bool {
    let Some(found) = found else {
        return false;
    };

    if !is_same_thing(was, found) {
        return false;
    }

    // What is in a directory is not a part of it.
    if was.kind() != Kind::File {
        return true;
    }

    if was.mode != found.mode {
        return false;
    }

    (was.len(), was.modified()) == (found.len(), found.modified())
        && (renamed || was.changed() == found.changed())
}

/// Open what something is, where `base` opens what is in the base.
pub(crate) fn open<P>(
    contents: &Contents<P>,
    platform: Platform,
    base: impl FnOnce(&P) -> io::Result<File>,
) -> io::Result<File> {
    // What was staged is what it is known as, whatever happens after.
    let stat = contents.metadata;
    let metadata = move || Ok(stat);

    match (&contents.source, contents.metadata.kind()) {
        (_, Kind::Dir) => error(ErrorKind::IsADirectory),
        (_, Kind::Symlink) => error(ErrorKind::InvalidInput),
        (Source::Memory(data), _) => Ok(crate::file::from_reader(data.clone(), platform, metadata)),
        (Source::Elsewhere(read), _) => Ok(crate::file::from_reader(read()?, platform, metadata)),
        (Source::Base(path), _) => Ok(crate::file::with_metadata(base(path)?, move |_| metadata())),
        _ => error(ErrorKind::InvalidInput),
    }
}

/// Whether two files have the same things in them.
pub(crate) fn has_same_data(mut a: File, mut b: File) -> io::Result<bool> {
    const CHUNK: u64 = 64 * 1024;

    let (mut x, mut y) = (Vec::new(), Vec::new());

    loop {
        x.clear();
        y.clear();
        Read::by_ref(&mut a).take(CHUNK).read_to_end(&mut x)?;
        Read::by_ref(&mut b).take(CHUNK).read_to_end(&mut y)?;

        if x != y {
            return Ok(false);
        }

        if x.is_empty() {
            return Ok(true);
        }
    }
}

/// Write something that has been made from what is staged in memory.
pub(crate) fn write_out<B: Clone>(file: &SharedFile<B>, out: &mut File) -> io::Result<()> {
    let data = guard(file).data.clone();

    match data {
        MemoryData::Memory(data) => out.write_all(&data)?,
        MemoryData::Elsewhere(read, _) => out.write_all(&read()?)?,
        MemoryData::Base(..) => return error(ErrorKind::InvalidInput),
    }

    out.flush()
}
