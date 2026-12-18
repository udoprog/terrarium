//! Reading directories of a filesystem that behaves like one on Windows.

use std::io;

use crate::read_dir::Lookup;
use crate::windows;

/// Looks up what is in a directory through a filesystem that behaves like
/// one on Windows, which is a cheap clone of the one that read it.
#[cfg_attr(
    not(any(windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) struct By<F>(pub(crate) F);

impl<F> Lookup<windows::Path, windows::Metadata> for By<F>
where
    F: windows::filesystem::Dispatch,
{
    #[inline]
    fn symlink_metadata(&self, path: &windows::Path) -> io::Result<windows::Metadata> {
        self.0.symlink_metadata(path)
    }
}

crate::read_dir::read_dir!(
    windows,
    u16,
    "\n# fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }",
    r#"&w(r"C:\dir")"#,
    r#"&w(r"C:\dir\file")"#,
    r#"w("file")"#
);
