//! Options for creating directories, which [`dir_builder!`] makes into
//! `DirBuilder` in the module of each platform.

/// Define `DirBuilder` for the platform module `$platform`, with what else
/// that platform has as fields, each with what it is unless it is set.
macro_rules! dir_builder {
    ($platform:ident { $($field:ident: $ty:ty = $default:expr),* $(,)? }, $prelude:literal, $dir:literal, $nested:literal) => {
        #[doc = concat!("Options for creating directories through [`Filesystem::create_dir_with`](crate::", stringify!($platform), "::Filesystem::create_dir_with),")]
        /// like [`std::fs::DirBuilder`]. They can be used on every host
        /// platform.
        ///
        /// # Examples
        ///
        #[doc = "```"]
        #[doc = concat!("use terrarium::", stringify!($platform), ";")]
        #[doc = $prelude]
        #[doc = concat!("let fs = ", stringify!($platform), "::Memory::new();")]
        #[doc = concat!("let mut builder = ", stringify!($platform), "::DirBuilder::new();")]
        #[doc = concat!("assert!(fs.create_dir_with(", $nested, ", &builder).is_err());")]
        #[doc = concat!("fs.create_dir_with(", $nested, ", builder.recursive(true))?;")]
        #[doc = concat!("assert_eq!(fs.metadata(", $nested, ")?.kind(), terrarium::Kind::Dir);")]
        #[doc = "# Ok::<(), std::io::Error>(())"]
        #[doc = "```"]
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct DirBuilder {
            recursive: bool,
            $($field: $ty,)*
        }

        impl Default for DirBuilder {
            #[inline]
            fn default() -> Self {
                Self::new()
            }
        }

        impl DirBuilder {
            /// Options which create one directory, whose parent has to be
            /// there, see [`std::fs::DirBuilder::new`].
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let fs = ", stringify!($platform), "::Memory::new();")]
            #[doc = concat!("let builder = ", stringify!($platform), "::DirBuilder::new();")]
            #[doc = concat!("fs.create_dir_with(", $dir, ", &builder)?;")]
            #[doc = concat!("let error = fs.create_dir_with(", $dir, ", &builder).unwrap_err();")]
            #[doc = "assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);"]
            #[doc = "# Ok::<(), std::io::Error>(())"]
            #[doc = "```"]
            #[must_use]
            pub const fn new() -> Self {
                Self {
                    recursive: false,
                    $($field: $default,)*
                }
            }

            /// Whether the directories that lead to it are created too if they
            /// are not there, in which case it is no error if it is there
            /// already, like [`std::fs::DirBuilder::recursive`].
            ///
            /// # Examples
            ///
            #[doc = "```"]
            #[doc = concat!("use terrarium::", stringify!($platform), ";")]
            #[doc = $prelude]
            #[doc = concat!("let fs = ", stringify!($platform), "::Memory::new();")]
            #[doc = concat!("let mut builder = ", stringify!($platform), "::DirBuilder::new();")]
            #[doc = "builder.recursive(true);"]
            #[doc = concat!("fs.create_dir_with(", $nested, ", &builder)?;")]
            #[doc = concat!("fs.create_dir_with(", $nested, ", &builder)?;")]
            #[doc = concat!("assert_eq!(fs.metadata(", $nested, ")?.kind(), terrarium::Kind::Dir);")]
            #[doc = "# Ok::<(), std::io::Error>(())"]
            #[doc = "```"]
            pub const fn recursive(&mut self, recursive: bool) -> &mut Self {
                self.recursive = recursive;
                self
            }

            #[doc(hidden)]
            #[must_use]
            pub const fn is_recursive(&self) -> bool {
                self.recursive
            }
        }
    };
}

pub(crate) use dir_builder;
