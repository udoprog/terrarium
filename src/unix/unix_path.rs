use core::fmt;

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf;

use alloc::string::String;

crate::platform_path::platform_path! {
    /// A path that behaves like on Unix, which is made of bytes.
    ///
    /// This is what the filesystems that behave like on Unix take paths as,
    /// which anything made of bytes can be borrowed as.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, UnixPath};
    ///
    /// let fs = unix::MemoryFs::new();
    /// fs.create_dir_all(UnixPath::new("/dir"))?;
    /// fs.create_dir_all(b"/other")?;
    /// assert_eq!(fs.canonicalize("/dir")?, UnixPath::new(b"/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    UnixPath,
    /// An owned [`UnixPath`], which is what filesystems that behave like on
    /// Unix give paths as.
    ///
    /// On Unix it is a [`PathBuf`](std::path::PathBuf), and back.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::MemoryFs::new();
    /// assert_eq!(fs.current_dir().into_vec(), b"/");
    /// ```
    UnixPathBuf,
    u8, as_bytes, debug,
    [str, String]
}

/// Like a string, with what is not UTF-8 escaped.
fn debug(bytes: &[u8], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("\"")?;

    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            fmt::Display::fmt(&c.escape_debug(), f)?;
        }

        for byte in chunk.invalid() {
            write!(f, "\\x{byte:02x}")?;
        }
    }

    f.write_str("\"")
}

#[cfg(unix)]
impl From<UnixPathBuf> for PathBuf {
    #[inline]
    fn from(path: UnixPathBuf) -> Self {
        PathBuf::from(std::ffi::OsString::from_vec(path.into_vec()))
    }
}

#[cfg(unix)]
impl From<PathBuf> for UnixPathBuf {
    #[inline]
    fn from(path: PathBuf) -> Self {
        UnixPathBuf::from(path.into_os_string().into_vec())
    }
}
