//! Structured virtual procfs mount for [`unix::Memory`](crate::unix::Memory).
//!
//! Mounted at a configurable directory with
//! [`unix::Memory::add_procfs`](crate::unix::Memory::add_procfs) on every
//! platform (or [`Memory::add_procfs`](crate::Memory::add_procfs) on Unix).
//! What is configured through a [`ProcFs`] is made nodes in the filesystem, where
//! files are written out from it when they are opened.

use core::fmt::{self, Write as _};
use core::net::{Ipv4Addr, Ipv6Addr};
use std::io;
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::shared::guard;
use crate::unix::memory::mount::{Entry, MountPoint, Name, Raw, Tree, format_cpu_list, raw_path};
use crate::unix::{Path, PathBuf};

/// A handle to a structured virtual procfs mount.
///
/// Created by [`unix::Memory::add_procfs`](crate::unix::Memory::add_procfs).
/// Clones share the same underlying state; updates made through any handle are
/// visible the next time that something is looked at or opened.
///
/// The mount is empty to begin with. Processes appear when inserted, and
/// `self` and each system-wide file once set, until they are cleared.
/// Only the files and fields documented here are emulated; anything else can
/// be added with [`Self::set_raw`].
///
/// # Files
///
/// The mount is read-only, so changing what is in it through the filesystem
/// fails, in most cases with [`PermissionDenied`].
///
/// Files report `len() == 0` in metadata, like on Linux, while reading them
/// returns all of their content and seeking from the end goes by its actual
/// length. An open file keeps the content from when it was opened, but its
/// metadata changes along with the file for as long as that is there.
///
/// # Precedence
///
/// A raw file replaces a structured entry at the same path, along with
/// everything below it. A structured entry in turn goes before a directory
/// that is only there because raw files are in it, so nothing is found below a
/// structured file or link.
///
/// # Times
///
/// An entry keeps its times until its own content changes, which for a
/// directory is the names and kinds of what is in it. Its new time is what the
/// [`Clock`] says when the change is made, but always at least a nanosecond
/// later than its last one, even if the clock is
/// [frozen](crate::Clock::frozen) or has been set back. Something that is
/// removed and added again is another entry, with another inode.
///
/// # Staging
///
/// A `Staged` on top does not know that the mount is read-only. It may accept
/// changes in it, which only fail once they are applied, and by then what was
/// staged before them may have been done.
///
/// It also goes by one rule for case, the one of the filesystem it is on. If
/// that ignores case, it can find an entry by another case once it has looked
/// it up, and may mix up raw files whose names differ only by case.
///
/// # Lifetime
///
/// A handle keeps the filesystem that it is mounted in alive. A hook given to
/// [`Memory::before_change`] or [`Memory::later`] is in turn kept by the
/// filesystem, so one that has a handle in it keeps both of them from ever being
/// freed, unless the hook is replaced or has run and been dropped.
///
/// [`Clock`]: crate::Clock
/// [`Memory::before_change`]: crate::unix::Memory::before_change
/// [`Memory::later`]: crate::unix::Memory::later
/// [`PermissionDenied`]: std::io::ErrorKind::PermissionDenied
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, MemoryInfo, Process};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_memory_info(MemoryInfo::new(16 << 30, 8 << 30))?;
/// procfs.insert_process(
///     42,
///     Process::new().with_parent_pid(1).with_args(["/bin/sh", "-c", "true"]),
/// )?;
/// procfs.set_current_pid(42)?;
///
/// let mut meminfo = String::new();
/// fs.open(b"/proc/meminfo")?.read_to_string(&mut meminfo)?;
/// assert!(meminfo.contains("MemTotal:"));
/// assert_eq!(fs.read_link(b"/proc/self")?, unix::Path::new("42"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct ProcFs {
    inner: Arc<Mutex<ProcState>>,
    /// Where it is mounted, which one that was made by itself is not.
    mount: Option<MountPoint>,
}

impl fmt::Debug for ProcFs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        guard(&self.inner).fmt(f)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Exe {
    /// Derive `exe` from the first entry of `args`, unless it is empty.
    #[default]
    FromArgs,
    /// Explicitly configured `exe` target.
    Path(PathBuf),
    /// Explicitly omit `<pid>/exe`.
    None,
}

/// Structured state for one process under `<mount>/<pid>`.
///
/// Constructed with [`Process::new`] and configured via fluent `with_*` builder
/// methods, or mutated in place inside [`ProcFs::edit_process`] with `set_*`
/// methods.
///
/// `stat`, `status`, `cmdline`, `environ` and the directory `fd` are always
/// there, while `cgroup`, `exe` and `cwd` are only there if they have a value.
///
/// * `stat` ends after its 24th field, `rss`. Fields without a setter have
///   fixed values.
/// * `status` only has `Name`, `State` (just the character), `Pid`, `PPid` and,
///   if set, `Cpus_allowed_list`.
/// * Links are ordinary symbolic links, so a relative target is relative to
///   the directory that the link is in, and one like `socket:[1]` can be read
///   but not followed.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Process};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.insert_process(
///     12,
///     Process::new()
///         .with_parent_pid(1)
///         .with_args(["/bin/sh", "-c", "sleep 1"])
///         .with_current_dir(b"/work")
///         .with_fd(1, b"/tmp/out"),
/// )?;
///
/// let mut stat = String::new();
/// fs.open(b"/proc/12/stat")?.read_to_string(&mut stat)?;
/// assert!(stat.starts_with("12 (sh) S 1 12 12 "));
/// assert_eq!(fs.read_link(b"/proc/12/cwd")?, unix::Path::new("/work"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    ppid: u32,
    pgrp: Option<u32>,
    session: Option<u32>,
    comm: Option<String>,
    state: char,
    start_time: u64,
    args: Vec<Vec<u8>>,
    exe: Exe,
    cwd: Option<PathBuf>,
    environ: Vec<(Vec<u8>, Vec<u8>)>,
    cgroup: Option<String>,
    cpus_allowed: Option<Vec<usize>>,
    fds: BTreeMap<u32, PathBuf>,
}

impl Default for Process {
    fn default() -> Self {
        Self::new()
    }
}

impl Process {
    /// Construct a default sleeping process (`state = 'S'`, `ppid = 0`,
    /// `pgrp` and `session` defaulting to its PID when inserted), with no
    /// arguments, environment, open files or optional entries.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(5, Process::new().with_parent_pid(1).with_name("init"))?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/5/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("5 (init) S 1 5 5 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            ppid: 0,
            pgrp: None,
            session: None,
            comm: None,
            state: 'S',
            start_time: 0,
            args: Vec::new(),
            exe: Exe::FromArgs,
            cwd: None,
            environ: Vec::new(),
            cgroup: None,
            cpus_allowed: None,
            fds: BTreeMap::new(),
        }
    }

    /// Set the parent process ID (`ppid`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(10, Process::new().with_parent_pid(4))?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/10/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("PPid:\t4\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_parent_pid(mut self, ppid: u32) -> Self {
        self.ppid = ppid;
        self
    }

    /// Set the process group ID (`pgrp`). Defaults to the process's PID when
    /// unset.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new().with_parent_pid(10).with_process_group(10))?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/12/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("12 () S 10 10 10 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_process_group(mut self, pgrp: u32) -> Self {
        self.pgrp = Some(pgrp);
        self
    }

    /// Set the session ID (`session`). Defaults to the process's effective
    /// `pgrp` when unset.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new().with_parent_pid(1).with_session(7))?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/12/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("12 () S 1 12 7 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_session(mut self, session: u32) -> Self {
        self.session = Some(session);
        self
    }

    /// Set an explicit command name (`comm`). When unset, it is the basename of
    /// the first argument, or of `exe` if there are no arguments.
    ///
    /// It is used as it is, and neither cut off after 15 bytes nor escaped like
    /// on Linux.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_name("worker"))?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("Name:\tworker\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_name(mut self, comm: impl Into<String>) -> Self {
        self.comm = Some(comm.into());
        self
    }

    /// Set the single-character process state (`'S'`, `'R'`, `'Z'`, ...).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_state('Z'))?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("State:\tZ\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_state(mut self, state: char) -> Self {
        self.state = state;
        self
    }

    /// Set the process start time in clock ticks after boot (field 22 of
    /// `stat`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_start_time(12_345))?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/8/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.contains(" 12345 0 0\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_start_time(mut self, start_time: u64) -> Self {
        self.start_time = start_time;
        self
    }

    /// Set the command-line arguments synthesized into `<pid>/cmdline`.
    ///
    /// Unless [`Self::with_exe`] or [`Self::without_exe`] is used, `<pid>/exe`
    /// links to the first argument as it is, or is absent if that is empty. It
    /// is not searched for in `PATH`, so for `sh` the link is relative and does
    /// not lead to an executable. Use [`Self::with_exe`] if it has to.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_args(["/bin/echo", "hi"]))?;
    ///
    /// let mut cmdline = Vec::new();
    /// fs.open(b"/proc/8/cmdline")?.read_to_end(&mut cmdline)?;
    /// assert_eq!(cmdline, b"/bin/echo\0hi\0");
    /// assert_eq!(fs.read_link(b"/proc/8/exe")?, unix::Path::new("/bin/echo"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_args<I, A>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = A>,
        A: AsRef<[u8]>,
    {
        self.set_args(args);
        self
    }

    /// Set an explicit `<pid>/exe` symbolic link target.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_exe(b"/usr/bin/app"))?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/exe")?, unix::Path::new("/usr/bin/app"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_exe(mut self, exe: impl AsRef<Path>) -> Self {
        self.exe = Exe::Path(exe.as_ref().to_path_buf());
        self
    }

    /// Omit the `<pid>/exe` symbolic link even when `args` is non-empty.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_args(["/bin/sh"]).without_exe())?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/exe").unwrap_err().kind(), ErrorKind::NotFound);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn without_exe(mut self) -> Self {
        self.exe = Exe::None;
        self
    }

    /// Set the `<pid>/cwd` symbolic link target.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_current_dir(b"/work"))?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/cwd")?, unix::Path::new("/work"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_current_dir(mut self, cwd: impl AsRef<Path>) -> Self {
        self.cwd = Some(cwd.as_ref().to_path_buf());
        self
    }

    /// Append an environment variable entry synthesized into `<pid>/environ`.
    ///
    /// An entry with the same key is kept, not replaced.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_env("LANG", "C"))?;
    ///
    /// let mut environ = Vec::new();
    /// fs.open(b"/proc/8/environ")?.read_to_end(&mut environ)?;
    /// assert_eq!(environ, b"LANG=C\0");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_env(mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Self {
        self.set_env(key, value);
        self
    }

    /// Set the cgroup v2 path synthesized into `<pid>/cgroup`.
    ///
    /// It is written as `0::<path>`, with a leading `/` added if it is missing.
    /// A value that starts with `0::` or has several lines is taken to be the
    /// content of the file instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_cgroup("/user.slice/app.slice"))?;
    ///
    /// let mut cgroup = String::new();
    /// fs.open(b"/proc/8/cgroup")?.read_to_string(&mut cgroup)?;
    /// assert_eq!(cgroup, "0::/user.slice/app.slice\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_cgroup(mut self, cgroup: impl Into<String>) -> Self {
        self.cgroup = Some(cgroup.into());
        self
    }

    /// Set the allowed CPU list (`Cpus_allowed_list`) in `<pid>/status`, in any
    /// order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_allowed_cpus(&[0, 1, 2, 4]))?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("Cpus_allowed_list:\t0-2,4\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_allowed_cpus(mut self, cpus: &[usize]) -> Self {
        self.cpus_allowed = Some(cpus.to_vec());
        self
    }

    /// Add an open file descriptor symbolic link at `<pid>/fd/<fd>`.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_fd(3, b"socket:[12345]"))?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/fd/3")?, unix::Path::new("socket:[12345]"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_fd(mut self, fd: u32, target: impl AsRef<Path>) -> Self {
        self.set_fd(fd, target);
        self
    }

    /// Update the parent process ID (`ppid`) in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_parent_pid(2); })?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("PPid:\t2\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_parent_pid(&mut self, ppid: u32) -> &mut Self {
        self.ppid = ppid;
        self
    }

    /// Update the process group ID (`pgrp`) in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_process_group(4); })?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/8/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("8 () S 0 4 4 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_process_group(&mut self, pgrp: u32) -> &mut Self {
        self.pgrp = Some(pgrp);
        self
    }

    /// Have the process be in a process group of its own in place, whose ID is
    /// its PID. This is the default.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_process_group(4))?;
    /// procfs.edit_process(8, |p| { p.clear_process_group(); })?;
    ///
    /// let text = fs.open(b"/proc/8/stat").map(std::io::read_to_string)??;
    /// assert!(text.starts_with("8 () S 0 8 8 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_process_group(&mut self) -> &mut Self {
        self.pgrp = None;
        self
    }

    /// Update the session ID (`session`) in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_session(3); })?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/8/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("8 () S 0 8 3 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_session(&mut self, session: u32) -> &mut Self {
        self.session = Some(session);
        self
    }

    /// Have the process be in a session of its own in place, whose ID is its PID.
    /// This is the default.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_session(3))?;
    /// procfs.edit_process(8, |p| { p.clear_session(); })?;
    ///
    /// let text = fs.open(b"/proc/8/stat").map(std::io::read_to_string)??;
    /// assert!(text.starts_with("8 () S 0 8 8 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_session(&mut self) -> &mut Self {
        self.session = None;
        self
    }

    /// Update the command name (`comm`) in place. See [`Self::with_name`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_name("renamed"); })?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("Name:\trenamed\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_name(&mut self, comm: impl Into<String>) -> &mut Self {
        self.comm = Some(comm.into());
        self
    }

    /// Have the command name (`comm`) be derived in place, which is the default.
    /// It is the basename of the first argument, or of `exe` if there are no
    /// arguments.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_name("name").with_args(["/bin/sh"]))?;
    /// procfs.edit_process(8, |p| { p.clear_name(); })?;
    ///
    /// let text = fs.open(b"/proc/8/stat").map(std::io::read_to_string)??;
    /// assert!(text.starts_with("8 (sh) "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_name(&mut self) -> &mut Self {
        self.comm = None;
        self
    }

    /// Update the process state character in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_state('Z'); })?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("State:\tZ\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_state(&mut self, state: char) -> &mut Self {
        self.state = state;
        self
    }

    /// Update the start time in clock ticks after boot in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_start_time(500); })?;
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/8/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.contains(" 500 0 0\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_start_time(&mut self, start_time: u64) -> &mut Self {
        self.start_time = start_time;
        self
    }

    /// Replace the command-line arguments in place, which also changes `exe`
    /// unless it was set. See [`Self::with_args`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_args(["/bin/true"]); })?;
    ///
    /// let mut cmdline = Vec::new();
    /// fs.open(b"/proc/8/cmdline")?.read_to_end(&mut cmdline)?;
    /// assert_eq!(cmdline, b"/bin/true\0");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_args<I, A>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = A>,
        A: AsRef<[u8]>,
    {
        self.args = args.into_iter().map(|arg| arg.as_ref().to_vec()).collect();
        self
    }

    /// Set the `<pid>/exe` symbolic link target in place, whatever the arguments
    /// are.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_exe(b"/usr/bin/app"); })?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/exe")?, unix::Path::new("/usr/bin/app"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_exe(&mut self, exe: impl AsRef<Path>) -> &mut Self {
        self.exe = Exe::Path(exe.as_ref().to_path_buf());
        self
    }

    /// Have the `<pid>/exe` symbolic link lead to the first argument in place,
    /// which is the default. There is no link if there are no arguments or the
    /// first is empty. Use [`Self::remove_exe`] to have none in any case.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_exe(b"/usr/bin/app").with_args(["/bin/sh"]))?;
    /// procfs.edit_process(8, |p| { p.clear_exe(); })?;
    /// assert_eq!(fs.read_link(b"/proc/8/exe")?, unix::Path::new("/bin/sh"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_exe(&mut self) -> &mut Self {
        self.exe = Exe::FromArgs;
        self
    }

    /// Remove the `<pid>/exe` symbolic link in place, whatever the arguments are,
    /// like for a kernel thread. See [`Self::without_exe`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_args(["/bin/sh"]))?;
    /// procfs.edit_process(8, |p| { p.remove_exe(); })?;
    /// assert!(fs.read_link(b"/proc/8/exe").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_exe(&mut self) -> &mut Self {
        self.exe = Exe::None;
        self
    }

    /// Set the `<pid>/cwd` symbolic link target in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_current_dir(b"/tmp"); })?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/cwd")?, unix::Path::new("/tmp"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_dir(&mut self, cwd: impl AsRef<Path>) -> &mut Self {
        self.cwd = Some(cwd.as_ref().to_path_buf());
        self
    }

    /// Remove the `<pid>/cwd` symbolic link in place. There is none by default,
    /// as if the current directory of the process is not known.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_current_dir(b"/tmp"))?;
    /// procfs.edit_process(8, |p| { p.clear_current_dir(); })?;
    /// assert!(fs.read_link(b"/proc/8/cwd").is_err());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_current_dir(&mut self) -> &mut Self {
        self.cwd = None;
        self
    }

    /// Append an environment variable entry in place. An entry with the same key
    /// is kept, not replaced.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_env("KEY", "VAL"); })?;
    ///
    /// let mut env = Vec::new();
    /// fs.open(b"/proc/8/environ")?.read_to_end(&mut env)?;
    /// assert_eq!(env, b"KEY=VAL\0");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_env(&mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> &mut Self {
        self.environ
            .push((key.as_ref().to_vec(), value.as_ref().to_vec()));
        self
    }

    /// Remove all environment variables in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_env("KEY", "VAL"))?;
    /// procfs.edit_process(8, |p| { p.clear_env(); })?;
    ///
    /// let mut env = Vec::new();
    /// fs.open(b"/proc/8/environ")?.read_to_end(&mut env)?;
    /// assert!(env.is_empty());
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_env(&mut self) -> &mut Self {
        self.environ.clear();
        self
    }

    /// Set the cgroup v2 path in place. See [`Self::with_cgroup`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_cgroup("/app.slice"); })?;
    ///
    /// let mut cgroup = String::new();
    /// fs.open(b"/proc/8/cgroup")?.read_to_string(&mut cgroup)?;
    /// assert_eq!(cgroup, "0::/app.slice\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_cgroup(&mut self, cgroup: impl Into<String>) -> &mut Self {
        self.cgroup = Some(cgroup.into());
        self
    }

    /// Remove `<pid>/cgroup` in place. There is none by default, like on a kernel
    /// without cgroups. A process in the root cgroup has the path `/` instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_cgroup("/app.slice"))?;
    /// procfs.edit_process(8, |p| { p.clear_cgroup(); })?;
    /// assert!(!fs.exists(b"/proc/8/cgroup"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_cgroup(&mut self) -> &mut Self {
        self.cgroup = None;
        self
    }

    /// Set the allowed CPU list in place, in any order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_allowed_cpus(&[1, 2]); })?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/8/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("Cpus_allowed_list:\t1-2\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_allowed_cpus(&mut self, cpus: &[usize]) -> &mut Self {
        self.cpus_allowed = Some(cpus.to_vec());
        self
    }

    /// Remove the allowed CPU list in place. `<pid>/status` has no
    /// `Cpus_allowed_list` by default, so which CPUs the process may run on is
    /// not known.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_allowed_cpus(&[1, 2]))?;
    /// procfs.edit_process(8, |p| { p.clear_allowed_cpus(); })?;
    ///
    /// let text = fs.open(b"/proc/8/status").map(std::io::read_to_string)??;
    /// assert!(!text.contains("Cpus_allowed_list"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_allowed_cpus(&mut self) -> &mut Self {
        self.cpus_allowed = None;
        self
    }

    /// Add or replace an open file descriptor symbolic link in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new())?;
    /// procfs.edit_process(8, |p| { p.set_fd(1, b"/tmp/out"); })?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/fd/1")?, unix::Path::new("/tmp/out"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_fd(&mut self, fd: u32, target: impl AsRef<Path>) -> &mut Self {
        self.fds.insert(fd, target.as_ref().to_path_buf());
        self
    }

    /// Remove an open file descriptor symbolic link in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(8, Process::new().with_fd(1, b"/tmp/out"))?;
    /// procfs.edit_process(8, |p| { p.remove_fd(1); })?;
    ///
    /// assert_eq!(fs.read_link(b"/proc/8/fd/1").unwrap_err().kind(), ErrorKind::NotFound);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_fd(&mut self, fd: u32) -> &mut Self {
        self.fds.remove(&fd);
        self
    }

    fn effective_exe(&self) -> Option<&Path> {
        match &self.exe {
            Exe::FromArgs => self
                .args
                .first()
                .filter(|arg| !arg.is_empty())
                .map(|arg| Path::new(arg.as_slice())),
            Exe::Path(path) => Some(path.as_path()),
            Exe::None => None,
        }
    }

    fn effective_comm(&self) -> String {
        if let Some(comm) = &self.comm {
            return comm.clone();
        }

        let source = self
            .args
            .first()
            .map(Vec::as_slice)
            .or_else(|| self.effective_exe().map(Path::as_bytes))
            .unwrap_or_default();

        let base = source.rsplit(|&byte| byte == b'/').next().unwrap_or(source);
        String::from_utf8_lossy(base).into_owned()
    }

    fn format_stat(&self, pid: u32) -> Vec<u8> {
        let comm = self.effective_comm();
        let pgrp = self.pgrp.unwrap_or(pid);
        let session = self.session.unwrap_or(pgrp);
        format!(
            "{pid} ({comm}) {} {} {pgrp} {session} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0\n",
            self.state, self.ppid, self.start_time
        )
        .into_bytes()
    }

    fn format_status(&self, pid: u32) -> Vec<u8> {
        let comm = self.effective_comm();
        let mut out = format!(
            "Name:\t{comm}\nState:\t{}\nPid:\t{pid}\nPPid:\t{}\n",
            self.state, self.ppid
        );

        if let Some(cpus) = &self.cpus_allowed {
            let _ = writeln!(out, "Cpus_allowed_list:\t{}", format_cpu_list(cpus));
        }

        out.into_bytes()
    }

    fn format_cmdline(&self) -> Vec<u8> {
        let mut out = Vec::new();

        for arg in &self.args {
            out.extend_from_slice(arg);
            out.push(0);
        }

        out
    }

    fn format_environ(&self) -> Vec<u8> {
        let mut out = Vec::new();

        for (key, value) in &self.environ {
            out.extend_from_slice(key);
            out.push(b'=');
            out.extend_from_slice(value);
            out.push(0);
        }

        out
    }

    fn format_cgroup(&self) -> Option<Vec<u8>> {
        let cgroup = self.cgroup.as_deref()?;

        if cgroup.starts_with("0::") || cgroup.contains('\n') {
            let mut out = cgroup.to_string();

            if !out.ends_with('\n') {
                out.push('\n');
            }

            Some(out.into_bytes())
        } else if cgroup.starts_with('/') {
            Some(format!("0::{cgroup}\n").into_bytes())
        } else {
            Some(format!("0::/{cgroup}\n").into_bytes())
        }
    }
}

/// Memory statistics synthesized into `<mount>/meminfo`.
///
/// All sizes are specified in **bytes** and formatted in KiB, rounded down,
/// with the `kB` suffix used by Linux `/proc/meminfo`.
///
/// Only `MemTotal`, `MemAvailable` and, if set, `SwapTotal` and `SwapFree` are
/// there.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, MemoryInfo};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_memory_info(
///     MemoryInfo::new(32 << 30, 24 << 30).with_swap(8 << 30, 6 << 30),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
/// assert!(text.contains("MemTotal:       33554432 kB\n"));
/// assert!(text.contains("SwapFree:       6291456 kB\n"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryInfo {
    total: u64,
    available: u64,
    swap_total: Option<u64>,
    swap_free: Option<u64>,
}

impl MemoryInfo {
    /// Construct memory statistics with total and available RAM in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(8 << 30, 4 << 30))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
    /// assert!(text.contains("MemAvailable:   4194304 kB\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(total: u64, available: u64) -> Self {
        Self {
            total,
            available,
            swap_total: None,
            swap_free: None,
        }
    }

    /// Set `SwapTotal` in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(8 << 30, 4 << 30).with_swap_total(2 << 30))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
    /// assert!(text.contains("SwapTotal:      2097152 kB\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_swap_total(mut self, bytes: u64) -> Self {
        self.swap_total = Some(bytes);
        self
    }

    /// Set `SwapFree` in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(8 << 30, 4 << 30).with_swap_free(1 << 30))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
    /// assert!(text.contains("SwapFree:       1048576 kB\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_swap_free(mut self, bytes: u64) -> Self {
        self.swap_free = Some(bytes);
        self
    }

    /// Set both `SwapTotal` and `SwapFree` in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(8 << 30, 4 << 30).with_swap(4 << 30, 3 << 30))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
    /// assert!(text.contains("SwapTotal:      4194304 kB\n"));
    /// assert!(text.contains("SwapFree:       3145728 kB\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_swap(mut self, total: u64, free: u64) -> Self {
        self.swap_total = Some(total);
        self.swap_free = Some(free);
        self
    }

    fn format(self) -> Vec<u8> {
        let mut out = format!(
            "MemTotal:       {} kB\nMemAvailable:   {} kB\n",
            self.total >> 10,
            self.available >> 10
        );

        if let Some(swap_total) = self.swap_total {
            let _ = writeln!(out, "SwapTotal:      {} kB", swap_total >> 10);
        }

        if let Some(swap_free) = self.swap_free {
            let _ = writeln!(out, "SwapFree:       {} kB", swap_free >> 10);
        }

        out.into_bytes()
    }
}

/// System load averages synthesized into `<mount>/loadavg`, with two decimals.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, LoadAverage};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_load_average(
///     LoadAverage::new(0.5, 1.25, 2.0).with_entities(2, 300).with_last_pid(4321),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/loadavg")?.read_to_string(&mut text)?;
/// assert_eq!(text, "0.50 1.25 2.00 2/300 4321\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadAverage {
    one: f64,
    five: f64,
    fifteen: f64,
    running: u64,
    total: u64,
    last_pid: u32,
}

impl LoadAverage {
    /// Construct load averages for the 1-, 5-, and 15-minute windows.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LoadAverage};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_load_average(LoadAverage::new(1.0, 0.5, 0.25))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/loadavg")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "1.00 0.50 0.25 0/0 0\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(one: f64, five: f64, fifteen: f64) -> Self {
        Self {
            one,
            five,
            fifteen,
            running: 0,
            total: 0,
            last_pid: 0,
        }
    }

    /// Set the runnable and total scheduling entity counts (`running/total`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LoadAverage};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_load_average(LoadAverage::new(0.1, 0.2, 0.3).with_entities(3, 150))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/loadavg")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0.10 0.20 0.30 3/150 0\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_entities(mut self, running: u64, total: u64) -> Self {
        self.running = running;
        self.total = total;
        self
    }

    /// Set the PID of the most recently created process.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LoadAverage};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_load_average(LoadAverage::new(0.1, 0.2, 0.3).with_last_pid(999))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/loadavg")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0.10 0.20 0.30 0/0 999\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_last_pid(mut self, last_pid: u32) -> Self {
        self.last_pid = last_pid;
        self
    }

    fn format(self) -> Vec<u8> {
        format!(
            "{:.2} {:.2} {:.2} {}/{} {}\n",
            self.one, self.five, self.fifteen, self.running, self.total, self.last_pid
        )
        .into_bytes()
    }
}

/// Kernel-wide statistics synthesized into `<mount>/stat`.
///
/// This only has a `cpu` line, which is all zeros, and `btime`.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, ProcStat};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_stat(ProcStat::new().with_boot_time(1_700_000_000))?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/stat")?.read_to_string(&mut text)?;
/// assert!(text.contains("btime 1700000000\n"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcStat {
    boot_time: u64,
}

impl ProcStat {
    /// Construct default kernel statistics (`boot_time = 0`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, ProcStat};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_stat(ProcStat::new())?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/stat")?.read_to_string(&mut text)?;
    /// assert!(text.contains("btime 0\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self { boot_time: 0 }
    }

    /// Set the system boot time in seconds since the Unix epoch (`btime`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, ProcStat};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_stat(ProcStat::new().with_boot_time(1234))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/stat")?.read_to_string(&mut text)?;
    /// assert!(text.contains("btime 1234\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_boot_time(mut self, boot_time: u64) -> Self {
        self.boot_time = boot_time;
        self
    }

    fn format(self) -> Vec<u8> {
        format!("cpu  0 0 0 0 0 0 0 0 0 0\nbtime {}\n", self.boot_time).into_bytes()
    }
}

/// One PSI stall metric line (`avg10`, `avg60`, `avg300`, `total`), whose
/// averages are percentages.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, MemoryPressure, Stall};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_memory_pressure(MemoryPressure::new(
///     Stall::new(1.5, 0.75, 0.25).with_total(42_000),
/// ))?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
/// assert_eq!(text, "some avg10=1.50 avg60=0.75 avg300=0.25 total=42000\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stall {
    avg10: f64,
    avg60: f64,
    avg300: f64,
    total: u64,
}

impl Stall {
    /// Construct a stall reading with 10-, 60-, and 300-second percentages.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryPressure, Stall};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(MemoryPressure::new(Stall::new(2.0, 1.0, 0.5)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "some avg10=2.00 avg60=1.00 avg300=0.50 total=0\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(avg10: f64, avg60: f64, avg300: f64) -> Self {
        Self {
            avg10,
            avg60,
            avg300,
            total: 0,
        }
    }

    /// Set the cumulative stall time in microseconds (`total`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryPressure, Stall};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(MemoryPressure::new(
    ///     Stall::new(0.0, 0.0, 0.0).with_total(500),
    /// ))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "some avg10=0.00 avg60=0.00 avg300=0.00 total=500\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_total(mut self, total: u64) -> Self {
        self.total = total;
        self
    }
}

/// Memory PSI readings synthesized into `<mount>/pressure/memory`.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, MemoryPressure, Stall};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_memory_pressure(
///     MemoryPressure::new(Stall::new(1.5, 0.5, 0.1))
///         .with_full(Stall::new(0.2, 0.1, 0.0)),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
/// assert!(text.contains("some avg10=1.50"));
/// assert!(text.contains("full avg10=0.20"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MemoryPressure {
    some: Stall,
    full: Option<Stall>,
}

impl MemoryPressure {
    /// Construct memory pressure readings with the `some` stall line.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryPressure, Stall};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(MemoryPressure::new(Stall::new(0.5, 0.25, 0.1)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
    /// assert!(!text.contains("full"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(some: Stall) -> Self {
        Self { some, full: None }
    }

    /// Add the `full` stall line.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryPressure, Stall};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(
    ///     MemoryPressure::new(Stall::new(1.0, 0.5, 0.2))
    ///         .with_full(Stall::new(0.3, 0.1, 0.0)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
    /// assert!(text.contains("full avg10=0.30"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_full(mut self, full: Stall) -> Self {
        self.full = Some(full);
        self
    }

    fn format(self) -> Vec<u8> {
        let mut out = format!(
            "some avg10={:.2} avg60={:.2} avg300={:.2} total={}\n",
            self.some.avg10, self.some.avg60, self.some.avg300, self.some.total
        );

        if let Some(full) = self.full {
            let _ = writeln!(
                out,
                "full avg10={:.2} avg60={:.2} avg300={:.2} total={}",
                full.avg10, full.avg60, full.avg300, full.total
            );
        }

        out.into_bytes()
    }
}

/// One IPv4 TCP socket row synthesized into `<mount>/net/tcp`.
///
/// Columns without a setter, such as the queues and timers, have fixed values.
///
/// # Examples
///
/// ```
/// use core::net::Ipv4Addr;
/// use std::io::Read;
/// use terrarium::unix::{self, TcpEntry};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_tcp(vec![
///     TcpEntry::listen(Ipv4Addr::LOCALHOST, 8080, 12345).with_uid(1000),
/// ])?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
/// assert!(text.contains(":1F90 "));
/// assert!(text.contains(" 0A "));
/// assert!(text.contains(" 12345 "));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpEntry {
    local_addr: Ipv4Addr,
    local_port: u16,
    remote_addr: Ipv4Addr,
    remote_port: u16,
    state: u8,
    uid: u32,
    inode: u64,
}

impl TcpEntry {
    /// Kernel state byte for `TCP_ESTABLISHED`.
    pub const ESTABLISHED: u8 = 0x01;
    /// Kernel state byte for `TCP_LISTEN`.
    pub const LISTEN: u8 = 0x0A;

    /// Construct an IPv4 socket row bound to `local_addr:local_port` in the
    /// `LISTEN` state.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![TcpEntry::new(Ipv4Addr::UNSPECIFIED, 80)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains("0: 00000000:0050 00000000:0000 0A "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(local_addr: Ipv4Addr, local_port: u16) -> Self {
        Self {
            local_addr,
            local_port,
            remote_addr: Ipv4Addr::UNSPECIFIED,
            remote_port: 0,
            state: Self::LISTEN,
            uid: 0,
            inode: 0,
        }
    }

    /// Construct a listening IPv4 socket row with the given socket `inode`.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![TcpEntry::listen(Ipv4Addr::LOCALHOST, 8160, 77)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":1FE0 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn listen(local_addr: Ipv4Addr, local_port: u16, inode: u64) -> Self {
        Self::new(local_addr, local_port).with_inode(inode)
    }

    /// Set the remote IPv4 address and port, which are zero otherwise. This does
    /// not change the state.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![
    ///     TcpEntry::new(Ipv4Addr::LOCALHOST, 8080)
    ///         .with_remote(Ipv4Addr::LOCALHOST, 54321)
    ///         .with_state(TcpEntry::ESTABLISHED),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":D431 01 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_remote(mut self, addr: Ipv4Addr, port: u16) -> Self {
        self.remote_addr = addr;
        self.remote_port = port;
        self
    }

    /// Set the kernel TCP state byte (for example [`Self::LISTEN`] or
    /// [`Self::ESTABLISHED`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![
    ///     TcpEntry::new(Ipv4Addr::LOCALHOST, 80).with_state(TcpEntry::ESTABLISHED),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 01 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_state(mut self, state: u8) -> Self {
        self.state = state;
        self
    }

    /// Set the owning user ID.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![
    ///     TcpEntry::listen(Ipv4Addr::LOCALHOST, 80, 1).with_uid(1000),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 1000 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    /// Set the socket inode number (matching `socket:[<inode>]` in `<pid>/fd`).
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![
    ///     TcpEntry::new(Ipv4Addr::LOCALHOST, 80).with_inode(4242),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 4242 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_inode(mut self, inode: u64) -> Self {
        self.inode = inode;
        self
    }
}

/// One IPv6 TCP socket row synthesized into `<mount>/net/tcp6`.
///
/// Columns without a setter, such as the queues and timers, have fixed values.
///
/// # Examples
///
/// ```
/// use core::net::Ipv6Addr;
/// use std::io::Read;
/// use terrarium::unix::{self, Tcp6Entry};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_tcp6(vec![Tcp6Entry::listen(Ipv6Addr::LOCALHOST, 8080, 555)])?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
/// assert!(text.contains(":1F90 "));
/// assert!(text.contains(" 555 "));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tcp6Entry {
    local_addr: Ipv6Addr,
    local_port: u16,
    remote_addr: Ipv6Addr,
    remote_port: u16,
    state: u8,
    uid: u32,
    inode: u64,
}

impl Tcp6Entry {
    /// Kernel state byte for `TCP_ESTABLISHED`.
    pub const ESTABLISHED: u8 = 0x01;
    /// Kernel state byte for `TCP_LISTEN`.
    pub const LISTEN: u8 = 0x0A;

    /// Construct an IPv6 socket row bound to `local_addr:local_port` in the
    /// `LISTEN` state.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![Tcp6Entry::new(Ipv6Addr::LOCALHOST, 443)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":01BB "));
    /// assert!(text.contains(":0000 0A "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(local_addr: Ipv6Addr, local_port: u16) -> Self {
        Self {
            local_addr,
            local_port,
            remote_addr: Ipv6Addr::UNSPECIFIED,
            remote_port: 0,
            state: Self::LISTEN,
            uid: 0,
            inode: 0,
        }
    }

    /// Construct a listening IPv6 socket row with the given socket `inode`.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![Tcp6Entry::listen(Ipv6Addr::LOCALHOST, 8160, 555)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":1FE0 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn listen(local_addr: Ipv6Addr, local_port: u16, inode: u64) -> Self {
        Self::new(local_addr, local_port).with_inode(inode)
    }

    /// Set the remote IPv6 address and port, which are zero otherwise. This does
    /// not change the state.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![
    ///     Tcp6Entry::new(Ipv6Addr::LOCALHOST, 8080)
    ///         .with_remote(Ipv6Addr::LOCALHOST, 54321)
    ///         .with_state(Tcp6Entry::ESTABLISHED),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":D431 01 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_remote(mut self, addr: Ipv6Addr, port: u16) -> Self {
        self.remote_addr = addr;
        self.remote_port = port;
        self
    }

    /// Set the kernel TCP state byte (for example [`Self::LISTEN`] or
    /// [`Self::ESTABLISHED`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![
    ///     Tcp6Entry::new(Ipv6Addr::LOCALHOST, 80).with_state(Tcp6Entry::ESTABLISHED),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 01 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_state(mut self, state: u8) -> Self {
        self.state = state;
        self
    }

    /// Set the owning user ID.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![
    ///     Tcp6Entry::listen(Ipv6Addr::LOCALHOST, 80, 1).with_uid(1000),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 1000 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    /// Set the socket inode number (matching `socket:[<inode>]` in `<pid>/fd`).
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![
    ///     Tcp6Entry::new(Ipv6Addr::LOCALHOST, 80).with_inode(9001),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(" 9001 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_inode(mut self, inode: u64) -> Self {
        self.inode = inode;
        self
    }
}

fn format_ipv4_hex(addr: Ipv4Addr) -> String {
    let word = u32::from_ne_bytes(addr.octets());
    format!("{word:08X}")
}

fn format_ipv6_hex(addr: Ipv6Addr) -> String {
    let octets = addr.octets();
    let mut out = String::with_capacity(32);

    for &bytes in octets.as_chunks::<4>().0 {
        let word = u32::from_ne_bytes(bytes);
        let _ = write!(out, "{word:08X}");
    }

    out
}

fn format_tcp(entries: &[TcpEntry]) -> Vec<u8> {
    let mut out = String::from(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );

    for (index, entry) in entries.iter().enumerate() {
        let local = format_ipv4_hex(entry.local_addr);
        let remote = format_ipv4_hex(entry.remote_addr);
        let _ = writeln!(
            out,
            "{index:4}: {local}:{:04X} {remote}:{:04X} {:02X} 00000000:00000000 00:00000000 00000000 {:5}        0 {} 1 0 100 0 0 10 0",
            entry.local_port, entry.remote_port, entry.state, entry.uid, entry.inode
        );
    }

    out.into_bytes()
}

fn format_tcp6(entries: &[Tcp6Entry]) -> Vec<u8> {
    let mut out = String::from(
        "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );

    for (index, entry) in entries.iter().enumerate() {
        let local = format_ipv6_hex(entry.local_addr);
        let remote = format_ipv6_hex(entry.remote_addr);
        let _ = writeln!(
            out,
            "{index:4}: {local}:{:04X} {remote}:{:04X} {:02X} 00000000:00000000 00:00000000 00000000 {:5}        0 {} 1 0 100 0 0 10 0",
            entry.local_port, entry.remote_port, entry.state, entry.uid, entry.inode
        );
    }

    out.into_bytes()
}

/// File lock API kind in `<mount>/locks`.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, LockAccess, LockKind, ProcLock};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_locks(vec![ProcLock::new(LockKind::POSIX, LockAccess::READ, 12, 99)])?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
/// assert!(text.starts_with("1: POSIX "));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockKind {
    repr: LockKindRepr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockKindRepr {
    Flock,
    Posix,
    Ofd,
}

impl LockKind {
    /// BSD `flock(2)` lock (`FLOCK`).
    pub const FLOCK: Self = Self {
        repr: LockKindRepr::Flock,
    };

    /// POSIX `fcntl(2)` lock (`POSIX`).
    pub const POSIX: Self = Self {
        repr: LockKindRepr::Posix,
    };

    /// Open file description lock (`OFDLCK`).
    pub const OPEN_FILE_DESCRIPTION: Self = Self {
        repr: LockKindRepr::Ofd,
    };

    const fn as_str(self) -> &'static str {
        match self.repr {
            LockKindRepr::Flock => "FLOCK",
            LockKindRepr::Posix => "POSIX",
            LockKindRepr::Ofd => "OFDLCK",
        }
    }
}

/// File lock enforcement mode in `<mount>/locks`.
///
/// # Examples
///
/// ```
/// use terrarium::unix::{LockAccess, LockKind, LockMode, ProcLock};
///
/// // Locks are advisory unless something else is asked for.
/// let lock = ProcLock::new(LockKind::POSIX, LockAccess::WRITE, 12, 99);
/// assert_eq!(lock, lock.with_mode(LockMode::ADVISORY));
/// assert_ne!(lock, lock.with_mode(LockMode::MANDATORY));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockMode {
    repr: LockModeRepr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockModeRepr {
    Advisory,
    Mandatory,
}

impl LockMode {
    /// Advisory lock (`ADVISORY`).
    pub const ADVISORY: Self = Self {
        repr: LockModeRepr::Advisory,
    };

    /// Mandatory lock (`MANDATORY`).
    pub const MANDATORY: Self = Self {
        repr: LockModeRepr::Mandatory,
    };

    const fn as_str(self) -> &'static str {
        match self.repr {
            LockModeRepr::Advisory => "ADVISORY",
            LockModeRepr::Mandatory => "MANDATORY",
        }
    }
}

/// File lock access direction in `<mount>/locks`.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, LockAccess, ProcLock};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_locks(vec![ProcLock::flock(LockAccess::READ, 42, 0, 0, 123)])?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
/// assert!(text.contains(" READ 42 "));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockAccess {
    repr: LockAccessRepr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockAccessRepr {
    Read,
    Write,
}

impl LockAccess {
    /// Shared read lock (`READ`).
    pub const READ: Self = Self {
        repr: LockAccessRepr::Read,
    };

    /// Exclusive write lock (`WRITE`).
    pub const WRITE: Self = Self {
        repr: LockAccessRepr::Write,
    };

    const fn as_str(self) -> &'static str {
        match self.repr {
            LockAccessRepr::Read => "READ",
            LockAccessRepr::Write => "WRITE",
        }
    }
}

/// One file lock entry synthesized into `<mount>/locks`.
///
/// Entries are numbered in order, and always cover the whole file (`0 EOF`).
/// They are only listed, and do not lock anything in the filesystem.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, LockAccess, LockKind, ProcLock};
///
/// let fs = unix::Memory::new();
/// let procfs = fs.add_procfs(b"/proc")?;
/// procfs.set_locks(vec![
///     ProcLock::flock(LockAccess::WRITE, 42, 0x00, 0x39, 2_124_483),
///     ProcLock::new(LockKind::POSIX, LockAccess::READ, 99, 7)
///         .with_device(0xfe, 0x01)
///         .with_waiting(true),
/// ])?;
///
/// let mut text = String::new();
/// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
/// assert_eq!(
///     text,
///     "1: FLOCK  ADVISORY  WRITE 42 00:39:2124483 0 EOF\n\
///      2: -> POSIX  ADVISORY  READ 99 fe:01:7 0 EOF\n"
/// );
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcLock {
    kind: LockKind,
    mode: LockMode,
    access: LockAccess,
    waiting: bool,
    pid: u32,
    major: u32,
    minor: u32,
    inode: u64,
}

impl ProcLock {
    /// Construct a held advisory lock with device `00:00`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, LockKind, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![ProcLock::new(LockKind::OPEN_FILE_DESCRIPTION, LockAccess::WRITE, 5, 100)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "1: OFDLCK  ADVISORY  WRITE 5 00:00:100 0 EOF\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn new(kind: LockKind, access: LockAccess, pid: u32, inode: u64) -> Self {
        Self {
            kind,
            mode: LockMode::ADVISORY,
            access,
            waiting: false,
            pid,
            major: 0,
            minor: 0,
            inode,
        }
    }

    /// Construct a held advisory `FLOCK` lock with explicit `major` and `minor`
    /// device numbers.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![ProcLock::flock(LockAccess::WRITE, 42, 0x00, 0x39, 99)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "1: FLOCK  ADVISORY  WRITE 42 00:39:99 0 EOF\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn flock(access: LockAccess, pid: u32, major: u32, minor: u32, inode: u64) -> Self {
        Self::new(LockKind::FLOCK, access, pid, inode).with_device(major, minor)
    }

    /// Set the lock enforcement mode (`ADVISORY` or `MANDATORY`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, LockKind, LockMode, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![
    ///     ProcLock::new(LockKind::POSIX, LockAccess::WRITE, 5, 10)
    ///         .with_mode(LockMode::MANDATORY),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert!(text.contains("MANDATORY"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_mode(mut self, mode: LockMode) -> Self {
        self.mode = mode;
        self
    }

    /// Mark whether a process is blocked waiting to acquire the lock (`->`
    /// prefix).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, LockKind, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![
    ///     ProcLock::new(LockKind::FLOCK, LockAccess::WRITE, 5, 10).with_waiting(true),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert!(text.starts_with("1: -> FLOCK"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_waiting(mut self, waiting: bool) -> Self {
        self.waiting = waiting;
        self
    }

    /// Set the device `major` and `minor` numbers.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, LockKind, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![
    ///     ProcLock::new(LockKind::FLOCK, LockAccess::READ, 5, 10).with_device(0x08, 0x01),
    /// ])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert!(text.contains("08:01:10"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_device(mut self, major: u32, minor: u32) -> Self {
        self.major = major;
        self.minor = minor;
        self
    }
}

fn format_locks(locks: &[ProcLock]) -> Vec<u8> {
    let mut out = String::new();

    for (index, lock) in locks.iter().enumerate() {
        let number = index.saturating_add(1);
        let arrow = if lock.waiting { "-> " } else { "" };
        let _ = writeln!(
            out,
            "{number}: {arrow}{}  {}  {} {} {:02x}:{:02x}:{} 0 EOF",
            lock.kind.as_str(),
            lock.mode.as_str(),
            lock.access.as_str(),
            lock.pid,
            lock.major,
            lock.minor,
            lock.inode
        );
    }

    out.into_bytes()
}

#[derive(Debug, Default)]
struct ProcState {
    current_pid: Option<u32>,
    processes: BTreeMap<u32, Arc<Process>>,
    meminfo: Option<MemoryInfo>,
    loadavg: Option<LoadAverage>,
    stat: Option<ProcStat>,
    memory_pressure: Option<MemoryPressure>,
    tcp: Option<Arc<Vec<TcpEntry>>>,
    tcp6: Option<Arc<Vec<Tcp6Entry>>>,
    locks: Option<Arc<Vec<ProcLock>>>,
    raw: Raw,
}

impl ProcState {
    /// The current process, which is made if it is not there.
    fn current_process(&mut self) -> (u32, &mut Process) {
        let pid = *self.current_pid.get_or_insert(1);
        (pid, Arc::make_mut(self.processes.entry(pid).or_default()))
    }

    /// What is configured to be called `name` in the mount.
    fn entry(&self, name: &[u8]) -> Option<Entry> {
        Some(match name {
            b"self" => Entry::symlink(Path::new(&self.current_pid?.to_string())),
            b"meminfo" => {
                let meminfo = self.meminfo?;
                Entry::file(move || meminfo.format())
            }
            b"loadavg" => {
                let loadavg = self.loadavg?;
                Entry::file(move || loadavg.format())
            }
            b"stat" => {
                let stat = self.stat?;
                Entry::file(move || stat.format())
            }
            b"locks" => {
                let locks = self.locks.clone()?;
                Entry::file(move || format_locks(&locks))
            }
            b"pressure" => {
                let pressure = self.memory_pressure?;
                let memory = Entry::file(move || pressure.format());
                Entry::Dir(BTreeMap::from([(Name::from(&b"memory"[..]), memory)]))
            }
            b"net" => {
                let mut entries = BTreeMap::new();

                if let Some(tcp) = self.tcp.clone() {
                    let file = Entry::file(move || format_tcp(&tcp));
                    entries.insert(Name::from(&b"tcp"[..]), file);
                }

                if let Some(tcp6) = self.tcp6.clone() {
                    let file = Entry::file(move || format_tcp6(&tcp6));
                    entries.insert(Name::from(&b"tcp6"[..]), file);
                }

                if entries.is_empty() {
                    return None;
                }

                Entry::Dir(entries)
            }
            name => {
                let pid = parse_u32_name(name)?;
                process_entry(pid, self.processes.get(&pid)?)
            }
        })
    }
}

impl Tree for ProcState {
    fn raw(&self) -> &Raw {
        &self.raw
    }

    fn structured(&self, path: &[Name]) -> Option<Entry> {
        let (first, rest) = path.split_first()?;
        self.entry(first)?.inside(rest)
    }
}

/// The directory of a process, whose files are written out from what the process
/// is now.
fn process_entry(pid: u32, process: &Arc<Process>) -> Entry {
    let file = |write: fn(&Process, u32) -> Vec<u8>| {
        let process = process.clone();
        Entry::file(move || write(&process, pid))
    };

    let fds = process.fds.iter().map(|(fd, target)| {
        let name = Name::from(fd.to_string().into_bytes());
        (name, Entry::symlink(target))
    });

    let mut entries = BTreeMap::from([
        (Name::from(&b"stat"[..]), file(Process::format_stat)),
        (Name::from(&b"status"[..]), file(Process::format_status)),
        (
            Name::from(&b"cmdline"[..]),
            file(|process, _| process.format_cmdline()),
        ),
        (
            Name::from(&b"environ"[..]),
            file(|process, _| process.format_environ()),
        ),
        (Name::from(&b"fd"[..]), Entry::Dir(fds.collect())),
    ]);

    if process.cgroup.is_some() {
        let cgroup = file(|process, _| process.format_cgroup().unwrap_or_default());
        entries.insert(Name::from(&b"cgroup"[..]), cgroup);
    }

    if let Some(exe) = process.effective_exe() {
        entries.insert(Name::from(&b"exe"[..]), Entry::symlink(exe));
    }

    if let Some(cwd) = &process.cwd {
        entries.insert(Name::from(&b"cwd"[..]), Entry::symlink(cwd));
    }

    Entry::Dir(entries)
}

impl ProcFs {
    pub(crate) fn new(mount: MountPoint) -> Self {
        Self {
            inner: Arc::default(),
            mount: Some(mount),
        }
    }

    /// Has to come after a raw file has been set or removed.
    fn raw_changed(&self, state: &ProcState, path: &[Name]) -> io::Result<()> {
        let Some(mount) = &self.mount else {
            return Ok(());
        };

        mount.changed(state, path, &[])
    }

    /// Has to come after what is called `name` in the mount has changed.
    fn changed(&self, state: &ProcState, name: &[u8]) -> io::Result<()> {
        let Some(mount) = &self.mount else {
            return Ok(());
        };

        mount.changed(state, &[], &[name])
    }

    /// Has to come after a process has changed.
    fn process_changed(&self, state: &ProcState, pid: u32) -> io::Result<()> {
        self.changed(state, pid.to_string().as_bytes())
    }

    /// Change the current process, which is made if it is not there.
    fn edit_current(&self, f: impl FnOnce(&mut Process)) -> io::Result<()> {
        let mut state = guard(&self.inner);
        let (pid, process) = state.current_process();
        f(process);
        self.process_changed(&state, pid)?;
        self.changed(&state, b"self")
    }

    /// Set which process is the current one, which is the one that is looking at
    /// the mount. `<mount>/self` is a symbolic link to its directory.
    ///
    /// This does not insert a process, so the link leads nowhere until there is
    /// one with that ID. Without a current process there is no link, see
    /// [`Self::clear_current_pid`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(42, Process::new())?;
    /// procfs.set_current_pid(42)?;
    /// assert_eq!(fs.read_link(b"/proc/self")?, unix::Path::new("42"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_current_pid(&self, pid: u32) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.current_pid = Some(pid);
        self.changed(&state, b"self")
    }

    /// Have no process be the current one, which is how a mount starts out.
    ///
    /// There is no `<mount>/self` then, which is never the case on a real system.
    /// The process that was the current one stays, and can still be found by its
    /// ID. [`Self::set_parent_pid`], [`Self::set_own_cgroup`] and
    /// [`Self::set_allowed_cpus`] have process `1` be the current one if there is
    /// none.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(42, Process::new())?;
    /// procfs.set_current_pid(42)?;
    /// assert!(fs.exists(b"/proc/self/stat"));
    ///
    /// procfs.clear_current_pid()?;
    /// assert!(!fs.exists(b"/proc/self/stat"));
    /// assert!(fs.exists(b"/proc/42/stat"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_current_pid(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.current_pid = None;
        self.changed(&state, b"self")
    }

    /// The ID of the current process, or `None` if there is no current process.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// assert_eq!(procfs.current_pid(), None);
    /// procfs.set_current_pid(7)?;
    /// assert_eq!(procfs.current_pid(), Some(7));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn current_pid(&self) -> Option<u32> {
        guard(&self.inner).current_pid
    }

    /// Set the parent process ID (`ppid`) of the current process.
    ///
    /// If no current process is configured yet, its ID becomes `1`. A default
    /// process entry is inserted if it has none.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_parent_pid(77)?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/self/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("PPid:\t77\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_parent_pid(&self, ppid: u32) -> io::Result<()> {
        self.edit_current(|process| process.ppid = ppid)
    }

    /// Set the cgroup v2 path of the current process (`<mount>/self/cgroup`).
    ///
    /// If there is no current process it is made, like by
    /// [`Self::set_parent_pid`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_own_cgroup("/user.slice/app.slice")?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/self/cgroup")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0::/user.slice/app.slice\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_own_cgroup(&self, cgroup: &str) -> io::Result<()> {
        self.edit_current(|process| process.cgroup = Some(cgroup.to_string()))
    }

    /// Remove `<mount>/self/cgroup`, which no process has to begin with, see
    /// [`Process::clear_cgroup`]. Does nothing if there is no current process.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_own_cgroup("/app.slice")?;
    /// procfs.clear_own_cgroup()?;
    /// assert!(!fs.exists(b"/proc/self/cgroup"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_own_cgroup(&self) -> io::Result<()> {
        if let Some(pid) = self.current_pid() {
            self.edit_process(pid, |process| process.cgroup = None)?;
        }

        Ok(())
    }

    /// Set the allowed CPUs of the current process (`Cpus_allowed_list` in
    /// `<mount>/self/status`), in any order.
    ///
    /// If there is no current process it is made, like by
    /// [`Self::set_parent_pid`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_allowed_cpus(&[0, 2, 3])?;
    ///
    /// let mut status = String::new();
    /// fs.open(b"/proc/self/status")?.read_to_string(&mut status)?;
    /// assert!(status.contains("Cpus_allowed_list:\t0,2-3\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_allowed_cpus(&self, cpus: &[usize]) -> io::Result<()> {
        self.edit_current(|process| process.cpus_allowed = Some(cpus.to_vec()))
    }

    /// Remove `Cpus_allowed_list` from `<mount>/self/status`, which no process
    /// has to begin with, see [`Process::clear_allowed_cpus`]. Does nothing if
    /// there is no current process.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_allowed_cpus(&[0, 2])?;
    /// procfs.clear_allowed_cpus()?;
    ///
    /// let text = fs.open(b"/proc/self/status").map(std::io::read_to_string)??;
    /// assert!(!text.contains("Cpus_allowed_list"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_allowed_cpus(&self) -> io::Result<()> {
        if let Some(pid) = self.current_pid() {
            self.edit_process(pid, |process| process.cpus_allowed = None)?;
        }

        Ok(())
    }

    /// Insert or replace the process entry at `<mount>/<pid>`.
    ///
    /// Any `pid` is accepted, including `0` and those above the limit on Linux.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new().with_parent_pid(1).with_args(["/bin/sh"]))?;
    /// assert!(fs.is_dir(b"/proc/12"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn insert_process(&self, pid: u32, process: Process) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.processes.insert(pid, Arc::new(process));
        self.process_changed(&state, pid)
    }

    /// Mutate the process entry at `<mount>/<pid>` in place, returning `true`
    /// if the process existed.
    ///
    /// The handle is locked while `f` runs, so using it or a clone of it in there
    /// is a deadlock. The filesystem can be used, and has the process as it was.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new().with_args(["/bin/sh"]))?;
    /// assert!(procfs.edit_process(12, |p| { p.set_state('Z'); })?);
    ///
    /// let mut stat = String::new();
    /// fs.open(b"/proc/12/stat")?.read_to_string(&mut stat)?;
    /// assert!(stat.starts_with("12 (sh) Z "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn edit_process(&self, pid: u32, f: impl FnOnce(&mut Process)) -> io::Result<bool> {
        let mut state = guard(&self.inner);

        let Some(process) = state.processes.get_mut(&pid) else {
            return Ok(false);
        };

        f(Arc::make_mut(process));
        self.process_changed(&state, pid)?;
        Ok(true)
    }

    /// Remove the process entry at `<mount>/<pid>`. If it is the current one,
    /// `<mount>/self` stays and leads nowhere.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new())?;
    /// procfs.remove_process(12)?;
    /// assert!(!fs.exists(b"/proc/12"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_process(&self, pid: u32) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.processes.remove(&pid);
        self.process_changed(&state, pid)
    }

    /// Add or replace an open file descriptor symlink at `<mount>/<pid>/fd/<fd>`.
    /// Returns `true` if process `pid` existed.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new())?;
    /// assert!(procfs.set_fd(12, 3, b"socket:[999]")?);
    /// assert_eq!(fs.read_link(b"/proc/12/fd/3")?, unix::Path::new("socket:[999]"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_fd(&self, pid: u32, fd: u32, target: impl AsRef<Path>) -> io::Result<bool> {
        let target = target.as_ref().to_path_buf();
        self.edit_process(pid, |process| {
            process.set_fd(fd, target);
        })
    }

    /// Remove file descriptor `<fd>` from process `<pid>`.
    /// Returns `true` if process `pid` existed.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::ErrorKind;
    /// use terrarium::unix::{self, Process};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.insert_process(12, Process::new().with_fd(3, b"pipe:[1]"))?;
    /// procfs.remove_fd(12, 3)?;
    /// assert_eq!(fs.read_link(b"/proc/12/fd/3").unwrap_err().kind(), ErrorKind::NotFound);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_fd(&self, pid: u32, fd: u32) -> io::Result<bool> {
        self.edit_process(pid, |process| {
            process.remove_fd(fd);
        })
    }

    /// Set `<mount>/meminfo`.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(8 << 30, 6 << 30))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/meminfo")?.read_to_string(&mut text)?;
    /// assert!(text.contains("MemTotal:"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_info(&self, meminfo: MemoryInfo) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.meminfo = Some(meminfo);
        self.changed(&state, b"meminfo")
    }

    /// Remove `<mount>/meminfo`, which is not there to begin with. A real system
    /// always has it.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, MemoryInfo};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_info(MemoryInfo::new(4096, 2048))?;
    /// procfs.clear_memory_info()?;
    /// assert!(!fs.exists(b"/proc/meminfo"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_info(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.meminfo = None;
        self.changed(&state, b"meminfo")
    }

    /// Set `<mount>/loadavg`.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LoadAverage};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_load_average(LoadAverage::new(0.25, 0.5, 0.75))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/loadavg")?.read_to_string(&mut text)?;
    /// assert!(text.starts_with("0.25 0.50 0.75 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_load_average(&self, loadavg: LoadAverage) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.loadavg = Some(loadavg);
        self.changed(&state, b"loadavg")
    }

    /// Remove `<mount>/loadavg`, which is not there to begin with. A real system
    /// always has it.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, LoadAverage};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_load_average(LoadAverage::new(1.0, 1.0, 1.0))?;
    /// procfs.clear_load_average()?;
    /// assert!(!fs.exists(b"/proc/loadavg"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_load_average(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.loadavg = None;
        self.changed(&state, b"loadavg")
    }

    /// Set `<mount>/stat`.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, ProcStat};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_stat(ProcStat::new().with_boot_time(1_700_000_000))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/stat")?.read_to_string(&mut text)?;
    /// assert!(text.contains("btime 1700000000\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_stat(&self, stat: ProcStat) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.stat = Some(stat);
        self.changed(&state, b"stat")
    }

    /// Remove `<mount>/stat`, which is not there to begin with. A real system
    /// always has it.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, ProcStat};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_stat(ProcStat::new())?;
    /// procfs.clear_stat()?;
    /// assert!(!fs.exists(b"/proc/stat"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_stat(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.stat = None;
        self.changed(&state, b"stat")
    }

    /// Set `<mount>/pressure/memory`.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, MemoryPressure, Stall};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(MemoryPressure::new(Stall::new(0.5, 0.2, 0.1)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/pressure/memory")?.read_to_string(&mut text)?;
    /// assert!(text.starts_with("some avg10=0.50"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_pressure(&self, pressure: MemoryPressure) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.memory_pressure = Some(pressure);
        self.changed(&state, b"pressure")
    }

    /// Remove `<mount>/pressure/memory`, which is not there to begin with, like
    /// on a kernel without pressure stall information. The directory goes along
    /// with it unless a raw file is in it.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, MemoryPressure};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_memory_pressure(MemoryPressure::default())?;
    /// procfs.clear_memory_pressure()?;
    /// assert!(!fs.exists(b"/proc/pressure"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_pressure(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.memory_pressure = None;
        self.changed(&state, b"pressure")
    }

    /// Set `<mount>/net/tcp`. Without any entries, it only has the header.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv4Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, TcpEntry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(vec![TcpEntry::listen(Ipv4Addr::LOCALHOST, 8080, 42)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":1F90 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_tcp(&self, entries: Vec<TcpEntry>) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.tcp = Some(Arc::new(entries));
        self.changed(&state, b"net")
    }

    /// Remove `<mount>/net/tcp`, which is not there to begin with. A system that
    /// just has no sockets has the file with no entries, see [`Self::set_tcp`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp(Vec::new())?;
    /// procfs.clear_tcp()?;
    /// assert!(!fs.exists(b"/proc/net/tcp"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_tcp(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.tcp = None;
        self.changed(&state, b"net")
    }

    /// Set `<mount>/net/tcp6`. Without any entries, it only has the header.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::net::Ipv6Addr;
    /// use std::io::Read;
    /// use terrarium::unix::{self, Tcp6Entry};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(vec![Tcp6Entry::listen(Ipv6Addr::LOCALHOST, 8080, 42)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/net/tcp6")?.read_to_string(&mut text)?;
    /// assert!(text.contains(":1F90 "));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_tcp6(&self, entries: Vec<Tcp6Entry>) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.tcp6 = Some(Arc::new(entries));
        self.changed(&state, b"net")
    }

    /// Remove `<mount>/net/tcp6`, which is not there to begin with, like on a
    /// system without IPv6. One that just has no sockets has the file with no
    /// entries, see [`Self::set_tcp6`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_tcp6(Vec::new())?;
    /// procfs.clear_tcp6()?;
    /// assert!(!fs.exists(b"/proc/net/tcp6"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_tcp6(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.tcp6 = None;
        self.changed(&state, b"net")
    }

    /// Set `<mount>/locks`. Without any locks, it is empty.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, LockAccess, ProcLock};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(vec![ProcLock::flock(LockAccess::WRITE, 10, 0, 1, 55)])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/locks")?.read_to_string(&mut text)?;
    /// assert!(text.contains("FLOCK  ADVISORY  WRITE 10"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_locks(&self, locks: Vec<ProcLock>) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.locks = Some(Arc::new(locks));
        self.changed(&state, b"locks")
    }

    /// Remove `<mount>/locks`, which is not there to begin with. A system where
    /// nothing is locked has the file with no locks, see [`Self::set_locks`].
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_locks(Vec::new())?;
    /// procfs.clear_locks()?;
    /// assert!(!fs.exists(b"/proc/locks"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_locks(&self) -> io::Result<()> {
        let mut state = guard(&self.inner);
        state.locks = None;
        self.changed(&state, b"locks")
    }

    /// Set raw bytes for an arbitrary mount-relative file path (creating
    /// intermediate directories automatically).
    ///
    /// This replaces a structured entry at the same path, see
    /// [precedence](Self#precedence).
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` is empty, has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255, and does nothing then. Otherwise it fails if the
    /// filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, ProcStat};
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_raw(b"sys/kernel/pid_max", b"4194304\n".to_vec())?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/sys/kernel/pid_max")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "4194304\n");
    ///
    /// procfs.set_stat(ProcStat::new())?;
    /// procfs.set_raw(b"stat", b"btime 1\n".to_vec())?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/proc/stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "btime 1\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_raw(&self, path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> io::Result<()> {
        let components = raw_path(path.as_ref())?;
        let mut state = guard(&self.inner);
        state.raw.insert(components.clone(), Arc::new(data.into()));
        self.raw_changed(&state, &components)
    }

    /// Remove a raw file previously added with [`Self::set_raw`], which brings back
    /// a structured entry that it replaced.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` is empty, has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255, and does nothing then. Otherwise it fails if the
    /// filesystem can't be made to match, which is not expected.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let procfs = fs.add_procfs(b"/proc")?;
    /// procfs.set_raw(b"version", b"Linux\n".to_vec())?;
    /// procfs.remove_raw(b"version")?;
    /// assert!(!fs.exists(b"/proc/version"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_raw(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let components = raw_path(path.as_ref())?;
        let mut state = guard(&self.inner);
        state.raw.remove(&components);
        self.raw_changed(&state, &components)
    }
}

/// Strictly parse an ASCII canonical base-10 `u32` (no signs or leading zeros).
fn parse_u32_name(name: &[u8]) -> Option<u32> {
    if name.is_empty() || (name.len() > 1 && name.first() == Some(&b'0')) {
        return None;
    }

    if !name.iter().all(u8::is_ascii_digit) {
        return None;
    }

    core::str::from_utf8(name).ok()?.parse::<u32>().ok()
}
