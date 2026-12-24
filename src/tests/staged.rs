use std::boxed::Box;
use std::collections::BTreeMap;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};

use terrarium_core::backend::AnyPermissions;

use super::erased::Dispatch;
use crate::Permissions;
use crate::file::Io;
use crate::metadata::Stat;
use crate::staged::map_changes;
use crate::time::Times;
#[cfg(unix)]
use crate::unix::{FilesystemExt, PermissionsExt};

use crate::Capabilities;
use crate::unix;
use crate::{
    ApplyError, Change, ChangeKind, Clock, Contents, File, FileTimes, Lock, Metadata, OpenOptions,
    Operation, ReadDir, Reason, Staged,
};

use super::*;

/// What the tests that stage everything need of what stages it.
pub(super) trait Staging: Clone + Send + Sync + 'static {
    /// What it stages on top of, which is the kind of filesystem that it is.
    type Base: Subject;

    /// Whether it behaves like on Windows.
    const WINDOWS: bool = <Self::Base as Subject>::WINDOWS;

    fn stage(base: Self::Base) -> Self;
    /// What is staged, as the kind of filesystem that it stages on top of.
    fn view(&self) -> Self::Base;
    /// What is staged, with paths.
    fn fs(&self) -> Filesystem {
        self.view().paths()
    }
    fn changes(&self) -> io::Result<Vec<Change>>;
    fn operations(&self) -> Vec<Operation>;
    #[allow(clippy::result_large_err, reason = "the same as Staged::apply")]
    fn apply(&self) -> Result<(), ApplyError>;
}

impl Staging for Staged {
    type Base = Filesystem;

    fn stage(base: Filesystem) -> Self {
        Self::new(base)
    }

    fn view(&self) -> Filesystem {
        self.clone().into()
    }

    fn changes(&self) -> io::Result<Vec<Change>> {
        Staged::changes(self)
    }

    fn operations(&self) -> Vec<Operation> {
        Staged::operations(self)
    }

    fn apply(&self) -> Result<(), ApplyError> {
        Staged::apply(self)
    }
}

/// Everything about something that has to be the same after it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    kind: Kind,
    /// The permission bits of a file or a directory, without the write bits
    /// of the group and of others, since those go by the umask, which is not
    /// the same everywhere.
    mode: Option<u32>,
    /// Where it leads if it is a symbolic link.
    data: Vec<u8>,
}

type Tree = BTreeMap<PathBuf, Entry>;

fn link(target: PathBuf) -> Vec<u8> {
    target.into_os_string().into_encoded_bytes()
}

/// Everything in a directory, and the paths of those that are the same file.
fn look(fs: &(impl Clone + Into<Filesystem>), root: &Path) -> (Tree, Vec<Vec<PathBuf>>) {
    try_look(fs, root).unwrap()
}

fn try_look(
    fs: &(impl Clone + Into<Filesystem>),
    root: &Path,
) -> io::Result<(Tree, Vec<Vec<PathBuf>>)> {
    let fs: Filesystem = fs.clone().into();
    let mut tree = Tree::new();
    let mut names = BTreeMap::<_, Vec<_>>::new();
    let mut queue = vec![root.to_owned()];

    while let Some(dir) = queue.pop() {
        for entry in fs.read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = fs.symlink_metadata(&path)?;
            let kind = super::kind(metadata);
            let file_type = entry.file_type()?;
            assert_eq!(
                (
                    file_type.is_file(),
                    file_type.is_dir(),
                    file_type.is_symlink()
                ),
                (kind == Kind::File, kind == Kind::Dir, kind == Kind::Symlink)
            );
            assert_eq!(super::kind(entry.metadata()?), kind);
            assert_eq!(metadata.file_type(), file_type);

            let data = match kind {
                Kind::Dir => {
                    queue.push(path.clone());
                    Vec::new()
                }
                Kind::Symlink => link(fs.read_link(&path)?),
                _ => {
                    let data = fs.read(&path)?;

                    if metadata.len() != data.len() as u64 {
                        return Err(io::Error::other("not the size it should be"));
                    }

                    names.entry(metadata.id()).or_default().push(path.clone());
                    data
                }
            };

            let entry = (
                path,
                Entry {
                    kind,
                    mode: mode(&metadata),
                    data,
                },
            );
            tree.extend([entry]);
        }
    }

    let mut names = names.into_values().collect::<Vec<_>>();
    names.iter_mut().for_each(|names| names.sort());
    names.sort();
    Ok((tree, names))
}

/// The permission bits of a file or a directory, or whether it can only be read
/// where that is all there is.
fn mode(metadata: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    return (metadata.is_file() || metadata.is_dir()).then_some(metadata.mode() & !0o022);
    #[cfg(not(unix))]
    Some(u32::from(metadata.permissions().readonly()))
}

/// Verify that every file in a directory says that it has as many names as it is
/// found by there.
fn counts_names(fs: &(impl Clone + Into<Filesystem>), root: &Path) {
    let fs: Filesystem = fs.clone().into();

    for names in look(&fs, root).1 {
        for name in &names {
            let nlink = Stat::from(fs.symlink_metadata(name).unwrap().into_native()).nlink;
            assert_eq!(nlink, Some(names.len() as u64), "{names:?}");
        }
    }
}

fn entry(contents: &Contents) -> Entry {
    let metadata = contents.metadata();
    let mut data = Vec::new();

    match super::kind(metadata) {
        Kind::Dir => {}
        Kind::Symlink => data = link(contents.target().unwrap()),
        _ => {
            contents.open().unwrap().read_to_end(&mut data).unwrap();
        }
    }

    Entry {
        kind: super::kind(metadata),
        mode: mode(&metadata),
        data,
    }
}

/// Do what the changes say, to verify that they are all there is to it.
fn replay(before: &Tree, changes: &[Change]) -> Tree {
    let gone = changes
        .iter()
        .filter_map(|change| match &change.change {
            ChangeKind::Removed => Some(&change.path),
            ChangeKind::Moved(from) => Some(from),
            _ => None,
        })
        .collect::<Vec<_>>();

    let mut out = before.clone();
    out.retain(|path, _| !gone.iter().any(|gone| path.starts_with(gone)));

    for change in changes {
        let Some(after) = &change.after else {
            assert_eq!(change.change, ChangeKind::Removed);
            let before = entry(change.before.as_ref().unwrap());
            assert_eq!(change.is_file(), before.kind == Kind::File);
            assert_eq!(change.is_dir(), before.kind == Kind::Dir);
            assert_eq!(change.is_symlink(), before.kind == Kind::Symlink);
            continue;
        };

        assert_eq!(
            change.change == ChangeKind::Changed,
            change.before.is_some() && !matches!(change.change, ChangeKind::Moved(..)),
            "{}",
            change.path.display()
        );

        // A directory that is still one keeps what is in it, which has
        // changes of its own.
        let kept = change.change == ChangeKind::Changed
            && change
                .before
                .as_ref()
                .is_some_and(|c| c.metadata().is_dir())
            && after.metadata().is_dir();

        if !kept {
            out.retain(|path, _| !path.starts_with(&change.path));
        }

        out.insert(change.path.clone(), entry(after));

        if let ChangeKind::Moved(from) = &change.change {
            // What is moved can have been given other permission bits.
            let moved = before.get(from).map(|before| Entry {
                mode: entry(after).mode,
                ..before.clone()
            });
            assert_eq!(moved, Some(entry(after)));

            for (path, entry) in before {
                let inside = gone
                    .iter()
                    .any(|gone| *gone != from && gone.starts_with(from) && path.starts_with(gone));

                if path != from && path.starts_with(from) && !inside {
                    let rest = path.strip_prefix(from).unwrap();
                    out.insert(change.path.join(rest), entry.clone());
                }
            }
        }
    }

    out
}

/// Apply what is staged, and verify that it turns out like it looked.
fn applies<S: Staging, F: Clone + Into<Filesystem>>(staged: &S, base: &F, root: &Path) {
    let fs = staged.fs();
    let before = look(base, root);
    let after = look(&fs, root);
    counts_names(&fs, root);
    let changes = staged.changes().unwrap();
    let shown = self::changes(staged);
    let operations = staged.operations();
    let found = replay(&before.0, &changes);
    assert_eq!(found, after.0, "{shown:#?} {operations:#?}");
    assert_eq!(look(base, root), before);

    staged.apply().unwrap();
    assert_eq!(look(base, root), after);
    assert_eq!(look(&fs, root), after);
    counts_names(base, root);
    counts_names(&fs, root);
    assert!(staged.changes().unwrap().is_empty());
    assert!(staged.operations().is_empty());
}

/// Run a test with everything staged, and apply it at the end.
pub(super) fn staged<S: Staging>(base: S::Base, root: &Path, test: fn(&Env<'_>)) {
    let staged = S::stage(base.clone());
    let base = base.paths();

    let env = Env::of(&staged.view(), root);

    test(&env);

    // Locks are not staged.
    let (mut tree, _) = look(&base, env.root);
    tree.remove(&env.path("lock"));
    assert!(tree.is_empty());

    applies(&staged, &base, env.root);
}

/// Run a test where what has been done is applied before anything else, as long
/// as nothing is being written to, so that all that is staged is on top of things
/// in the base.
pub(super) fn stepwise<S: Staging>(base: S::Base, root: &Path, test: fn(&Env<'_>)) {
    let staged = S::stage(base.clone());
    let base = base.paths();

    let fs: Filesystem = Stepwise {
        view: staged.fs(),
        staged: staged.clone(),
        base: base.clone(),
        root: root.to_path_buf(),
        open: Arc::new(()),
        applying: Mutex::new(()),
    }
    .into();

    test(&Env {
        fs,
        root,
        windows: S::WINDOWS,
        unix: staged.view().unix(),
    });

    applies(&staged, &base, root);
}

struct Stepwise<S> {
    staged: S,
    /// What is staged, with paths.
    view: Filesystem,
    base: Filesystem,
    root: PathBuf,
    /// Shared with every file that is open for writing.
    open: Arc<()>,
    applying: Mutex<()>,
}

impl<S: Staging> From<Stepwise<S>> for Filesystem {
    fn from(value: Stepwise<S>) -> Self {
        super::erased::erase(value)
    }
}

impl<S: Staging> Stepwise<S> {
    fn fs(&self) -> &Filesystem {
        let _guard = self.applying.lock().unwrap();

        if Arc::strong_count(&self.open) == 1 && !self.staged.operations().is_empty() {
            applies(&self.staged, &self.base, &self.root);
        }

        &self.view
    }
}

/// A file which is open for writing, which stops what is staged from being
/// applied until it is closed.
struct Writing {
    file: File,
    _open: Arc<()>,
}

impl Io for Writing {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(buf)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.file.read_at(buf, offset)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        (&self.file).write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        (&self.file).flush()
    }

    fn seek(&self, pos: io::SeekFrom) -> io::Result<u64> {
        (&self.file).seek(pos)
    }

    fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }

    fn metadata(&self) -> io::Result<Stat> {
        crate::file::stat(&self.file)
    }

    fn set_times(&self, times: Times) -> io::Result<()> {
        crate::file::stamp(&self.file, times)
    }

    fn set_permissions(&self, permissions: AnyPermissions) -> io::Result<()> {
        self.file.raw_set_permissions(permissions)
    }
}

impl<S: Staging> Dispatch for Stepwise<S> {
    fn current_dir(&self) -> io::Result<PathBuf> {
        self.fs().current_dir()
    }

    fn set_current_dir(&self, path: &Path) -> io::Result<()> {
        self.fs().set_current_dir(path)
    }

    #[cfg(unix)]
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        self.fs().capabilities(path)
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.fs().metadata(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.fs().symlink_metadata(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.fs().read_link(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.fs().canonicalize(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
        self.fs().read_dir(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.fs().create_dir_all(path)
    }

    fn create_dir_with(&self, path: &Path, builder: &crate::DirBuilder) -> io::Result<()> {
        self.fs().create_dir_with(path, builder)
    }

    fn set_permissions(&self, path: &Path, permissions: Permissions) -> io::Result<()> {
        self.fs().set_permissions(path, permissions)
    }

    fn set_times(&self, path: &Path, times: FileTimes) -> io::Result<()> {
        self.fs().set_times(path, times)
    }

    fn set_times_nofollow(&self, path: &Path, times: FileTimes) -> io::Result<()> {
        self.fs().set_times_nofollow(path, times)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        self.fs().open(path)
    }

    fn open_with(&self, path: &Path, options: &OpenOptions) -> io::Result<File> {
        let file = self.fs().open_with(path, options)?;

        if !options.native().writes() {
            return Ok(file);
        }

        let _open = self.open.clone();
        Ok(crate::file::erase(Writing { file, _open }))
    }

    fn create_new(&self, path: &Path) -> io::Result<File> {
        let file = self.fs().create_new(path)?;
        let _open = self.open.clone();
        Ok(crate::file::erase(Writing { file, _open }))
    }

    fn symlink(&self, target: &Path, path: &Path) -> io::Result<()> {
        self.fs().symlink(target, path)
    }

    fn hard_link(&self, original: &Path, path: &Path) -> io::Result<()> {
        self.fs().hard_link(original, path)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.fs().copy(from, to)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.fs().rename(from, to)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.fs().rename_new(from, to)
    }

    fn exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.fs().exchange(a, b)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.fs().remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.fs().remove_dir(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.fs().remove_dir_all(path)
    }

    fn try_lock(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.fs().try_lock(path)
    }

    fn lock(&self, path: &Path) -> io::Result<Lock> {
        self.fs().lock(path)
    }

    fn try_lock_shared(&self, path: &Path) -> io::Result<Option<Lock>> {
        self.fs().try_lock_shared(path)
    }

    fn lock_shared(&self, path: &Path) -> io::Result<Lock> {
        self.fs().lock_shared(path)
    }
}

/// A time this many seconds after the Unix epoch.
fn secs(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

/// A path in a [`Memory`], see [`native`].
fn p(path: &str) -> &'static Path {
    Box::leak(native(path).into_boxed_path())
}

/// A base with the given files in it, which contain their own paths.
fn with(files: &[&str]) -> (Memory, Staged) {
    let base = Memory::new();

    for path in files {
        base.put(path, path.as_bytes()).unwrap();
    }

    let staged = Staged::new(base.clone());
    (base, staged)
}

/// What changes, with a letter for how and what something was moved from.
fn changes<S: Staging>(fs: &S) -> Vec<String> {
    let changes = fs.changes().unwrap().into_iter();

    changes
        .map(|change| {
            let path = change.path.display();

            match change.change {
                ChangeKind::Created => format!("+ {path}"),
                ChangeKind::Changed => format!("~ {path}"),
                ChangeKind::Removed => format!("- {path}"),
                ChangeKind::Moved(from) => format!("{} > {path}", from.display()),
            }
        })
        .collect()
}

fn write(fs: &(impl Clone + Into<Filesystem>), path: &str, data: &str) {
    let fs: Filesystem = fs.clone().into();
    let mut file = fs.create_new(p(path)).unwrap();
    file.write_all(data.as_bytes()).unwrap();
    file.flush().unwrap();
}

#[test]
fn shows_net_effect() {
    let (base, fs) = with(&["/dir/a", "/dir/b", "/dir/c", "/dir/sub/d"]);
    assert!(changes(&fs).is_empty());

    // Through a temporary file, with and without there being something there.
    for path in ["/dir/a", "/dir/new"] {
        write(&fs, "/dir/.tmp", "new");
        fs.rename(p("/dir/.tmp"), p(path)).unwrap();
    }

    assert_eq!(changes(&fs), natives(["~ /dir/a", "+ /dir/new"]));

    let all = fs.changes().unwrap();
    let read = |contents: &Option<Contents>| {
        let mut out = String::new();
        let contents = contents.as_ref()?;
        contents.open().unwrap().read_to_string(&mut out).unwrap();
        Some(out)
    };
    assert_eq!(read(&all[0].before).as_deref(), Some("/dir/a"));
    assert_eq!(read(&all[0].after).as_deref(), Some("new"));
    assert_eq!(read(&all[1].before), None);
    assert!(all[1].is_file());

    // Back to what it was, even though it is another file.
    fs.remove_file(p("/dir/a")).unwrap();
    write(&fs, "/dir/a", "/dir/a");
    fs.remove_file(p("/dir/new")).unwrap();
    assert!(changes(&fs).is_empty());

    // Those that are in what has been moved are by themselves.
    fs.rename(p("/dir"), p("/to")).unwrap();
    assert_eq!(changes(&fs), natives(["/dir > /to"]));
    fs.remove_file(p("/to/b")).unwrap();
    fs.rename(p("/to/c"), p("/c")).unwrap();
    write(&fs, "/to/new", "");
    let expected = natives(["/dir/c > /c", "- /dir/b", "/dir > /to", "+ /to/new"]);
    assert_eq!(changes(&fs), expected);

    // A file that has a new name as well was not moved.
    fs.hard_link(p("/c"), p("/link")).unwrap();
    let expected = natives([
        "/dir/c > /c",
        "- /dir/b",
        "+ /link",
        "/dir > /to",
        "+ /to/new",
    ]);
    assert_eq!(changes(&fs), expected);

    applies(&fs, &base, p("/"));
}

/// Something is taken out of a directory, and ends up with the same path again
/// since what it was put in replaces that directory.
#[test]
fn shows_moves_to_the_same_path() {
    let (base, fs) = with(&["/a/x", "/d/c/y", "/d/z"]);
    fs.rename(p("/d/c"), p("/a/c")).unwrap();
    fs.rename(p("/d"), p("/b")).unwrap();
    fs.rename(p("/a"), p("/d")).unwrap();
    assert_eq!(changes(&fs), natives(["/d > /b", "/a > /d", "/d/c > /d/c"]));
    applies(&fs, &base, p("/"));
    assert_eq!(
        walked(base.clone(), "/"),
        [p("/b/z"), p("/d/c/y"), p("/d/x")]
    );
}

#[test]
// Windows can not exchange.
#[cfg(unix)]
fn shows_replaced_directories() {
    let (base, fs) = with(&["/current/a", "/current/b", "/current/same", "/staging/x"]);

    fs.create_dir_all(p("/staging/new")).unwrap();
    write(&fs, "/staging/new/a", "new");
    write(&fs, "/staging/new/c", "c");
    write(&fs, "/staging/new/same", "/current/same");
    fs.exchange(p("/staging/new"), p("/current")).unwrap();

    // The other one still is there.
    let expected = natives([
        "+ /current",
        "+ /current/a",
        "+ /current/c",
        "+ /current/same",
        "/current > /staging/new",
    ]);
    assert_eq!(changes(&fs), expected);

    fs.remove_dir_all(p("/staging/new")).unwrap();
    let expected = natives(["~ /current/a", "- /current/b", "+ /current/c"]);
    assert_eq!(changes(&fs), expected);
    applies(&fs, &base, p("/"));
}

#[test]
// Windows can not exchange.
#[cfg(unix)]
fn does_not_read() {
    let (base, fs) = with(&["/a/b/c", "/a/d", "/e"]);

    fs.rename(p("/a"), p("/x")).unwrap();
    fs.hard_link(p("/x/d"), p("/d")).unwrap();
    fs.copy(p("/x/d"), p("/f")).unwrap();
    fs.exchange(p("/x/b"), p("/e")).unwrap();
    fs.remove_dir_all(p("/x")).unwrap();
    assert_eq!(
        changes(&fs),
        natives(["- /a", "/a/d > /d", "/a/b > /e", "+ /f"])
    );
    assert!(base.opened().is_empty());

    fs.apply().unwrap();
    let left = ["/d", "/e/c", "/f"].map(native);
    assert_eq!(walked(base.clone(), "/"), left);
}

#[test]
fn reads_from_elsewhere() {
    let (base, fs) = with(&[]);
    let reads = Arc::new(Mutex::new(0));

    let read = {
        let (elsewhere, reads) = (fs.base().clone(), reads.clone());

        Arc::new(move || {
            *reads.lock().unwrap() += 1;
            elsewhere.read(p("/archive"))
        })
    };

    base.put("/archive", b"data").unwrap();
    fs.create_from(p("/a"), 4, read).unwrap();
    #[cfg(unix)]
    fs.set_permissions(p("/a"), Permissions::from_mode(0o755))
        .unwrap();
    let metadata = fs.metadata(p("/a")).unwrap();
    #[cfg(unix)]
    assert!(metadata.executable());
    assert_eq!(metadata.len(), 4);

    fs.rename(p("/a"), p("/b")).unwrap();
    fs.copy(p("/b"), p("/c")).unwrap();
    assert_eq!(changes(&fs).len(), 2);
    assert_eq!(*reads.lock().unwrap(), 0);

    fn read_contents(fs: &(impl Clone + Into<Filesystem>), path: &str) -> Vec<u8> {
        let fs: Filesystem = fs.clone().into();
        fs.read(p(path)).unwrap()
    }
    assert_eq!(read_contents(&fs, "/b"), b"data");
    assert_eq!(*reads.lock().unwrap(), 1);

    fs.apply().unwrap();

    for path in ["/b", "/c"] {
        assert_eq!(read_contents(&base, path), b"data");
        #[cfg(unix)]
        assert!(base.metadata(p(path)).unwrap().executable());
    }
}

/// Whether anything is where something is moved to is up to what is staged,
/// and to what is below where nothing is staged.
#[test]
fn renames_to_new() {
    let (base, fs) = with(&["/a", "/below", "/gone"]);
    let kind = |from: &str, to: &str| {
        let result = fs.rename_new(p(from), p(to));
        result.map_err(|error| error.kind())
    };

    fs.create_new(p("/staged")).unwrap();
    fs.remove_file(p("/gone")).unwrap();

    assert_eq!(kind("/a", "/below"), Err(AlreadyExists));
    assert_eq!(kind("/a", "/staged"), Err(AlreadyExists));
    assert_eq!(kind("/gone", "/new"), Err(NotFound));
    assert_eq!(changes(&fs).len(), 2);

    kind("/a", "/gone").unwrap();
    kind("/staged", "/a").unwrap();
    assert!(base.metadata(p("/below")).is_ok());

    fs.apply().unwrap();
    assert_eq!(base.metadata(p("/a")).unwrap().len(), 0);
    assert!(base.metadata(p("/gone")).unwrap().len() > 0);
    assert!(base.metadata(p("/staged")).is_err());
}

/// Another name of the same file is not in the way on Windows, whether it is
/// below or staged, and only the name that is moved is gone once it is applied.
#[test]
fn windows_renames_to_new_by_another_name() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn names(fs: &windows::Filesystem) -> Vec<Vec<u16>> {
        let entries = fs.read_dir(w(r"C:\")).unwrap();
        let mut names = entries
            .map(|entry| entry.unwrap().file_name().to_vec())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    // Whether the other name is below, and what it is called by.
    for (below, to) in [(true, "b"), (true, "B"), (false, "b"), (false, "B")] {
        let base = windows::Memory::new_ntfs();
        base.put(w(r"C:\a"), b"hello").unwrap();
        base.put(w(r"C:\other"), b"hello").unwrap();
        let id = base.metadata(w(r"C:\a")).unwrap().id();

        if below {
            base.hard_link(w(r"C:\a"), w(r"C:\b")).unwrap();
        }

        let staged = windows::Staged::new(base.clone());

        if !below {
            staged.hard_link(w(r"C:\a"), w(r"C:\b")).unwrap();
        }

        let error = staged.rename_new(w(r"C:\a"), w(r"C:\other")).unwrap_err();
        assert_eq!(error.kind(), AlreadyExists);
        staged
            .rename_new(w(r"C:\a"), w(&format!(r"C:\{to}")))
            .unwrap();

        let expected = [w(to), w("other")];
        assert_eq!(names(&staged.clone().into()), expected);
        assert_eq!(base.metadata(w(r"C:\a")).unwrap().id(), id);

        staged.apply().unwrap();
        assert_eq!(names(&base.clone().into()), expected);
        let metadata = base.metadata(w(r"C:\b")).unwrap();
        assert_eq!((metadata.id(), metadata.len()), (id, 5));
        assert_eq!(metadata.stat().nlink(), Some(1));
    }
}

/// Something that takes the place of something else is made beside it and
/// moved over it once everything else is in place. However far applying gets,
/// what is there is either what was there or all of what is staged, and never
/// nothing or a part of it. This is what writing to a temporary file and moving
/// it over the other one was for, even though that is not what is done.
#[test]
fn replaces_at_once() {
    fn stage(fs: &Staged) -> File {
        let mut a = fs.create_new(p("/dir/tmp")).unwrap();
        a.write_all(b"one").unwrap();
        a.write_all(b"two").unwrap();
        fs.rename(p("/dir/tmp"), p("/dir/a")).unwrap();
        a.write_all(b"three").unwrap();
        fs.create_dir_all(p("/x/y")).unwrap();
        a
    }

    let (base, fs) = with(&["/dir/a"]);
    drop(stage(&fs));

    let expected = fs.operations();
    let shown = expected.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        shown,
        natives([
            "creating /dir/.terrarium-0",
            "creating /x",
            "creating /x/y",
            "moving /dir/.terrarium-0 to /dir/a",
        ])
    );

    // However far it gets, everything before that has been done.
    for done in 0..expected.len() {
        let (base, fs) = with(&["/dir/a"]);
        let mut a = stage(&fs);

        // Writing what is created counts as well.
        let after = if done == 0 { 0 } else { done + 1 };
        _ = base.fail(after, 1);
        let error = fs.apply().unwrap_err();
        assert!(matches!(&error.reason, Reason::Failed(e) if e.kind() == StorageFull));
        assert_eq!(error.operation, expected[done]);
        assert_eq!(error.applied, expected[..done]);

        assert_eq!(base.read_to_string(p("/dir/a")).unwrap(), "/dir/a");

        // There is nothing left of it.
        assert!(fs.operations().is_empty());
        assert_eq!(look(&fs, p("/")), look(&base, p("/")));
        assert!(a.write_all(b"more").is_err());
        assert!(a.set_len(0).is_err());
    }

    applies(&fs, &base, p("/"));
    assert_eq!(base.read_to_string(p("/dir/a")).unwrap(), "onetwothree");
}

#[test]
fn temporary_names_take_a_prefix() {
    let (base, fs) = with(&["/dir/a", "/dir/.own-0"]);
    let fs = fs.with_temporary_prefix(".own-").unwrap();
    fs.remove_file(p("/dir/a")).unwrap();
    write(&fs, "/dir/a", "new");
    // Staged rather than below, which takes the name all the same.
    write(&fs, "/dir/.own-1", "staged");

    let shown = fs
        .operations()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();

    assert_eq!(
        shown,
        natives([
            "creating /dir/.own-1",
            "creating /dir/.own-2",
            "moving /dir/.own-2 to /dir/a",
        ])
    );

    fs.apply().unwrap();

    assert_eq!(base.read_to_string(p("/dir/a")).unwrap(), "new");
    assert_eq!(
        base.read_to_string(p("/dir/.own-0")).unwrap(),
        "/dir/.own-0"
    );
    assert_eq!(base.read_to_string(p("/dir/.own-1")).unwrap(), "staged");
    assert!(base.metadata(p("/dir/.own-2")).is_err());
}

#[test]
fn unix_temporary_names_take_a_prefix() {
    let base = unix::Memory::new();
    base.create_new(b"/a").unwrap();
    base.create_new(b"/.own\xff0").unwrap();

    let staged = unix::Staged::new(base.clone())
        .with_temporary_prefix(b".own\xff")
        .unwrap();
    staged.remove_file(b"/a").unwrap();
    staged.create_new(b"/a").unwrap().write_all(b"new").unwrap();

    let operations = staged.operations();
    assert_eq!(operations[0].path().as_bytes(), b"/.own\xff1");
    staged.apply().unwrap();
    assert_eq!(base.metadata(b"/a").unwrap().len(), 3);
    assert_eq!(base.metadata(b"/.own\xff0").unwrap().len(), 0);
    assert!(base.metadata(b"/.own\xff1").is_err());

    for prefix in [&b"a/"[..], b"../", b"a\0"] {
        let staged = unix::Staged::new(base.clone());
        let Err(error) = staged.with_temporary_prefix(prefix) else {
            panic!("{prefix:?} is not part of a name");
        };
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn windows_temporary_names_take_a_prefix() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    // Not valid UTF-16, which is kept as it is.
    let prefix = [0x2e, 0xd800];
    let numbered = |n: &str| [w(r"C:\"), prefix.to_vec(), w(n)].concat();

    let base = windows::Memory::new();
    base.create_new(w(r"C:\a")).unwrap();
    base.create_new(numbered("0")).unwrap();

    let staged = windows::Staged::new(base.clone())
        .with_temporary_prefix(prefix)
        .unwrap();
    staged.remove_file(w(r"C:\a")).unwrap();
    staged
        .create_new(w(r"C:\a"))
        .unwrap()
        .write_all(b"new")
        .unwrap();

    assert_eq!(staged.operations()[0].path().as_wide(), numbered("1"));
    staged.apply().unwrap();
    assert_eq!(base.metadata(w(r"C:\a")).unwrap().len(), 3);
    assert_eq!(base.metadata(numbered("0")).unwrap().len(), 0);
    assert!(base.metadata(numbered("1")).is_err());

    for (prefix, kind) in [
        (r"a\", ErrorKind::InvalidFilename),
        ("a/", ErrorKind::InvalidFilename),
        ("a:", ErrorKind::Unsupported),
    ] {
        let staged = windows::Staged::new(base.clone());
        let Err(error) = staged.with_temporary_prefix(w(prefix)) else {
            panic!("{prefix:?} is not part of a name");
        };
        assert_eq!(error.kind(), kind);
    }
}

/// A lock is on what is below, so on Windows it keeps that from being read and
/// replaced, but has nothing to do with what has been staged.
#[test]
fn locked_below_on_windows() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn read(fs: &windows::Filesystem) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        fs.open(w(r"C:\file"))?.read_to_end(&mut data)?;
        Ok(data)
    }

    let base = windows::Memory::new_ntfs();
    base.put(w(r"C:\file"), b"hello").unwrap();
    let staged = windows::Staged::new(base.clone());
    let fs = windows::Filesystem::from(staged.clone());
    let below = windows::Filesystem::from(base);
    let append = windows::OpenOptions::new().append(true).clone();

    let lock = staged.lock(w(r"C:\file")).unwrap();
    assert_eq!(read(&fs).unwrap_err().raw_os_error(), Some(33));

    // What is there has to be read to have something to write to.
    let mut file = staged.open_with(w(r"C:\file"), &append).unwrap();
    assert_eq!(file.write(b"!").unwrap_err().raw_os_error(), Some(33));
    drop(lock);
    file.write_all(b"!").unwrap();

    let lock = staged.lock(w(r"C:\file")).unwrap();
    assert_eq!(read(&fs).unwrap(), b"hello!");
    file.write_all(b"!").unwrap();

    let error = staged.apply().unwrap_err();
    let Reason::Failed(error) = error.reason else {
        panic!("nothing was changed in the meantime");
    };
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    drop(lock);
    assert_eq!(read(&below).unwrap(), b"hello");

    // What is shared can be read, and so be staged, but not be replaced.
    let base = windows::Memory::new_ntfs();
    base.put(w(r"C:\file"), b"hello").unwrap();
    let staged = windows::Staged::new(base.clone());
    let fs = windows::Filesystem::from(staged.clone());
    let lock = staged.lock_shared(w(r"C:\file")).unwrap();
    assert!(base.try_lock(w(r"C:\file")).unwrap().is_none());
    assert_eq!(read(&fs).unwrap(), b"hello");
    let mut file = staged.open_with(w(r"C:\file"), &append).unwrap();
    file.write_all(b"!").unwrap();
    assert_eq!(read(&fs).unwrap(), b"hello!");

    let error = staged.apply().unwrap_err();
    let Reason::Failed(error) = error.reason else {
        panic!("nothing was changed in the meantime");
    };
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    drop(lock);
}

#[test]
fn writes_to_what_is_below() {
    let (base, fs) = with(&["/dir/a", "/dir/b"]);
    let append = OpenOptions::new().append(true).clone();

    for data in ["+", "-"] {
        let mut file = fs.open_with(p("/dir/a"), &append).unwrap();
        file.write_all(data.as_bytes()).unwrap();
    }

    // What is there is read once, to have something to write to.
    assert_eq!(base.opened(), [p("/dir/a")]);
    assert_eq!(changes(&fs), natives(["~ /dir/a"]));
    assert_eq!(fs.read_to_string(p("/dir/a")).unwrap(), "/dir/a+-");
    assert_eq!(base.read_to_string(p("/dir/a")).unwrap(), "/dir/a");

    applies(&fs, &base, p("/"));
    assert_eq!(base.read_to_string(p("/dir/a")).unwrap(), "/dir/a+-");
    assert_eq!(base.read_to_string(p("/dir/b")).unwrap(), "/dir/b");
}

/// Stage something, let something else happen, and then try to apply it.
#[track_caller]
fn conflict(stage: fn(&Staged), meanwhile: fn(&Memory), changed: &str) {
    let files = ["/dir/a", "/dir/sub/b", "/other"];
    let (base, fs) = with(&files);
    write(&fs, "/first", "");
    stage(&fs);
    meanwhile(&base);
    let before = look(&base, p("/"));

    let ApplyError {
        reason, applied, ..
    } = fs.apply().unwrap_err();

    assert!(
        matches!(&reason, Reason::Changed(path) if path == p(changed)),
        "{reason}"
    );
    assert!(applied.is_empty());
    assert_eq!(look(&base, p("/")), before);

    // Nor is anything lost if it happens after it has started, which is noticed
    // by whatever comes after that and depends on what it changed. Every step
    // here changes the base once.
    let (base, fs) = with(&files);
    write(&fs, "/first", "");
    stage(&fs);
    let operations = fs.operations();
    let first = operations.iter().position(|op| op.path() == p("/first"));
    let first = first.unwrap();
    base.later(first, meanwhile);

    match fs.apply() {
        Err(error) => assert!(matches!(error.reason, Reason::Changed(..)), "{error}"),
        // Nothing comes after it.
        Ok(()) => assert_eq!(first + 1, operations.len(), "{operations:?}"),
    }
}

#[test]
fn detects_conflicts() {
    let write_a = |fs: &Memory| fs.put("/dir/a", b"saved").unwrap();

    conflict(|fs| fs.remove_file(p("/dir/a")).unwrap(), write_a, "/dir/a");
    conflict(
        |fs| fs.remove_dir_all(p("/dir")).unwrap(),
        write_a,
        "/dir/a",
    );
    conflict(
        |fs| fs.copy(p("/dir/a"), p("/copy")).unwrap(),
        write_a,
        "/dir/a",
    );
    conflict(
        |fs| {
            let options = OpenOptions::new().append(true).clone();
            fs.open_with(p("/dir/a"), &options)
                .unwrap()
                .write_all(b"+")
                .unwrap();
        },
        write_a,
        "/dir/a",
    );
    conflict(
        |fs| fs.rename(p("/other"), p("/dir/a")).unwrap(),
        write_a,
        "/dir/a",
    );

    // Something that was not there before.
    conflict(
        |fs| fs.remove_dir_all(p("/dir")).unwrap(),
        |fs| fs.put("/dir/sub/new", b"saved").unwrap(),
        "/dir/sub",
    );
    conflict(
        |fs| fs.rename(p("/other"), p("/new")).unwrap(),
        |fs| fs.put("/new", b"saved").unwrap(),
        "/new",
    );
    conflict(
        |fs| fs.rename_new(p("/other"), p("/new")).unwrap(),
        |fs| fs.put("/new", b"saved").unwrap(),
        "/new",
    );
    conflict(
        |fs| fs.create_dir_all(p("/new")).unwrap(),
        |fs| fs.put("/new/saved", b"").unwrap(),
        "/new",
    );

    // The same contents in another file, and another directory.
    conflict(
        |fs| fs.remove_file(p("/dir/a")).unwrap(),
        |fs| {
            fs.remove_file(p("/dir/a")).unwrap();
            fs.put("/dir/a", b"/dir/a").unwrap();
        },
        "/dir/a",
    );
    conflict(
        |fs| write(fs, "/dir/new", ""),
        |fs| {
            fs.rename(p("/dir"), p("/moved")).unwrap();
            fs.symlink(p("/moved"), p("/dir")).unwrap();
        },
        "/dir",
    );
}

/// Permission bits that are set rely on what they were.
#[cfg(unix)]
#[test]
fn detects_mode_conflicts() {
    conflict(
        |fs| {
            fs.set_permissions(p("/dir/a"), Permissions::from_mode(0o600))
                .unwrap()
        },
        |fs| {
            fs.set_permissions(p("/dir/a"), Permissions::from_mode(0o640))
                .unwrap()
        },
        "/dir/a",
    );
    conflict(
        |fs| {
            fs.set_permissions(p("/dir/sub"), Permissions::from_mode(0o700))
                .unwrap()
        },
        |fs| {
            fs.set_permissions(p("/dir/sub"), Permissions::from_mode(0o750))
                .unwrap()
        },
        "/dir/sub",
    );
}

/// What is set through an open file is shown and applied like what is set by
/// path, on the file itself, whatever it is called and whatever took its name.
#[test]
fn stages_open_permissions() {
    let base = unix::Memory::new();

    for path in [
        b"/read".as_slice(),
        b"/write",
        b"/gone",
        b"/taken",
        b"/secret",
    ] {
        base.put(path, b"below").unwrap();
    }

    let staged = unix::Staged::new(base.clone());
    let write = unix::OpenOptions::new().write(true).clone();
    let read = staged.open(b"/read").unwrap();
    let written = staged.open_with(b"/write", &write).unwrap();
    let gone = staged.open(b"/gone").unwrap();
    let taken = staged.open_with(b"/taken", &write).unwrap();
    let new = staged.create_new(b"/new").unwrap();

    staged.rename(b"/read", b"/moved").unwrap();
    staged.remove_file(b"/gone").unwrap();
    staged.remove_file(b"/taken").unwrap();
    staged.symlink(b"/secret", b"/taken").unwrap();

    for file in [&read, &written, &gone, &taken, &new] {
        file.raw_set_permissions(unix::Permissions::from_mode(0o600).into())
            .unwrap();
        assert_eq!(crate::file::stat(file).unwrap().mode, Some(0o600));
    }

    let mode = |path: &[u8]| base.metadata(path).unwrap().permissions().mode();
    assert_eq!((mode(b"/read"), mode(b"/write")), (0o644, 0o644));

    let changes = staged.changes().unwrap();
    let changed = changes
        .iter()
        .map(|change| change.path.clone().into_vec())
        .collect::<Vec<_>>();
    assert!(changed.contains(&b"/write".to_vec()));
    assert!(!changed.contains(&b"/secret".to_vec()));

    let mut set = staged
        .operations()
        .iter()
        .filter(|operation| operation.name() == "set_permissions")
        .map(|operation| operation.permissions().unwrap().mode())
        .collect::<Vec<_>>();
    set.dedup();
    assert_eq!(set, [0o600]);

    staged.apply().unwrap();

    for path in [b"/moved".as_slice(), b"/write", b"/new"] {
        assert_eq!(mode(path), 0o600);
    }

    assert_eq!(mode(b"/secret"), 0o644);
    assert!(base.metadata(b"/gone").is_err());
}

/// When something was modified relies on what it was.
#[test]
fn detects_modified_conflicts() {
    conflict(
        |fs| {
            fs.set_times(p("/dir/a"), FileTimes::new().set_modified(secs(1)))
                .unwrap()
        },
        |fs| {
            fs.set_times(p("/dir/a"), FileTimes::new().set_modified(secs(2)))
                .unwrap()
        },
        "/dir/a",
    );
}

/// Modified times that are set are shown, and are set after everything else
/// that would change them, before permission bits.
#[test]
fn stages_modified_times() {
    const T: unix::SystemTime = unix::SystemTime::from_secs(1);

    let base = unix::Memory::new();
    for path in [b"/dir/a".as_slice(), b"/b", b"/c", b"/same", b"/written"] {
        base.put(path, path).unwrap();
    }
    let same = base.metadata(b"/same").unwrap().modified();

    let fs = unix::Staged::new(base.clone());
    fs.set_times(b"/dir/a", unix::FileTimes::new().set_modified(T))
        .unwrap();
    fs.set_permissions(b"/dir/a", unix::Permissions::from_mode(0o600))
        .unwrap();
    fs.create_new(b"/dir/new")
        .unwrap()
        .write_all(b"new")
        .unwrap();
    fs.set_times(
        b"/dir",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(2)),
    )
    .unwrap();
    fs.rename(b"/b", b"/moved").unwrap();
    fs.set_times(
        b"/moved",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(3)),
    )
    .unwrap();
    fs.copy(b"/c", b"/copy").unwrap();
    fs.set_times(
        b"/copy",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(4)),
    )
    .unwrap();
    fs.create_new(b"/made").unwrap().write_all(b"made").unwrap();
    fs.set_times(
        b"/made",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(5)),
    )
    .unwrap();
    fs.create_dir_all(b"/sub").unwrap();
    fs.set_times(
        b"/sub",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(6)),
    )
    .unwrap();
    fs.create_new(b"/sub/file")
        .unwrap()
        .write_all(b"file")
        .unwrap();
    fs.create_dir_all(b"/stamped/deeper").unwrap();
    fs.set_times(
        b"/stamped",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(7)),
    )
    .unwrap();
    fs.set_times(b"/same", unix::FileTimes::new().set_modified(same))
        .unwrap();
    fs.set_times(
        b"/written",
        unix::FileTimes::new().set_modified(unix::SystemTime::from_secs(8)),
    )
    .unwrap();
    fs.open_with(
        b"/written",
        unix::OpenOptions::new().write(true).truncate(true),
    )
    .unwrap()
    .write_all(b"again")
    .unwrap();

    assert_eq!(fs.metadata(b"/dir/a").unwrap().modified(), T);
    assert_eq!(
        fs.metadata(b"/dir").unwrap().modified(),
        unix::SystemTime::from_secs(2)
    );
    assert_eq!(
        fs.metadata(b"/moved").unwrap().modified(),
        unix::SystemTime::from_secs(3)
    );
    assert_eq!(
        fs.metadata(b"/copy").unwrap().modified(),
        unix::SystemTime::from_secs(4)
    );
    assert_ne!(
        fs.metadata(b"/sub").unwrap().modified(),
        unix::SystemTime::from_secs(6)
    );
    assert_ne!(
        fs.metadata(b"/written").unwrap().modified(),
        unix::SystemTime::from_secs(8)
    );
    assert_ne!(base.metadata(b"/dir/a").unwrap().modified(), T);

    assert_eq!(
        changes(&fs)
            .into_iter()
            .map(|line| line.replace('\\', "/"))
            .collect::<Vec<_>>(),
        [
            "+ /copy",
            "~ /dir",
            "~ /dir/a",
            "+ /dir/new",
            "+ /made",
            "/b > /moved",
            "+ /stamped",
            "+ /stamped/deeper",
            "+ /sub",
            "+ /sub/file",
            "~ /written",
        ]
    );

    let changed = fs.changes().unwrap();
    let times = |path: &str| {
        let change = changed
            .iter()
            .find(|change| change.path.as_bytes() == path.as_bytes())
            .unwrap();
        let time = |contents: &Option<Contents<unix::PathBuf>>| {
            contents.as_ref().map(|c| c.metadata().modified())
        };
        (time(&change.before), time(&change.after))
    };

    assert_eq!(times("/dir/a").1, Some(T));
    assert_eq!(times("/dir").1, Some(unix::SystemTime::from_secs(2)));

    let operations = fs
        .operations()
        .iter()
        .filter(|op| op.name() == "set_times")
        .map(|op| {
            std::str::from_utf8(op.path().as_bytes())
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();

    assert_eq!(
        operations,
        ["/dir/a", "/copy", "/dir", "/made", "/moved", "/stamped"]
    );

    let names = fs
        .operations()
        .iter()
        .map(|op| op.name())
        .collect::<Vec<_>>();
    let last_time = names.iter().rposition(|name| *name == "set_times");
    let first_mode = names.iter().position(|name| *name == "set_permissions");
    assert!(last_time.is_some() && last_time < first_mode, "{names:?}");

    fs.apply().unwrap();

    for (path, modified) in [
        (b"/dir/a".as_slice(), T),
        (b"/dir", unix::SystemTime::from_secs(2)),
        (b"/moved", unix::SystemTime::from_secs(3)),
        (b"/copy", unix::SystemTime::from_secs(4)),
        (b"/made", unix::SystemTime::from_secs(5)),
        (b"/stamped", unix::SystemTime::from_secs(7)),
        (b"/same", same),
    ] {
        let found = base.metadata(path).unwrap().modified();
        assert_eq!(found, modified, "{}", path.escape_ascii());
    }

    assert_eq!(
        base.metadata(b"/dir/a").unwrap().permissions().mode(),
        0o600
    );
    assert_ne!(
        base.metadata(b"/sub").unwrap().modified(),
        unix::SystemTime::from_secs(6)
    );
    assert_ne!(
        base.metadata(b"/written").unwrap().modified(),
        unix::SystemTime::from_secs(8)
    );
    assert!(fs.changes().unwrap().is_empty());
}

/// Modified times that are set on Windows are shown, and are set after
/// everything else that would change them.
#[test]
fn stages_windows_modified_times() {
    const T: windows::SystemTime = windows::SystemTime::from_filetime(116_444_736_010_000_000);

    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    let base = windows::Memory::new();
    for path in [r"C:\dir\a", r"C:\b", r"C:\c"] {
        base.put(w(path), path.as_bytes()).unwrap();
    }

    let fs = windows::Staged::new(base.clone());
    fs.set_times(w(r"C:\dir\a"), windows::FileTimes::new().set_modified(T))
        .unwrap();
    fs.create_new(w(r"C:\dir\new"))
        .unwrap()
        .write_all(b"new")
        .unwrap();
    fs.set_times(
        w(r"C:\dir"),
        windows::FileTimes::new().set_modified(T + Duration::from_secs(1)),
    )
    .unwrap();
    fs.rename(w(r"C:\b"), w(r"C:\moved")).unwrap();
    fs.set_times(
        w(r"C:\moved"),
        windows::FileTimes::new().set_modified(T + Duration::from_secs(2)),
    )
    .unwrap();
    fs.copy(w(r"C:\c"), w(r"C:\copy")).unwrap();
    fs.set_times(
        w(r"C:\copy"),
        windows::FileTimes::new().set_modified(T + Duration::from_secs(3)),
    )
    .unwrap();
    fs.create_new(w(r"C:\made"))
        .unwrap()
        .write_all(b"made")
        .unwrap();
    fs.set_times(
        w(r"C:\made"),
        windows::FileTimes::new().set_modified(T + Duration::from_secs(4)),
    )
    .unwrap();

    let shown = fs
        .changes()
        .unwrap()
        .into_iter()
        .map(|change| String::from_utf16(change.path.as_wide()).unwrap())
        .collect::<Vec<_>>();

    assert_eq!(
        shown,
        [
            r"C:\copy",
            r"C:\dir",
            r"C:\dir\a",
            r"C:\dir\new",
            r"C:\made",
            r"C:\moved",
        ]
    );

    let operations = fs
        .operations()
        .iter()
        .filter(|op| op.name() == "set_times")
        .map(|op| String::from_utf16(op.path().as_wide()).unwrap())
        .collect::<Vec<_>>();

    assert_eq!(
        operations,
        [r"C:\dir\a", r"C:\copy", r"C:\dir", r"C:\made", r"C:\moved"]
    );

    fs.apply().unwrap();

    for (path, modified) in [
        (r"C:\dir\a", T),
        (r"C:\dir", T + Duration::from_secs(1)),
        (r"C:\moved", T + Duration::from_secs(2)),
        (r"C:\copy", T + Duration::from_secs(3)),
        (r"C:\made", T + Duration::from_secs(4)),
    ] {
        assert_eq!(
            base.metadata(w(path)).unwrap().modified(),
            modified,
            "{path}"
        );
    }

    assert!(fs.changes().unwrap().is_empty());
}

/// What is staged as private is never more open below while it is applied:
/// files and directories are created with no more than their permission
/// bits.
#[test]
fn applies_private_things_privately() {
    /// What is below after each change: the permission bits of the file and
    /// of the directory, and whether anything is in the directory.
    type Seen = Arc<Mutex<Vec<(Option<u32>, Option<u32>, bool)>>>;

    fn watch(fs: &unix::Memory, seen: Seen) {
        let mode = |path: &[u8]| {
            fs.metadata(path)
                .ok()
                .map(|metadata| metadata.permissions().mode())
        };
        let filled = fs.metadata(b"/private/file").is_ok();
        seen.lock()
            .unwrap()
            .push((mode(b"/secret"), mode(b"/private"), filled));
        fs.later(0, move |fs| watch(fs, seen));
    }

    let base = unix::Memory::new();
    let fs = unix::Staged::new(base.clone());
    fs.create_new(b"/secret")
        .unwrap()
        .write_all(b"hidden")
        .unwrap();
    fs.set_permissions(b"/secret", unix::Permissions::from_mode(0o600))
        .unwrap();
    fs.create_dir_all(b"/private").unwrap();
    fs.set_permissions(b"/private", unix::Permissions::from_mode(0o700))
        .unwrap();
    fs.create_new(b"/private/file")
        .unwrap()
        .write_all(b"hidden")
        .unwrap();

    let seen = Seen::default();
    base.later(0, {
        let seen = seen.clone();
        move |fs| watch(fs, seen)
    });
    fs.apply().unwrap();

    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 4, "{seen:?}");

    for &(secret, private, filled) in seen.iter() {
        assert!(matches!(secret, None | Some(0o600)), "{seen:?}");
        assert!(matches!(private, None | Some(0o700)), "{seen:?}");
        assert!(!filled || private.is_some(), "{seen:?}");
    }

    assert_eq!(seen.last(), Some(&(Some(0o600), Some(0o700), true)));
}

/// Files that are opened to be staged with permission bits get them, less the
/// umask, if they are created, and keep their own if they are there below.
/// Where one takes the place of something below, what is in it is never more
/// open while it is applied than it is to be.
#[test]
fn stages_files_opened_with_a_mode() {
    /// What is in each file below and its permission bits, after each change.
    type Seen = Arc<Mutex<Vec<(Vec<u8>, u32)>>>;

    fn read(fs: &unix::Memory, path: &[u8]) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        fs.open(path)?.read_to_end(&mut data)?;
        Ok(data)
    }

    fn watch(fs: &unix::Memory, seen: Seen) {
        for path in unix_walked(fs.clone(), b"/") {
            if let Ok(data) = read(fs, path.as_bytes()) {
                let mode = fs.metadata(&path).unwrap().permissions().mode();
                seen.lock().unwrap().push((data, mode));
            }
        }

        fs.later(0, move |fs| watch(fs, seen));
    }

    let base = unix::Memory::new();
    base.put(b"/replaced", b"old").unwrap();
    base.put(b"/kept", b"old").unwrap();
    base.set_permissions(b"/kept", unix::Permissions::from_mode(0o640))
        .unwrap();

    let fs = unix::Staged::new(base.clone());
    let open = |path: &[u8], mode: u32, new: bool| {
        let mut options = unix::OpenOptions::new();
        options
            .write(true)
            .create(true)
            .truncate(true)
            .create_new(new)
            .mode(mode);
        fs.open_with(path, &options)
            .unwrap()
            .write_all(path)
            .unwrap();
    };

    fs.remove_file(b"/replaced").unwrap();
    open(b"/replaced", 0o600, true);
    open(b"/kept", 0o600, false);
    open(b"/wide", 0o777, false);

    fn mode(fs: &impl unix::filesystem::Dispatch, path: &[u8]) -> u32 {
        fs.metadata(unix::Path::new(path))
            .unwrap()
            .permissions()
            .mode()
    }

    assert_eq!(mode(&fs, b"/replaced"), 0o600);
    assert_eq!(mode(&fs, b"/kept"), 0o640);
    assert_eq!(mode(&fs, b"/wide"), 0o755);

    let seen = Seen::default();
    base.later(0, {
        let seen = seen.clone();
        move |fs| watch(fs, seen)
    });
    fs.apply().unwrap();

    let seen = seen.lock().unwrap();
    assert!(
        seen.iter().any(|(data, _)| data == b"/replaced"),
        "{seen:?}"
    );

    for (data, found) in seen.iter() {
        let most = match data.as_slice() {
            b"/replaced" => 0o600,
            b"/kept" | b"old" => 0o644,
            _ => 0o755,
        };

        assert_eq!(found & !most, 0, "{} is {found:o}", data.escape_ascii());
    }

    assert_eq!(mode(&base, b"/replaced"), 0o600);
    assert_eq!(mode(&base, b"/kept"), 0o640);
    assert_eq!(mode(&base, b"/wide"), 0o755);
    assert_eq!(unix_walked(base.clone(), b"/").len(), 3);

    for path in [b"/replaced".as_slice(), b"/kept", b"/wide"] {
        assert_eq!(read(&base, path).unwrap(), path);
    }
}

/// Permission bits are shown, and are set last, so that nothing that is done
/// before relies on them.
#[test]
fn stages_modes() {
    let base = unix::Memory::new();
    for path in [b"/dir/a".as_slice(), b"/b", b"/c"] {
        base.put(path, path).unwrap();
    }
    let fs = unix::Staged::new(base.clone());
    fs.set_permissions(b"/dir/a", unix::Permissions::from_mode(0o600))
        .unwrap();
    fs.set_permissions(b"/dir", unix::Permissions::from_mode(0o500))
        .unwrap();
    fs.rename(b"/b", b"/moved").unwrap();
    fs.set_permissions(b"/moved", unix::Permissions::from_mode(0o755))
        .unwrap();
    fs.set_permissions(b"/c", unix::Permissions::from_mode(0o644))
        .unwrap();
    fs.copy(b"/c", b"/copy").unwrap();
    fs.set_permissions(b"/copy", unix::Permissions::from_mode(0o640))
        .unwrap();
    fs.create_dir_all(b"/private/deeper").unwrap();
    fs.set_permissions(b"/private", unix::Permissions::from_mode(0o700))
        .unwrap();
    fs.set_permissions(b"/private/deeper", unix::Permissions::from_mode(0o700))
        .unwrap();
    fs.create_dir_all(b"/plain").unwrap();
    drop(fs.create_new(b"/secret").unwrap());
    fs.set_permissions(b"/secret", unix::Permissions::from_mode(0o600))
        .unwrap();
    drop(fs.create_new(b"/other").unwrap());
    fs.set_permissions(b"/other", unix::Permissions::from_mode(0o604))
        .unwrap();

    assert_eq!(
        base.metadata(b"/dir/a").unwrap().permissions().mode(),
        0o644
    );
    assert_eq!(base.metadata(b"/dir").unwrap().permissions().mode(), 0o755);

    assert_eq!(
        changes(&fs)
            .into_iter()
            .map(|line| line.replace('\\', "/"))
            .collect::<Vec<_>>(),
        [
            "+ /copy",
            "~ /dir",
            "~ /dir/a",
            "/b > /moved",
            "+ /other",
            "+ /plain",
            "+ /private",
            "+ /private/deeper",
            "+ /secret",
        ]
    );

    let changed = fs.changes().unwrap();
    let modes = |path: &str| {
        let change = changed
            .iter()
            .find(|change| change.path.as_bytes() == path.as_bytes())
            .unwrap();
        let mode = |contents: &Option<Contents<unix::PathBuf>>| {
            contents.as_ref().map(|c| c.metadata().permissions().mode())
        };
        (mode(&change.before), mode(&change.after))
    };

    assert_eq!(modes("/dir"), (Some(0o755), Some(0o500)));
    assert_eq!(modes("/dir/a"), (Some(0o644), Some(0o600)));
    assert_eq!(modes("/private/deeper"), (None, Some(0o700)));

    let operations = fs
        .operations()
        .iter()
        .map(|op| {
            let mode = op.permissions().map_or(String::new(), |permissions| {
                format!(" {:o}", permissions.mode())
            });
            format!(
                "{} {}{mode}",
                op.name(),
                std::str::from_utf8(op.path().as_bytes()).unwrap()
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(
        operations,
        [
            "rename /moved",
            "create_with_mode /other 604",
            "create_dir /plain",
            "create_dir_with_mode /private 700",
            "set_permissions /private 700",
            "create_dir_with_mode /private/deeper 700",
            "set_permissions /private/deeper 700",
            "create_with_mode /secret 600",
            "copy /copy",
            "set_permissions /dir/a 600",
            "set_permissions /copy 640",
            "set_permissions /dir 500",
            "set_permissions /moved 755",
            "set_permissions /other 604",
            "set_permissions /secret 600",
        ]
    );

    fs.apply().unwrap();

    for (path, mode) in [
        ("/dir", 0o500),
        ("/dir/a", 0o600),
        ("/moved", 0o755),
        ("/c", 0o644),
        ("/copy", 0o640),
        ("/private", 0o700),
        ("/private/deeper", 0o700),
        ("/plain", 0o755),
        ("/secret", 0o600),
        ("/other", 0o604),
    ] {
        assert_eq!(
            base.metadata(path.as_bytes()).unwrap().permissions().mode(),
            mode,
            "{path}"
        );
    }

    assert!(fs.operations().is_empty());
}

/// What is in a directory that is moved follows along, whatever it is by then.
#[test]
fn moves_what_is_there() {
    let (base, fs) = with(&["/dir/a"]);
    fs.rename(p("/dir"), p("/to")).unwrap();
    base.put("/dir/a", b"saved").unwrap();
    base.put("/dir/b", b"saved").unwrap();

    assert_eq!(fs.read(p("/to/b")).unwrap(), b"saved");
    applies(&fs, &base, p("/"));
    assert_eq!(walked(base.clone(), "/"), [p("/to/a"), p("/to/b")]);
}

/// A directory that is replaced by an empty one is made empty rather than
/// replaced, so something that is saved in it while applying is kept.
#[test]
// Windows can not exchange.
#[cfg(unix)]
fn keeps_what_is_saved_while_applying() {
    let (base, fs) = with(&["/current/a"]);
    fs.create_dir_all(p("/new")).unwrap();
    fs.exchange(p("/new"), p("/current")).unwrap();
    write(&fs, "/done", "");
    fs.remove_dir_all(p("/new")).unwrap();

    let shown = fs
        .operations()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(shown, natives(["creating /done", "removing /current/a"]));

    base.later(0, |fs| fs.put("/current/saved", b"saved").unwrap());
    fs.apply().unwrap();
    assert_eq!(walked(base.clone(), "/"), [p("/current/saved"), p("/done")]);
}

/// How much there is to look up for each file does not depend on how deep it is,
/// nor does it grow with every filesystem that is on top of another one.
#[test]
fn looks_up_directories_once() {
    const FILES: usize = 100;

    let count = |dir: &str, layers: usize| {
        let base = Memory::new();

        for n in 0..FILES {
            base.put(format!("{dir}/from/{n}"), b"").unwrap();
        }

        let mut fs: Filesystem = base.clone().into();

        for _ in 0..layers {
            fs = Staged::new(fs).into();
        }

        let [from, to] = ["from", "to"].map(|name| p(dir).join(name));
        fs.create_dir_all(&to).unwrap();
        _ = base.looked();

        for entry in fs.read_dir(&from).unwrap() {
            let entry = entry.unwrap();
            fs.metadata(entry.path()).unwrap();
            let to = to.join(entry.file_name());
            fs.hard_link(entry.path(), &to).unwrap();
        }

        base.looked()
    };

    let shallow = count("/a", 1);
    assert!(shallow <= FILES * 4, "{shallow}");

    for layers in 1..=3 {
        let deep = count("/a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p", layers);
        assert!(deep <= shallow * layers + 100, "{layers}: {deep}");
    }
}

#[test]
fn directories_keep_their_time_from_below_until_changed() {
    let (base, fs) = with(&["/d/a"]);
    let below = base.metadata(p("/d")).unwrap();
    let modified = |fs: &Staged| fs.metadata(p("/d")).unwrap().modified().unwrap();

    fs.read_dir(p("/d")).unwrap();
    assert_eq!(modified(&fs), below.modified().unwrap());

    write(&fs, "/d/b", "");
    assert!(modified(&fs) > below.modified().unwrap());
    assert_eq!(base.metadata(p("/d")).unwrap(), below);
}

#[test]
fn identifies_names_in_base() {
    let (base, _) = with(&["/a", "/other"]);
    base.hard_link(p("/a"), p("/b")).unwrap();
    let fs = Staged::new(base.clone());

    let before = fs.metadata(p("/a")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    fs.hard_link(p("/a"), p("/c")).unwrap();
    let after = fs.metadata(p("/b")).unwrap();
    assert_eq!(
        (after.id(), after.modified().unwrap()),
        (before.id(), before.modified().unwrap())
    );
    assert!(super::changed(&after) > super::changed(&before));
    assert_eq!(after, fs.metadata(p("/c")).unwrap());
    assert_eq!(base.metadata(p("/b")).unwrap(), before);

    // None of those that are created are mistaken for another one.
    write(&fs, "/d", "");
    fs.copy(p("/a"), p("/e")).unwrap();
    let ids = ["/a", "/other", "/d", "/e"].map(|path| fs.metadata(p(path)).unwrap().id());
    assert!((1..ids.len()).all(|n| !ids[..n].contains(&ids[n])));
}

#[test]
fn dropping_does_nothing() {
    let (base, fs) = with(&["/dir/a", "/b"]);
    let before = look(&base, p("/"));
    let mut file = fs.create_new(p("/new")).unwrap();
    fs.remove_dir_all(p("/dir")).unwrap();
    fs.rename(p("/b"), p("/c")).unwrap();
    drop(fs);
    file.write_all(b"data").unwrap();
    drop(file);
    assert_eq!(look(&base, p("/")), before);
}

#[test]
fn relative_paths() {
    let base: Filesystem = Real::new().into();
    let fs: Filesystem = Staged::new(base.clone()).into();
    let path = p("Cargo.toml");
    assert_eq!(fs.read(path).unwrap(), base.read(path).unwrap());
    let real = base.canonicalize(path).unwrap();
    assert_eq!(fs.canonicalize(path).unwrap(), real);
}

/// Which seeds the randomized tests run with, which is few unless more are
/// asked for. `TERRARIUM_SEEDS` is either how many, like `100000`, or which
/// ones, like `625..626` to run one again that has failed.
fn seeds(default: u64) -> core::ops::Range<u64> {
    let Ok(value) = std::env::var("TERRARIUM_SEEDS") else {
        return 1..default;
    };

    let parse = |n: &str| n.trim().parse::<u64>().expect("TERRARIUM_SEEDS");

    match value.split_once("..") {
        Some((from, to)) => parse(from)..parse(to),
        None => 1..parse(&value).saturating_add(1),
    }
}

/// How many things are done for each seed, which is `TERRARIUM_STEPS` if it is
/// set.
fn steps() -> usize {
    match std::env::var("TERRARIUM_STEPS") {
        Ok(value) => value.trim().parse().expect("TERRARIUM_STEPS"),
        Err(_) => 60,
    }
}

/// Tells how to run a seed again if anything fails while it is around.
struct Seed {
    seed: u64,
}

impl Drop for Seed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::eprintln!(
                "run it again with TERRARIUM_SEEDS={}..{}",
                self.seed,
                self.seed + 1
            );
        }
    }
}

struct Random {
    state: u64,
    names: &'static [&'static str],
}

/// A few names that paths are made of.
const PLAIN: &[&str] = &["a", "b", "c", "d"];

/// Like [`PLAIN`], with some that differ from others only by case.
const CASED: &[&str] = &["a", "b", "c", "d", "A", "B"];

/// The names paths are made of where it behaves like on Windows, where case
/// is ignored, or elsewhere.
fn names<S: Staging>() -> &'static [&'static str] {
    match S::WINDOWS {
        true => CASED,
        false => PLAIN,
    }
}

impl Random {
    fn new(seed: u64, names: &'static [&'static str]) -> Self {
        Self {
            state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
            names,
        }
    }

    fn next(&mut self, below: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 11) as usize % below
    }

    fn path(&mut self) -> String {
        let depth = [1, 1, 2, 2, 3][self.next(5)];
        let all = self.names;
        let names = (0..depth).map(|_| all[self.next(all.len())]);
        names.collect::<Vec<_>>().join("/")
    }
}

/// Do something at random, which often fails.
fn step(env: &Env, what: usize, a: &str, b: &str) -> Result<(), ErrorKind> {
    let (fs, x, y) = (&env.fs, env.path(a), env.path(b));

    let readonly = |path: &Path| {
        let metadata = fs.symlink_metadata(path);
        metadata.is_ok_and(|metadata| metadata.permissions().readonly())
    };

    // Which what is staged does anyway, see `windows::Staged::set_permissions`.
    if env.windows {
        let denied = match what {
            9..=12 => readonly(&y),
            16 => readonly(&x),
            19 => fs
                .metadata(&x)
                .is_ok_and(|metadata| metadata.permissions().readonly()),
            _ => false,
        };

        if denied {
            return Err(ErrorKind::PermissionDenied);
        }
    }

    let result = match what {
        0 | 1 => fs.create_dir_all(&x),
        2..=4 => (|| {
            let mut file = fs.create_new(&x)?;
            if b.len() == 1 && env.executables() {
                env.set_mode(&x, 0o755)?;
            }
            file.write_all(b.as_bytes())?;
            file.flush()
        })(),
        5 => fs.symlink(link_target(b), &x),
        6 | 7 => fs.hard_link(&x, &y),
        8 => fs.copy(&x, &y),
        9..=12 => fs.rename(&x, &y),
        13 | 14 => fs.exchange(&x, &y),
        15 => fs.remove_file(&x),
        16 => fs.remove_dir(&x),
        18 if !env.windows => env.set_mode(&x, [0o750, 0o700, 0o755][b.len() % 3]),
        18 => fs.symlink_metadata(&x).and_then(|metadata| {
            let mut permissions = metadata.permissions();
            permissions.set_readonly(!permissions.readonly());
            fs.set_permissions(&x, permissions)
        }),
        19 => fs
            .open_with(&x, OpenOptions::new().append(true))
            .and_then(|mut file| file.write_all(b.as_bytes())),
        _ => fs.remove_dir_all(&x),
    };

    result.map_err(|e| e.kind())
}

/// Where a path leads, what is there, and what is in it.
fn leads(env: &Env, path: &str) -> Option<(PathBuf, Kind, Vec<PathBuf>)> {
    let path = env.path(path);
    let real = env.fs.canonicalize(&path).ok()?;
    let kind = super::kind(env.fs.metadata(&path).unwrap());
    // Which can be written differently, like `\\?\C:\` on Windows.
    let root = env.fs.canonicalize(env.root).unwrap();

    let mut inside = match env.fs.read_dir(&path) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
            .unwrap(),
        Err(_) => Vec::new(),
    };

    for path in &mut inside {
        *path = path.strip_prefix(env.root).unwrap().to_owned();
    }

    inside.sort();
    let real = real.strip_prefix(&root).unwrap().to_owned();
    Some((real, kind, inside))
}

/// Something done to what is staged, as [`step`] does it, or a look at where a
/// path leads, as [`leads`] does, or to apply what is staged.
#[derive(Debug, Clone)]
enum Do {
    Step(usize, String, String),
    Leads(String),
    Apply,
}

/// What is done for a seed.
fn generate(seed: u64, names: &'static [&'static str]) -> Vec<Do> {
    let mut random = Random::new(seed, names);
    let mut log = Vec::new();

    for _ in 0..steps() {
        log.push(Do::Step(random.next(20), random.path(), random.path()));

        // These go through symbolic links and directories that something has been
        // done to since they were last used.
        for _ in 0..8 {
            let path = match random.next(4) {
                0 => format!("{}/../{}", random.path(), random.path()),
                _ => random.path(),
            };

            log.push(Do::Leads(path));
        }

        if random.next(12) == 0 {
            log.push(Do::Apply);
        }
    }

    log
}

fn relative((tree, names): (Tree, Vec<Vec<PathBuf>>), root: &Path) -> (Tree, Vec<Vec<PathBuf>>) {
    let strip = |path: PathBuf| path.strip_prefix(root).unwrap().to_owned();
    let tree = tree.into_iter().map(|(path, entry)| (strip(path), entry));
    let names = names
        .into_iter()
        .map(|names| names.into_iter().map(strip).collect::<Vec<_>>());
    (tree.collect(), names.collect())
}

/// Do what a log says to a plain filesystem, and to what is staged on top of a
/// base, and tell what first turns out differently. If `exact` is not set,
/// only whether something fails has to be the same, since which error it is
/// depends on the system if there is more than one.
fn compare<S: Staging>(
    plain: &Env,
    base: S::Base,
    root: &Path,
    log: &[Do],
    exact: bool,
) -> Result<(), String> {
    let staged = S::stage(base.clone());
    let base = base.paths();

    let env = Env::of(&staged.view(), root);

    for (n, what) in log.iter().enumerate() {
        match what {
            Do::Step(what, a, b) => {
                let expected = step(plain, *what, a, b);
                let found = step(&env, *what, a, b);

                if found != expected && (exact || found.is_ok() != expected.is_ok()) {
                    return Err(format!("{n}: {found:?} rather than {expected:?}"));
                }

                let expected = relative(look(&plain.fs, plain.root), plain.root);
                let found = relative(look(&staged.fs(), root), root);

                if found != expected {
                    return Err(format!("{n}: shows {found:#?} rather than {expected:#?}"));
                }

                counts_names(&staged.fs(), root);
            }
            Do::Leads(path) => {
                let (found, expected) = (leads(&env, path), leads(plain, path));

                if found != expected {
                    return Err(format!("{n}: {path} is {found:?} rather than {expected:?}"));
                }
            }
            Do::Apply => applies(&staged, &base, root),
        }
    }

    applies(&staged, &base, root);
    Ok(())
}

/// Something that is run with a plain filesystem, and a base to stage things on
/// top of, both of them new.
type Run<'a, B> = &'a mut dyn FnMut(&Env, B, &Path);

fn memories(f: Run<Filesystem>) {
    memory(|a, x| memory(|b, y| f(&Env::of(&a, x), b, y)));
}

fn reals(f: Run<Filesystem>) {
    real(|a, x| real(|b, y| f(&Env::of(&a, x), b, y)));
}

/// What is staged like on Unix, compared to its filesystem in memory.
fn unix_memories(f: Run<unix::Filesystem>) {
    unix_memory(|a, x| unix_memory(|b, y| f(&Env::of(&a, x), b, y)));
}

/// Like [`unix_memories`], where names that differ only by case are the same,
/// as on macOS.
fn unix_memories_ignoring_case(f: Run<unix::Filesystem>) {
    unix_memories_with(
        || {
            let fs = unix::Memory::new();
            fs.case_sensitive(false);
            fs
        },
        f,
    );
}

/// Like [`unix_memories`], on APFS as macOS has it.
fn unix_memories_apfs(f: Run<unix::Filesystem>) {
    unix_memories_with(unix::Memory::new_apfs, f);
}

fn unix_memories_with(new: fn() -> unix::Memory, f: Run<unix::Filesystem>) {
    let memory = || unix::Filesystem::from(new());
    in_memory(memory(), |a, x| {
        in_memory(memory(), |b, y| f(&Env::of(&a, x), b, y))
    });
}

/// What is staged like on Windows, compared to its filesystem in memory.
fn windows_memories(f: Run<windows::Filesystem>) {
    windows_memory(|a, x| windows_memory(|b, y| f(&Env::of(&a, x), b, y)));
}

/// Like [`windows_memories`], on NTFS as Win32 sees it.
fn windows_memories_ntfs(f: Run<windows::Filesystem>) {
    let memory = || windows::Filesystem::from(windows::Memory::new_ntfs());
    in_memory(memory(), |a, x| {
        in_memory(memory(), |b, y| f(&Env::of(&a, x), b, y))
    });
}

/// What is staged in memory compared to the real thing.
fn both(f: Run<Filesystem>) {
    real(|a, x| memory(|b, y| f(&Env::of(&a, x), b, y)));
}

/// Whether a log does the same to both, or what went wrong if it does not.
fn check<S: Staging>(log: &[Do], exact: bool, run: fn(Run<S::Base>)) -> Result<(), String> {
    let mut result = Ok(());

    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&mut |plain, base, root| result = compare::<S>(plain, base, root, log, exact));
    }));

    let Err(panic) = ran else {
        return result;
    };

    if let Some(message) = panic.downcast_ref::<String>() {
        Err(message.clone())
    } else if let Some(message) = panic.downcast_ref::<&str>() {
        Err((*message).to_owned())
    } else {
        Err(String::from("panicked"))
    }
}

/// Leave out of a log whatever it still fails without, in parts that are
/// halved until each thing is tried on its own.
fn shrink(mut log: Vec<Do>, fails: impl Fn(&[Do]) -> bool) -> Vec<Do> {
    let mut size = log.len() / 2;

    while size > 0 {
        let mut at = 0;

        while at < log.len() {
            let mut shorter = log.clone();
            shorter.drain(at..log.len().min(at + size));

            if fails(&shorter) {
                log = shorter;
            } else {
                at += size;
            }
        }

        size /= 2;
    }

    log
}

/// The same things are done to a plain filesystem and to what is staged on top
/// of another one, which is applied now and then. What fails is made as short
/// as it can be, which says more panics than the one that counts.
fn random<S: Staging>(seed: u64, exact: bool, run: fn(Run<S::Base>)) {
    random_with::<S>(seed, names::<S>(), exact, run);
}

/// Like [`random`], with paths made of `names`.
fn random_with<S: Staging>(
    seed: u64,
    names: &'static [&'static str],
    exact: bool,
    run: fn(Run<S::Base>),
) {
    let log = generate(seed, names);

    let Err(error) = check::<S>(&log, exact, run) else {
        return;
    };

    let log = shrink(log, |log| check::<S>(log, exact, run).is_err());
    let error = check::<S>(&log, exact, run).err().unwrap_or(error);
    let again = format!("TERRARIUM_SEEDS={seed}..{}", seed + 1);
    panic!("{log:?}\n{error}\nrun it again with {again}");
}

/// Things are done to the base and to what is staged on top of it in turns, and
/// what is staged is looked at in between. Either applying it does all of what
/// was shown, or it does nothing and tells that the base was changed.
#[test]
fn random_meanwhile() {
    meanwhile::<Staged>(|f| memory(f));
}

#[test]
fn random_meanwhile_unix() {
    meanwhile::<unix::Staged>(|f| unix_memory(f));
}

#[test]
fn random_meanwhile_windows() {
    meanwhile::<windows::Staged>(|f| windows_memory(f));
}

/// Like [`random_meanwhile_unix`] over a base that ignores case, with names
/// that differ only by case, where giving something another case below is a
/// change to it.
#[test]
fn random_meanwhile_unix_ignoring_case() {
    meanwhile_with::<unix::Staged>(CASED, |f| {
        let fs = unix::Memory::new();
        fs.case_sensitive(false);
        in_memory(unix::Filesystem::from(fs), f);
    });
}

/// Something that is run with a new filesystem.
type Fresh<B> = fn(&mut dyn FnMut(B, &Path));

fn meanwhile<S: Staging>(base: Fresh<S::Base>) {
    meanwhile_with::<S>(names::<S>(), base);
}

/// Like [`meanwhile`], with paths made of `names`.
fn meanwhile_with<S: Staging>(names: &'static [&'static str], base: Fresh<S::Base>) {
    let (mut applied, mut failed) = (0, 0);
    let seeds = seeds(300);
    let count = seeds.end.saturating_sub(seeds.start);

    for seed in seeds {
        let _seed = Seed { seed };

        base(&mut |fs, root| {
            let mut random = Random::new(seed, names);
            let staged = S::stage(fs.clone());

            let base = Env::of(&fs, root);

            let env = Env::of(&staged.view(), root);

            for _ in 0..15 {
                _ = step(&base, random.next(18), &random.path(), &random.path());
            }

            let mut log = Vec::new();

            for _ in 0..steps() / 3 {
                let (what, a, b) = (random.next(18), random.path(), random.path());

                let (who, ok) = match random.next(6) {
                    0 => ("base", step(&base, what, &a, &b).is_ok()),
                    1 => ("look", try_look(&staged.fs(), root).is_ok()),
                    _ => ("staged", step(&env, what, &a, &b).is_ok()),
                };

                log.push((who, what, a, b, ok));
            }

            let before = look(&base.fs, base.root);
            // What something was copied from can be gone by now.
            let after = try_look(&staged.fs(), env.root).ok();
            let operations = staged.operations();

            // If there is nothing to do, that is what is done.
            let after = match operations.is_empty() {
                true => Some(before.clone()),
                false => after,
            };

            match staged.apply() {
                Ok(()) => {
                    let found = Some(look(&base.fs, base.root));
                    assert_eq!(found, after, "{log:#?} {operations:#?}");
                    applied += 1;
                }
                Err(error) => {
                    let reason = &error.reason;
                    assert!(matches!(reason, Reason::Changed(..)), "{reason} {log:#?}");
                    assert!(error.applied.is_empty(), "{error} {log:#?}");
                    assert_eq!(look(&base.fs, base.root), before, "{log:#?}");
                    failed += 1;
                }
            }
        });
    }

    // Both happen often enough to be worth testing.
    let enough = count / 20;
    assert!(applied >= enough && failed >= enough, "{applied} {failed}");
}

#[test]
fn random_memory() {
    for seed in seeds(100) {
        random::<Staged>(seed, true, memories);
    }
}

#[test]
fn random_unix() {
    for seed in seeds(100) {
        random::<unix::Staged>(seed, true, unix_memories);
    }
}

#[test]
fn random_windows() {
    for seed in seeds(100) {
        random::<windows::Staged>(seed, true, windows_memories);
    }
}

/// Like [`random_windows`] on NTFS, where a link made where nothing is yet is
/// not followed to a directory that is made there later.
#[test]
fn random_windows_ntfs() {
    for seed in seeds(30) {
        random::<windows::Staged>(seed, true, windows_memories_ntfs);
    }
}

/// Seeds where something below is written by another case than it is called
/// there: moving it over something called by that case, making a directory
/// where the base has one by another case, and the like.
#[test]
fn random_windows_by_case() {
    for seed in [5, 7, 12, 20, 25, 39] {
        random::<windows::Staged>(seed, true, windows_memories);
    }
}

/// Like [`random_unix`] over a base that ignores case, as on macOS, with names
/// that differ only by case.
#[test]
fn random_unix_ignoring_case() {
    for seed in seeds(100) {
        random_with::<unix::Staged>(seed, CASED, true, unix_memories_ignoring_case);
    }
}

/// Like [`random_unix_ignoring_case`] on APFS, where what is moved over
/// something by another case of its name keeps the name that is there.
#[test]
fn random_unix_apfs() {
    for seed in seeds(30) {
        random_with::<unix::Staged>(seed, CASED, true, unix_memories_apfs);
    }
}

/// Seeds where something below is written by another case than it is called
/// there, on a Unix base that ignores case: removing what was renamed from by
/// how it was typed, and the like.
#[test]
fn random_unix_by_case() {
    for seed in [5, 7, 12, 21, 25, 36, 39, 56, 61, 75, 78, 81, 95, 98, 99] {
        random_with::<unix::Staged>(seed, CASED, true, unix_memories_ignoring_case);
    }
}

/// Changes whose metadata is as this platform says it, see
/// [`paths::native_stat`].
fn as_native(mut changes: Vec<Change>) -> Vec<Change> {
    for change in &mut changes {
        for contents in [&mut change.before, &mut change.after]
            .into_iter()
            .flatten()
        {
            contents.metadata = paths::native_stat(contents.metadata);
        }
    }

    changes
}

/// What is staged like on a platform, with paths given as described in
/// [`paths`].
impl Staging for unix::Staged {
    type Base = unix::Filesystem;

    fn stage(base: unix::Filesystem) -> Self {
        unix::Staged::new(base)
    }

    fn view(&self) -> unix::Filesystem {
        self.clone().into()
    }

    fn changes(&self) -> io::Result<Vec<Change>> {
        let back: fn(&PathBuf) -> io::Result<_> = |path| Ok(paths::unix(path)?.into());
        Ok(as_native(map_changes(
            unix::Staged::changes(self)?,
            paths::from_unix,
            back,
        )))
    }

    fn operations(&self) -> Vec<Operation> {
        let operations = unix::Staged::operations(self).into_iter();
        operations
            .map(|operation| operation.map(paths::from_unix))
            .collect()
    }

    fn apply(&self) -> Result<(), ApplyError> {
        unix::Staged::apply(self).map_err(|error| error.map(paths::from_unix))
    }
}

impl Staging for windows::Staged {
    type Base = windows::Filesystem;

    fn stage(base: windows::Filesystem) -> Self {
        windows::Staged::new(base)
    }

    fn view(&self) -> windows::Filesystem {
        self.clone().into()
    }

    fn changes(&self) -> io::Result<Vec<Change>> {
        let back: fn(&PathBuf) -> io::Result<_> = |path| Ok(paths::windows(path)?.into());
        Ok(as_native(map_changes(
            windows::Staged::changes(self)?,
            paths::from_windows,
            back,
        )))
    }

    fn operations(&self) -> Vec<Operation> {
        let operations = windows::Staged::operations(self).into_iter();
        operations
            .map(|operation| operation.map(paths::from_windows))
            .collect()
    }

    fn apply(&self) -> Result<(), ApplyError> {
        windows::Staged::apply(self).map_err(|error| error.map(paths::from_windows))
    }
}

#[test]
fn random_real() {
    for seed in seeds(30) {
        random::<Staged>(seed, false, reals);
    }
}

#[test]
fn random_both() {
    for seed in seeds(30) {
        random::<Staged>(seed, false, both);
    }
}

#[test]
fn capabilities_go_with_the_file() {
    let base = unix::Memory::new();
    let path = b"/a";
    base.put(path, b"a").unwrap();
    let raw = Capabilities::named("cap_net_raw").unwrap();
    base.set_capabilities(path, raw).unwrap();

    let fs = unix::Staged::new(base.clone());
    let (linked, copied) = (b"/b", b"/c");
    fs.hard_link(path, linked).unwrap();
    fs.copy(path, copied).unwrap();

    assert_eq!(fs.capabilities(path).unwrap(), raw);
    assert_eq!(fs.capabilities(linked).unwrap(), raw);
    assert_eq!(fs.capabilities(copied).unwrap(), Capabilities::NONE);

    base.put(path, b"b").unwrap();
    assert_eq!(base.capabilities(path).unwrap(), Capabilities::NONE);
}
/// Replacing one name of a file with another name of the same file leaves
/// only the one, since moving a file over another name of it does nothing.
#[test]
fn replaces_another_name_of_the_same_file() {
    type Stage = fn(&Staged);

    let stages: &[Stage] = &[
        |fs| {
            fs.remove_file(p("/b")).unwrap();
            fs.rename(p("/a"), p("/b")).unwrap();
        },
        |fs| {
            fs.remove_file(p("/b")).unwrap();
            fs.hard_link(p("/a"), p("/b")).unwrap();
        },
        // Windows can not exchange.
        #[cfg(unix)]
        |fs| {
            fs.exchange(p("/a"), p("/b")).unwrap();
            fs.remove_file(p("/a")).unwrap();
        },
    ];

    for stage in stages {
        let (base, _) = with(&["/a"]);
        base.hard_link(p("/a"), p("/b")).unwrap();
        let fs = Staged::new(base.clone());
        stage(&fs);
        applies(&fs, &base, p("/"));
    }
}

/// How many names a file below has goes by what is staged, also when only some of
/// them have been looked at, and it keeps them all when it is written to.
#[test]
fn counts_names_below() {
    let base = unix::Memory::new();
    base.put(b"/a", &[0; 600]).unwrap();
    base.put(b"/other", b"other").unwrap();

    for name in ["/b", "/c", "/dir/d"] {
        base.create_dir_all(b"/dir").unwrap();
        base.hard_link(b"/a", name.as_bytes()).unwrap();
    }

    let staged = unix::Staged::new(base.clone());
    let append = unix::OpenOptions::new().append(true).clone();

    fn look(fs: impl Into<unix::Filesystem>, names: &[&str]) -> Vec<(u64, u64)> {
        let fs = fs.into();
        let look = |name: &&str| {
            let metadata = fs.metadata(name.as_bytes()).unwrap();
            (metadata.nlink(), metadata.blocks())
        };
        names.iter().map(look).collect()
    }

    assert_eq!(look(staged.clone(), &["/a", "/dir/d"]), [(4, 2); 2]);
    let open = staged.open(b"/a").unwrap();
    staged.remove_file(b"/a").unwrap();
    assert_eq!(look(staged.clone(), &["/b", "/c", "/dir/d"]), [(3, 2); 3]);
    staged.hard_link(b"/b", b"/e").unwrap();
    assert_eq!(look(staged.clone(), &["/b", "/c", "/e"]), [(4, 2); 3]);
    assert_eq!(crate::file::stat(&open).unwrap().nlink, Some(4));

    // It is the same file by every name that it has.
    let mut file = staged.open_with(b"/e", &append).unwrap();
    assert_eq!(look(staged.clone(), &["/b", "/c", "/e"]), [(4, 2); 3]);
    file.write_all(&[0; 500]).unwrap();
    assert_eq!(crate::file::stat(&file).unwrap().nlink, Some(4));
    assert_eq!(look(staged.clone(), &["/b", "/c", "/e"]), [(4, 3); 3]);
    assert_eq!(look(staged.clone(), &["/dir/d"]), [(4, 3)]);

    staged.rename(b"/other", b"/c").unwrap();
    assert_eq!(look(staged.clone(), &["/c", "/dir/d"]), [(1, 1), (3, 3)]);
    staged.remove_dir_all(b"/dir").unwrap();
    assert_eq!(crate::file::stat(&open).unwrap().nlink, Some(2));
    assert_eq!(look(base.clone(), &["/a", "/other"]), [(4, 2), (1, 1)]);

    staged.apply().unwrap();
    let expected = [(2, 3), (1, 1), (2, 3)];
    assert_eq!(look(staged, &["/b", "/c", "/e"]), expected);
    assert_eq!(look(base, &["/b", "/c", "/e"]), expected);
    assert_eq!(crate::file::stat(&open).unwrap().nlink, Some(2));
}

/// A file that has more than one name below is written to where it is, so that
/// it is the same file by all of them once it is applied, whichever of them
/// have been looked up.
#[test]
fn writes_to_every_name_below() {
    type Look = fn(&unix::Staged);

    let append = unix::OpenOptions::new().append(true).clone();

    let looks: &[(Look, Look)] = &[
        (|_| {}, |_| {}),
        (|fs| _ = fs.metadata(b"/dir/b").unwrap(), |_| {}),
        (|_| {}, |fs| _ = fs.metadata(b"/dir/b").unwrap()),
        (|fs| _ = fs.read_dir(b"/dir").unwrap(), |_| {}),
    ];

    for (before, after) in looks {
        let base = unix::Memory::new();
        base.put(b"/a", b"hello").unwrap();
        base.create_dir_all(b"/dir").unwrap();
        base.hard_link(b"/a", b"/dir/b").unwrap();
        let id = base.metadata(b"/a").unwrap().id();

        let staged = unix::Staged::new(base.clone());
        before(&staged);
        let mut file = staged.open_with(b"/a", &append).unwrap();
        file.write_all(b"!").unwrap();
        after(&staged);

        let operations = staged.operations();
        let operations = operations.iter().map(|o| (o.name(), o.path()));
        let expected = [("write", unix::Path::new("/a"))];
        assert_eq!(operations.collect::<Vec<_>>(), expected);

        let changes = staged.changes().unwrap();
        assert!(!changes.is_empty());

        for change in &changes {
            assert_eq!(change.change, ChangeKind::Changed);
            let read = |contents: &Option<Contents<unix::PathBuf>>| {
                let mut data = Vec::new();
                let mut file = contents.as_ref().unwrap().open().unwrap();
                file.read_to_end(&mut data).unwrap();
                data
            };
            assert_eq!(read(&change.before), b"hello");
            assert_eq!(read(&change.after), b"hello!");
        }

        staged.apply().unwrap();
        assert!(file.write_all(b"?").is_err());

        for name in [&b"/a"[..], b"/dir/b"] {
            assert_eq!(base.metadata(name).unwrap().id(), id);
            assert_eq!(base.metadata(name).unwrap().nlink(), 2);
            let mut data = Vec::new();
            base.open(name).unwrap().read_to_end(&mut data).unwrap();
            assert_eq!(data, b"hello!");
        }
    }
}

/// What has been written by one name is not written if the file was changed
/// below by another one.
#[test]
fn finds_changes_by_other_names_below() {
    let base = unix::Memory::new();
    base.put(b"/a", b"hello").unwrap();
    base.hard_link(b"/a", b"/b").unwrap();
    let staged = unix::Staged::new(base.clone());
    let append = unix::OpenOptions::new().append(true).clone();
    let mut file = staged.open_with(b"/a", &append).unwrap();
    file.write_all(b"!").unwrap();
    base.put(b"/b", b"other").unwrap();

    let error = staged.apply().unwrap_err();
    assert!(matches!(error.reason, Reason::Changed(..)));
    let mut data = Vec::new();
    base.open(b"/a").unwrap().read_to_end(&mut data).unwrap();
    assert_eq!(data, b"other");
}

/// A symbolic link that is staged and given another name is one thing, and
/// stays that after it is applied.
#[test]
fn links_staged_symbolic_links() {
    let (base, fs) = with(&[]);
    fs.symlink(p("c"), p("/a")).unwrap();
    fs.hard_link(p("/a"), p("/b")).unwrap();
    fn id(fs: &(impl Clone + Into<Filesystem>), path: &str) -> crate::FileId {
        let fs: Filesystem = fs.clone().into();
        fs.symlink_metadata(p(path)).unwrap().id()
    }

    assert_eq!(id(&fs, "/a"), id(&fs, "/b"));
    applies(&fs, &base, p("/"));
    assert_eq!(id(&base, "/a"), id(&base, "/b"));
}

/// What is removed in a directory that is moved out of something that is
/// removed is still removed, and before something else is put where it is.
#[test]
// Windows can not exchange.
#[cfg(unix)]
fn removes_what_is_in_a_directory_that_is_moved_out() {
    let (base, fs) = with(&["/d/b"]);
    base.create_dir_all(p("/d/c/a")).unwrap();
    fs.rename(p("/d/c"), p("/a")).unwrap();
    fs.exchange(p("/d/b"), p("/a/a")).unwrap();
    fs.remove_dir_all(p("/d")).unwrap();
    applies(&fs, &base, p("/"));
}

/// What is staged in a directory is not lost when the base has another
/// directory where one that it is in was. That is a change to what it was
/// staged in, which applying it tells about.
#[test]
fn keeps_what_is_in_a_directory_that_is_moved_meanwhile() {
    let (base, fs) = with(&["/a/b/x"]);
    write(&fs, "/a/b/c", "staged");
    base.rename(p("/a"), p("/old")).unwrap();
    base.create_dir_all(p("/a")).unwrap();
    base.rename(p("/old/b"), p("/a/b")).unwrap();

    assert_eq!(fs.read(p("/a/b/c")).unwrap(), b"staged");
    fs.metadata(p("/a")).unwrap();
    fs.read_dir(p("/")).unwrap();
    assert_eq!(fs.read(p("/a/b/c")).unwrap(), b"staged");
    assert!(!fs.operations().is_empty());

    let before = look(&base, p("/"));
    let error = fs.apply().unwrap_err();
    assert!(matches!(error.reason, Reason::Changed(..)), "{error}");
    assert!(error.applied.is_empty());
    assert_eq!(look(&base, p("/")), before);
}

/// What is copied from something that is replaced is copied before it is, and
/// it is replaced at once, so it is there whenever applying it stops.
#[test]
fn replaces_what_is_copied_at_once() {
    let stage = |fs: &Staged| {
        fs.copy(p("/a"), p("/b")).unwrap();
        fs.remove_file(p("/a")).unwrap();
        write(fs, "/a", "new");
    };

    let (base, fs) = with(&["/a"]);
    stage(&fs);
    applies(&fs, &base, p("/"));

    for after in 0..4 {
        let (base, fs) = with(&["/a"]);
        stage(&fs);
        _ = base.fail(after, 1);
        let result = fs.apply();
        let base: Filesystem = Filesystem::from(base);
        assert!(result.is_err(), "{after}");
        assert!(base.read(p("/a")).is_ok(), "{after}");
    }
}

/// What is opened to read what is staged, however it is staged, is read-only in
/// the way of the platform that is staged for, whichever this is built for.
#[test]
fn what_is_read_is_read_only() {
    let read: crate::Elsewhere = Arc::new(|| Ok(b"data".to_vec()));
    let expected = [
        (Ok(()), InvalidInput),
        (Err(PermissionDenied), PermissionDenied),
    ];

    let check = |file: File, (synced, resized): (Result<(), ErrorKind>, ErrorKind)| {
        assert_eq!(file.sync_all().map_err(|e| e.kind()), synced);
        assert_eq!(file.sync_data().map_err(|e| e.kind()), synced);
        assert_eq!(file.set_len(0).map_err(|e| e.kind()), Err(resized));
    };

    let unix = unix::Staged::new(unix::Memory::new());
    unix.create_new(b"/a").unwrap();
    unix.create_from(b"/b", 4, read.clone()).unwrap();

    let windows = windows::Staged::new(windows::Memory::new());
    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    windows.create_new(w(r"C:\a")).unwrap();
    windows.create_from(w(r"C:\b"), 4, read).unwrap();

    for file in [unix.open(b"/a"), unix.open(b"/b")] {
        check(file.unwrap(), expected[0]);
    }

    for file in [windows.open(w(r"C:\a")), windows.open(w(r"C:\b"))] {
        check(file.unwrap(), expected[1]);
    }

    for change in unix.changes().unwrap() {
        check(change.after.unwrap().open().unwrap(), expected[0]);
    }

    for change in windows.changes().unwrap() {
        check(change.after.unwrap().open().unwrap(), expected[1]);
    }
}

/// What is known about a file that is open is what is staged about it,
/// wherever what is in it is, and while it is open what it was once it is
/// gone.
#[test]
fn open_files_are_known_as_staged() {
    let base = unix::Memory::new();
    base.put(b"/below", b"below").unwrap();
    base.put(b"/moded", b"moded").unwrap();
    base.put(b"/linked", b"linked").unwrap();

    let fs = unix::Staged::new(base.clone());
    fs.set_permissions(b"/moded", unix::Permissions::from_mode(0o600))
        .unwrap();
    fs.hard_link(b"/linked", b"/link").unwrap();
    let read: crate::Elsewhere = Arc::new(|| Ok(b"data".to_vec()));
    fs.create_from(b"/elsewhere", 4, read).unwrap();

    let look = |path: &[u8]| Stat::from(fs.metadata(path).unwrap());
    let paths: [&[u8]; 5] = [b"/below", b"/moded", b"/linked", b"/link", b"/elsewhere"];

    for path in paths {
        let file = fs.open(path).unwrap();
        assert_eq!(crate::file::stat(&file).unwrap(), look(path));
    }

    assert_eq!(look(b"/moded").mode, Some(0o600));

    for change in fs.changes().unwrap() {
        let after = change.after.unwrap();
        let stat = Stat::from(after.metadata());
        assert_eq!(crate::file::stat(&after.open().unwrap()).unwrap(), stat);
    }

    let file = fs.open(b"/below").unwrap();
    let before = look(b"/below");
    fs.remove_file(b"/below").unwrap();
    let after = crate::file::stat(&file).unwrap();
    assert_eq!((after.id(), after.len()), (before.id(), before.len()));
}

/// Names that differ only by case are the same on Windows, and on macOS. What
/// is in the base and renamed to such a name, however it is written, is one
/// thing with that name, as when it is renamed in the base itself.
#[test]
fn names_that_differ_only_by_case() {
    let step = |what, a: &str, b: &str| Do::Step(what, a.into(), b.into());
    let (mkdir, create, rename) = (0, 2, 9);

    let cases = [
        vec![step(rename, "d/README.txt", "d/ReadMe.txt")],
        vec![step(rename, "d/readme.txt", "d/ReadMe.txt")],
        vec![
            step(rename, "d/README.txt", "d/other.txt"),
            step(rename, "d/other.txt", "d/ReadMe.txt"),
        ],
        vec![step(rename, "d", "D"), step(rename, "D/sub", "D/SUB")],
    ];

    for case in cases {
        let mut log = vec![
            step(mkdir, "d/sub", ""),
            step(create, "d/README.txt", "readme"),
            step(create, "d/sub/file", "file"),
            Do::Apply,
        ];

        log.extend(case);

        if let Err(error) = check::<windows::Staged>(&log, true, windows_memories) {
            panic!("{log:?}\n{error}");
        }

        if let Err(error) = check::<unix::Staged>(&log, true, unix_memories_ignoring_case) {
            panic!("{log:?}\n{error}");
        }
    }
}

/// What is below is named as it is called there, whatever case it was given
/// by, and what is called by another case once it is applied is shown to be.
#[test]
fn names_below_by_another_case() {
    let step = |what, a: &str, b: &str| Do::Step(what, a.into(), b.into());
    let (mkdir, create, rename, remove, remove_all) = (0, 2, 9, 15, 17);

    let cases = [
        vec![
            step(remove, "d/readme.txt", ""),
            step(create, "d/ReadMe.txt", "new"),
        ],
        vec![step(remove_all, "d/SUB", ""), step(mkdir, "d/Sub", "")],
        vec![
            step(rename, "d/readme.txt", "d/other.txt"),
            step(rename, "d/sub/file", "d/README.TXT"),
        ],
        vec![step(remove, "D/SUB/FILE", "")],
    ];

    for case in cases {
        let mut log = vec![
            step(mkdir, "d/sub", ""),
            step(create, "d/README.txt", "readme"),
            step(create, "d/sub/file", "file"),
            Do::Apply,
        ];

        log.extend(case);

        if let Err(error) = check::<windows::Staged>(&log, true, windows_memories) {
            panic!("{log:?}\n{error}");
        }

        if let Err(error) = check::<unix::Staged>(&log, true, unix_memories_ignoring_case) {
            panic!("{log:?}\n{error}");
        }
    }

    // What is renamed away is removed from under the name the base has it by,
    // where what is made in its place is called by another case.
    let log = [
        step(mkdir, "B/a/a", ""),
        Do::Apply,
        step(rename, "b", "c"),
        step(mkdir, "b/b/c", ""),
    ];

    if let Err(error) = check::<unix::Staged>(&log, true, unix_memories_ignoring_case) {
        panic!("{log:?}\n{error}");
    }

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new();
    base.put(w(r"C:\d\README.txt"), b"readme").unwrap();
    let staged = windows::Staged::new(base);
    staged
        .rename(w(r"C:\D\readme.txt"), w(r"C:\D\ReadMe.txt"))
        .unwrap();

    let changes = staged.changes().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path.as_wide(), w(r"C:\d\ReadMe.txt"));
    assert_eq!(
        changes[0].change,
        ChangeKind::Moved(w(r"C:\d\README.txt").into())
    );
    assert_eq!(staged.file_name(w(r"C:\D")).unwrap(), w("d"));

    let base = unix::Memory::new();
    base.case_sensitive(false);
    base.put(b"/d/README.txt", b"readme").unwrap();
    let staged = unix::Staged::new(base);
    staged.rename(b"/D/readme.txt", b"/D/ReadMe.txt").unwrap();

    let changes = staged.changes().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path.as_bytes(), b"/d/ReadMe.txt");
    assert_eq!(
        changes[0].change,
        ChangeKind::Moved(b"/d/README.txt".to_vec().into())
    );
    assert_eq!(staged.file_name(b"/D").unwrap(), b"d");
}

/// What Windows does with names in a path is done to what is staged on top of
/// any filesystem, and the null device is never looked for below, where a
/// real one is not a file.
#[test]
fn windows_names_like_below() {
    use std::io::{ErrorKind, Read, Write};

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new_ntfs();
    base.put(w(r"C:\dir\file"), b"below").unwrap();
    let staged = windows::Staged::new(base.clone());

    staged.metadata(w(r"C:\dir")).unwrap();
    _ = base.looked();
    staged
        .create_new(w(r"C:\dir\NUL"))
        .unwrap()
        .write_all(b"x")
        .unwrap();
    let mut data = Vec::new();
    staged
        .open(w(r"C:\dir\nul"))
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert!(data.is_empty());
    assert_eq!(base.looked(), 0);

    let kind = |result: io::Result<()>| result.unwrap_err().kind();
    let stat = |path: &str| kind(staged.metadata(w(path)).map(drop));
    assert_eq!(stat(r"C:\dir\file\"), ErrorKind::NotADirectory);
    assert_eq!(
        kind(staged.create_new(w(r"C:\dir\new\")).map(drop)),
        ErrorKind::NotADirectory
    );
    assert_eq!(
        kind(staged.rename(w(r"C:\dir\file"), w(r"C:\dir\file\into"))),
        ErrorKind::InvalidInput
    );
    let error = staged.read_link(w(r"C:\dir\file")).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(4390));
    assert_eq!(
        kind(staged.create_dir_all(w(r"C:\made..\sub"))),
        ErrorKind::NotFound
    );

    let changes = staged.changes().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path.as_wide(), w(r"C:\made"));
}

/// What is written through another case of its name and then given that case
/// is called by it once applied on NTFS, as on APFS.
#[test]
fn windows_case_after_writing() {
    use std::io::{Read, Write};

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let base = windows::Memory::new_ntfs();
    base.put(w(r"C:\notes.txt"), b"x").unwrap();
    let staged = windows::Staged::new(base.clone());

    let mut options = windows::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    staged
        .open_with(w(r"C:\Notes.txt"), &options)
        .unwrap()
        .write_all(b"hi")
        .unwrap();
    staged
        .rename(w(r"C:\notes.txt"), w(r"C:\Notes.txt"))
        .unwrap();

    staged.apply().unwrap();
    assert_eq!(
        windows_walked(base.clone(), w(r"C:\")),
        [windows::PathBuf::from(w(r"C:\Notes.txt"))]
    );
    let mut data = Vec::new();
    base.open(w(r"C:\Notes.txt"))
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"hi");
}

/// A Windows filesystem where one directory also goes by a short name, as
/// `C:\Users\RUNNER~1` is another name of `C:\Users\runneradmin` and what
/// [`windows::Filesystem::file_name`] gives the long name for.
struct ShortName {
    inner: windows::Memory,
    short: Vec<u16>,
    long: Vec<u16>,
}

impl ShortName {
    /// A path with the short name written as the long one.
    fn long(&self, path: &windows::Path) -> windows::PathBuf {
        let lower =
            |unit: &u16| u8::try_from(*unit).map_or(*unit, |b| b.to_ascii_lowercase().into());
        let is_short = |name: &[u16]| name.iter().map(lower).eq(self.short.iter().map(lower));

        let mut out = Vec::new();

        for (n, name) in path
            .as_wide()
            .split(|unit| *unit == u16::from(b'\\'))
            .enumerate()
        {
            if n > 0 {
                out.push(u16::from(b'\\'));
            }

            out.extend_from_slice(if is_short(name) { &self.long } else { name });
        }

        windows::PathBuf::from(out)
    }
}

impl crate::windows::filesystem::sealed::Sealed for ShortName {
    fn rules(&self) -> terrarium_core::backend::windows::Rules {
        self.inner.current_rules().into()
    }
}

impl windows::filesystem::Dispatch for ShortName {
    fn set_permissions(
        &self,
        path: &windows::Path,
        permissions: windows::Permissions,
    ) -> io::Result<()> {
        self.inner.set_permissions(self.long(path), permissions)
    }

    fn current_dir(&self) -> io::Result<windows::PathBuf> {
        Ok(self.inner.current_dir())
    }

    fn current_dir_of(&self, drive: u8) -> io::Result<windows::PathBuf> {
        self.inner.current_dir_of(drive)
    }

    fn set_current_dir(&self, path: &windows::Path) -> io::Result<()> {
        self.inner.set_current_dir(self.long(path))
    }

    fn metadata(&self, path: &windows::Path) -> io::Result<windows::Metadata> {
        self.inner.metadata(self.long(path))
    }

    fn symlink_metadata(&self, path: &windows::Path) -> io::Result<windows::Metadata> {
        self.inner.symlink_metadata(self.long(path))
    }

    fn file_name(&self, path: &windows::Path) -> io::Result<Vec<u16>> {
        self.inner.file_name(self.long(path))
    }

    fn read_link(&self, path: &windows::Path) -> io::Result<windows::PathBuf> {
        self.inner.read_link(self.long(path))
    }

    fn canonicalize(&self, path: &windows::Path) -> io::Result<windows::PathBuf> {
        self.inner.canonicalize(self.long(path))
    }

    fn absolute(&self, path: &windows::Path) -> io::Result<windows::PathBuf> {
        self.inner.absolute(path)
    }

    fn read_dir(&self, path: &windows::Path) -> io::Result<windows::ReadDir> {
        self.inner.read_dir(self.long(path))
    }

    fn create_dir(&self, path: &windows::Path) -> io::Result<()> {
        let builder = windows::DirBuilder::new();
        self.inner.create_dir_with(self.long(path), &builder)
    }

    fn set_times(&self, path: &windows::Path, times: windows::FileTimes) -> io::Result<()> {
        self.inner.set_times(self.long(path), times)
    }

    fn set_times_nofollow(
        &self,
        path: &windows::Path,
        times: windows::FileTimes,
    ) -> io::Result<()> {
        self.inner.set_times_nofollow(self.long(path), times)
    }

    fn open(&self, path: &windows::Path) -> io::Result<File> {
        self.inner.open(self.long(path))
    }

    fn open_with(&self, path: &windows::Path, options: &windows::OpenOptions) -> io::Result<File> {
        self.inner.open_with(self.long(path), options)
    }

    fn create_new(&self, path: &windows::Path) -> io::Result<File> {
        self.inner.create_new(self.long(path))
    }

    fn symlink(&self, target: &windows::Path, path: &windows::Path) -> io::Result<()> {
        self.inner.symlink(target, self.long(path))
    }

    fn hard_link(&self, original: &windows::Path, path: &windows::Path) -> io::Result<()> {
        self.inner.hard_link(self.long(original), self.long(path))
    }

    fn copy(&self, from: &windows::Path, to: &windows::Path) -> io::Result<()> {
        self.inner.copy(self.long(from), self.long(to))
    }

    fn rename(&self, from: &windows::Path, to: &windows::Path) -> io::Result<()> {
        self.inner.rename(self.long(from), self.long(to))
    }

    fn rename_new(&self, from: &windows::Path, to: &windows::Path) -> io::Result<()> {
        self.inner.rename_new(self.long(from), self.long(to))
    }

    fn exchange(&self, a: &windows::Path, b: &windows::Path) -> io::Result<()> {
        self.inner.exchange(self.long(a), self.long(b))
    }

    fn remove_file(&self, path: &windows::Path) -> io::Result<()> {
        self.inner.remove_file(self.long(path))
    }

    fn remove_dir(&self, path: &windows::Path) -> io::Result<()> {
        self.inner.remove_dir(self.long(path))
    }

    fn remove_dir_all(&self, path: &windows::Path) -> io::Result<()> {
        self.inner.remove_dir_all(self.long(path))
    }

    fn try_lock(&self, path: &windows::Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock(self.long(path))
    }

    fn lock(&self, path: &windows::Path) -> io::Result<Lock> {
        self.inner.lock(self.long(path))
    }

    fn try_lock_shared(&self, path: &windows::Path) -> io::Result<Option<Lock>> {
        self.inner.try_lock_shared(self.long(path))
    }

    fn lock_shared(&self, path: &windows::Path) -> io::Result<Lock> {
        self.inner.lock_shared(self.long(path))
    }

    fn is_symlink_dir(&self, path: &windows::Path) -> io::Result<bool> {
        self.inner.is_symlink_dir(self.long(path))
    }

    fn symlink_dir(&self, target: &windows::Path, path: &windows::Path) -> io::Result<()> {
        self.inner.symlink_dir(target, self.long(path))
    }

    fn symlink_file(&self, target: &windows::Path, path: &windows::Path) -> io::Result<()> {
        self.inner.symlink_file(target, self.long(path))
    }
}

/// What is staged below a directory reached by another name of it than the
/// one it has, like the short name `RUNNER~1`, is applied, and a change to
/// the case of the name it has is still a change below.
#[test]
fn windows_short_names_below() {
    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();

    let base = windows::Memory::new_ntfs();
    base.create_dir_all(w(r"C:\Users\runneradmin\Temp"))
        .unwrap();
    let short = windows::filesystem::erase(ShortName {
        inner: base.clone(),
        short: w("RUNNER~1"),
        long: w("runneradmin"),
    });

    let staged = windows::Staged::new(short.clone());
    staged
        .create_dir_all(w(r"C:\Users\RUNNER~1\Temp\made"))
        .unwrap();
    staged.apply().unwrap();
    let made = base.metadata(w(r"C:\Users\runneradmin\Temp\made"));
    assert!(made.unwrap().is_dir());

    let staged = windows::Staged::new(short);
    staged
        .create_dir_all(w(r"C:\Users\RUNNER~1\Temp\other"))
        .unwrap();
    base.rename(w(r"C:\Users\runneradmin"), w(r"C:\Users\RunnerAdmin"))
        .unwrap();
    let error = staged.apply().unwrap_err();
    assert!(
        matches!(&error.reason, Reason::Changed(path) if path.as_wide() == w(r"C:\Users\RUNNER~1")),
        "{error:?}"
    );
}

/// A path like `C:file` is from the current directory of that drive in the
/// filesystem below, whatever of it was seen by what is staged, also after
/// that has been applied.
#[test]
fn windows_current_directories_of_drives() {
    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();

    let read = |fs: &windows::Filesystem, path: &str| {
        let mut data = String::new();
        fs.open(w(path))?.read_to_string(&mut data)?;
        Ok::<_, io::Error>(data)
    };

    let write = |fs: &windows::Staged, path: &str| {
        fs.create_new(w(path)).unwrap().write_all(b"made").unwrap();
    };

    let base = windows::Memory::new();
    base.add_drive(b'D').unwrap();
    base.put(w(r"C:\f"), b"root").unwrap();
    base.put(w(r"C:\a\f"), b"a").unwrap();
    base.put(w(r"C:\b\f"), b"b").unwrap();
    base.put(w(r"D:\f"), b"d").unwrap();
    base.set_current_dir(w(r"C:\a")).unwrap();
    base.set_current_dir(w(r"D:\")).unwrap();

    // Which never sees `C:\a` as the current directory.
    let staged = windows::Staged::new(base.clone());
    let fs = windows::Filesystem::from(staged.clone());
    let twice = windows::Filesystem::from(windows::Staged::new(staged.clone()));

    for fs in [&fs, &twice] {
        assert_eq!(read(fs, "C:f").unwrap(), "a");
        assert_eq!(read(fs, r"C:..\f").unwrap(), "root");
        assert_eq!(read(fs, "f").unwrap(), "d");
        assert_eq!(read(fs, "D:f").unwrap(), "d");
        // A drive that is not there.
        assert_eq!(read(fs, "E:f").unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    write(&staged, "C:new");
    staged.symlink(w("C:f"), w(r"D:\link")).unwrap();
    staged.apply().unwrap();
    assert_eq!(read(&base.clone().into(), r"C:\a\new").unwrap(), "made");
    assert!(base.metadata(w(r"C:\new")).is_err());
    assert_eq!(read(&base.clone().into(), r"D:\link").unwrap(), "a");

    assert_eq!(read(&fs, "C:f").unwrap(), "a");
    write(&staged, "C:again");

    // It is where the filesystem below is by now, without that being seen
    // while it is on the drive.
    base.set_current_dir(w(r"C:\b")).unwrap();
    base.set_current_dir(w(r"D:\")).unwrap();
    assert_eq!(read(&fs, "C:f").unwrap(), "b");
    assert_eq!(read(&twice, "C:f").unwrap(), "b");

    staged.apply().unwrap();
    assert_eq!(read(&base.clone().into(), r"C:\a\again").unwrap(), "made");
    assert_eq!(read(&fs, "C:f").unwrap(), "b");
}

/// What is staged is on a device of its own until it is applied, and what is
/// not staged is where it is below.
#[test]
fn staged_devices() {
    let base = unix::Memory::new();
    base.put(b"/below", b"hello").unwrap();
    let fs = unix::Staged::new(base.clone());
    fs.create_new(b"/file")
        .unwrap()
        .write_all(b"hello")
        .unwrap();
    fs.hard_link(b"/file", b"/link").unwrap();

    let below = base.metadata(b"/below").unwrap();
    assert_eq!(
        (
            fs.metadata(b"/below").unwrap().dev(),
            fs.metadata(b"/below").unwrap().ino()
        ),
        (below.dev(), below.ino())
    );

    let file = fs.metadata(b"/file").unwrap();
    assert_eq!(file.dev(), u64::MAX);
    assert_ne!(file.dev(), below.dev());
    assert_eq!(fs.metadata(b"/link").unwrap().ino(), file.ino());

    fs.apply().unwrap();
    let applied = base.metadata(b"/file").unwrap();
    assert_eq!(fs.metadata(b"/file").unwrap().dev(), applied.dev());
    assert_eq!(base.metadata(b"/link").unwrap().ino(), applied.ino());
}

/// What is staged can be moved to another filesystem, which it then can't be
/// once it is applied, and is where it was.
#[test]
fn staged_between_filesystems() {
    let base = unix::Memory::new();
    base.put(b"/file", b"hello").unwrap();
    base.put(b"/other", b"other").unwrap();
    base.add_filesystem(b"/mnt").unwrap();
    base.put(b"/mnt/there", b"there").unwrap();
    let below = base.clone();

    let check = |stage: fn(&unix::Staged)| {
        let fs = unix::Staged::new(base.clone());
        stage(&fs);

        let error = fs.apply().unwrap_err();
        let Reason::Failed(failed) = &error.reason else {
            panic!("{error}");
        };
        assert_eq!(failed.kind(), io::ErrorKind::CrossesDevices);
        assert_eq!(error.operation.name(), "rename");

        for (path, len) in [(&b"/file"[..], 5), (b"/other", 5), (b"/mnt/there", 5)] {
            assert_eq!(below.metadata(path).unwrap().len(), len);
        }
    };

    check(|fs| fs.rename(b"/file", b"/mnt/file").unwrap());
    check(|fs| fs.rename(b"/file", b"/mnt/there").unwrap());
    check(|fs| fs.rename(b"/mnt/there", b"/other").unwrap());

    // What is new is made where it is to be.
    let fs = unix::Staged::new(base.clone());
    fs.create_new(b"/new").unwrap().write_all(b"new").unwrap();
    fs.rename(b"/new", b"/mnt/new").unwrap();
    fs.apply().unwrap();
    assert_eq!(base.metadata(b"/mnt/new").unwrap().len(), 3);
}

/// The same between drives.
#[test]
fn windows_staged_between_drives() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    let base = windows::Memory::new();
    base.add_drive(b'D').unwrap();
    base.put(w(r"C:\file"), b"hello").unwrap();
    base.put(w(r"D:\there"), b"there").unwrap();

    for to in [r"D:\file", r"D:\there"] {
        let fs = windows::Staged::new(base.clone());
        fs.rename(w(r"C:\file"), w(to)).unwrap();

        let error = fs.apply().unwrap_err();
        let Reason::Failed(failed) = &error.reason else {
            panic!("{error}");
        };
        assert_eq!(failed.kind(), io::ErrorKind::CrossesDevices);
        assert_eq!(base.metadata(w(r"C:\file")).unwrap().len(), 5);
        assert_eq!(base.metadata(w(r"D:\there")).unwrap().len(), 5);
    }
}

/// Two that are staged to trade places can't once they are on different
/// filesystems, and what was moved out of the way for that is still there.
#[test]
fn staged_exchange_between_filesystems() {
    let base = unix::Memory::new();
    base.put(b"/a", b"a").unwrap();
    base.add_filesystem(b"/mnt").unwrap();
    base.put(b"/mnt/b", b"bb").unwrap();

    let fs = unix::Staged::new(base.clone());
    fs.rename(b"/a", b"/c").unwrap();
    fs.rename(b"/mnt/b", b"/a").unwrap();
    fs.rename(b"/c", b"/mnt/b").unwrap();

    let error = fs.apply().unwrap_err();
    let Reason::Failed(failed) = &error.reason else {
        panic!("{error}");
    };
    assert_eq!(failed.kind(), io::ErrorKind::CrossesDevices);

    let mut lens = unix_walked(base.clone(), b"/")
        .into_iter()
        .map(|path| base.metadata(path).unwrap())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .collect::<Vec<_>>();
    lens.sort_unstable();
    assert_eq!(lens, [1, 2]);
}

/// A link made where nothing is yet is a link to a file, which Windows does
/// not follow to the directory that is made there later, though it does go
/// through it to what is in that directory.
#[test]
fn windows_file_link_to_a_later_directory() {
    use std::io::ErrorKind::{AlreadyExists, NotADirectory, PermissionDenied};

    let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
    let kind = |result: io::Result<()>| result.unwrap_err().kind();

    let check = |fs: &windows::Filesystem| {
        fs.create_dir_all(w(r"C:\b")).unwrap();
        fs.symlink(w("A"), w(r"C:\B\b")).unwrap();
        fs.create_dir_all(w(r"C:\b\A\c")).unwrap();

        let link = w(r"C:\b\b");
        assert!(!fs.is_symlink_dir(&link).unwrap());
        assert!(fs.symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(kind(fs.metadata(&link).map(drop)), PermissionDenied);
        assert_eq!(kind(fs.canonicalize(&link).map(drop)), PermissionDenied);
        assert_eq!(kind(fs.open(&link).map(drop)), PermissionDenied);
        assert_eq!(kind(fs.create_dir_all(&link)), AlreadyExists);

        let inside = w(r"C:\b\b\c");
        assert!(fs.metadata(&inside).unwrap().is_dir());
        assert_eq!(
            fs.canonicalize(&inside).unwrap().as_wide(),
            w(r"\\?\C:\b\A\c")
        );
        assert_eq!(kind(fs.read_dir(&link).map(drop)), NotADirectory);
    };

    check(&windows::Memory::new_ntfs().into());

    let base = windows::Memory::new_ntfs();
    let staged = windows::Staged::new(base.clone());
    check(&staged.clone().into());
    staged.apply().unwrap();
    assert!(!base.is_symlink_dir(w(r"C:\b\b")).unwrap());
    assert_eq!(
        kind(base.metadata(w(r"C:\b\b")).map(drop)),
        PermissionDenied
    );

    // What is staged on top of such a link sees it as it is below.
    let staged = windows::Staged::new(base.clone());
    check_below(&staged);

    fn check_below(fs: &windows::Staged) {
        let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();
        let link = w(r"C:\b\b");
        assert_eq!(fs.metadata(&link).unwrap_err().kind(), PermissionDenied);
        assert_eq!(fs.canonicalize(&link).unwrap_err().kind(), PermissionDenied);
        assert!(fs.metadata(w(r"C:\b\b\c")).unwrap().is_dir());
    }
}

/// The times of symbolic links are staged and applied to the links, both
/// those that are made and those that are in the base already.
#[test]
fn stages_link_times() {
    const T: unix::SystemTime = unix::SystemTime::from_secs(1);
    let times = unix::FileTimes::new().set_modified(T);

    let base = unix::Memory::new();
    base.put(b"/file", b"hello").unwrap();
    base.symlink(b"file", b"/old").unwrap();
    let modified = base.metadata(b"/file").unwrap().modified();

    let staged = unix::Staged::new(base.clone());
    staged.symlink(b"file", b"/new").unwrap();
    staged.set_times_nofollow(b"/old", times).unwrap();
    staged.set_times_nofollow(b"/new", times).unwrap();

    let changes = staged
        .changes()
        .unwrap()
        .iter()
        .map(|change| change.path.clone().into_vec())
        .collect::<Vec<_>>();
    assert_eq!(changes, [b"/new".to_vec(), b"/old".to_vec()]);
    assert_ne!(base.symlink_metadata(b"/old").unwrap().modified(), T);

    staged.apply().unwrap();

    for path in [b"/old".as_slice(), b"/new"] {
        assert_eq!(base.symlink_metadata(path).unwrap().modified(), T);
        assert_eq!(base.metadata(path).unwrap().modified(), modified);
    }
}

/// As on Unix, the times of symbolic links on Windows are applied to the
/// links.
#[test]
fn stages_windows_link_times() {
    const T: windows::SystemTime = windows::SystemTime::from_filetime(116_444_736_010_000_000);

    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    let times = windows::FileTimes::new().set_modified(T);

    let base = windows::Memory::new();
    base.put(w(r"C:\file"), b"hello").unwrap();
    base.symlink(w("file"), w(r"C:\old")).unwrap();
    let modified = base.metadata(w(r"C:\file")).unwrap().modified();

    let staged = windows::Staged::new(base.clone());
    staged.symlink(w("file"), w(r"C:\new")).unwrap();
    staged.set_times_nofollow(w(r"C:\old"), times).unwrap();
    staged.set_times_nofollow(w(r"C:\new"), times).unwrap();

    let names = staged
        .operations()
        .iter()
        .map(|op| op.name())
        .collect::<Vec<_>>();
    assert_eq!(names, ["symlink", "set_times", "set_times"]);

    staged.apply().unwrap();

    for path in [r"C:\old", r"C:\new"] {
        assert_eq!(base.symlink_metadata(w(path)).unwrap().modified(), T);
        assert_eq!(base.metadata(w(path)).unwrap().modified(), modified);
    }
}

/// When something was created can only be set where the filesystem lets it
/// be, and what is staged sets it on the base when it is applied, without
/// moving when it was modified.
#[test]
fn stages_created_times() {
    const T: unix::SystemTime = unix::SystemTime::from_secs(1);

    let base = unix::Memory::new();
    base.put(b"/file", b"hello").unwrap();
    base.create_dir_all(b"/dir").unwrap();

    let created = unix::FileTimes::new().set_created(T);
    let error = base.set_times(b"/file", created).unwrap_err();
    assert_eq!(error.kind(), Unsupported);

    base.set_created(true);
    let staged = unix::Staged::new(base.clone());
    let error = staged.set_times(b"/missing", created).unwrap_err();
    assert_eq!(error.kind(), NotFound);

    for path in [b"/file".as_slice(), b"/dir"] {
        let before = base.metadata(path).unwrap();
        staged.set_times(path, created).unwrap();
        let after = staged.metadata(path).unwrap();
        assert_eq!(after.created(), Some(T));
        assert_eq!(after.modified(), before.modified());
        assert_ne!(base.metadata(path).unwrap().created(), Some(T));
    }

    let changes = staged
        .changes()
        .unwrap()
        .iter()
        .map(|change| change.path.clone().into_vec())
        .collect::<Vec<_>>();
    assert_eq!(changes, [b"/dir".to_vec(), b"/file".to_vec()]);
    assert!(
        staged
            .operations()
            .iter()
            .all(|op| op.name() == "set_times")
    );

    let modified = base.metadata(b"/file").unwrap().modified();
    staged.apply().unwrap();

    for path in [b"/file".as_slice(), b"/dir"] {
        assert_eq!(base.metadata(path).unwrap().created(), Some(T));
    }

    assert_eq!(base.metadata(b"/file").unwrap().modified(), modified);
}

/// What is staged gets the time from the clock of what it is staged over,
/// whichever that is by then.
#[test]
fn staged_times_follow_the_base_clock() {
    let (base, fs) = with(&["/a"]);
    let modified = |path: &str| fs.metadata(p(path)).unwrap().modified().unwrap();

    let clock = Clock::frozen();
    clock.set(secs(10)).unwrap();
    base.set_clock(clock.clone());
    write(&fs, "/b", "b");
    assert_eq!(modified("/b"), secs(10));

    clock.advance(Duration::from_secs(5)).unwrap();
    fs.set_times(p("/a"), FileTimes::new().set_modified(secs(1)))
        .unwrap();
    fs.open_with(p("/a"), OpenOptions::new().append(true))
        .unwrap()
        .write_all(b"more")
        .unwrap();
    assert_eq!(modified("/a"), secs(15));
    assert_eq!(super::changed(&fs.metadata(p("/a")).unwrap()), secs(15));
}

/// What is staged says who has it once it is applied, whoever has what it was
/// made from or takes the place of.
#[test]
fn staged_owners() {
    type Stage = fn(&unix::Staged);
    type Owners = &'static [(&'static [u8], bool)];

    fn write(fs: &unix::Staged, path: &[u8]) {
        let mut options = unix::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let mut file = fs.open_with(path, &options).unwrap();
        file.write_all(b"there").unwrap();
    }

    // What is staged, and whether each path then belongs to who has what is
    // below rather than to this process.
    let stages: &[(Stage, Owners)] = &[
        (
            |_| {},
            &[(b"/file", true), (b"/dir", true), (b"/dir/in", true)],
        ),
        (
            |fs| {
                write(fs, b"/file");
                write(fs, b"/dir/new");
            },
            &[(b"/file", false), (b"/dir", true), (b"/dir/new", false)],
        ),
        (
            |fs| {
                fs.set_permissions(b"/file", unix::Permissions::from_mode(0o600))
                    .unwrap();
                fs.set_permissions(b"/dir", unix::Permissions::from_mode(0o700))
                    .unwrap();
            },
            &[(b"/file", true), (b"/dir", true)],
        ),
        (
            |fs| {
                fs.copy(b"/file", b"/copy").unwrap();
                fs.hard_link(b"/file", b"/hard").unwrap();
                fs.rename(b"/dir", b"/moved").unwrap();
                fs.symlink(b"/file", b"/link").unwrap();
            },
            &[
                (b"/file", true),
                (b"/copy", false),
                (b"/hard", true),
                (b"/moved", true),
                (b"/moved/in", true),
                (b"/link", false),
            ],
        ),
        // A directory that is made where one is below is that one.
        (
            |fs| {
                fs.remove_dir_all(b"/dir").unwrap();
                fs.create_dir_all(b"/dir/sub/new").unwrap();
            },
            &[
                (b"/dir", true),
                (b"/dir/sub", true),
                (b"/dir/sub/new", false),
            ],
        ),
        // Unless it is somewhere else.
        (
            |fs| {
                fs.rename(b"/dir", b"/moved").unwrap();
                fs.create_dir_all(b"/dir/sub").unwrap();
            },
            &[
                (b"/dir", false),
                (b"/dir/sub", false),
                (b"/moved", true),
                (b"/moved/sub", true),
            ],
        ),
        // Until it is not.
        (
            |fs| {
                fs.rename(b"/dir", b"/moved").unwrap();
                fs.create_dir_all(b"/dir").unwrap();
                fs.remove_dir_all(b"/moved").unwrap();
            },
            &[(b"/dir", true)],
        ),
        // One that is made somewhere else is that one once it is moved there.
        (
            |fs| {
                fs.create_dir_all(b"/made").unwrap();
                fs.remove_dir_all(b"/dir").unwrap();
                fs.rename(b"/made", b"/dir").unwrap();
            },
            &[(b"/dir", true)],
        ),
        (
            |fs| {
                fs.remove_file(b"/file").unwrap();
                fs.create_dir_all(b"/file").unwrap();
                fs.remove_dir_all(b"/dir").unwrap();
                write(fs, b"/dir");
            },
            &[(b"/file", false), (b"/dir", false)],
        ),
    ];

    for (index, (stage, expected)) in stages.iter().enumerate() {
        let base = unix::Memory::new();
        base.put(b"/file", b"hello").unwrap();
        base.put(b"/dir/in", b"hello").unwrap();
        base.create_dir_all(b"/dir/sub").unwrap();
        let made = base.metadata(b"/file").unwrap();
        let made = (made.uid(), made.gid());
        let below = (made.0 + 1, made.1 + 2);

        for path in [&b"/file"[..], b"/dir", b"/dir/in", b"/dir/sub"] {
            base.set_owner(path, below.0, below.1).unwrap();
        }

        let fs = unix::Staged::new(base.clone());
        stage(&fs);

        let check = |fs: &unix::Filesystem, when: &str| {
            for (path, theirs) in *expected {
                let metadata = fs.symlink_metadata(path).unwrap();
                assert_eq!(
                    (metadata.uid(), metadata.gid()),
                    if *theirs { below } else { made },
                    "{index} {when}: {}",
                    path.escape_ascii()
                );
            }
        };

        check(&fs.clone().into(), "staged");
        fs.apply().unwrap();
        check(&base.clone().into(), "applied");
        check(&fs.clone().into(), "after");
    }
}

/// What nothing can take again would only ever grow.
#[test]
fn what_is_opened_is_not_remembered() {
    let base = unix::Memory::new();
    base.put(b"/below", b"a").unwrap();
    let staged = unix::Staged::new(base.clone());
    staged.create_new(b"/staged").unwrap();

    for path in ["/below", "/staged", "/below"] {
        staged.open(path.as_bytes()).unwrap();
    }

    assert!(staged.opened().is_empty());
    assert_eq!(base.opened(), ["/below", "/below"].map(unix::Path::new));

    // Which is what any other is staged in.
    let upper = windows::memory::Upper::on(crate::memory::lower::NoLower::default());
    upper.add_volume(windows::path::Volume::Drive(b'C'));
    let path = r"C:\file".encode_utf16().collect::<Vec<_>>();
    let path = windows::Path::new(&path);
    upper.create_new(path).unwrap();
    upper.open(path).unwrap();
    assert!(upper.opened().is_empty());
}

/// Which would otherwise be copied to be what it already is.
#[test]
fn writing_nothing_stages_nothing() {
    let base = Memory::new();
    base.put("/file", b"hello").unwrap();
    let staged = Staged::new(base);
    let options = OpenOptions::new().write(true).clone();
    let mut file = staged.open_with(Path::new("/file"), &options).unwrap();

    assert_eq!(file.write(b"").unwrap(), 0);
    assert!(staged.changes().unwrap().is_empty());
    assert!(staged.operations().is_empty());
}

/// What is kept for as long as it is open is not any longer.
#[test]
fn what_is_removed_goes_once_it_is_closed() {
    let fs = unix::Staged::new(unix::Memory::new());
    let kept = Arc::new(());

    for removed_first in [true, false] {
        let data = kept.clone();
        let read = move || {
            let _ = &data;
            Ok(b"hello".to_vec())
        };
        fs.create_from(b"/file", 5, Arc::new(read)).unwrap();
        let one = fs.open(b"/file").unwrap();
        let two = fs.open(b"/file").unwrap();
        drop(one);

        if removed_first {
            fs.remove_file(b"/file").unwrap();
            assert_eq!(Arc::strong_count(&kept), 2);
            drop(two);
        } else {
            drop(two);
            fs.remove_file(b"/file").unwrap();
        }

        assert_eq!(Arc::strong_count(&kept), 1);
    }
}

/// What is open to read goes over to what is in memory once it is written to,
/// wherever what is in it was, and is only opened once below.
#[test]
fn reading_follows_what_is_written() {
    let base = unix::Memory::new();
    base.put(b"/below", b"hello").unwrap();
    base.put(b"/original", b"hello").unwrap();

    let fs = unix::Staged::new(base.clone());
    fs.copy(b"/original", b"/copy").unwrap();
    let read: crate::Elsewhere = Arc::new(|| Ok(b"hello".to_vec()));
    fs.create_from(b"/elsewhere", 5, read).unwrap();
    let staged = fs.operations().len();

    let paths: [&[u8]; 3] = [b"/below", b"/copy", b"/elsewhere"];
    let mut files = paths.map(|path| (path, fs.open(path).unwrap()));
    let opened = base.opened().len();
    _ = base.looked();

    for (_, file) in &mut files {
        let mut buf = [0; 2];

        for expected in [b"he", b"ll"] {
            file.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, expected);
        }

        assert_eq!(file.read_at(&mut buf, 0).unwrap(), 2);
        assert_eq!(&buf, b"he");
    }

    assert_eq!((opened, base.opened().len(), base.looked()), (2, 0, 0));
    assert_eq!(fs.operations().len(), staged);

    for (path, file) in &mut files {
        let options = unix::OpenOptions::new().append(true).clone();
        let mut writer = fs.open_with(*path, &options).unwrap();
        writer.write_all(b" there").unwrap();

        let mut rest = String::new();
        file.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "o there");
        assert_eq!(file.seek(SeekFrom::End(-5)).unwrap(), 6);
        assert_eq!(file.metadata().unwrap().len(), 11);
    }

    fs.apply().unwrap();

    for (_, file) in &mut files {
        let mut rest = String::new();
        file.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "there");
        assert_eq!(file.metadata().unwrap().len(), 11);
    }
}

/// Like [`writes_to_every_name_below`], on Windows.
#[test]
fn windows_writes_to_every_name_below() {
    type Look = fn(&windows::Staged);

    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn read(mut file: File) -> Vec<u8> {
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        data
    }

    let append = windows::OpenOptions::new().append(true).clone();

    let looks: &[(Look, Look)] = &[
        (|_| {}, |_| {}),
        (|fs| _ = fs.metadata(w(r"C:\dir\b")).unwrap(), |_| {}),
        (|_| {}, |fs| _ = fs.metadata(w(r"C:\dir\b")).unwrap()),
        (|fs| _ = fs.read_dir(w(r"C:\dir")).unwrap(), |_| {}),
    ];

    for (before, after) in looks {
        let base = windows::Memory::new_ntfs();
        base.put(w(r"C:\a"), b"hello").unwrap();
        base.create_dir_all(w(r"C:\dir")).unwrap();
        base.hard_link(w(r"C:\a"), w(r"C:\dir\b")).unwrap();
        let id = base.metadata(w(r"C:\a")).unwrap().id();

        let staged = windows::Staged::new(base.clone());
        before(&staged);
        let mut file = staged.open_with(w(r"C:\a"), &append).unwrap();
        file.write_all(b"!").unwrap();
        after(&staged);

        // By another case as well.
        assert_eq!(read(staged.open(w(r"C:\DIR\B")).unwrap()), b"hello!");
        assert_eq!(staged.metadata(w(r"C:\dir\b")).unwrap().id(), id);

        let operations = staged.operations();
        let operations = operations
            .iter()
            .map(|o| (o.name(), o.path().to_path_buf()));
        let expected = [("write", windows::PathBuf::from(w(r"C:\a")))];
        assert_eq!(operations.collect::<Vec<_>>(), expected);

        let changes = staged.changes().unwrap();
        assert_eq!(changes.len(), 2);

        for change in &changes {
            assert_eq!(change.change, ChangeKind::Changed);
            let (before, after) = (change.before.as_ref(), change.after.as_ref());
            assert_eq!(read(before.unwrap().open().unwrap()), b"hello");
            assert_eq!(read(after.unwrap().open().unwrap()), b"hello!");
        }

        staged.apply().unwrap();
        assert!(file.write_all(b"?").is_err());

        for name in [r"C:\a", r"C:\dir\b"] {
            assert_eq!(base.metadata(w(name)).unwrap().id(), id);
            assert_eq!(read(base.open(w(name)).unwrap()), b"hello!");
        }
    }
}

/// Like [`finds_changes_by_other_names_below`], on Windows, where what is locked
/// below can't be written to either.
#[test]
fn windows_changes_by_other_names_below() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn read(fs: &windows::Memory, path: &str) -> Vec<u8> {
        let mut data = Vec::new();
        fs.open(w(path)).unwrap().read_to_end(&mut data).unwrap();
        data
    }

    fn linked() -> (windows::Memory, windows::Staged) {
        let base = windows::Memory::new_ntfs();
        base.put(w(r"C:\a"), b"hello").unwrap();
        base.hard_link(w(r"C:\a"), w(r"C:\b")).unwrap();
        let staged = windows::Staged::new(base.clone());
        let append = windows::OpenOptions::new().append(true).clone();
        let mut file = staged.open_with(w(r"C:\a"), &append).unwrap();
        file.write_all(b"!").unwrap();
        (base, staged)
    }

    let (base, staged) = linked();
    base.put(w(r"C:\b"), b"other").unwrap();
    let error = staged.apply().unwrap_err();
    assert!(matches!(error.reason, Reason::Changed(..)));
    assert_eq!(read(&base, r"C:\a"), b"other");

    let (base, staged) = linked();
    let lock = base.lock(w(r"C:\b")).unwrap();
    let error = staged.apply().unwrap_err();
    assert_eq!(error.operation.name(), "write");
    let Reason::Failed(error) = error.reason else {
        panic!("nothing was changed in the meantime");
    };
    assert_eq!(error.raw_os_error(), Some(33));
    drop(lock);
    assert_eq!(read(&base, r"C:\a"), b"hello");

    // What is only open is not kept from being written to, as it would be from
    // being replaced.
    let (base, staged) = linked();
    let _open = base.open(w(r"C:\a")).unwrap();
    staged.apply().unwrap();
    assert_eq!(read(&base, r"C:\b"), b"hello!");
}

/// What is staged on top of what is staged knows how many names a file has, and
/// one that is written to where it is keeps when it was created unless that was
/// set.
#[test]
fn windows_staged_names_on_top_of_staged() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    let base = windows::Memory::new_ntfs();
    base.put(w(r"C:\a"), b"hello").unwrap();
    let was = base.metadata(w(r"C:\a")).unwrap();
    let append = windows::OpenOptions::new().append(true).clone();

    let below = windows::Staged::new(base.clone());
    below.hard_link(w(r"C:\a"), w(r"C:\b")).unwrap();
    let staged = windows::Staged::new(below.clone());

    for created in [None, Some(windows::SystemTime::from_filetime(5000))] {
        if let Some(created) = created {
            let times = windows::FileTimes::new().set_created(created);
            staged.set_times(w(r"C:\b"), times).unwrap();
        }

        let mut file = staged.open_with(w(r"C:\a"), &append).unwrap();
        file.write_all(b"!").unwrap();
        assert_eq!(staged.operations()[0].name(), "write");
        let found = staged.metadata(w(r"C:\b")).unwrap();
        staged.apply().unwrap();

        for name in [r"C:\a", r"C:\b"] {
            let metadata = below.metadata(w(name)).unwrap();
            assert_eq!(metadata.len(), found.len());
            assert_eq!(metadata.created(), created.unwrap_or(was.created()));
            assert_eq!(metadata.stat().nlink(), Some(2));
        }
    }

    below.apply().unwrap();
    let (a, b) = (base.metadata(w(r"C:\a")), base.metadata(w(r"C:\b")));
    assert_eq!(a.unwrap(), b.unwrap());
}

/// Times are shown in seconds, with what is between two of them if there is
/// any, also before the epoch.
#[test]
fn shown_times() {
    let epoch = unix::SystemTime::UNIX_EPOCH;
    let shown = |time| crate::time::seconds(time).to_string();
    assert_eq!(shown(epoch), "0");
    assert_eq!(shown(epoch + Duration::from_nanos(5)), "0.000000005");
    assert_eq!(shown(epoch - Duration::from_millis(1500)), "-1.500000000");
}

/// Which of the two a link on Windows was made to be is known from what is
/// known about it, as well as from the directory that it is in, before and
/// after it is applied.
#[test]
fn windows_link_types() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    fn check(fs: &windows::Filesystem) {
        for (path, dir) in [(r"C:\to-dir", true), (r"C:\to-file", false)] {
            let file_type = fs.symlink_metadata(w(path)).unwrap().file_type();
            assert!(file_type.is_symlink() && !file_type.is_dir());
            assert_eq!(file_type.is_symlink_dir(), dir, "{path}");
            assert_eq!(file_type.is_symlink_file(), !dir, "{path}");
        }

        for entry in fs.read_dir(w(r"C:\")).unwrap() {
            let entry = entry.unwrap();
            let looked = entry.metadata().unwrap().file_type();
            assert!(entry.file_type().unwrap() == looked);
        }
    }

    let base = windows::Memory::new();
    let staged = windows::Staged::new(base.clone());
    staged.symlink_dir(w("dir"), w(r"C:\to-dir")).unwrap();
    staged.symlink_file(w("file"), w(r"C:\to-file")).unwrap();
    check(&staged.clone().into());
    staged.apply().unwrap();
    check(&staged.into());
    check(&base.clone().into());
    check(&windows::Staged::new(base).into());
}

/// Whether something can only be read is staged for whatever it is, and is done
/// last when it is applied, only where it differs from what it would be.
#[test]
fn windows_permissions() {
    fn w(path: &str) -> Vec<u16> {
        format!(r"C:\{path}").encode_utf16().collect()
    }

    let base = windows::Memory::new_ntfs();
    let set = |fs: &windows::Filesystem, path: &str, readonly: bool| {
        let mut permissions = fs.symlink_metadata(w(path)).unwrap().permissions();
        permissions.set_readonly(readonly);
        fs.set_permissions(w(path), permissions).unwrap();
    };
    let below = windows::Filesystem::from(base.clone());

    for dir in ["dir", "cleared", "merged", "gone"] {
        base.create_dir_all(w(dir)).unwrap();
    }

    for file in ["a", "b", "shut", "twice", "both", "same", "gone/file"] {
        base.put(w(file), file.as_bytes()).unwrap();
    }

    base.hard_link(w("both"), w("other")).unwrap();
    base.symlink(w("a"), w("link")).unwrap();

    for path in ["cleared", "merged", "gone", "gone/file", "shut", "same"] {
        set(&below, path, true);
    }

    let staged = windows::Staged::new(base.clone());
    let fs = windows::Filesystem::from(staged.clone());

    for path in ["dir", "a", "link", "both", "same", "twice"] {
        set(&fs, path, true);
    }

    set(&fs, "twice", false);
    set(&fs, "cleared", false);
    set(&fs, "shut", false);
    fs.rename(w("a"), w("moved")).unwrap();

    // What is made in place of a directory that can only be read is not one.
    fs.remove_dir(w("merged")).unwrap();
    fs.create_dir_all(w("merged")).unwrap();
    fs.remove_dir_all(w("gone")).unwrap();

    // A copy is what it is a copy of, until it is set to be something else.
    fs.copy(w("same"), w("copy")).unwrap();
    fs.copy(w("same"), w("open")).unwrap();
    set(&fs, "open", false);

    fs.create_dir_all(w("new")).unwrap();
    fs.create_new(w("new/file")).unwrap();
    fs.symlink(w("b"), w("new/link")).unwrap();

    for path in ["new", "new/file", "new/link"] {
        set(&fs, path, true);
    }

    let expected = [
        ("dir", true),
        ("moved", true),
        ("link", true),
        ("both", true),
        ("other", true),
        ("same", true),
        ("twice", false),
        ("cleared", false),
        ("shut", false),
        ("merged", false),
        ("copy", true),
        ("open", false),
        ("new", true),
        ("new/file", true),
        ("new/link", true),
        ("b", false),
    ];

    let check = |fs: &windows::Filesystem| {
        for (path, readonly) in expected {
            let metadata = fs.symlink_metadata(w(path)).unwrap();
            assert_eq!(metadata.permissions().readonly(), readonly, "{path}");
        }
    };

    check(&fs);
    assert!(!base.metadata(w("dir")).unwrap().permissions().readonly());

    let changes = staged.changes().unwrap().into_iter();
    let changed = changes
        .filter(|change| matches!(change.change, ChangeKind::Changed))
        .map(|change| {
            let readonly = |contents: Option<Contents<windows::PathBuf>>| {
                contents.unwrap().metadata().permissions().readonly()
            };
            let path = String::from_utf16(change.path.as_wide()).unwrap();
            (path, readonly(change.before), readonly(change.after))
        })
        .collect::<Vec<_>>();

    assert_eq!(
        changed,
        [
            ("C:\\both", false, true),
            ("C:\\cleared", true, false),
            ("C:\\dir", false, true),
            ("C:\\link", false, true),
            ("C:\\merged", true, false),
            ("C:\\other", false, true),
            ("C:\\shut", true, false),
        ]
        .map(|(path, before, after)| (path.to_string(), before, after))
    );

    let operations = staged.operations();
    let first = operations
        .iter()
        .position(|operation| operation.permissions().is_some())
        .unwrap();
    let mut last = operations[first..]
        .iter()
        .map(|operation| {
            assert_eq!(operation.name(), "set_permissions");
            operation.to_string()
        })
        .collect::<Vec<_>>();
    last.sort();

    assert_eq!(
        last,
        [
            r"making C:\both read-only",
            r"making C:\cleared writable",
            r"making C:\dir read-only",
            r"making C:\link read-only",
            r"making C:\merged writable",
            r"making C:\moved read-only",
            r"making C:\new read-only",
            r"making C:\new\file read-only",
            r"making C:\new\link read-only",
            r"making C:\open writable",
            r"making C:\shut writable",
        ]
    );

    staged.apply().unwrap();
    check(&below);
    check(&fs);
    assert!(staged.operations().is_empty());
}

/// Whether something can only be read is relied on being what it was once it is
/// set, also for a directory, where nothing else about it is.
#[test]
fn windows_permissions_changed_below() {
    let path = |name: &str| name.encode_utf16().collect::<Vec<_>>();
    let readonly = windows::Permissions::from_readonly(true);

    for name in [r"C:\dir", r"C:\file", r"C:\link"] {
        let base = windows::Memory::new_ntfs();
        base.create_dir_all(path(r"C:\dir")).unwrap();
        base.put(path(r"C:\file"), b"hello").unwrap();
        base.symlink(path("file"), path(r"C:\link")).unwrap();

        let staged = windows::Staged::new(base.clone());
        staged.set_permissions(path(name), readonly).unwrap();
        base.set_permissions(path(name), readonly).unwrap();

        let error = staged.apply().unwrap_err();
        assert!(matches!(error.reason, Reason::Changed(..)), "{name}");
        assert_eq!(error.operation.name(), "set_permissions");
    }
}

/// Everything on Windows says when it was created, even what nothing made.
#[test]
fn windows_always_created() {
    fn w(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    let base = windows::Memory::new();
    base.put(w(r"C:\dir\file"), b"hello").unwrap();
    base.symlink(w("dir"), w(r"C:\link")).unwrap();
    let staged = windows::Staged::new(base.clone());
    staged.create_dir_all(w(r"C:\made\sub")).unwrap();
    drop(staged.create_new(w(r"C:\new")).unwrap());
    staged.symlink(w("new"), w(r"C:\to-new")).unwrap();

    for (fs, paths) in [
        (
            windows::Filesystem::from(base),
            &[r"C:\", r"C:\dir", r"C:\dir\file", r"C:\link"][..],
        ),
        (
            staged.into(),
            &[
                r"C:\",
                r"C:\dir",
                r"C:\dir\file",
                r"C:\link",
                r"C:\made\sub",
                r"C:\new",
                r"C:\to-new",
            ],
        ),
    ] {
        for path in paths {
            let created = fs.symlink_metadata(w(path)).unwrap().created();
            assert!(created > windows::SystemTime::UNIX_EPOCH, "{path}");
        }
    }
}
