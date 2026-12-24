//! Vtables that are built outside of the crate, which is what `terrarium` does.
//! Miri runs these.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use terrarium_core::backend::{
    self, AnyPermissions, FileVTable, FileVTableBuilder, Kind, LockVTable, Stat, Times,
};
use terrarium_core::{File, FileId, Lock, unix, windows};

/// What is erased, which is kept by as many as there are clones.
struct Value {
    kind: Kind,
    /// Whether a file has been read.
    read: AtomicBool,
}

impl Value {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            read: AtomicBool::new(false),
        }
    }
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

/// What an entry that is not of interest does, which is to say which it is.
fn fail<T>(name: &str) -> io::Result<T> {
    Err(io::Error::other(name))
}

/// Every entry, most of which fail with what they are called.
const UNIX_BUILDER: backend::unix::VTableBuilder =
    unsafe { backend::unix::VTable::builder(clone, drop_value) }
        .current_dir(|_| fail("current_dir"))
        .metadata(|_, _| fail("metadata"))
        .symlink_metadata(|_, _| fail("symlink_metadata"))
        .set_current_dir(|_, _| fail("set_current_dir"))
        .file_name(|_, _| fail("file_name"))
        .read_link(|_, _| fail("read_link"))
        .canonicalize(|_, _| fail("canonicalize"))
        .read_dir(|_, _| fail("read_dir"))
        .create_dir_with(|_, _, _| fail("create_dir_with"))
        .set_permissions(|_, _, _| fail("set_permissions"))
        .set_times(|_, _, _| fail("set_times"))
        .set_times_nofollow(|_, _, _| fail("set_times_nofollow"))
        .open(|_, _| fail("open"))
        .open_with(|_, _, _| fail("open_with"))
        .create_new(|_, _| fail("create_new"))
        .symlink(|_, _, _| fail("symlink"))
        .hard_link(|_, _, _| fail("hard_link"))
        .copy(|_, _, _| fail("copy"))
        .rename(|_, _, _| fail("rename"))
        .exchange(|_, _, _| fail("exchange"))
        .remove_file(|_, _| fail("remove_file"))
        .remove_dir(|_, _| fail("remove_dir"))
        .remove_dir_all(|_, _| fail("remove_dir_all"))
        .try_lock(|_, _| fail("try_lock"))
        .lock(|_, _| fail("lock"))
        .try_lock_shared(|_, _| fail("try_lock_shared"))
        .lock_shared(|_, _| fail("lock_shared"))
        .capabilities(|_, _| fail("capabilities"))
        .rules(|_| backend::unix::Rules::new())
        .now(|_| unix::SystemTime::from_secs(1));

static UNIX_FAILS: backend::unix::VTable = UNIX_BUILDER.build();

static UNIX: backend::unix::VTable = UNIX_BUILDER
    .rules(|_| {
        backend::unix::Rules::new()
            .with_case_sensitive(false)
            .with_set_created(true)
    })
    .now(|_| unix::SystemTime::from_secs(42))
    .metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))))
    .symlink_metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))))
    .rename_new(|_, _, _| fail("rename_new"))
    .build();

/// Every entry, most of which fail with what they are called.
const WINDOWS_BUILDER: backend::windows::VTableBuilder =
    unsafe { backend::windows::VTable::builder(clone, drop_value) }
        .current_dir(|_| fail("current_dir"))
        .metadata(|_, _| fail("metadata"))
        .symlink_metadata(|_, _| fail("symlink_metadata"))
        .set_current_dir(|_, _| fail("set_current_dir"))
        .file_name(|_, _| fail("file_name"))
        .read_link(|_, _| fail("read_link"))
        .canonicalize(|_, _| fail("canonicalize"))
        .read_dir(|_, _| fail("read_dir"))
        .create_dir_with(|_, _, _| fail("create_dir_with"))
        .set_permissions(|_, _, _| fail("set_permissions"))
        .set_times(|_, _, _| fail("set_times"))
        .set_times_nofollow(|_, _, _| fail("set_times_nofollow"))
        .open(|_, _| fail("open"))
        .open_with(|_, _, _| fail("open_with"))
        .create_new(|_, _| fail("create_new"))
        .symlink(|_, _, _| fail("symlink"))
        .hard_link(|_, _, _| fail("hard_link"))
        .copy(|_, _, _| fail("copy"))
        .rename(|_, _, _| fail("rename"))
        .exchange(|_, _, _| fail("exchange"))
        .remove_file(|_, _| fail("remove_file"))
        .remove_dir(|_, _| fail("remove_dir"))
        .remove_dir_all(|_, _| fail("remove_dir_all"))
        .try_lock(|_, _| fail("try_lock"))
        .lock(|_, _| fail("lock"))
        .try_lock_shared(|_, _| fail("try_lock_shared"))
        .lock_shared(|_, _| fail("lock_shared"))
        .current_dir_of(|_, _| fail("current_dir_of"))
        .is_symlink_dir(|_, _| fail("is_symlink_dir"))
        .symlink_dir(|_, _, _| fail("symlink_dir"))
        .symlink_file(|_, _, _| fail("symlink_file"))
        .replace(|_, _, _| fail("replace"))
        .rules(|_| backend::windows::Rules::new())
        .now(|_| windows::SystemTime::from_filetime(1));

static WINDOWS_FAILS: backend::windows::VTable = WINDOWS_BUILDER.build();

static WINDOWS: backend::windows::VTable = WINDOWS_BUILDER
    .rules(|_| backend::windows::Rules::new().with_nul(false))
    .now(|_| windows::SystemTime::from_filetime(43))
    .metadata(|pointer, _| Ok(windows::Metadata::from_stat(stat(unsafe { get(pointer) }))))
    .absolute(|_, _| fail("absolute"))
    .rename_new(|_, _, _| fail("rename_new"))
    .build();

const FILE_BUILDER: FileVTableBuilder = unsafe { FileVTable::builder(drop_value) }
    .read(|_, _| fail("read"))
    .read_at(|_, _, _| fail("read_at"))
    .write(|_, _| fail("write"))
    .flush(|_| fail("flush"))
    .seek(|_, _| fail("seek"))
    .sync_all(|_| fail("sync_all"))
    .sync_data(|_| fail("sync_data"))
    .set_len(|_, _| fail("set_len"))
    .metadata(|_| fail("metadata"))
    .set_times(|_, _| fail("set_times"));

#[track_caller]
fn calls<T>(result: io::Result<T>, name: &str) {
    assert_eq!(result.map(drop).unwrap_err().to_string(), name);
}

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

/// Each is what the method of the same name calls.
#[test]
fn unix_entries() {
    let value = Arc::new(Value::new(Kind::File));
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX_FAILS) };

    calls(fs.current_dir(), "current_dir");
    calls(fs.set_current_dir("/"), "set_current_dir");
    calls(fs.metadata("/a"), "metadata");
    calls(fs.symlink_metadata("/a"), "symlink_metadata");
    calls(fs.try_exists("/a"), "metadata");
    calls(fs.file_name("/a"), "file_name");
    calls(fs.read_link("/a"), "read_link");
    calls(fs.canonicalize("/a"), "canonicalize");
    // Which needs nothing of its own.
    calls(fs.absolute("a"), "current_dir");
    assert_eq!(fs.absolute("/./a").unwrap(), unix::Path::new("/a"));
    calls(fs.read_dir("/a"), "read_dir");
    calls(fs.capabilities("/a"), "capabilities");
    calls(fs.create_dir_all("/a"), "create_dir_with");
    calls(
        fs.create_dir_with("/a", &unix::DirBuilder::new()),
        "create_dir_with",
    );
    calls(
        fs.set_permissions("/a", unix::Permissions::from_mode(0o644)),
        "set_permissions",
    );
    calls(fs.set_times("/a", unix::FileTimes::new()), "set_times");
    calls(
        fs.set_times_nofollow("/a", unix::FileTimes::new()),
        "set_times_nofollow",
    );
    calls(fs.open("/a"), "open");
    calls(
        fs.open_with("/a", unix::OpenOptions::new().read(true)),
        "open_with",
    );
    calls(fs.create_new("/a"), "create_new");
    calls(fs.symlink("/a", "/b"), "symlink");
    calls(fs.hard_link("/a", "/b"), "hard_link");
    calls(fs.copy("/a", "/b"), "copy");
    calls(fs.rename("/a", "/b"), "rename");
    calls(fs.exchange("/a", "/b"), "exchange");
    // Which is missing from what was built before there was one.
    let error = fs.rename_new("/a", "/b").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    calls(fs.remove_file("/a"), "remove_file");
    calls(fs.remove_dir("/a"), "remove_dir");
    calls(fs.remove_dir_all("/a"), "remove_dir_all");
    calls(fs.try_lock("/a"), "try_lock");
    calls(fs.lock("/a"), "lock");
    calls(fs.try_lock_shared("/a"), "try_lock_shared");
    calls(fs.lock_shared("/a"), "lock_shared");
    assert!(!fs.exists("/a") && !fs.is_file("/a"));
    assert_eq!(fs.rules(), backend::unix::Rules::new());
    assert_eq!(fs.now(), unix::SystemTime::from_secs(1));
}

#[test]
fn windows_entries() {
    let value = Arc::new(Value::new(Kind::File));
    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS_FAILS) };
    let (a, b) = (&w(r"C:\a"), &w(r"C:\b"));

    calls(fs.current_dir(), "current_dir");
    calls(fs.current_dir_of(b'C'), "current_dir_of");
    calls(fs.set_current_dir(a), "set_current_dir");
    calls(fs.metadata(a), "metadata");
    calls(fs.symlink_metadata(a), "symlink_metadata");
    calls(fs.file_name(a), "file_name");
    calls(fs.read_link(a), "read_link");
    calls(fs.canonicalize(a), "canonicalize");
    calls(fs.read_dir(a), "read_dir");
    calls(fs.create_dir_all(a), "create_dir_with");
    calls(
        fs.create_dir_with(a, &windows::DirBuilder::new()),
        "create_dir_with",
    );
    calls(fs.set_times(a, windows::FileTimes::new()), "set_times");
    calls(
        fs.set_times_nofollow(a, windows::FileTimes::new()),
        "set_times_nofollow",
    );
    calls(fs.open(a), "open");
    calls(
        fs.open_with(a, windows::OpenOptions::new().read(true)),
        "open_with",
    );
    calls(fs.create_new(a), "create_new");
    calls(fs.symlink(a, b), "symlink");
    calls(fs.hard_link(a, b), "hard_link");
    calls(fs.copy(a, b), "copy");
    calls(fs.rename(a, b), "rename");
    calls(fs.exchange(a, b), "exchange");
    calls(fs.remove_file(a), "remove_file");
    calls(fs.remove_dir(a), "remove_dir");
    calls(fs.remove_dir_all(a), "remove_dir_all");
    calls(fs.try_lock(a), "try_lock");
    calls(fs.lock(a), "lock");
    calls(fs.try_lock_shared(a), "try_lock_shared");
    calls(fs.lock_shared(a), "lock_shared");
    calls(fs.is_symlink_dir(a), "is_symlink_dir");
    calls(fs.symlink_dir(a, b), "symlink_dir");
    calls(fs.symlink_file(a, b), "symlink_file");
    calls(
        fs.set_permissions(a, windows::Permissions::from_readonly(true)),
        "set_permissions",
    );
    calls(fs.replace(a, b), "replace");
    // Which are missing from what was built before there were any.
    assert_eq!(fs.absolute(a).unwrap_err().kind(), ErrorKind::Unsupported);
    let error = fs.rename_new(a, b).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(fs.rules(), backend::windows::Rules::new());
    assert_eq!(fs.now(), windows::SystemTime::from_filetime(1));
}

#[test]
fn what_entries_give() {
    let value = Arc::new(Value::new(Kind::Dir));
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    assert!(fs.is_dir("/a"));
    assert_eq!(fs.metadata("/a").unwrap().len(), 5);
    calls(fs.open("/a"), "open");
    calls(fs.rename_new("/a", "/b"), "rename_new");
    assert_eq!(fs.now(), unix::SystemTime::from_secs(42));
    let rules = fs.rules();
    assert!(rules.set_created() && !rules.case_sensitive() && !rules.full_case_folding());

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    assert!(fs.metadata(w(r"C:\a")).unwrap().is_dir());
    assert_eq!(fs.now(), windows::SystemTime::from_filetime(43));
    let rules = fs.rules();
    assert!(!rules.nul() && rules.open() && rules.typed());
    calls(fs.absolute(w("a")), "absolute");
    calls(fs.rename_new(w("a"), w("b")), "rename_new");
}

/// What is missing is said, which keeps a vtable in a `const` or a `static` from
/// compiling, see [`FileVTable`].
#[test]
fn entries_that_are_missing() {
    #[track_caller]
    fn missing<T>(build: impl FnOnce() -> T + UnwindSafe, expected: &str) {
        let error = std::panic::catch_unwind(build).map(drop).unwrap_err();
        let message = error
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| error.downcast_ref::<&str>().map(ToString::to_string));
        assert_eq!(message.as_deref(), Some(expected));
    }

    let file = || unsafe { FileVTable::builder(drop_value) };
    missing(|| file().build(), "`read` is not set");
    missing(
        || file().read(|_, _| fail("read")).build(),
        "`read_at` is not set",
    );
    missing(
        || unsafe { backend::unix::VTable::builder(clone, drop_value) }.build(),
        "`rules` is not set",
    );
    missing(
        || unsafe { backend::windows::VTable::builder(clone, drop_value) }.build(),
        "`rules` is not set",
    );
}

#[test]
fn clones_share_what_is_erased() {
    let value = Arc::new(Value::new(Kind::File));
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
    let value = Arc::new(Value::new(Kind::File));
    #[cfg(unix)]
    let native = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    #[cfg(windows)]
    let native = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };

    let fs = terrarium_core::Filesystem::from(native);
    assert!(fs.is_file("a"));
    calls(fs.read("a"), "open");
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
    static FAILS: FileVTable = FILE_BUILDER.build();

    static SOME: FileVTable = FILE_BUILDER
        .read(|_, buf| {
            buf.fill(1);
            Ok(buf.len())
        })
        .metadata(|pointer| Ok(stat(unsafe { get(pointer) })))
        .set_times(|_, times| {
            assert_eq!(times.modified(), Some(unix::SystemTime::from_secs(3)));
            Ok(())
        })
        .build();

    let value = Arc::new(Value::new(Kind::File));
    let mut file = unsafe { File::from_raw(erase(&value), &FAILS) };
    calls(file.read(&mut [0; 2]), "read");
    calls(file.read_at(&mut [0; 2], 0), "read_at");
    calls(file.write(b"a"), "write");
    calls(file.flush(), "flush");
    calls(file.seek(SeekFrom::Start(0)), "seek");
    calls(file.sync_all(), "sync_all");
    calls(file.sync_data(), "sync_data");
    calls(file.set_len(0), "set_len");
    calls(file.raw_metadata(), "metadata");
    calls(file.raw_set_times(Times::new()), "set_times");
    drop(file);

    let mut file = unsafe { File::from_raw(erase(&value), &SOME) };
    let mut buf = [0; 2];
    assert_eq!(file.read(&mut buf).unwrap(), 2);
    assert_eq!(buf, [1, 1]);
    assert_eq!(file.raw_metadata().unwrap().len(), 5);
    file.raw_set_times(Times::new().with_modified(Some(unix::SystemTime::from_secs(3))))
        .unwrap();
    calls(file.write(b"a"), "write");
    drop(file);
    assert_eq!(Arc::strong_count(&value), 1);
}

/// A file from before there was an entry for its permissions says that they
/// can't be set, and one with the entry is given what is asked for.
#[test]
fn permissions_of_files() {
    static MISSING: FileVTable = FILE_BUILDER.build();

    static THERE: FileVTable = FILE_BUILDER
        .set_permissions(|_, permissions| {
            let expected = AnyPermissions::from(unix::Permissions::from_mode(0o600));
            assert_eq!(permissions, expected);
            fail("set_permissions")
        })
        .build();

    let value = Arc::new(Value::new(Kind::File));
    let permissions = AnyPermissions::from(unix::Permissions::from_mode(0o600));

    let file = unsafe { File::from_raw(erase(&value), &MISSING) };
    let error = file.raw_set_permissions(permissions).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);

    let file = unsafe { File::from_raw(erase(&value), &THERE) };
    calls(file.raw_set_permissions(permissions), "set_permissions");
}

/// What copies between two files is only given those that have the very same
/// vtable. Anything else is read from one and written to the other, as is what
/// has no entry for it.
#[test]
fn copies_between_files() {
    /// What can be read once, and what can be written to.
    const BUILDER: FileVTableBuilder = FILE_BUILDER
        .read(|pointer, buf| {
            let Some(to) = buf.first_chunk_mut() else {
                return Ok(0);
            };

            match unsafe { get(pointer) }.read.swap(true, Ordering::Relaxed) {
                true => Ok(0),
                false => {
                    *to = *b"abc";
                    Ok(3)
                }
            }
        })
        .write(|_, buf| {
            assert_eq!(buf, b"abc");
            Ok(buf.len())
        });

    static MISSING: FileVTable = BUILDER.build();
    static THERE: FileVTable = BUILDER
        .copy_to(|from, to| {
            let (from, to) = unsafe { (get(from), get(to)) };
            assert_eq!((from.kind, to.kind), (Kind::File, Kind::Other));
            Ok(42)
        })
        .build();
    static OTHER: FileVTable = BUILDER.copy_to(|_, _| fail("copy_to")).build();

    let copy = |from: &'static FileVTable, to: &'static FileVTable| {
        let a = Arc::new(Value::new(Kind::File));
        let b = Arc::new(Value::new(Kind::Other));
        let from = unsafe { File::from_raw(erase(&a), from) };
        let to = unsafe { File::from_raw(erase(&b), to) };
        from.copy_to(&to)
    };

    assert_eq!(copy(&THERE, &THERE).unwrap(), 42);
    assert_eq!(copy(&MISSING, &MISSING).unwrap(), 3);
    assert_eq!(copy(&THERE, &MISSING).unwrap(), 3);
    assert_eq!(copy(&MISSING, &THERE).unwrap(), 3);
    assert_eq!(copy(&THERE, &OTHER).unwrap(), 3);
    calls(copy(&OTHER, &OTHER), "copy_to");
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
        let name = next_name(pointer)?;
        let entry = backend::windows::Entry::new(w(name).into_boxed_slice());

        // One that is read with its attributes.
        if name == "hidden" {
            return Some(Ok(entry.with_attributes(0x22)));
        }

        Some(Ok(entry))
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
    let value = Arc::new(Value::new(Kind::File));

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
    static LINKS: backend::windows::VTable = WINDOWS_BUILDER
        .symlink_metadata(|pointer, _| {
            Ok(windows::Metadata::from_stat(stat(unsafe { get(pointer) })))
        })
        .build();

    let value = Arc::new(Value::new(Kind::Dir));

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
    calls(read(&value, &WINDOWS_FAILS), "symlink_metadata");

    let link = Arc::new(Value::new(Kind::Symlink));
    let expected = windows::FileType::from_kind(Kind::Symlink).with_directory(true);
    assert!(read(&link, &LINKS).unwrap() == expected);
}

/// The attributes of something are what the filesystem says that they are, along
/// with what else is known about it, which is all that there is where it does
/// not say.
#[test]
fn attributes() {
    let of = |kind: Kind| Stat::new(kind, FileId::new(1, 2));
    let made = |stat: Stat| {
        let metadata = windows::Metadata::from_stat(stat);
        assert_eq!(windows::Metadata::from_stat(metadata.stat()), metadata);
        metadata.file_attributes()
    };

    assert_eq!(made(of(Kind::File)), 0x80);
    assert_eq!(made(of(Kind::File).with_only_read(true)), 0x1);
    assert_eq!(made(of(Kind::Dir)), 0x10);
    assert_eq!(made(of(Kind::Symlink)), 0x400);
    assert_eq!(made(of(Kind::Symlink).with_directory(true)), 0x410);

    let said = |attributes| of(Kind::File).with_attributes(Some(attributes));
    assert_eq!(made(said(0x80)), 0x80);
    assert_eq!(made(said(0x22)), 0x22);
    // Whether it can only be read is not up to these.
    assert_eq!(made(said(0x23)), 0x22);
    assert_eq!(made(said(0x80).with_only_read(true)), 0x1);
}

/// The attributes of an entry are what was read, and are looked up if they were
/// not.
#[test]
fn attributes_of_entries() {
    static LINKS: backend::windows::VTable = WINDOWS_BUILDER
        .symlink_metadata(|pointer, _| {
            Ok(windows::Metadata::from_stat(stat(unsafe { get(pointer) })))
        })
        .build();

    let value = Arc::new(Value::new(Kind::Dir));
    let dir = w(r"C:\dir");

    let read = |name, vtable: &'static backend::windows::VTable| {
        let fs = unsafe { windows::Filesystem::from_raw(erase(&value), vtable) };
        let pointer = reader(&value, &[name]);
        let path = windows::Path::new(&dir);
        let mut entries =
            unsafe { windows::ReadDir::from_raw(pointer, &WINDOWS_READ_DIR, path, fs) };
        entries.next().unwrap().unwrap().file_attributes()
    };

    assert_eq!(read("hidden", &WINDOWS_FAILS).unwrap(), 0x22);
    assert_eq!(read("a", &LINKS).unwrap(), 0x10);
    calls(read("a", &WINDOWS_FAILS), "symlink_metadata");
}

/// A lock is what it was made with, until it is dropped, on any thread.
#[test]
fn locks() {
    static VTABLE: LockVTable = unsafe { LockVTable::new(drop_value) };

    let value = Arc::new(Value::new(Kind::File));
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
    let value = Arc::new(Value::new(Kind::File));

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

    static FAILS: FileVTable = FILE_BUILDER.build();
    let file = unsafe { File::from_raw(erase(&value), &FAILS) };
    assert_eq!(format!("{file:?}"), "File { .. }");
}
