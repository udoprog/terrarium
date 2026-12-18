use core::fmt;

#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::path::PathBuf as StdPathBuf;

crate::platform_path::platform_path! {
    /// A path that behaves like on Windows, which is made of the units of
    /// UTF-16, which need not pair up.
    ///
    /// This is what the filesystems that behave like on Windows take paths
    /// as, which anything made of such units can be borrowed as.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    ///
    /// let fs = windows::Memory::new();
    /// fs.create_dir_all(windows::Path::new(&w(r"C:\dir")))?;
    /// fs.create_dir_all(w(r"C:\other"))?;
    /// assert_eq!(fs.canonicalize(w(r"C:\DIR"))?, windows::Path::new(&w(r"\\?\C:\dir")));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    Path,
    /// An owned [`Path`], which is what filesystems that behave like on
    /// Windows give paths as.
    ///
    /// On Windows it is a [`PathBuf`](std::path::PathBuf), and back.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::windows;
    ///
    /// let fs = windows::Memory::new();
    /// assert_eq!(String::from_utf16(&fs.current_dir().into_vec()).unwrap(), r"C:\");
    /// ```
    PathBuf,
    u16, as_wide, debug,
    [],
    windows, "\n# fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }", r#"w(r"C:\dir")"#,
}

/// Like a string, with units that do not pair up escaped.
fn debug(units: &[u16], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("\"")?;

    for c in char::decode_utf16(units.iter().copied()) {
        match c {
            Ok(c) => fmt::Display::fmt(&c.escape_debug(), f)?,
            Err(error) => write!(f, "\\u{{{:x}}}", error.unpaired_surrogate())?,
        }
    }

    f.write_str("\"")
}

#[cfg(windows)]
impl From<PathBuf> for StdPathBuf {
    #[inline]
    fn from(path: PathBuf) -> Self {
        StdPathBuf::from(std::ffi::OsString::from_wide(&path.into_vec()))
    }
}

#[cfg(windows)]
impl From<StdPathBuf> for PathBuf {
    #[inline]
    fn from(path: StdPathBuf) -> Self {
        PathBuf::from(
            path.as_os_str()
                .encode_wide()
                .collect::<alloc::vec::Vec<_>>(),
        )
    }
}
