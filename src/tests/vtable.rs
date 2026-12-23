//! The vtables behind [`Filesystem`], [`unix::Filesystem`] and
//! [`windows::Filesystem`], the bridges between them, and what [`read_dir`]
//! boxes, which is where the unsafe code is. These are the tests that Miri
//! runs, with `cargo miri test --lib tests::vtable`. Everything is in memory,
//! so all that Miri needs from the system is the time.
//!
//! [`read_dir`]: Filesystem::read_dir

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::Permissions;
use crate::native::{NativeFilesystem, NativeMemory};
#[cfg(unix)]
use crate::unix::{FilesystemExt, PermissionsExt};
use crate::{DirBuilder, FileTimes, Filesystem, Memory, OpenOptions, Real, Staged, unix, windows};

use super::paths;

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

/// The filesystem for this platform, given paths by what the tests erase
/// rather than by a bridge.
fn erased() -> Filesystem {
    #[cfg(unix)]
    return paths::Unix {
        inner: unix::Memory::new().into(),
    }
    .into();
    #[cfg(windows)]
    return paths::Windows {
        inner: windows::Memory::new().into(),
    }
    .into();
}

/// What is staged on top of something that says neither how it treats what
/// platforms differ on nor what time it is, which is one that was made by
/// something older or newer than this, goes by what is usual.
#[test]
#[cfg(feature = "staged")]
fn staged_on_what_says_nothing() {
    use terrarium_core::backend::unix::VTable;

    use crate::erased;

    // SAFETY: What is erased with this is an `unix::Memory`.
    static VTABLE: VTable = unsafe {
        VTable::new(erased::clone::<unix::Memory>, erased::drop::<unix::Memory>)
            .current_dir(|pointer| Ok(erased::get::<unix::Memory>(pointer).current_dir()))
            .metadata(|pointer, path| erased::get::<unix::Memory>(pointer).metadata(path))
            .symlink_metadata(|pointer, path| {
                erased::get::<unix::Memory>(pointer).symlink_metadata(path)
            })
            .read_link(|pointer, path| erased::get::<unix::Memory>(pointer).read_link(path))
            .read_dir(|pointer, path| erased::get::<unix::Memory>(pointer).read_dir(path))
            .open(|pointer, path| erased::get::<unix::Memory>(pointer).open(path))
    };

    let memory = unix::Memory::new();
    memory.put("/file", b"one").unwrap();
    // SAFETY: The vtable is for what this is.
    let base = unsafe { unix::Filesystem::from_raw(erased::into_raw(memory), &VTABLE) };
    assert_eq!((base.rules(), base.now()), (None, None));

    let before = crate::clock::now();
    let staged = unix::Staged::new(base);
    staged
        .create_new("/FILE")
        .unwrap()
        .write_all(b"two")
        .unwrap();
    let read = |fs: &unix::Staged, path: &str| {
        let mut out = String::new();
        fs.open(path).unwrap().read_to_string(&mut out).unwrap();
        out
    };
    assert_eq!(read(&staged, "/file"), "one");
    assert_eq!(read(&staged, "/FILE"), "two");
    assert!(staged.metadata("/FILE").unwrap().modified() > before);

    let again = unix::Staged::new(unix::Filesystem::from(staged));
    assert_eq!(read(&again, "/FILE"), "two");
}

/// Go through every entry of the vtable of `fs` once.
fn every_entry(fs: &Filesystem) {
    let root = fs.current_dir().unwrap();
    fs.set_current_dir(&root).unwrap();
    let p = |name: &str| -> PathBuf { root.join(name) };

    fs.create_dir_all(p("dir")).unwrap();
    fs.create_dir_with(p("built"), DirBuilder::new().recursive(true))
        .unwrap();
    fs.create_new(p("dir/file"))
        .unwrap()
        .write_all(b"hello")
        .unwrap();

    let mut data = String::new();
    fs.open(p("dir/file"))
        .unwrap()
        .read_to_string(&mut data)
        .unwrap();
    assert_eq!(data, "hello");
    let options = OpenOptions::new().append(true).clone();
    fs.open_with(p("dir/file"), &options)
        .unwrap()
        .write_all(b"!")
        .unwrap();
    assert_eq!(fs.metadata(p("dir/file")).unwrap().len(), 6);

    fs.symlink(p("dir/file"), p("link")).unwrap();
    assert!(fs.symlink_metadata(p("link")).unwrap().is_symlink());
    assert_eq!(fs.read_link(p("link")).unwrap(), p("dir/file"));
    assert_eq!(
        fs.canonicalize(p("link")).unwrap(),
        fs.canonicalize(p("dir/file")).unwrap()
    );

    fs.hard_link(p("dir/file"), p("hard")).unwrap();
    fs.copy(p("dir/file"), p("copy")).unwrap();
    fs.rename(p("copy"), p("moved")).unwrap();
    // Windows has nothing that exchanges two files.
    match fs.exchange(p("moved"), p("hard")) {
        Err(error) if cfg!(windows) => assert_eq!(error.kind(), ErrorKind::Unsupported),
        result => result.unwrap(),
    }

    let times = FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1));
    fs.set_times(p("moved"), times).unwrap();
    fs.set_times_nofollow(p("link"), times).unwrap();

    #[cfg(unix)]
    {
        fs.set_permissions(p("moved"), Permissions::from_mode(0o600))
            .unwrap();
        assert!(fs.capabilities(p("moved")).unwrap().is_empty());
    }

    let lock = fs.try_lock(p("lock")).unwrap();
    assert!(lock.is_some());
    drop(lock);
    drop(fs.lock(p("lock")).unwrap());
    let shared = fs.try_lock_shared(p("lock")).unwrap();
    assert!(shared.is_some());
    drop(fs.lock_shared(p("lock")).unwrap());
    drop(shared);

    let entries = fs.read_dir(&root).unwrap();
    assert_eq!(entries.count(), 6);

    for name in ["moved", "hard", "link", "lock"] {
        fs.remove_file(p(name)).unwrap();
    }

    fs.remove_dir(p("built")).unwrap();
    fs.remove_dir_all(p("dir")).unwrap();
    assert_eq!(fs.read_dir(&root).unwrap().count(), 0);
}

/// Like [`every_entry`], for one that behaves like on Unix.
fn every_unix_entry(fs: &unix::Filesystem) {
    fs.set_current_dir(b"/").unwrap();
    assert_eq!(fs.current_dir().unwrap(), unix::Path::new("/"));

    fs.create_dir_all(b"/dir").unwrap();
    fs.create_dir_with(b"/built", unix::DirBuilder::new().recursive(true))
        .unwrap();
    fs.create_new(b"/dir/file")
        .unwrap()
        .write_all(b"hello")
        .unwrap();

    let mut data = Vec::new();
    fs.open(b"/dir/file")
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"hello");
    let options = unix::OpenOptions::new().append(true).clone();
    fs.open_with(b"/dir/file", &options)
        .unwrap()
        .write_all(b"!")
        .unwrap();
    assert_eq!(fs.metadata(b"/dir/file").unwrap().len(), 6);
    assert_eq!(fs.file_name(b"/dir/file").unwrap(), b"file");

    fs.symlink(b"/dir/file", b"/link").unwrap();
    assert!(fs.symlink_metadata(b"/link").unwrap().is_symlink());
    assert_eq!(
        fs.read_link(b"/link").unwrap(),
        unix::Path::new("/dir/file")
    );
    assert_eq!(
        fs.canonicalize(b"/link").unwrap(),
        unix::Path::new("/dir/file")
    );

    fs.hard_link(b"/dir/file", b"/hard").unwrap();
    fs.copy(b"/dir/file", b"/copy").unwrap();
    fs.rename(b"/copy", b"/moved").unwrap();
    fs.exchange(b"/moved", b"/hard").unwrap();

    let times = unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(1));
    fs.set_times(b"/moved", times).unwrap();
    fs.set_times_nofollow(b"/link", times).unwrap();
    fs.set_permissions(b"/moved", unix::Permissions::from_mode(0o600))
        .unwrap();
    assert!(fs.capabilities(b"/moved").unwrap().is_empty());

    assert!(fs.try_lock(b"/lock").unwrap().is_some());
    drop(fs.lock(b"/lock").unwrap());
    assert!(fs.try_lock_shared(b"/lock").unwrap().is_some());
    drop(fs.lock_shared(b"/lock").unwrap());

    assert_eq!(fs.read_dir(b"/").unwrap().count(), 6);

    for name in ["/moved", "/hard", "/link", "/lock"] {
        fs.remove_file(name).unwrap();
    }

    fs.remove_dir(b"/built").unwrap();
    fs.remove_dir_all(b"/dir").unwrap();
    assert_eq!(fs.read_dir(b"/").unwrap().count(), 0);
}

/// Like [`every_entry`], for one that behaves like on Windows.
fn every_windows_entry(fs: &windows::Filesystem) {
    let root = w(r"C:\");
    let p = |name: &str| w(&(String::from(r"C:\") + name));

    fs.set_current_dir(&root).unwrap();
    assert_eq!(fs.current_dir().unwrap(), windows::Path::new(&root));

    fs.create_dir_all(p("dir")).unwrap();
    fs.create_dir_with(p("built"), windows::DirBuilder::new().recursive(true))
        .unwrap();
    fs.create_new(p(r"dir\file"))
        .unwrap()
        .write_all(b"hello")
        .unwrap();

    let mut data = Vec::new();
    fs.open(p(r"dir\file"))
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"hello");
    let options = windows::OpenOptions::new().append(true).clone();
    fs.open_with(p(r"dir\file"), &options)
        .unwrap()
        .write_all(b"!")
        .unwrap();
    assert_eq!(fs.metadata(p(r"dir\file")).unwrap().len(), 6);
    assert_eq!(fs.file_name(p(r"dir\FILE")).unwrap(), w("file"));

    fs.symlink(p(r"dir\file"), p("link")).unwrap();
    fs.symlink_file(p(r"dir\file"), p("file_link")).unwrap();
    fs.symlink_dir(p("dir"), p("dir_link")).unwrap();
    assert!(fs.is_symlink_dir(p("dir_link")).unwrap());
    assert!(!fs.is_symlink_dir(p("file_link")).unwrap());
    assert!(fs.symlink_metadata(p("link")).unwrap().is_symlink());
    assert_eq!(
        fs.read_link(p("link")).unwrap(),
        windows::Path::new(&p(r"dir\file"))
    );
    assert_eq!(
        fs.canonicalize(p("link")).unwrap(),
        fs.canonicalize(p(r"dir\file")).unwrap()
    );

    fs.hard_link(p(r"dir\file"), p("hard")).unwrap();
    fs.copy(p(r"dir\file"), p("copy")).unwrap();
    fs.rename(p("copy"), p("moved")).unwrap();
    let error = fs.exchange(p("moved"), p("hard")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);

    let times = windows::FileTimes::new().set_modified(windows::SystemTime::UNIX_EPOCH);
    fs.set_times(p("moved"), times).unwrap();
    fs.set_times_nofollow(p("link"), times).unwrap();

    assert!(fs.try_lock(p("lock")).unwrap().is_some());
    drop(fs.lock(p("lock")).unwrap());
    assert!(fs.try_lock_shared(p("lock")).unwrap().is_some());
    drop(fs.lock_shared(p("lock")).unwrap());

    assert_eq!(fs.read_dir(&root).unwrap().count(), 8);

    for name in ["moved", "hard", "link", "file_link", "lock"] {
        fs.remove_file(p(name)).unwrap();
    }

    fs.remove_dir(p("dir_link")).unwrap();
    fs.remove_dir(p("built")).unwrap();
    fs.remove_dir_all(p("dir")).unwrap();
    assert_eq!(fs.read_dir(&root).unwrap().count(), 0);
}

/// Every entry is reached through the vtable of each kind of filesystem, and
/// through those that are staged on top of it, which reach the one below
/// through it as well.
#[test]
fn dispatches_every_entry() {
    let fs: Filesystem = Memory::new().into();
    every_entry(&fs);
    every_entry(&Staged::new(fs.clone()).into());
    every_entry(&Staged::new(Staged::new(fs)).into());
    every_entry(&erased());

    let fs: unix::Filesystem = unix::Memory::new().into();
    every_unix_entry(&fs);
    every_unix_entry(&unix::Staged::new(fs.clone()).into());
    every_unix_entry(&unix::Staged::new(unix::Staged::new(fs)).into());

    let fs: windows::Filesystem = windows::Memory::new().into();
    every_windows_entry(&fs);
    every_windows_entry(&windows::Staged::new(fs.clone()).into());
    every_windows_entry(&windows::Staged::new(windows::Staged::new(fs)).into());
}

/// What is erased is shared by its clones, and kept alive by any of them,
/// whether it has a size or not.
#[test]
fn clones_are_shared() {
    let memory = Memory::new();
    memory.put("/file", b"hello").unwrap();
    let a = Filesystem::from(memory);
    let b = a.clone();
    assert!(Filesystem::ptr_eq(&a, &b));
    drop(a);
    assert_eq!(b.read("/file").unwrap(), b"hello");

    let real = Filesystem::from(Real);
    let other = real.clone();
    assert!(Filesystem::ptr_eq(&real, &other));
    assert!(!Filesystem::ptr_eq(&real, &Filesystem::from(Real)));
    assert!(!Filesystem::ptr_eq(&real, &b));
    drop(real);
    drop(other);

    let a = erased();
    let b = a.clone();
    assert!(Filesystem::ptr_eq(&a, &b));
    drop(a);
    b.create_dir_all("/dir").unwrap();
}

/// Like [`clones_are_shared`], for those that behave like on one platform.
#[test]
fn platform_clones_are_shared() {
    let memory = unix::Memory::new();
    memory.put("/file", b"unix").unwrap();
    let a = unix::Filesystem::from(memory);
    let b = a.clone();
    assert!(unix::Filesystem::ptr_eq(&a, &b));
    drop(a);
    assert_eq!(b.metadata("/file").unwrap().len(), 4);

    let staged = unix::Filesystem::from(unix::Staged::new(b.clone()));
    drop(b);
    assert!(staged.metadata("/file").is_ok());

    let memory = windows::Memory::new();
    memory.put(w(r"C:\file"), b"windows").unwrap();
    let a = windows::Filesystem::from(memory);
    let b = a.clone();
    assert!(windows::Filesystem::ptr_eq(&a, &b));
    drop(a);
    assert_eq!(b.metadata(w(r"C:\file")).unwrap().len(), 7);

    let staged = windows::Filesystem::from(windows::Staged::new(b.clone()));
    drop(b);
    assert!(staged.metadata(w(r"C:\file")).is_ok());

    #[cfg(unix)]
    {
        let real = unix::Filesystem::from(unix::Real);
        assert!(unix::Filesystem::ptr_eq(&real, &real.clone()));
        assert!(!unix::Filesystem::ptr_eq(&real, &unix::Real.into()));
    }

    #[cfg(windows)]
    {
        let real = windows::Filesystem::from(windows::Real);
        assert!(windows::Filesystem::ptr_eq(&real, &real.clone()));
        assert!(!windows::Filesystem::ptr_eq(&real, &windows::Real.into()));
    }
}

/// A filesystem for this platform is given paths, and back, as the same one,
/// whichever of them is dropped first.
#[test]
fn bridges_keep_the_same_filesystem() {
    let units = |path: &str| crate::native::path(Path::new(path)).to_path_buf();

    let native = NativeFilesystem::from(NativeMemory::new());
    let paths = Filesystem::from(native.clone());
    paths.create_dir_all("/dir").unwrap();
    let back = NativeFilesystem::from(paths.clone());
    assert!(NativeFilesystem::ptr_eq(&native, &back));
    assert!(native.metadata(units("/dir")).is_ok());
    drop(paths);
    drop(native);
    assert!(back.metadata(units("/dir")).is_ok());

    // Back and forth, with every one of them kept until the end.
    let mut kept = Vec::new();
    let mut fs = Filesystem::from(Memory::new());

    for _ in 0..3 {
        let native = NativeFilesystem::from(fs.clone());
        fs = Filesystem::from(native.clone());
        kept.push((native, fs.clone()));
    }

    for (native, paths) in &kept {
        assert!(Filesystem::ptr_eq(paths, &fs));
        assert!(NativeFilesystem::ptr_eq(native, &kept[0].0));
    }

    drop(fs);
    kept.reverse();
    drop(kept);

    for fs in [Filesystem::from(Memory::new()), Filesystem::from(Real)] {
        let back = Filesystem::from(NativeFilesystem::from(fs.clone()));
        assert!(Filesystem::ptr_eq(&fs, &back));
    }

    let staged = Filesystem::from(Staged::new(Memory::new()));
    let native = NativeFilesystem::from(staged.clone());
    drop(staged);
    native.create_dir_all(units("/staged")).unwrap();
}

/// Clones are used and dropped on other threads at the same time.
#[test]
fn shared_across_threads() {
    let fs = Filesystem::from(Memory::new());
    let unix = unix::Filesystem::from(unix::Memory::new());
    let windows = windows::Filesystem::from(windows::Memory::new());

    let threads = (0..2)
        .map(|n| {
            let (fs, unix, windows) = (fs.clone(), unix.clone(), windows.clone());

            thread::spawn(move || {
                let root = fs.current_dir().unwrap();
                fs.create_dir_all(root.join(format!("{n}"))).unwrap();
                unix.create_dir_all(format!("/{n}")).unwrap();
                windows.create_dir_all(w(&format!(r"C:\{n}"))).unwrap();
                let native = NativeFilesystem::from(fs);
                drop(Filesystem::from(native));
            })
        })
        .collect::<Vec<_>>();

    drop(fs);

    for thread in threads {
        thread.join().unwrap();
    }

    assert_eq!(unix.read_dir(b"/").unwrap().count(), 2);
    assert_eq!(windows.read_dir(w(r"C:\")).unwrap().count(), 2);
}

/// What is read from a directory is dropped part way, and after the
/// filesystem it was read from.
#[test]
fn reading_directories() {
    let fs = Filesystem::from(Memory::new());
    let root = fs.current_dir().unwrap();

    for name in ["a", "b", "c"] {
        fs.create_new(root.join(name)).unwrap();
    }

    let mut entries = fs.read_dir(&root).unwrap();
    entries.next().unwrap().unwrap();
    drop(entries);

    let entries = fs.read_dir(&root).unwrap();
    drop(fs);
    assert_eq!(entries.count(), 3);

    let fs = unix::Filesystem::from(unix::Staged::new(unix::Memory::new()));
    fs.create_new(b"/a").unwrap();
    let mut entries = fs.read_dir(b"/").unwrap();
    entries.next().unwrap().unwrap();
    drop(fs);
    drop(entries);

    let fs = windows::Filesystem::from(windows::Staged::new(windows::Memory::new()));
    fs.create_new(w(r"C:\a")).unwrap();
    let mut entries = fs.read_dir(w(r"C:\")).unwrap();
    entries.next().unwrap().unwrap();
    drop(fs);
    drop(entries);
}
