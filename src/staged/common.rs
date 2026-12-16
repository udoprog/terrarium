//! What the filesystems that stage changes have in common, which is nothing
//! about paths: files that are made in memory, what is done to the base, and
//! what is compared.

use std::io::{self, Cursor, ErrorKind, Read, Write};

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::memory::file::{MemoryData, SharedFile};
use crate::shared::{Platform, error, guard};
use crate::{File, FileId, Kind, Metadata};

pub use crate::memory::file::Elsewhere;

pub(crate) type Id = FileId;

/// What is done to the base when applying, at paths written as `P`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OperationKind<P> {
    CreateDir {
        path: P,
        /// What it is given, rather than what the filesystem gives it.
        #[cfg(unix)]
        mode: Option<u32>,
    },
    Create {
        path: P,
        #[cfg(unix)]
        mode: u32,
    },
    #[cfg(unix)]
    SetMode {
        path: P,
        mode: u32,
    },
    Symlink {
        target: P,
        path: P,
    },
    HardLink {
        original: P,
        path: P,
    },
    Copy {
        from: P,
        to: P,
    },
    Rename {
        from: P,
        to: P,
    },
    RemoveFile {
        path: P,
    },
    RemoveDir {
        path: P,
    },
}

impl<P> OperationKind<P> {
    /// Where it is done.
    pub(crate) fn path(&self) -> &P {
        match self {
            Self::CreateDir { path, .. }
            | Self::Create { path, .. }
            | Self::Symlink { path, .. }
            | Self::HardLink { path, .. }
            | Self::Copy { to: path, .. }
            | Self::Rename { to: path, .. }
            | Self::RemoveFile { path }
            | Self::RemoveDir { path } => path,
            #[cfg(unix)]
            Self::SetMode { path, .. } => path,
        }
    }

    /// The same, with paths written in another way.
    pub(crate) fn map<Q>(self, mut f: impl FnMut(P) -> Q) -> OperationKind<Q> {
        match self {
            #[cfg(unix)]
            Self::CreateDir { path, mode } => OperationKind::CreateDir {
                path: f(path),
                mode,
            },
            #[cfg(not(unix))]
            Self::CreateDir { path } => OperationKind::CreateDir { path: f(path) },
            #[cfg(unix)]
            Self::Create { path, mode } => OperationKind::Create {
                path: f(path),
                mode,
            },
            #[cfg(not(unix))]
            Self::Create { path } => OperationKind::Create { path: f(path) },
            #[cfg(unix)]
            Self::SetMode { path, mode } => OperationKind::SetMode {
                path: f(path),
                mode,
            },
            Self::Symlink { target, path } => OperationKind::Symlink {
                target: f(target),
                path: f(path),
            },
            Self::HardLink { original, path } => OperationKind::HardLink {
                original: f(original),
                path: f(path),
            },
            Self::Copy { from, to } => OperationKind::Copy {
                from: f(from),
                to: f(to),
            },
            Self::Rename { from, to } => OperationKind::Rename {
                from: f(from),
                to: f(to),
            },
            Self::RemoveFile { path } => OperationKind::RemoveFile { path: f(path) },
            Self::RemoveDir { path } => OperationKind::RemoveDir { path: f(path) },
        }
    }
}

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
    pub(crate) metadata: Metadata,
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
pub(crate) fn is_same_thing(a: &Metadata, b: &Metadata) -> bool {
    (a.kind, a.id) == (b.kind, b.id)
}

/// Whether something that was found still is as it was, where `renamed` is
/// whether it has been given another name since, which changes it.
pub(crate) fn is_unchanged(was: &Metadata, found: Option<&Metadata>, renamed: bool) -> bool {
    let Some(found) = found else {
        return false;
    };

    if !is_same_thing(was, found) {
        return false;
    }

    // What is in a directory is not a part of it.
    if was.kind != Kind::File {
        return true;
    }

    #[cfg(unix)]
    if was.mode != found.mode {
        return false;
    }

    (was.size, was.modified) == (found.size, found.modified)
        && (renamed || was.changed == found.changed)
}

/// Open what something is, where `base` opens what is in the base.
pub(crate) fn open<P>(
    contents: &Contents<P>,
    platform: Platform,
    base: impl FnOnce(&P) -> io::Result<File>,
) -> io::Result<File> {
    struct Bytes(Arc<Vec<u8>>);

    impl AsRef<[u8]> for Bytes {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }

    match (&contents.source, contents.metadata.kind) {
        (_, Kind::Dir) => error(ErrorKind::IsADirectory),
        (_, Kind::Symlink) => error(ErrorKind::InvalidInput),
        (Source::Memory(data), _) => Ok(File::from_reader(
            Cursor::new(Bytes(data.clone())),
            platform,
        )),
        (Source::Elsewhere(read), _) => Ok(File::from_reader(Cursor::new(read()?), platform)),
        (Source::Base(path), _) => base(path),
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
