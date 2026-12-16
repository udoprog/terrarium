//! How paths are read on each platform, over what they are made of there:
//! bytes on Unix, and 16-bit units that do not have to be valid UTF-16 on
//! Windows. Nothing here uses [`std::path::Path`], so both are built and tested
//! on every platform.

pub(crate) mod unix;
pub(crate) mod windows;

pub(crate) mod native;
