//! The paths of each platform, which are what it says a path is made of,
//! without the operations of [`Path`] that work on them, since what a path
//! means is up to the filesystem it is given to. They only say what is a path
//! where something takes or gives one.
//!
//! [`Path`]: std::path::Path

/// Make a borrowed path, and an owned one, of `$unit`.
macro_rules! platform_path {
    (
        $(#[$path_doc:meta])* $path:ident,
        $(#[$buf_doc:meta])* $buf:ident,
        $unit:ty, $as_units:ident, $debug:path,
        [$($array:ty),* $(,)?],
        $platform:ident, $prelude:literal, $units:literal $(,)?
    ) => {
        $(#[$path_doc])*
        #[repr(transparent)]
        #[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $path {
            inner: [$unit],
        }

        impl $path {
            /// Wrap what a path is made of, like [`Path::new`].
            ///
            /// [`Path::new`]: std::path::Path::new
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let units = ", $units, ";")]
            #[doc = concat!("let path = ", stringify!($platform), "::Path::new(&units);")]
            #[doc = concat!("assert_eq!(path.", stringify!($as_units), "(), units);")]
            #[doc = "```"]
            #[inline]
            pub fn new<S>(units: &S) -> &Self
            where
                S: ?Sized + AsRef<[$unit]>,
            {
                let units: &[$unit] = units.as_ref();
                // SAFETY: The path is a transparent wrapper of the slice, so
                // a reference to one is a reference to the other.
                unsafe { &*(core::ptr::from_ref(units) as *const Self) }
            }

            /// What the path is made of.
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let fs = ", stringify!($platform), "::Memory::new();")]
            #[doc = concat!("fs.create_dir_all(&", $units, ")?;")]
            #[doc = concat!("fs.set_current_dir(&", $units, ")?;")]
            #[doc = concat!("assert_eq!(fs.current_dir().", stringify!($as_units), "(), ", $units, ");")]
            #[doc = "# Ok::<(), std::io::Error>(())"]
            #[doc = "```"]
            #[inline]
            #[must_use]
            pub const fn $as_units(&self) -> &[$unit] {
                &self.inner
            }

            /// An owned copy of the path.
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let units = ", $units, ";")]
            #[doc = concat!("let owned: ", stringify!($platform), "::PathBuf = ", stringify!($platform), "::Path::new(&units).to_path_buf();")]
            #[doc = "assert_eq!(owned.into_vec(), units);"]
            #[doc = "```"]
            #[inline]
            #[must_use]
            pub fn to_path_buf(&self) -> $buf {
                $buf::from(self.inner.to_vec())
            }
        }

        impl core::fmt::Debug for $path {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                $debug(&self.inner, f)
            }
        }

        impl alloc::borrow::ToOwned for $path {
            type Owned = $buf;

            #[inline]
            fn to_owned(&self) -> $buf {
                self.to_path_buf()
            }
        }

        impl AsRef<$path> for $path {
            #[inline]
            fn as_ref(&self) -> &$path {
                self
            }
        }

        impl AsRef<[$unit]> for $path {
            #[inline]
            fn as_ref(&self) -> &[$unit] {
                &self.inner
            }
        }

        impl AsRef<$path> for [$unit] {
            #[inline]
            fn as_ref(&self) -> &$path {
                $path::new(self)
            }
        }

        impl<const N: usize> AsRef<$path> for [$unit; N] {
            #[inline]
            fn as_ref(&self) -> &$path {
                $path::new(self)
            }
        }

        impl AsRef<$path> for alloc::vec::Vec<$unit> {
            #[inline]
            fn as_ref(&self) -> &$path {
                $path::new(self)
            }
        }

        $(
            impl AsRef<$path> for $array {
                #[inline]
                fn as_ref(&self) -> &$path {
                    $path::new(self)
                }
            }
        )*

        $(#[$buf_doc])*
        #[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $buf {
            inner: alloc::vec::Vec<$unit>,
        }

        impl $buf {
            /// The path, borrowed.
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let units = ", $units, ";")]
            #[doc = concat!("let owned = ", stringify!($platform), "::PathBuf::from(units.clone());")]
            #[doc = concat!("assert_eq!(owned.as_path(), ", stringify!($platform), "::Path::new(&units));")]
            #[doc = "```"]
            #[inline]
            #[must_use]
            pub fn as_path(&self) -> &$path {
                $path::new(&self.inner)
            }

            /// What the path is made of, like [`PathBuf::into_os_string`].
            ///
            /// [`PathBuf::into_os_string`]: std::path::PathBuf::into_os_string
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let fs = ", stringify!($platform), "::Memory::new();")]
            #[doc = concat!("fs.create_dir_all(&", $units, ")?;")]
            #[doc = concat!("fs.set_current_dir(&", $units, ")?;")]
            #[doc = concat!("assert_eq!(fs.current_dir().into_vec(), ", $units, ");")]
            #[doc = "# Ok::<(), std::io::Error>(())"]
            #[doc = "```"]
            #[inline]
            #[must_use]
            pub fn into_vec(self) -> alloc::vec::Vec<$unit> {
                self.inner
            }
        }

        impl core::fmt::Debug for $buf {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                $debug(&self.inner, f)
            }
        }

        impl core::ops::Deref for $buf {
            type Target = $path;

            #[inline]
            fn deref(&self) -> &$path {
                self.as_path()
            }
        }

        impl core::borrow::Borrow<$path> for $buf {
            #[inline]
            fn borrow(&self) -> &$path {
                self.as_path()
            }
        }

        impl AsRef<$path> for $buf {
            #[inline]
            fn as_ref(&self) -> &$path {
                self.as_path()
            }
        }

        impl AsRef<[$unit]> for $buf {
            #[inline]
            fn as_ref(&self) -> &[$unit] {
                &self.inner
            }
        }

        impl From<alloc::vec::Vec<$unit>> for $buf {
            #[inline]
            fn from(inner: alloc::vec::Vec<$unit>) -> Self {
                Self { inner }
            }
        }

        impl From<&$path> for $buf {
            #[inline]
            fn from(path: &$path) -> Self {
                path.to_path_buf()
            }
        }

        impl From<&$path> for alloc::sync::Arc<$path> {
            /// Copy the path into a shared one, like
            /// [`Arc<Path>`](std::path::Path) can be.
            #[inline]
            fn from(path: &$path) -> Self {
                let units: alloc::sync::Arc<[$unit]> = alloc::sync::Arc::from(&path.inner);
                // SAFETY: The path is a transparent wrapper of the slice, so
                // a shared slice is a shared path, with the same layout and
                // the same reference counts in front of it.
                unsafe { alloc::sync::Arc::from_raw(alloc::sync::Arc::into_raw(units) as *const $path) }
            }
        }

        impl From<$buf> for alloc::sync::Arc<$path> {
            #[inline]
            fn from(path: $buf) -> Self {
                alloc::sync::Arc::from(path.as_path())
            }
        }

        impl From<$buf> for alloc::vec::Vec<$unit> {
            #[inline]
            fn from(path: $buf) -> Self {
                path.inner
            }
        }

        impl PartialEq<$path> for $buf {
            #[inline]
            fn eq(&self, other: &$path) -> bool {
                self.as_path() == other
            }
        }

        impl PartialEq<&$path> for $buf {
            #[inline]
            fn eq(&self, other: &&$path) -> bool {
                self.as_path() == *other
            }
        }

        impl PartialEq<$buf> for $path {
            #[inline]
            fn eq(&self, other: &$buf) -> bool {
                self == other.as_path()
            }
        }

        impl PartialEq<$buf> for &$path {
            #[inline]
            fn eq(&self, other: &$buf) -> bool {
                *self == other.as_path()
            }
        }
    };
}

pub(crate) use platform_path;
