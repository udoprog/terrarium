use core::fmt;

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf as StdPathBuf;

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
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// fs.create_dir_all(unix::Path::new("/dir"))?;
    /// fs.create_dir_all(b"/other")?;
    /// assert_eq!(fs.canonicalize("/dir")?, unix::Path::new(b"/dir"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    Path,
    /// An owned [`Path`], which is what filesystems that behave like on
    /// Unix give paths as.
    ///
    /// On Unix it is a [`PathBuf`](std::path::PathBuf), and back.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// assert_eq!(fs.current_dir().into_vec(), b"/");
    /// ```
    PathBuf,
    u8, as_bytes, debug,
    [str, String],
    unix, "", r#"b"/dir".to_vec()"#,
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
impl From<PathBuf> for StdPathBuf {
    #[inline]
    fn from(path: PathBuf) -> Self {
        StdPathBuf::from(std::ffi::OsString::from_vec(path.into_vec()))
    }
}

#[cfg(unix)]
impl From<StdPathBuf> for PathBuf {
    #[inline]
    fn from(path: StdPathBuf) -> Self {
        PathBuf::from(path.into_os_string().into_vec())
    }
}
