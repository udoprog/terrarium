//! Reading directories of a filesystem that behaves like one on Unix.

use std::io;

use alloc::vec::Vec;

use crate::read_dir::Lookup;
use crate::unix;

/// Looks up what is in a directory through a filesystem that behaves like
/// one on Unix, which is a cheap clone of the one that read it.
#[cfg_attr(
    not(any(unix, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) struct By<F>(pub(crate) F);

impl<F> Lookup<u8, unix::Metadata> for By<F>
where
    F: unix::filesystem::Dispatch,
{
    #[inline]
    fn symlink_metadata(&self, path: &[u8]) -> io::Result<unix::Metadata> {
        self.0.symlink_metadata(path)
    }
}

/// The path of a name in a directory on Unix.
pub(crate) fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(dir.len() + name.len() + 1);
    path.extend_from_slice(dir);

    if dir.last().is_some_and(|&unit| unit != b'/') {
        path.push(b'/');
    }

    path.extend_from_slice(name);
    path
}

crate::read_dir::read_dir!(
    unix,
    u8,
    UnixPathBuf,
    join,
    "use terrarium::unix;\n\nlet fs = unix::MemoryFs::new();\nfs.put(b\"/dir/file\", b\"hello\")?;\nlet entry = fs.read_dir(b\"/dir\")?.next().unwrap()?;\nassert_eq!(entry.path(), unix::UnixPath::new(b\"/dir/file\"));\nassert_eq!(entry.file_name(), b\"file\");\nassert!(entry.file_type()?.is_file());\nassert_eq!(entry.metadata()?.len(), 5);"
);
