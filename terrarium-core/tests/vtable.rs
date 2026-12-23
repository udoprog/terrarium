//! Vtables that are built outside of the crate, with only some of the entries
//! that there are, which is what one looks like that was built before the
//! others were added. Miri runs these.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::NonNull;
use std::sync::Arc;

use terrarium_core::backend::{self, FileVTable, Kind, LockVTable, Stat, Times};
use terrarium_core::{File, FileId, Lock, unix, windows};

/// What is erased, which is kept by as many as there are clones.
struct Value {
    kind: Kind,
}

unsafe fn get<'a>(pointer: NonNull<()>) -> &'a Value {
    unsafe { pointer.cast::<Value>().as_ref() }
}

unsafe fn clone(pointer: NonNull<()>) -> NonNull<()> {
    unsafe { Arc::increment_strong_count(pointer.cast::<Value>().as_ptr().cast_const()) };
    pointer
}

unsafe fn drop_value(pointer: NonNull<()>) {
    unsafe { Arc::decrement_strong_count(pointer.cast::<Value>().as_ptr().cast_const()) };
}

fn erase(value: &Arc<Value>) -> NonNull<()> {
    NonNull::new(Arc::into_raw(value.clone()).cast_mut())
        .unwrap()
        .cast()
}

fn stat(value: &Value) -> Stat {
    Stat::new(value.kind, FileId::new(1, 2))
        .with_len(5)
        .with_directory(value.kind == Kind::Symlink)
}

static UNIX_EMPTY: backend::unix::VTable = unsafe { backend::unix::VTable::new(clone, drop_value) };

static UNIX: backend::unix::VTable = unsafe { backend::unix::VTable::new(clone, drop_value) }
    .rules(|_| {
        backend::unix::Rules::new()
            .with_case_sensitive(false)
            .with_set_created(true)
    })
    .now(|_| unix::SystemTime::from_secs(42))
    .metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))))
    .symlink_metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))));

static WINDOWS_EMPTY: backend::windows::VTable =
    unsafe { backend::windows::VTable::new(clone, drop_value) };

static WINDOWS: backend::windows::VTable =
    unsafe { backend::windows::VTable::new(clone, drop_value) }
        .rules(|_| backend::windows::Rules::new().with_nul(false))
        .now(|_| windows::SystemTime::from_filetime(43))
        .metadata(|pointer, _| Ok(windows::Metadata::from_stat(stat(unsafe { get(pointer) }))))
        .rename(|_, _, _| Err(ErrorKind::CrossesDevices.into()))
        .open_with(|_, _, options| {
            assert!(options.writes() && !options.reads() && !options.creates());
            Err(ErrorKind::ResourceBusy.into())
        });

static WINDOWS_MORE: backend::windows::VTable =
    unsafe { backend::windows::VTable::new(clone, drop_value) }
        .rename(|_, _, _| Err(ErrorKind::CrossesDevices.into()))
        .replace(|_, _, _| Ok(()))
        .overwrite(|_, _| Err(ErrorKind::StorageFull.into()));

#[track_caller]
fn unsupported<T>(result: io::Result<T>) {
    assert_eq!(result.map(drop).unwrap_err().kind(), ErrorKind::Unsupported);
}

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

#[test]
fn unix_entries_that_are_missing() {
    let value = Arc::new(Value { kind: Kind::File });
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX_EMPTY) };

    unsupported(fs.current_dir());
    unsupported(fs.set_current_dir("/"));
    unsupported(fs.metadata("/a"));
    unsupported(fs.symlink_metadata("/a"));
    unsupported(fs.try_exists("/a"));
    unsupported(fs.file_name("/a"));
    unsupported(fs.read_link("/a"));
    unsupported(fs.canonicalize("/a"));
    unsupported(fs.read_dir("/a"));
    unsupported(fs.capabilities("/a"));
    unsupported(fs.create_dir_all("/a"));
    unsupported(fs.create_dir_with("/a", &unix::DirBuilder::new()));
    unsupported(fs.set_permissions("/a", unix::Permissions::from_mode(0o644)));
    unsupported(fs.set_times("/a", unix::FileTimes::new()));
    unsupported(fs.set_times_nofollow("/a", unix::FileTimes::new()));
    unsupported(fs.open("/a"));
    unsupported(fs.open_with("/a", unix::OpenOptions::new().read(true)));
    unsupported(fs.create_new("/a"));
    unsupported(fs.symlink("/a", "/b"));
    unsupported(fs.hard_link("/a", "/b"));
    unsupported(fs.copy("/a", "/b"));
    unsupported(fs.rename("/a", "/b"));
    unsupported(fs.exchange("/a", "/b"));
    unsupported(fs.remove_file("/a"));
    unsupported(fs.remove_dir("/a"));
    unsupported(fs.remove_dir_all("/a"));
    unsupported(fs.try_lock("/a"));
    unsupported(fs.lock("/a"));
    unsupported(fs.try_lock_shared("/a"));
    unsupported(fs.lock_shared("/a"));
    assert!(!fs.exists("/a") && !fs.is_file("/a"));
    assert_eq!((fs.rules(), fs.now()), (None, None));
}

#[test]
fn windows_entries_that_are_missing() {
    let value = Arc::new(Value { kind: Kind::File });
    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS_EMPTY) };
    let (a, b) = (&w(r"C:\a"), &w(r"C:\b"));

    unsupported(fs.current_dir());
    unsupported(fs.current_dir_of(b'C'));
    unsupported(fs.set_current_dir(a));
    unsupported(fs.metadata(a));
    unsupported(fs.symlink_metadata(a));
    unsupported(fs.file_name(a));
    unsupported(fs.read_link(a));
    unsupported(fs.canonicalize(a));
    unsupported(fs.read_dir(a));
    unsupported(fs.create_dir_all(a));
    unsupported(fs.create_dir_with(a, &windows::DirBuilder::new()));
    unsupported(fs.set_times(a, windows::FileTimes::new()));
    unsupported(fs.set_times_nofollow(a, windows::FileTimes::new()));
    unsupported(fs.open(a));
    unsupported(fs.open_with(a, windows::OpenOptions::new().read(true)));
    unsupported(fs.create_new(a));
    unsupported(fs.symlink(a, b));
    unsupported(fs.hard_link(a, b));
    unsupported(fs.copy(a, b));
    unsupported(fs.rename(a, b));
    unsupported(fs.exchange(a, b));
    unsupported(fs.remove_file(a));
    unsupported(fs.remove_dir(a));
    unsupported(fs.remove_dir_all(a));
    unsupported(fs.try_lock(a));
    unsupported(fs.lock(a));
    unsupported(fs.try_lock_shared(a));
    unsupported(fs.lock_shared(a));
    unsupported(fs.is_symlink_dir(a));
    unsupported(fs.symlink_dir(a, b));
    unsupported(fs.symlink_file(a, b));
    unsupported(fs.overwrite(a));
    unsupported(fs.set_permissions(a, windows::Permissions::from_readonly(true)));
    unsupported(fs.replace(a, b));
    assert_eq!((fs.rules(), fs.now()), (None, None));
}

/// Those that are there are used, whatever else is not.
#[test]
fn entries_that_are_there() {
    let value = Arc::new(Value { kind: Kind::Dir });
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    assert!(fs.is_dir("/a"));
    assert_eq!(fs.metadata("/a").unwrap().len(), 5);
    unsupported(fs.open("/a"));
    assert_eq!(fs.now(), Some(unix::SystemTime::from_secs(42)));
    let rules = fs.rules().unwrap();
    assert!(rules.set_created() && !rules.case_sensitive() && !rules.full_case_folding());

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    assert!(fs.metadata(w(r"C:\a")).unwrap().is_dir());
    assert_eq!(fs.now(), Some(windows::SystemTime::from_filetime(43)));
    let rules = fs.rules().unwrap();
    assert!(!rules.nul() && rules.open() && rules.typed());
}

/// One that was added later has something else used in its place where it is
/// not there, if there is anything that does the same.
#[test]
fn entries_that_have_a_fallback() {
    let value = Arc::new(Value { kind: Kind::File });
    let (a, b) = (&w(r"C:\a"), &w(r"C:\b"));

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    let error = fs.replace(a, b).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::CrossesDevices);
    let error = fs.overwrite(a).map(drop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ResourceBusy);

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS_MORE) };
    assert!(fs.rename(a, b).is_err());
    fs.replace(a, b).unwrap();
    let error = fs.overwrite(a).map(drop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);
}

#[test]
fn clones_share_what_is_erased() {
    let value = Arc::new(Value { kind: Kind::File });
    let a = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    let b = a.clone();
    assert_eq!(Arc::strong_count(&value), 3);
    assert!(unix::Filesystem::ptr_eq(&a, &b));
    drop(a);
    assert!(b.is_file("/a"));
    drop(b);
    assert_eq!(Arc::strong_count(&value), 1);

    let a = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    drop((a.clone(), a));
    assert_eq!(Arc::strong_count(&value), 1);
}

/// What is given paths is the one for this platform, both ways.
#[test]
#[cfg(any(unix, windows))]
fn given_paths() {
    let value = Arc::new(Value { kind: Kind::File });
    #[cfg(unix)]
    let native = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    #[cfg(windows)]
    let native = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };

    let fs = terrarium_core::Filesystem::from(native);
    assert!(fs.is_file("a"));
    unsupported(fs.read("a"));
    let other = fs.clone();
    assert!(terrarium_core::Filesystem::ptr_eq(&fs, &other));
    drop(fs);
    #[cfg(unix)]
    let native = unix::Filesystem::from(other);
    #[cfg(windows)]
    let native = windows::Filesystem::from(other);
    assert_eq!(Arc::strong_count(&value), 2);
    drop(native);
    assert_eq!(Arc::strong_count(&value), 1);
}

#[test]
fn files() {
    static EMPTY: FileVTable = unsafe { FileVTable::new(drop_value) };

    static SOME: FileVTable = unsafe { FileVTable::new(drop_value) }
        .read(|_, buf| {
            buf.fill(1);
            Ok(buf.len())
        })
        .metadata(|pointer| Ok(stat(unsafe { get(pointer) })))
        .set_times(|_, times| {
            assert_eq!(times.modified(), Some(unix::SystemTime::from_secs(3)));
            Ok(())
        });

    let value = Arc::new(Value { kind: Kind::File });
    let mut file = unsafe { File::from_raw(erase(&value), &EMPTY) };
    unsupported(file.read(&mut [0; 2]));
    unsupported(file.read_at(&mut [0; 2], 0));
    unsupported(file.write(b"a"));
    unsupported(file.flush());
    unsupported(file.seek(SeekFrom::Start(0)));
    unsupported(file.sync_all());
    unsupported(file.sync_data());
    unsupported(file.set_len(0));
    unsupported(file.raw_metadata());
    unsupported(file.raw_set_times(Times::new()));
    drop(file);

    let mut file = unsafe { File::from_raw(erase(&value), &SOME) };
    let mut buf = [0; 2];
    assert_eq!(file.read(&mut buf).unwrap(), 2);
    assert_eq!(buf, [1, 1]);
    assert_eq!(file.raw_metadata().unwrap().len(), 5);
    file.raw_set_times(Times::new().with_modified(Some(unix::SystemTime::from_secs(3))))
        .unwrap();
    unsupported(file.write(b"a"));
    drop(file);
    assert_eq!(Arc::strong_count(&value), 1);
}

/// What reads a directory, whose names are those that are left.
struct Reader {
    names: Vec<&'static str>,
    _value: Arc<Value>,
}

unsafe fn drop_reader(pointer: NonNull<()>) {
    drop(unsafe { Box::from_raw(pointer.cast::<Reader>().as_ptr()) });
}

unsafe fn next_name(pointer: NonNull<()>) -> Option<&'static str> {
    unsafe { pointer.cast::<Reader>().as_mut() }.names.pop()
}

static UNIX_READ_DIR: backend::unix::ReadDirVTable = unsafe {
    backend::unix::ReadDirVTable::new(drop_reader, |pointer| {
        let name = next_name(pointer)?;

        if name.is_empty() {
            return Some(Err(ErrorKind::PermissionDenied.into()));
        }

        let entry = backend::unix::Entry::new(name.as_bytes().into());

        // One that is read without what type it is.
        if name == "c" {
            return Some(Ok(entry));
        }

        Some(Ok(
            entry.with_file_type(unix::FileType::from_kind(Kind::File))
        ))
    })
};

static WINDOWS_READ_DIR: backend::windows::ReadDirVTable = unsafe {
    backend::windows::ReadDirVTable::new(drop_reader, |pointer| {
        let name = w(next_name(pointer)?).into_boxed_slice();
        Some(Ok(backend::windows::Entry::new(name)))
    })
};

fn reader(value: &Arc<Value>, names: &[&'static str]) -> NonNull<()> {
    let reader = Reader {
        names: names.to_vec(),
        _value: value.clone(),
    };

    NonNull::from(Box::leak(Box::new(reader))).cast()
}

/// What is read from a directory is looked up in what it was read from, which
/// it keeps for longer than what it was read with.
#[test]
fn directories() {
    let value = Arc::new(Value { kind: Kind::File });

    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    let pointer = reader(&value, &["c", "", "a"]);
    let mut entries =
        unsafe { unix::ReadDir::from_raw(pointer, &UNIX_READ_DIR, unix::Path::new("/dir"), fs) };
    let entry = entries.next().unwrap().unwrap();
    let error = entries.next().unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(Arc::strong_count(&value), 3);
    drop(entries);
    assert_eq!(Arc::strong_count(&value), 2);
    assert_eq!(entry.path(), unix::Path::new("/dir/a"));
    assert_eq!(entry.metadata().unwrap().len(), 5);
    drop(entry);
    assert_eq!(Arc::strong_count(&value), 1);

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    let (pointer, dir) = (reader(&value, &["b", "a"]), w(r"C:\dir"));
    let entries = unsafe {
        windows::ReadDir::from_raw(pointer, &WINDOWS_READ_DIR, windows::Path::new(&dir), fs)
    };
    let names = std::thread::spawn(move || {
        entries
            .map(|entry| entry.unwrap().file_name().to_vec())
            .collect::<Vec<_>>()
    });
    assert_eq!(names.join().unwrap(), [w("a"), w("b")]);
    assert_eq!(Arc::strong_count(&value), 1);
}

/// The type of an entry is what was read, and is looked up if it was not.
#[test]
fn types_of_entries() {
    static LINKS: backend::windows::VTable = unsafe {
        backend::windows::VTable::new(clone, drop_value)
            .symlink_metadata(|pointer, _| Ok(windows::Metadata::from_stat(stat(get(pointer)))))
    };

    let value = Arc::new(Value { kind: Kind::Dir });

    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    let pointer = reader(&value, &["c", "a"]);
    let entries =
        unsafe { unix::ReadDir::from_raw(pointer, &UNIX_READ_DIR, unix::Path::new("/dir"), fs) };
    let types = entries
        .map(|entry| entry.unwrap().file_type().unwrap().is_dir())
        .collect::<Vec<_>>();
    assert_eq!(types, [false, true]);

    let dir = w(r"C:\dir");
    let read = |value: &Arc<Value>, vtable: &'static backend::windows::VTable| {
        let fs = unsafe { windows::Filesystem::from_raw(erase(value), vtable) };
        let pointer = reader(value, &["a"]);
        let path = windows::Path::new(&dir);
        let mut entries =
            unsafe { windows::ReadDir::from_raw(pointer, &WINDOWS_READ_DIR, path, fs) };
        entries.next().unwrap().unwrap().file_type()
    };

    assert!(read(&value, &LINKS).unwrap().is_dir());
    unsupported(read(&value, &WINDOWS_EMPTY));

    let link = Arc::new(Value {
        kind: Kind::Symlink,
    });
    let expected = windows::FileType::from_kind(Kind::Symlink).with_directory(true);
    assert!(read(&link, &LINKS).unwrap() == expected);
}

/// A lock is what it was made with, until it is dropped, on any thread.
#[test]
fn locks() {
    static VTABLE: LockVTable = unsafe { LockVTable::new(drop_value) };

    let value = Arc::new(Value { kind: Kind::File });
    let lock = unsafe { Lock::from_raw(erase(&value), &VTABLE) };
    assert_eq!(Arc::strong_count(&value), 2);
    assert_eq!(format!("{lock:?}"), "Lock { .. }");
    std::thread::spawn(move || drop(lock)).join().unwrap();
    assert_eq!(Arc::strong_count(&value), 1);
}

/// What can be done with the types from any thread, and after a panic, which
/// what uses them relies on as well.
#[test]
fn auto_traits() {
    fn all<T>()
    where
        T: Send + Sync + Unpin + UnwindSafe + RefUnwindSafe,
    {
    }

    /// What is read from it can't be read by more than one thread at once.
    fn moved<T>()
    where
        T: Send + Unpin + UnwindSafe + RefUnwindSafe,
    {
    }

    all::<File>();
    all::<Lock>();
    all::<terrarium_core::Capabilities>();
    all::<terrarium_core::ParseCapabilitiesError>();
    all::<unix::Filesystem>();
    all::<unix::Metadata>();
    all::<unix::DirEntry>();
    all::<unix::OpenOptions>();
    all::<unix::DirBuilder>();
    all::<unix::FileTimes>();
    all::<unix::PathBuf>();
    moved::<unix::ReadDir>();
    all::<windows::Filesystem>();
    all::<windows::Metadata>();
    all::<windows::DirEntry>();
    all::<windows::OpenOptions>();
    all::<windows::DirBuilder>();
    all::<windows::FileTimes>();
    all::<windows::PathBuf>();
    moved::<windows::ReadDir>();

    #[cfg(any(unix, windows))]
    {
        all::<terrarium_core::Filesystem>();
        all::<terrarium_core::Metadata>();
        all::<terrarium_core::DirEntry>();
        all::<terrarium_core::OpenOptions>();
        all::<terrarium_core::DirBuilder>();
        all::<terrarium_core::FileTimes>();
        moved::<terrarium_core::ReadDir>();
    }
}

/// None of these say what is erased, which can be anything.
#[test]
fn debug() {
    let value = Arc::new(Value { kind: Kind::File });

    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    assert_eq!(format!("{fs:?}"), "Filesystem { .. }");
    let (pointer, dir) = (reader(&value, &["a"]), unix::Path::new("/dir"));
    let mut entries = unsafe { unix::ReadDir::from_raw(pointer, &UNIX_READ_DIR, dir, fs) };
    assert_eq!(format!("{entries:?}"), "ReadDir { .. }");
    let entry = entries.next().unwrap().unwrap();
    assert!(format!("{entry:?}").starts_with(r#"DirEntry { path: "/dir/a""#));
    let file_type = entry.file_type().unwrap();
    assert_eq!(format!("{file_type:?}"), "FileType(File)");

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    assert_eq!(format!("{fs:?}"), "Filesystem { .. }");
    let (pointer, dir) = (reader(&value, &["a"]), w(r"C:\dir"));
    let path = windows::Path::new(&dir);
    let mut entries = unsafe { windows::ReadDir::from_raw(pointer, &WINDOWS_READ_DIR, path, fs) };
    assert_eq!(format!("{entries:?}"), "ReadDir { .. }");
    let entry = entries.next().unwrap().unwrap();
    assert!(format!("{entry:?}").starts_with(r#"DirEntry { path: "C:\\dir\\a""#));
    let file_type = windows::FileType::from_kind(Kind::Symlink).with_directory(true);
    assert!(format!("{file_type:?}").contains("Symlink"));
    let path = windows::PathBuf::from(dir.clone());
    assert_eq!(format!("{path:?}"), r#""C:\\dir""#);

    static EMPTY: FileVTable = unsafe { FileVTable::new(drop_value) };
    let file = unsafe { File::from_raw(erase(&value), &EMPTY) };
    assert_eq!(format!("{file:?}"), "File { .. }");
}
