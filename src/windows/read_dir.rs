//! What directories are read with, which [`erase`] makes a [`ReadDir`] of.

use core::iter::FusedIterator;
use core::marker::PhantomData;
use core::ptr::NonNull;
use std::io;

use alloc::boxed::Box;

use terrarium_core::backend::windows::{Entry, ReadDirVTable};

use crate::windows::{FileType, Filesystem, Path, ReadDir};
#[cfg(any(feature = "staged", test))]
use crate::{Kind, windows::DirEntry};

/// The vtable of a `T`, of which there is only the one.
struct VTableOf<T> {
    _value: PhantomData<T>,
}

impl<T> VTableOf<T>
where
    T: FusedIterator<Item = io::Result<(Box<[u16]>, FileType)>> + Send + 'static,
{
    // SAFETY: Each entry is only called with a pointer to the `T` that was
    // leaked in `erase`, which is alive until `drop` is called with it, and
    // which only one of them has at a time. It can be sent to any thread.
    const VTABLE: &'static ReadDirVTable = &unsafe {
        ReadDirVTable::new(
            |pointer| drop(Box::from_raw(pointer.cast::<T>().as_ptr())),
            |pointer| {
                let (name, file_type) = match pointer.cast::<T>().as_mut().next()? {
                    Ok(entry) => entry,
                    Err(error) => return Some(Err(error)),
                };

                Some(Ok(Entry::new(name).with_file_type(file_type)))
            },
        )
    };
}

/// Read the directory at `path` with `entries`. What is known about each of
/// them is looked up in `fs`.
pub(crate) fn erase<T>(path: &Path, entries: T, fs: Filesystem) -> ReadDir
where
    T: FusedIterator<Item = io::Result<(Box<[u16]>, FileType)>> + Send + 'static,
{
    let pointer = NonNull::from(Box::leak(Box::new(entries))).cast();
    // SAFETY: The vtable is the one for what was just leaked, which only what
    // is returned has the pointer to.
    unsafe { ReadDir::from_raw(pointer, VTableOf::<T>::VTABLE, path, fs) }
}

/// The name and kind of an entry.
#[cfg(any(feature = "staged", test))]
pub(crate) fn parts(entry: DirEntry) -> io::Result<(Box<[u16]>, Kind)> {
    let kind = entry.file_type()?.kind();
    Ok((entry.into_file_name(), kind))
}
