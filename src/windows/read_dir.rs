//! Reading directories of a filesystem that behaves like one on Windows.

use std::io;

use alloc::vec::Vec;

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

impl<F> Lookup<u16, windows::Metadata> for By<F>
where
    F: windows::filesystem::Dispatch,
{
    #[inline]
    fn symlink_metadata(&self, path: &[u16]) -> io::Result<windows::Metadata> {
        self.0.symlink_metadata(path)
    }
}

/// The path of a name in a directory on Windows, which is written like
/// [`Path::join`] writes it, so `C:` and a name is `C:name`.
///
/// [`Path::join`]: std::path::Path::join
#[cfg_attr(
    not(any(windows, feature = "memory", feature = "staged")),
    allow(
        dead_code,
        reason = "only the corresponding platform backends read directories"
    )
)]
pub(crate) fn join(dir: &[u16], name: &[u16]) -> Vec<u16> {
    let separator = |unit: u16| unit == u16::from(b'\\') || unit == u16::from(b'/');
    let drive = matches!(dir, [letter, colon] if u8::try_from(*letter).is_ok_and(|letter| letter.is_ascii_alphabetic()) && *colon == u16::from(b':'));

    let mut path = Vec::with_capacity(dir.len() + name.len() + 1);
    path.extend_from_slice(dir);

    if !drive && dir.last().is_some_and(|&unit| !separator(unit)) {
        path.push(u16::from(b'\\'));
    }

    path.extend_from_slice(name);
    path
}

crate::read_dir::read_dir!(
    windows,
    u16,
    WindowsPathBuf,
    join,
    "use terrarium::windows;\n\nlet units = |path: &str| path.encode_utf16().collect::<Vec<_>>();\nlet fs = windows::MemoryFs::new();\nfs.put(&units(\"C:\\\\dir\\\\file\"), b\"hello\")?;\nlet entry = fs.read_dir(&units(\"C:\\\\dir\"))?.next().unwrap()?;\nassert_eq!(entry.path(), windows::WindowsPath::new(&units(\"C:\\\\dir\\\\file\")));\nassert_eq!(entry.file_name(), units(\"file\"));\nassert!(entry.file_type()?.is_file());\nassert_eq!(entry.metadata()?.len(), 5);"
);
