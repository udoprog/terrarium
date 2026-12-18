//! Reading directories of a filesystem that behaves like one on Unix.

use std::io;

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

impl<F> Lookup<unix::Path, unix::Metadata> for By<F>
where
    F: unix::filesystem::Dispatch,
{
    #[inline]
    fn symlink_metadata(&self, path: &unix::Path) -> io::Result<unix::Metadata> {
        self.0.symlink_metadata(path)
    }
}

crate::read_dir::read_dir!(unix, u8, "", r#"b"/dir""#, r#"b"/dir/file""#, r#"b"file""#);
