//! Options for opening files, which [`options!`] makes into `OpenOptions` in
//! the module of each platform.

/// Define `OpenOptions` for the platform module `$platform`, with what else
/// that platform has as fields, each with what it is unless it is set.
macro_rules! options {
    ($platform:ident { $($field:ident: $ty:ty = $default:expr),* $(,)? }) => {
        #[doc = concat!("Options for opening files through [`Filesystem`](crate::", stringify!($platform), "::Filesystem).")]
        ///
        /// These options work on every host platform. They follow the access,
        /// creation, append, and truncation rules of [`std::fs::OpenOptions`].
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct OpenOptions {
            pub(crate) flags: u8,
            $(pub(crate) $field: $ty,)*
        }

        impl Default for OpenOptions {
            #[inline]
            fn default() -> Self {
                Self::new()
            }
        }

        #[cfg_attr(
            not(any($platform, feature = "memory", feature = "staged")),
            allow(dead_code, reason = "only the corresponding platform backends inspect options")
        )]
        impl OpenOptions {
            /// Options which ask for nothing, see [`std::fs::OpenOptions::new`].
            #[must_use]
            pub const fn new() -> Self {
                Self {
                    flags: 0,
                    $($field: $default,)*
                }
            }

            /// Whether the file can be read from.
            pub const fn read(&mut self, read: bool) -> &mut Self {
                self.flags = (self.flags & !1) | (read as u8);
                self
            }

            /// Whether the file can be written to.
            pub const fn write(&mut self, write: bool) -> &mut Self {
                self.flags = (self.flags & !(1 << 1)) | ((write as u8) << 1);
                self
            }

            /// Whether everything that is written goes at the end of the file, wherever
            /// it is read from. This implies writing.
            pub const fn append(&mut self, append: bool) -> &mut Self {
                self.flags = (self.flags & !(1 << 2)) | ((append as u8) << 2);
                self
            }

            /// Whether the file is emptied if it is there.
            pub const fn truncate(&mut self, truncate: bool) -> &mut Self {
                self.flags = (self.flags & !(1 << 3)) | ((truncate as u8) << 3);
                self
            }

            /// Whether the file is created if it is not there.
            pub const fn create(&mut self, create: bool) -> &mut Self {
                self.flags = (self.flags & !(1 << 4)) | ((create as u8) << 4);
                self
            }

            /// Whether the file is created, failing if something is there. This
            /// overrides `create` and `truncate`.
            pub const fn create_new(&mut self, create_new: bool) -> &mut Self {
                self.flags = (self.flags & !(1 << 5)) | ((create_new as u8) << 5);
                self
            }

            pub(crate) const fn reads(&self) -> bool {
                self.flags & 1 != 0
            }

            pub(crate) const fn appends(&self) -> bool {
                self.flags & (1 << 2) != 0
            }

            pub(crate) const fn truncates(&self) -> bool {
                self.flags & (1 << 3) != 0
            }

            pub(crate) const fn creates(&self) -> bool {
                self.flags & (1 << 4) != 0
            }

            pub(crate) const fn creates_new(&self) -> bool {
                self.flags & (1 << 5) != 0
            }

            /// Whether the file is opened to be written to, in any way.
            pub(crate) const fn writes(&self) -> bool {
                (self.flags & ((1 << 1) | (1 << 2))) != 0
            }

            /// Whether this asks for something that can be done, like std does.
            pub(crate) fn check(&self) -> ::std::io::Result<()> {
                let valid = if self.writes() {
                    !self.appends() || !self.truncates() || self.creates_new()
                } else {
                    self.reads() && !self.truncates() && !self.creates() && !self.creates_new()
                };

                if valid {
                    Ok(())
                } else {
                    Err(::std::io::ErrorKind::InvalidInput.into())
                }
            }
        }
    };
}

pub(crate) use options;
