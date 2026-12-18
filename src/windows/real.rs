//! [`Real`], which is given paths as the 16-bit units that they are on
//! Windows, which are given to the functions of Windows that take them.
//!
//! A path is copied to the stack to end it the way Windows wants, unless it is
//! long. Then it is made whole and written so that Windows does not stop at
//! the length that paths once had, like [`std::fs`] does.

use std::fs::{File as StdFile, TryLockError};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use alloc::boxed::Box;
use alloc::vec::Vec;

use core::mem::{MaybeUninit, size_of};
use core::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DIRECTORY, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, COPY_FILE_FAIL_IF_EXISTS, CREATE_ALWAYS, CREATE_NEW, CopyFileExW,
    CreateDirectoryW, CreateFileW, CreateHardLinkW, CreateSymbolicLinkW, DELETE, DeleteFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_WRITE, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
    FIND_FIRST_EX_LARGE_FETCH, FileAttributeTagInfo, FileBasicInfo, FileDispositionInfoEx,
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    GetFullPathNameW, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
    OPEN_ALWAYS, OPEN_EXISTING, RemoveDirectoryW, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
    SYMBOLIC_LINK_FLAG_DIRECTORY, SetFileInformationByHandle, TRUNCATE_EXISTING, VOLUME_NAME_DOS,
    WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Environment::{GetCurrentDirectoryW, SetCurrentDirectoryW};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::windows;
use crate::windows::{Path, PathBuf};
use crate::{File, FileId, Kind, Lock};

/// The filesystem of the operating system on Windows, which is given paths as
/// 16-bit units, which do not have to be valid UTF-16. [`Real`] is this one
/// on Windows, with paths.
///
/// [`Real`]: crate::Real
///
/// # Examples
///
/// ```
/// use std::os::windows::ffi::OsStrExt;
/// use terrarium::Kind;
/// use terrarium::windows::{self, Filesystem};
///
/// let dir = tempfile::tempdir()?;
/// let mut path = dir.path().as_os_str().encode_wide().collect::<Vec<_>>();
/// path.extend(r"\dir".encode_utf16());
///
/// let fs = windows::Real;
/// fs.create_dir_all(&path)?;
/// assert_eq!(fs.metadata(&path)?.kind(), Kind::Dir);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct Real;

/// The difference between when Windows counts from, which is 1601, and the
/// Unix epoch, in the 100 nanoseconds that it counts in.
const EPOCH: i64 = 116_444_736_000_000_000;

/// How long a path can be before it has to be written so that Windows does
/// not stop at the length that paths once had, which is less for directories
/// than for files.
const LEGACY: usize = 248;

/// How many units a path can have and still be ended on the stack.
const STACK: usize = 512;

/// What a reparse point is when it is a symbolic link.
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
/// What a reparse point is when it is a junction, which is a link to a
/// directory, much like a symbolic link.
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// That a reparse point is another name for something, which is what is
/// followed rather than opened.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// That where a symbolic link leads is relative to where it is.
const SYMLINK_FLAG_RELATIVE: u32 = 1;
/// What reads what a reparse point is.
const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;

fn last_error<T>() -> io::Result<T> {
    Err(io::Error::last_os_error())
}

fn is_error(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == i32::try_from(code).ok()
}

fn is_separator(unit: u16) -> bool {
    unit == u16::from(b'\\') || unit == u16::from(b'/')
}

/// Whether a path is already written the way Windows takes it as it is.
fn is_verbatim(path: &[u16]) -> bool {
    let start = |prefix: &str| path.iter().copied().take(4).eq(prefix.encode_utf16());
    start(r"\\?\") || start(r"\??\") || start(r"\\.\")
}

/// Call `f` with a path ended the way Windows wants it, which is on the stack
/// unless it is long. A long one is written so that Windows does not stop at
/// the length paths once had.
fn with_path<T>(path: &Path, f: impl FnOnce(*const u16) -> io::Result<T>) -> io::Result<T> {
    let path = path.as_wide();

    if path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    if path.len() >= LEGACY && !is_verbatim(path) {
        let long = long(path)?;
        return f(long.as_ptr());
    }

    with_ended(path, f)
}

/// Call `f` with a path ended the way Windows wants it, as it is.
fn with_ended<T>(path: &[u16], f: impl FnOnce(*const u16) -> io::Result<T>) -> io::Result<T> {
    if path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let mut stack = [0u16; STACK];

    if path.len() < STACK
        && let Some(to) = stack.get_mut(..path.len())
    {
        to.copy_from_slice(path);
        return f(stack.as_ptr());
    }

    let mut heap = Vec::with_capacity(path.len() + 1);
    heap.extend_from_slice(path);
    heap.push(0);
    f(heap.as_ptr())
}

/// A path made whole and written so that Windows does not stop at the length
/// that paths once had, ended.
fn long(path: &[u16]) -> io::Result<Vec<u16>> {
    let mut ended = Vec::with_capacity(path.len() + 1);
    ended.extend_from_slice(path);
    ended.push(0);

    let mut full = Vec::<u16>::new();

    loop {
        let capacity = u32::try_from(full.capacity()).unwrap_or(u32::MAX);
        // SAFETY: The path is ended, and what is written to has the capacity
        // given.
        let len = unsafe {
            GetFullPathNameW(ended.as_ptr(), capacity, full.as_mut_ptr(), ptr::null_mut())
        };
        let len = len as usize;

        if len == 0 {
            return last_error();
        }

        if len < full.capacity() {
            // SAFETY: Windows wrote this much, without what ends it.
            unsafe { full.set_len(len) };
            break;
        }

        full.reserve(len);
    }

    let unc = full.starts_with(&[u16::from(b'\\'), u16::from(b'\\')]);
    let mut out = Vec::with_capacity(full.len() + 9);

    if unc {
        out.extend(r"\\?\UNC".encode_utf16());
        out.extend_from_slice(full.get(1..).unwrap_or_default());
    } else {
        out.extend(r"\\?\".encode_utf16());
        out.extend_from_slice(&full);
    }

    out.push(0);
    Ok(out)
}

/// Set the times of what is opened at a path with `flags`, which say whether
/// a symbolic link there is followed.
fn set_times(path: &Path, times: windows::FileTimes, flags: u32) -> io::Result<()> {
    let time = |time: Option<i64>| time.map_or(Ok(0), file_time);
    let (modified, created) = (time(times.0.modified)?, time(times.0.created)?);
    let handle = open(path, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, flags)?;

    // What is 0 is left as it is.
    let info = FILE_BASIC_INFO {
        CreationTime: created,
        LastAccessTime: 0,
        LastWriteTime: modified,
        ChangeTime: 0,
        FileAttributes: 0,
    };

    let size = u32::try_from(size_of::<FILE_BASIC_INFO>()).unwrap_or(u32::MAX);

    // SAFETY: The handle is open, and what is given has the size given.
    let set = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle(),
            FileBasicInfo,
            (&raw const info).cast(),
            size,
        )
    };

    if set == 0 {
        return last_error();
    }

    Ok(())
}

/// Open something, with `flags` saying how.
fn open(path: &Path, access: u32, disposition: u32, flags: u32) -> io::Result<OwnedHandle> {
    with_path(path, |path| {
        // SAFETY: The path is ended, and nothing else is pointed to.
        let handle = unsafe {
            CreateFileW(
                path,
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                disposition,
                flags,
                ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            return last_error();
        }

        // SAFETY: It was just opened, and nothing else has it.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    })
}

/// Open something to look at it. `follow` is whether that is what a symbolic
/// link leads to, rather than the link.
fn open_attributes(path: &Path, follow: bool) -> io::Result<OwnedHandle> {
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;

    if !follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }

    open(path, FILE_READ_ATTRIBUTES, OPEN_EXISTING, flags)
}

/// Ask Windows for something about what a handle is.
fn query<T>(handle: HANDLE, class: i32) -> io::Result<T> {
    let mut out = MaybeUninit::<T>::uninit();
    let size = u32::try_from(size_of::<T>()).unwrap_or(u32::MAX);

    // SAFETY: The handle is open, and what is written to has the size given.
    if unsafe { GetFileInformationByHandleEx(handle, class, out.as_mut_ptr().cast(), size) } == 0 {
        return last_error();
    }

    // SAFETY: It was written to.
    Ok(unsafe { out.assume_init() })
}

/// Whether a reparse point is a symbolic link, as far as anything else is
/// concerned.
fn is_link(attributes: u32, tag: u32) -> bool {
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && matches!(tag, IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT)
}

fn kind(attributes: u32, tag: u32) -> Kind {
    if is_link(attributes, tag) {
        Kind::Symlink
    } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Dir
    } else {
        Kind::File
    }
}

/// Nanoseconds since the Unix epoch, from when Windows counts.
fn nanos(time: i64) -> i64 {
    time.saturating_sub(EPOCH).saturating_mul(100)
}

/// What is known about what a handle is, and its reparse tag if it is a
/// reparse point.
fn metadata_of(handle: &impl AsRawHandle) -> io::Result<(windows::Metadata, Option<u32>)> {
    let handle = handle.as_raw_handle();
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();

    // SAFETY: The handle is open, and what is written to fits.
    if unsafe { GetFileInformationByHandle(handle, information.as_mut_ptr()) } == 0 {
        return last_error();
    }

    // SAFETY: It was written to.
    let information = unsafe { information.assume_init() };
    let basic = query::<FILE_BASIC_INFO>(handle, FileBasicInfo)?;

    let tag = if information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Some(query::<FILE_ATTRIBUTE_TAG_INFO>(handle, FileAttributeTagInfo)?.ReparseTag)
    } else {
        None
    };

    let size = u64::from(information.nFileSizeHigh) << 32 | u64::from(information.nFileSizeLow);
    let index = u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow);

    let metadata = windows::Metadata {
        kind: kind(information.dwFileAttributes, tag.unwrap_or_default()),
        len: size,
        changed: nanos(basic.ChangeTime),
        modified: nanos(basic.LastWriteTime),
        created: Some(nanos(basic.CreationTime)),
        id: FileId::new(u64::from(information.dwVolumeSerialNumber), index),
    };

    Ok((metadata, tag))
}

/// When Windows counts from, from nanoseconds since the Unix epoch, which is
/// in steps of 100 nanoseconds.
fn file_time(nanos: i64) -> io::Result<i64> {
    match nanos.div_euclid(100).checked_add(EPOCH) {
        // Nothing before Windows counts can be set, since 0 is taken to mean
        // that it is not to be changed.
        Some(time) if time > 0 => Ok(time),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

/// What is known about an open file.
pub(crate) fn file_metadata(file: &StdFile) -> io::Result<windows::Metadata> {
    Ok(metadata_of(file)?.0)
}

fn metadata(path: &Path, follow: bool) -> io::Result<windows::Metadata> {
    let (metadata, tag) = metadata_of(&open_attributes(path, follow)?)?;

    // What is another name for something is what is looked at, while what is
    // there rather than something else, like a file that is only somewhere
    // else until it is needed, is what is followed.
    if !follow && metadata.kind != Kind::Symlink && tag.is_some_and(|tag| tag & NAME_SURROGATE == 0)
    {
        return Ok(metadata_of(&open_attributes(path, true)?)?.0);
    }

    Ok(metadata)
}

/// What a reparse point says, which is little-endian.
fn read_u16(data: &[u8], at: usize) -> io::Result<u16> {
    match data.get(at..at + 2) {
        Some(&[a, b]) => Ok(u16::from_le_bytes([a, b])),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn read_u32(data: &[u8], at: usize) -> io::Result<u32> {
    match data.get(at..at + 4) {
        Some(&[a, b, c, d]) => Ok(u32::from_le_bytes([a, b, c, d])),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// Where a symbolic link or a junction leads, from what its reparse point
/// says.
///
/// That is the name it was given to show, which is where it was told to lead
/// when it was made, so that a link reads back as it was made. Where that is
/// not there, it is the name that Windows follows, written the way that Windows
/// takes as it is.
fn link_target(data: &[u8]) -> io::Result<PathBuf> {
    let tag = read_u32(data, 0)?;

    // After the tag, its length, and what is reserved.
    let (names, relative) = match tag {
        IO_REPARSE_TAG_SYMLINK => (20, read_u32(data, 16)? & SYMLINK_FLAG_RELATIVE != 0),
        IO_REPARSE_TAG_MOUNT_POINT => (16, false),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };

    let name = |at: usize| -> io::Result<Vec<u16>> {
        let offset = usize::from(read_u16(data, at)?);
        let len = usize::from(read_u16(data, at + 2)?);
        let start = names + offset;
        let name = data
            .get(start..start + len)
            .ok_or(io::ErrorKind::InvalidData)?;

        Ok(name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit))
            .collect())
    };

    let shown = name(12)?;

    if !shown.is_empty() {
        return Ok(PathBuf::from(shown));
    }

    let mut target = name(8)?;

    // Which is what Windows takes as it is, rather than the name that Windows
    // gives it inside.
    if !relative
        && is_verbatim(&target)
        && let Some(second) = target.get_mut(1)
    {
        *second = u16::from(b'\\');
    }

    Ok(PathBuf::from(target))
}

/// Where a path leads to, which is itself unless it is relative.
fn resolve(target: &Path, path: &Path) -> PathBuf {
    let (target, path) = (target.as_wide(), path.as_wide());
    let absolute = target.first().copied().is_some_and(is_separator)
        || target.get(1) == Some(&u16::from(b':'));

    if absolute {
        return PathBuf::from(target.to_vec());
    }

    let parent = match path.iter().rposition(|&unit| is_separator(unit)) {
        Some(at) => path.get(..=at).unwrap_or_default(),
        None => &[],
    };

    let mut out = Vec::with_capacity(parent.len() + target.len());
    out.extend_from_slice(parent);
    out.extend_from_slice(target);
    PathBuf::from(out)
}

fn symlink(target: &Path, path: &Path, dir: bool) -> io::Result<()> {
    let mut flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;

    if dir {
        flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
    }

    // Where it leads is given as it is, since it can be relative.
    with_ended(target.as_wide(), |target| {
        with_path(path, |path| {
            // SAFETY: Both are ended.
            if unsafe { CreateSymbolicLinkW(path, target, flags) } {
                return Ok(());
            }

            let error = io::Error::last_os_error();

            // Which is what older versions of Windows say about the flag that
            // lets anyone make one.
            if error.raw_os_error() != i32::try_from(ERROR_INVALID_PARAMETER).ok() {
                return Err(error);
            }

            flags &= !SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;

            // SAFETY: Both are ended.
            if unsafe { CreateSymbolicLinkW(path, target, flags) } {
                return Ok(());
            }

            last_error()
        })
    })
}

fn is_dir(path: &Path) -> bool {
    metadata(path, true).is_ok_and(|metadata| metadata.kind == Kind::Dir)
}

fn create_dir(path: &Path) -> io::Result<()> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        if unsafe { CreateDirectoryW(path, ptr::null()) } == 0 {
            return last_error();
        }

        Ok(())
    })
}

/// The directory that something is in, if it is in one.
fn parent(path: &Path) -> Option<&Path> {
    let path = path.as_wide();
    let end = path.iter().rposition(|&unit| !is_separator(unit))?;
    let path = path.get(..=end)?;
    let at = path.iter().rposition(|&unit| is_separator(unit))?;
    let parent = path.get(..at)?;

    // Which is the root of a drive when it ends with what names the drive.
    if parent.last() == Some(&u16::from(b':')) {
        return path.get(..=at).map(Path::new);
    }

    Some(Path::new(parent))
}

fn create_dir_all(path: &Path) -> io::Result<()> {
    if path.as_wide().is_empty() {
        return Ok(());
    }

    match create_dir(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if is_dir(path) => return Ok(()),
        Err(e) => return Err(e),
    }

    match parent(path) {
        Some(parent) if parent.as_wide().len() < path.as_wide().len() => create_dir_all(parent)?,
        _ => return Err(io::Error::other("failed to create whole tree")),
    }

    match create_dir(path) {
        Ok(()) => Ok(()),
        Err(_) if is_dir(path) => Ok(()),
        Err(e) => Err(e),
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    with_path(path, |ended| {
        // SAFETY: The path is ended.
        if unsafe { DeleteFileW(ended) } != 0 {
            return Ok(());
        }

        let error = io::Error::last_os_error();

        // Which is what a file that can only be read says, which is removed
        // anyway, like std does.
        if !is_error(&error, ERROR_ACCESS_DENIED) {
            return Err(error);
        }

        let Ok(handle) = open(path, DELETE, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT) else {
            return Err(error);
        };

        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };

        let size = u32::try_from(size_of::<FILE_DISPOSITION_INFO_EX>()).unwrap_or(u32::MAX);

        // SAFETY: The handle is open, and what is given has the size given.
        let removed = unsafe {
            SetFileInformationByHandle(
                handle.as_raw_handle(),
                FileDispositionInfoEx,
                (&raw const info).cast(),
                size,
            )
        };

        if removed == 0 {
            return Err(error);
        }

        Ok(())
    })
}

fn remove_dir(path: &Path) -> io::Result<()> {
    with_path(path, |path| {
        // SAFETY: The path is ended.
        if unsafe { RemoveDirectoryW(path) } == 0 {
            return last_error();
        }

        Ok(())
    })
}

/// Closes a directory search when its iterator is dropped.
struct Find(HANDLE);

// SAFETY: The search owns its handle, which has no thread affinity. Advancing
// the search requires an exclusive reference, and shared access does not use it.
unsafe impl Send for Find {}
unsafe impl Sync for Find {}

impl Drop for Find {
    fn drop(&mut self) {
        // SAFETY: It is open, and only closed here.
        unsafe { FindClose(self.0) };
    }
}

/// A directory search that is advanced as entries are asked for, which is
/// closed once it has ended or failed.
struct ReadDir {
    find: Option<Find>,
    /// What the search found when it was started, which is read first, and
    /// is boxed since it is large.
    first: Option<Box<WIN32_FIND_DATAW>>,
}

impl Iterator for ReadDir {
    type Item = io::Result<(Box<[u16]>, windows::FileType)>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let find = self.find.as_ref()?;

            let data = if let Some(first) = self.first.take() {
                *first
            } else {
                let mut data = WIN32_FIND_DATAW::default();

                // SAFETY: The search is open and exclusively accessed, and the
                // output has the layout that FindNextFileW writes.
                if unsafe { FindNextFileW(find.0, &raw mut data) } == 0 {
                    let error = io::Error::last_os_error();
                    // Going on after a search failed could fail the same way
                    // for ever, which is why it ends like std does.
                    self.find = None;

                    if error.raw_os_error() == i32::try_from(ERROR_NO_MORE_FILES).ok() {
                        return None;
                    }

                    return Some(Err(error));
                }

                data
            };

            let len = data
                .cFileName
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(data.cFileName.len());
            let name = data.cFileName.get(..len).unwrap_or_default();

            if name == [u16::from(b'.')] || name == [u16::from(b'.'), u16::from(b'.')] {
                continue;
            }

            // A link is to a directory if it was made to be one, which is
            // what its attributes say, like std reads it.
            let file_type = windows::FileType::new(
                kind(data.dwFileAttributes, data.dwReserved0),
                data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            );

            return Some(Ok((Box::from(name), file_type)));
        }
    }
}

impl core::iter::FusedIterator for ReadDir {}

fn read_dir(path: &Path) -> io::Result<ReadDir> {
    // What is searched for in the empty path is what is in the current
    // directory, which is not what it is anywhere else, so it is not found,
    // like std has it.
    if path.as_wide().is_empty() {
        return Err(io::Error::from_raw_os_error(
            ERROR_PATH_NOT_FOUND.cast_signed(),
        ));
    }

    // Written like the path of what is found in it is, so that `C:` is
    // searched as `C:*`, which is in the current directory of the drive, and
    // not as `C:\*`, which is in its root.
    let pattern = path.join_name(&[u16::from(b'*')]);

    let mut data = WIN32_FIND_DATAW::default();

    let find = with_path(&pattern, |pattern| {
        // SAFETY: The pattern is ended, and what is written to is what this
        // way of finding things writes.
        let handle = unsafe {
            FindFirstFileExW(
                pattern,
                FindExInfoBasic,
                ptr::from_mut(&mut data).cast(),
                FindExSearchNameMatch,
                ptr::null(),
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            return last_error();
        }

        Ok(Find(handle))
    });

    let find = match find {
        Ok(find) => find,
        // Which is what an empty root of a drive says.
        Err(e) if e.raw_os_error() == i32::try_from(ERROR_FILE_NOT_FOUND).ok() => {
            return Ok(ReadDir {
                find: None,
                first: None,
            });
        }
        Err(e) => return Err(e),
    };

    Ok(ReadDir {
        find: Some(find),
        first: Some(Box::new(data)),
    })
}

/// What the last name of a path is called in its directory, which is what
/// searching the directory for that name alone finds.
fn file_name(path: &Path) -> io::Result<Vec<u16>> {
    let units = path.as_wide();
    let start = units
        .iter()
        .rposition(|&unit| is_separator(unit))
        .map_or(0, |at| at.saturating_add(1));
    let name = units.get(start..).unwrap_or_default();

    // Which would be searched for as a pattern, and which no name has.
    let pattern = |unit: u16| matches!(u8::try_from(unit), Ok(b'*' | b'?' | b'<' | b'>' | b'"'));

    if name.is_empty() || name.iter().any(|&unit| pattern(unit)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let mut data = WIN32_FIND_DATAW::default();

    let _find = with_path(path, |path| {
        // SAFETY: The path is ended, and what is written to is what this way
        // of finding things writes.
        let handle = unsafe {
            FindFirstFileExW(
                path,
                FindExInfoBasic,
                ptr::from_mut(&mut data).cast(),
                FindExSearchNameMatch,
                ptr::null(),
                0,
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            return last_error();
        }

        Ok(Find(handle))
    })?;

    let len = data
        .cFileName
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(data.cFileName.len());
    Ok(data.cFileName.get(..len).unwrap_or_default().to_vec())
}

fn remove_dir_all(path: &Path) -> io::Result<()> {
    fn remove(path: &mut Vec<u16>) -> io::Result<()> {
        // Everything is read before anything is removed, so that the search
        // is not changed under it, and one search is open at a time.
        let entries = read_dir(Path::new(path))?.collect::<io::Result<Vec<_>>>()?;

        for (name, file_type) in entries {
            let kind = file_type.kind();
            let len = path.len();
            path.push(u16::from(b'\\'));
            path.extend_from_slice(&name);

            let result = match kind {
                Kind::Dir => remove(path),
                Kind::Symlink if is_symlink_dir(Path::new(path))? => remove_dir(Path::new(path)),
                _ => remove_file(Path::new(path)),
            };

            path.truncate(len);
            result?;
        }

        remove_dir(Path::new(path))
    }

    let handle = open_attributes(path, false)?;
    let tag = query::<FILE_ATTRIBUTE_TAG_INFO>(handle.as_raw_handle(), FileAttributeTagInfo)?;
    drop(handle);

    if tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::from_raw_os_error(
            i32::try_from(ERROR_DIRECTORY).unwrap_or_default(),
        ));
    }

    // A link to a directory is removed, rather than what is in it.
    if is_link(tag.FileAttributes, tag.ReparseTag) {
        return remove_dir(path);
    }

    remove(&mut path.as_wide().to_vec())
}

fn is_symlink_dir(path: &Path) -> io::Result<bool> {
    let handle = open_attributes(path, false)?;
    let tag = query::<FILE_ATTRIBUTE_TAG_INFO>(handle.as_raw_handle(), FileAttributeTagInfo)?;
    Ok(is_link(tag.FileAttributes, tag.ReparseTag)
        && tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0)
}

fn lock_file(path: &Path) -> io::Result<StdFile> {
    let handle = open(path, GENERIC_WRITE, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL)?;
    Ok(StdFile::from(handle))
}

impl crate::windows::filesystem::sealed::Sealed for Real {}

impl crate::windows::filesystem::Dispatch for Real {
    fn current_dir(&self) -> io::Result<PathBuf> {
        let mut stack = [0u16; STACK];
        let capacity = u32::try_from(stack.len()).unwrap_or(u32::MAX);

        // SAFETY: What is written to has the capacity given.
        let len = unsafe { GetCurrentDirectoryW(capacity, stack.as_mut_ptr()) } as usize;

        if len == 0 {
            return last_error();
        }

        if len < STACK
            && let Some(units) = stack.get(..len)
        {
            return Ok(PathBuf::from(units.to_vec()));
        }

        let mut heap = Vec::<u16>::with_capacity(len);

        loop {
            let capacity = u32::try_from(heap.capacity()).unwrap_or(u32::MAX);
            // SAFETY: What is written to has the capacity given.
            let len = unsafe { GetCurrentDirectoryW(capacity, heap.as_mut_ptr()) } as usize;

            if len == 0 {
                return last_error();
            }

            if len < heap.capacity() {
                // SAFETY: Windows wrote this much, without what ends it.
                unsafe { heap.set_len(len) };
                return Ok(PathBuf::from(heap));
            }

            heap.reserve(len);
        }
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        with_ended(path.as_wide(), |path| {
            // SAFETY: The path is ended.
            if unsafe { SetCurrentDirectoryW(path) } == 0 {
                return last_error();
            }

            Ok(())
        })
    }

    fn metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        metadata(path, true)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<windows::Metadata> {
        metadata(path, false)
    }

    fn file_name(&self, path: &Path) -> io::Result<Vec<u16>> {
        file_name(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let handle = open(path, FILE_READ_ATTRIBUTES, OPEN_EXISTING, flags)?;
        let mut data = alloc::vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
        let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let mut len = 0;

        // SAFETY: The handle is open, and what is written to has the size
        // given.
        let read = unsafe {
            DeviceIoControl(
                handle.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                ptr::null(),
                0,
                data.as_mut_ptr().cast(),
                size,
                &raw mut len,
                ptr::null_mut(),
            )
        };

        if read == 0 {
            return last_error();
        }

        link_target(data.get(..len as usize).unwrap_or_default())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let handle = open(path, 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS)?;
        let mut out = Vec::<u16>::with_capacity(STACK);

        loop {
            let capacity = u32::try_from(out.capacity()).unwrap_or(u32::MAX);
            let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS;

            // SAFETY: The handle is open, and what is written to has the
            // capacity given.
            let len = unsafe {
                GetFinalPathNameByHandleW(handle.as_raw_handle(), out.as_mut_ptr(), capacity, flags)
            } as usize;

            if len == 0 {
                return last_error();
            }

            if len < out.capacity() {
                // SAFETY: Windows wrote this much, without what ends it.
                unsafe { out.set_len(len) };
                return Ok(PathBuf::from(out));
            }

            out.reserve(len);
        }
    }

    fn read_dir(&self, path: &Path) -> io::Result<windows::ReadDir> {
        Ok(windows::ReadDir::new(
            path,
            read_dir(path)?,
            crate::windows::read_dir::By(Self),
        ))
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        create_dir_all(path)
    }

    fn create_dir_with(&self, path: &Path, builder: &windows::DirBuilder) -> io::Result<()> {
        if builder.recursive {
            create_dir_all(path)
        } else {
            create_dir(path)
        }
    }

    fn set_times(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        set_times(path, times, FILE_FLAG_BACKUP_SEMANTICS)
    }

    fn set_times_nofollow(&self, path: &Path, times: windows::FileTimes) -> io::Result<()> {
        set_times(
            path,
            times,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        // Which is denied for a directory, since that needs a flag that std
        // does not give either.
        let handle = open(path, GENERIC_READ, OPEN_EXISTING, 0)?;
        Ok(File::from_std(StdFile::from(handle)))
    }

    fn open_with(&self, path: &Path, options: &windows::OpenOptions) -> io::Result<File> {
        options.check()?;

        // Appending is writing without being allowed to write anywhere but at
        // the end, like std does it.
        let mut access = if options.appends() {
            FILE_GENERIC_WRITE & !FILE_WRITE_DATA
        } else if options.writes() {
            GENERIC_WRITE
        } else {
            0
        };

        if options.reads() {
            access |= GENERIC_READ;
        }

        let (disposition, flags) = match (
            options.creates(),
            options.truncates(),
            options.creates_new(),
        ) {
            (_, _, true) => (
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            ),
            (false, false, false) => (OPEN_EXISTING, 0),
            (true, false, false) => (OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL),
            (false, true, false) => (TRUNCATE_EXISTING, 0),
            (true, true, false) => (CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL),
        };

        let handle = open(path, access, disposition, flags)?;
        Ok(File::from_std(StdFile::from(handle)))
    }

    fn create(&self, path: &Path) -> io::Result<File> {
        // A link is not followed, so that what is there is not written through.
        let flags = FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT;
        let handle = open(path, GENERIC_WRITE, CREATE_NEW, flags)?;
        Ok(File::from_std(StdFile::from(handle)))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        symlink(target, path, is_dir(&resolve(target, path)))
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        with_path(original, |original| {
            with_path(path, |path| {
                // SAFETY: Both are ended.
                if unsafe { CreateHardLinkW(path, original, ptr::null()) } == 0 {
                    return last_error();
                }

                Ok(())
            })
        })
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        match metadata(to, false) {
            Ok(..) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        if metadata(from, true)?.kind == Kind::Dir {
            return Err(io::ErrorKind::IsADirectory.into());
        }

        let copied = with_path(from, |from| {
            with_path(to, |to| {
                // SAFETY: Both are ended, and nothing else is pointed to.
                let copied = unsafe {
                    CopyFileExW(
                        from,
                        to,
                        None,
                        ptr::null(),
                        ptr::null_mut(),
                        COPY_FILE_FAIL_IF_EXISTS,
                    )
                };

                if copied == 0 {
                    return last_error();
                }

                Ok(())
            })
        });

        if let Err(e) = copied {
            // There is no use for only a part of it, unless it is something
            // else that was there.
            if e.kind() != io::ErrorKind::AlreadyExists {
                _ = remove_file(to);
            }

            return Err(e);
        }

        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        // Which is denied if it would replace a directory, or if something in
        // what is renamed is open.
        with_path(from, |from| {
            with_path(to, |to| {
                // SAFETY: Both are ended.
                if unsafe { MoveFileExW(from, to, MOVEFILE_REPLACE_EXISTING) } == 0 {
                    return last_error();
                }

                Ok(())
            })
        })
    }

    fn exchange(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        remove_dir(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        remove_dir_all(path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        let file = lock_file(path)?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Lock::new(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        let file = lock_file(path)?;
        file.lock()?;
        Ok(Lock::new(file))
    }

    fn is_symlink_dir(&self, path: &Path) -> io::Result<bool> {
        is_symlink_dir(path)
    }

    fn symlink_dir(&self, target: &Path, path: &Path) -> io::Result<()> {
        symlink(target, path, true)
    }

    fn symlink_file(&self, target: &Path, path: &Path) -> io::Result<()> {
        symlink(target, path, false)
    }
}
