//! Vtables that are built outside of the crate, with only some of the entries
//! that there are, which is what one looks like that was built before the
//! others were added. Miri runs these.

use std::any::Any;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ptr::NonNull;
use std::sync::Arc;

use terrarium_core::backend::{self, FileVTable, Stat, Times};
use terrarium_core::{File, FileId, Kind, Lock, unix, windows};

/// What is erased, which is kept by as many as there are clones.
struct Value {
    kind: Kind,
}

/// Something that only what makes a filesystem knows about.
#[derive(Debug, PartialEq)]
struct Rules {
    value: u32,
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
    Stat::new(value.kind, FileId::new(1, 2)).with_len(5)
}

unsafe fn provide(_: NonNull<()>, slot: &mut dyn Any) {
    if let Some(slot) = slot.downcast_mut::<Option<Rules>>() {
        *slot = Some(Rules { value: 42 });
    }
}

static UNIX_EMPTY: backend::unix::VTable = unsafe { backend::unix::VTable::new(clone, drop_value) };

static UNIX: backend::unix::VTable = unsafe { backend::unix::VTable::new(clone, drop_value) }
    .provide(provide)
    .metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))))
    .symlink_metadata(|pointer, _| Ok(unix::Metadata::from_stat(stat(unsafe { get(pointer) }))));

static WINDOWS_EMPTY: backend::windows::VTable =
    unsafe { backend::windows::VTable::new(clone, drop_value) };

static WINDOWS: backend::windows::VTable =
    unsafe { backend::windows::VTable::new(clone, drop_value) }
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
    unsupported(fs.set_mode("/a", 0o644));
    unsupported(fs.set_times("/a", unix::FileTimes::new()));
    unsupported(fs.set_times_nofollow("/a", unix::FileTimes::new()));
    unsupported(fs.open("/a"));
    unsupported(fs.open_with("/a", unix::OpenOptions::new().read(true)));
    unsupported(fs.create("/a"));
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
    assert_eq!(fs.provide::<Rules>(), None);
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
    unsupported(fs.create(a));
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
    unsupported(fs.set_only_read(a));
    unsupported(fs.replace(a, b));
    assert_eq!(fs.provide::<Rules>(), None);
}

/// Those that are there are used, whatever else is not.
#[test]
fn entries_that_are_there() {
    let value = Arc::new(Value { kind: Kind::Dir });
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    assert!(fs.is_dir("/a"));
    assert_eq!(fs.metadata("/a").unwrap().len(), 5);
    unsupported(fs.open("/a"));
    assert_eq!(fs.provide::<Rules>(), Some(Rules { value: 42 }));
    assert_eq!(fs.provide::<u32>(), None);

    let fs = unsafe { windows::Filesystem::from_raw(erase(&value), &WINDOWS) };
    assert_eq!(fs.metadata(w(r"C:\a")).unwrap().kind(), Kind::Dir);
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
            assert_eq!(times.modified(), Some(3));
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
    file.raw_set_times(Times::new().with_modified(Some(3)))
        .unwrap();
    unsupported(file.write(b"a"));
    drop(file);
    assert_eq!(Arc::strong_count(&value), 1);
}

/// What is read from a directory is looked up in what it was read from, which
/// it keeps, and a lock is what it was made with.
#[test]
fn directories_and_locks() {
    let value = Arc::new(Value { kind: Kind::File });
    let fs = unsafe { unix::Filesystem::from_raw(erase(&value), &UNIX) };
    let names = [b"a", b"b"].map(|name| {
        let name = name.to_vec().into_boxed_slice();
        Ok((name, unix::FileType::from_kind(Kind::File)))
    });

    let mut entries = unix::ReadDir::new(unix::Path::new("/dir"), names.into_iter(), fs);
    let entry = entries.next().unwrap().unwrap();
    drop(entries);
    assert_eq!(entry.path(), unix::Path::new("/dir/a"));
    assert_eq!(entry.metadata().unwrap().len(), 5);
    drop(entry);
    assert_eq!(Arc::strong_count(&value), 1);

    let lock = Lock::new(value.clone());
    assert_eq!(Arc::strong_count(&value), 2);
    drop(lock);
    assert_eq!(Arc::strong_count(&value), 1);
}
