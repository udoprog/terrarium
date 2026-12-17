//! Options for creating directories, which [`dir_builder!`] makes into
//! `DirBuilder` in the module of each platform.

/// Define `DirBuilder` for the platform module `$platform`, with what else
/// that platform has as fields, each with what it is unless it is set.
macro_rules! dir_builder {
    ($platform:ident { $($field:ident: $ty:ty = $default:expr),* $(,)? }) => {
        #[doc = concat!("Options for creating directories through [`Filesystem::create_dir_with`](crate::", stringify!($platform), "::Filesystem::create_dir_with),")]
        /// like [`std::fs::DirBuilder`]. They can be used on every host
        /// platform.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct DirBuilder {
            pub(crate) recursive: bool,
            $(pub(crate) $field: $ty,)*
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
            pub const fn recursive(&mut self, recursive: bool) -> &mut Self {
                self.recursive = recursive;
                self
            }
        }
    };
}

pub(crate) use dir_builder;
