//! What is known about something in a filesystem, the way that the filesystems
//! here go by, which is [`Stat`].

use std::io;

use terrarium_core::backend;

#[cfg(any(unix, windows))]
use crate::Metadata;
#[cfg(any(unix, windows))]
use crate::native::NativeMetadata;
use crate::time::Time;
use crate::{FileId, Kind, unix, windows};

/// Whether something was there when it was looked up, which is an error if that
/// failed for any other reason than there being nothing.
pub(crate) fn found<T>(looked_up: io::Result<T>) -> io::Result<bool> {
    match looked_up {
        Ok(..) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What the memory and staged filesystems of either platform go by, which
/// is never seen outside of them. Only those that behave like on Unix give it
/// permission bits, an owner, and how many blocks it has. On Windows only files
/// have how many names they have, and whether they can only be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) kind: Kind,
    /// Whether it is to a directory if it is a link, which only Windows has.
    pub(crate) directory: bool,
    pub(crate) len: u64,
    pub(crate) mode: Option<u32>,
    pub(crate) owner: Option<Owner>,
    pub(crate) nlink: Option<u64>,
    pub(crate) blocks: Option<u64>,
    /// Whether it has the attribute for what can only be read, which only
    /// Windows has.
    pub(crate) only_read: bool,
    /// The attributes that it is known to have, which only Windows has. They do
    /// not need to have those that anything else here says.
    pub(crate) attributes: Option<u32>,
    pub(crate) changed: Time,
    pub(crate) modified: Time,
    pub(crate) created: Option<Time>,
    pub(crate) id: FileId,
}

/// The user and group that something belongs to on Unix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Owner {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

/// How many blocks something in memory takes, which are 512 bytes each.
#[cfg(any(feature = "memory", feature = "staged"))]
pub(crate) const fn blocks(len: u64) -> u64 {
    len.div_ceil(512)
}

#[cfg(any(feature = "memory", feature = "staged"))]
impl Owner {
    /// Who has what this process makes, which is the superuser where there are
    /// no users, or where Miri can't ask for them.
    pub(crate) fn process() -> Self {
        #[cfg(all(unix, not(miri)))]
        // SAFETY: Neither takes anything, and they can't fail.
        return unsafe {
            Self {
                uid: libc::geteuid(),
                gid: libc::getegid(),
            }
        };

        #[cfg(any(not(unix), miri))]
        return Self::default();
    }
}

#[cfg_attr(
    not(feature = "staged"),
    allow(dead_code, reason = "staging is what looks at it this way")
)]
impl Stat {
    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) const fn len(&self) -> u64 {
        self.len
    }

    pub(crate) const fn changed(&self) -> Time {
        self.changed
    }

    pub(crate) const fn modified(&self) -> Time {
        self.modified
    }

    pub(crate) const fn created(&self) -> Option<Time> {
        self.created
    }

    pub(crate) const fn id(&self) -> FileId {
        self.id
    }
}

impl From<backend::Stat> for Stat {
    fn from(stat: backend::Stat) -> Self {
        Self {
            kind: stat.kind(),
            directory: stat.directory(),
            len: stat.len(),
            mode: stat.mode(),
            owner: stat.owner().map(|(uid, gid)| Owner { uid, gid }),
            nlink: stat.nlink(),
            blocks: stat.blocks(),
            only_read: stat.only_read(),
            attributes: stat.attributes(),
            changed: stat.changed(),
            modified: stat.modified(),
            created: stat.created(),
            id: stat.id(),
        }
    }
}

impl From<Stat> for backend::Stat {
    fn from(stat: Stat) -> Self {
        Self::new(stat.kind, stat.id)
            .with_directory(stat.directory)
            .with_len(stat.len)
            .with_mode(stat.mode)
            .with_owner(stat.owner.map(|Owner { uid, gid }| (uid, gid)))
            .with_nlink(stat.nlink)
            .with_blocks(stat.blocks)
            .with_only_read(stat.only_read)
            .with_attributes(stat.attributes)
            .with_changed(stat.changed)
            .with_modified(stat.modified)
            .with_created(stat.created)
    }
}

impl From<unix::Metadata> for Stat {
    fn from(metadata: unix::Metadata) -> Self {
        Self::from(metadata.stat())
    }
}

impl From<Stat> for unix::Metadata {
    fn from(stat: Stat) -> Self {
        Self::from_stat(stat.into())
    }
}

impl From<windows::Metadata> for Stat {
    fn from(metadata: windows::Metadata) -> Self {
        Self::from(metadata.stat())
    }
}

impl From<Stat> for windows::Metadata {
    fn from(stat: Stat) -> Self {
        Self::from_stat(stat.into())
    }
}

#[cfg(any(unix, windows))]
impl From<Stat> for Metadata {
    fn from(stat: Stat) -> Self {
        Self::from_native(NativeMetadata::from(stat))
    }
}
