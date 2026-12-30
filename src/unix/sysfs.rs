//! Structured virtual sysfs mount for [`unix::Memory`](crate::unix::Memory).
//!
//! Mounted at a configurable directory with
//! [`unix::Memory::add_sysfs`](crate::unix::Memory::add_sysfs) on every
//! platform (or [`Memory::add_sysfs`](crate::Memory::add_sysfs) on Unix). CPU
//! topology attributes and cgroup v2 hierarchy files are nodes in the filesystem,
//! which are written out from what is configured through a [`SysFs`] when they
//! are opened.

use core::fmt::{self, Write as _};
use core::mem;
use std::io;
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::shared::guard;
use crate::unix::Path;
use crate::unix::memory::mount::{
    Entry, MountPoint, Name, Raw, Tree, below, format_cpu_list, raw_path, relative, swap, update,
};

/// A handle to a structured virtual sysfs mount.
///
/// Created by [`unix::Memory::add_sysfs`](crate::unix::Memory::add_sysfs).
/// Clones share the same underlying state; updates made through any handle are
/// visible the next time that something is looked at or opened.
///
/// The mount is empty to begin with. Each CPU list and cgroup appears once it
/// is set, along with the directories that it is in. Anything that is not
/// emulated can be added with [`Self::set_raw`].
///
/// It is read-only, and its [files], [precedence], [times], [staging] and
/// [lifetime] work like those of a [`ProcFs`].
///
/// [`ProcFs`]: crate::unix::ProcFs
/// [files]: crate::unix::ProcFs#files
/// [lifetime]: crate::unix::ProcFs#lifetime
/// [precedence]: crate::unix::ProcFs#precedence
/// [staging]: crate::unix::ProcFs#staging
/// [times]: crate::unix::ProcFs#times
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryLimit};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_online_cpus(&[0, 1, 2, 3])?;
/// sysfs.set_cgroup(
///     b"user.slice/app.slice",
///     Cgroup::new()
///         .with_memory_current(4096)
///         .with_memory_max(MemoryLimit::MAX),
/// )?;
///
/// let mut cpus = String::new();
/// fs.open(b"/sys/devices/system/cpu/online")?.read_to_string(&mut cpus)?;
/// assert_eq!(cpus, "0-3\n");
///
/// let mut max = String::new();
/// fs.open(b"/sys/fs/cgroup/user.slice/app.slice/memory.max")?.read_to_string(&mut max)?;
/// assert_eq!(max, "max\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct SysFs {
    inner: Arc<Mutex<SysState>>,
    /// Where it is mounted, which one that was made by itself is not.
    mount: Option<MountPoint>,
}

impl fmt::Debug for SysFs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        guard(&self.inner).fmt(f)
    }
}

/// Hard memory limit synthesized into `memory.max`. It is not enforced.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryLimit};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_max(MemoryLimit::bytes(4096)))?;
///
/// let mut text = String::new();
/// fs.open(b"/sys/fs/cgroup/app.slice/memory.max")?.read_to_string(&mut text)?;
/// assert_eq!(text, "4096\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryLimit {
    repr: MemoryLimitRepr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryLimitRepr {
    Max,
    Bytes(u64),
}

impl MemoryLimit {
    /// Unlimited (`max`).
    pub const MAX: Self = Self {
        repr: MemoryLimitRepr::Max,
    };

    /// A hard limit of `bytes` bytes.
    #[must_use]
    pub const fn bytes(bytes: u64) -> Self {
        Self {
            repr: MemoryLimitRepr::Bytes(bytes),
        }
    }

    fn format(self) -> Vec<u8> {
        match self.repr {
            MemoryLimitRepr::Max => b"max\n".to_vec(),
            MemoryLimitRepr::Bytes(bytes) => format!("{bytes}\n").into_bytes(),
        }
    }
}

/// Cgroup v2 memory breakdown synthesized into `memory.stat`.
///
/// Only counters that have been set are there: `anon`, `file` and `shmem`
/// first, then the others by name.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryStat};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_cgroup(
///     b"app.slice",
///     Cgroup::new().with_memory_stat(
///         MemoryStat::new()
///             .with_anonymous(500)
///             .with_file(450)
///             .with_shared(150)
///             .with_entry("slab", 128),
///     ),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/sys/fs/cgroup/app.slice/memory.stat")?.read_to_string(&mut text)?;
/// assert_eq!(text, "anon 500\nfile 450\nshmem 150\nslab 128\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryStat {
    anon: Option<u64>,
    file: Option<u64>,
    shmem: Option<u64>,
    extra: BTreeMap<String, u64>,
}

impl MemoryStat {
    /// Construct an empty `memory.stat` breakdown.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new()))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set anonymous memory bytes (`anon`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_anonymous(512)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "anon 512\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_anonymous(mut self, bytes: u64) -> Self {
        self.anon = Some(bytes);
        self
    }

    /// Set page cache and tmpfs bytes (`file`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_file(1024)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "file 1024\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_file(mut self, bytes: u64) -> Self {
        self.file = Some(bytes);
        self
    }

    /// Set shared memory / tmpfs bytes (`shmem`).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_shared(256)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "shmem 256\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_shared(mut self, bytes: u64) -> Self {
        self.shmem = Some(bytes);
        self
    }

    /// Add an arbitrary `key value` counter line, replacing any other with the
    /// same key.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"",
    ///     Cgroup::new().with_memory_stat(MemoryStat::new().with_entry("slab", 64)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "slab 64\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_entry(mut self, key: impl Into<String>, value: u64) -> Self {
        let key = key.into();

        match key.as_str() {
            "anon" => self.anon = Some(value),
            "file" => self.file = Some(value),
            "shmem" => self.shmem = Some(value),
            _ => _ = self.extra.insert(key, value),
        }

        self
    }

    fn format(&self) -> Vec<u8> {
        let mut out = String::new();

        if let Some(anon) = self.anon {
            let _ = writeln!(out, "anon {anon}");
        }

        if let Some(file) = self.file {
            let _ = writeln!(out, "file {file}");
        }

        if let Some(shmem) = self.shmem {
            let _ = writeln!(out, "shmem {shmem}");
        }

        for (key, value) in &self.extra {
            let _ = writeln!(out, "{key} {value}");
        }

        out.into_bytes()
    }
}

/// Cgroup v2 memory event counters synthesized into `memory.events` and
/// `memory.events.local`, where all of them are always there.
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryEvents};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_cgroup(
///     b"app.slice",
///     Cgroup::new().with_memory_events(
///         MemoryEvents::new().with_max(9).with_oom(2).with_oom_kill(5),
///     ),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/sys/fs/cgroup/app.slice/memory.events")?.read_to_string(&mut text)?;
/// assert!(text.contains("oom_kill 5\n"));
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryEvents {
    low: u64,
    high: u64,
    max: u64,
    oom: u64,
    oom_kill: u64,
    oom_group_kill: u64,
}

impl MemoryEvents {
    /// Construct zeroed memory event counters.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::MemoryEvents;
    ///
    /// assert_eq!(MemoryEvents::new(), MemoryEvents::default());
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            low: 0,
            high: 0,
            max: 0,
            oom: 0,
            oom_kill: 0,
            oom_group_kill: 0,
        }
    }

    /// Set the `low` reclaim event count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_low(3)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("low 3\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_low(mut self, count: u64) -> Self {
        self.low = count;
        self
    }

    /// Set the `high` throttle event count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_high(4)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("high 4\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_high(mut self, count: u64) -> Self {
        self.high = count;
        self
    }

    /// Set the `max` limit-hit event count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_max(9)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("max 9\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_max(mut self, count: u64) -> Self {
        self.max = count;
        self
    }

    /// Set the `oom` event count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_oom(2)))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom 2\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_oom(mut self, count: u64) -> Self {
        self.oom = count;
        self
    }

    /// Set the `oom_kill` count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"",
    ///     Cgroup::new().with_memory_events(MemoryEvents::new().with_oom_kill(5)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom_kill 5\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_oom_kill(mut self, count: u64) -> Self {
        self.oom_kill = count;
        self
    }

    /// Set the `oom_group_kill` count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"",
    ///     Cgroup::new().with_memory_events(MemoryEvents::new().with_oom_group_kill(2)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom_group_kill 2\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_oom_group_kill(mut self, count: u64) -> Self {
        self.oom_group_kill = count;
        self
    }

    fn format(self) -> Vec<u8> {
        format!(
            "low {}\nhigh {}\nmax {}\noom {}\noom_kill {}\noom_group_kill {}\n",
            self.low, self.high, self.max, self.oom, self.oom_kill, self.oom_group_kill
        )
        .into_bytes()
    }
}

/// Structured state for one cgroup v2 directory under `<mount>/fs/cgroup/...`.
///
/// Each attribute file appears only when configured. Constructed with
/// [`Cgroup::new`] and `with_*` builders, or edited in place inside
/// [`SysFs::edit_cgroup`] with `set_*` methods.
///
/// Values are shown as they are set. They are not derived from those of other
/// cgroups or from the processes of a [`ProcFs`](crate::unix::ProcFs).
///
/// # Examples
///
/// ```
/// use std::io::Read;
/// use terrarium::unix::{self, Cgroup, MemoryLimit};
///
/// let fs = unix::Memory::new();
/// let sysfs = fs.add_sysfs(b"/sys")?;
/// sysfs.set_cgroup(
///     b"user.slice/app.slice",
///     Cgroup::new()
///         .with_controllers(["cpu", "memory"])
///         .with_processes(&[10, 11])
///         .with_memory_current(4096)
///         .with_memory_max(MemoryLimit::bytes(8192)),
/// )?;
///
/// let mut text = String::new();
/// fs.open(b"/sys/fs/cgroup/user.slice/app.slice/cgroup.procs")?
///     .read_to_string(&mut text)?;
/// assert_eq!(text, "10\n11\n");
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cgroup {
    controllers: Option<Vec<String>>,
    procs: Option<Vec<u32>>,
    memory_current: Option<u64>,
    memory_max: Option<MemoryLimit>,
    memory_stat: Option<MemoryStat>,
    memory_events: Option<MemoryEvents>,
    memory_events_local: Option<MemoryEvents>,
}

impl Cgroup {
    /// Construct an empty cgroup with no configured attribute files.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"empty.slice", Cgroup::new())?;
    /// assert!(fs.is_dir(b"/sys/fs/cgroup/empty.slice"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set `cgroup.controllers`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new().with_controllers(["cpu", "memory", "pids"]))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/cgroup.controllers")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "cpu memory pids\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_controllers<I, S>(mut self, controllers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.set_controllers(controllers);
        self
    }

    /// Set `cgroup.procs`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_processes(&[100, 101]))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/cgroup.procs")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "100\n101\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_processes(mut self, procs: &[u32]) -> Self {
        self.set_processes(procs);
        self
    }

    /// Set `memory.current` in bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_current(4096))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.current")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "4096\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_memory_current(mut self, bytes: u64) -> Self {
        self.memory_current = Some(bytes);
        self
    }

    /// Set `memory.max`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryLimit};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_max(MemoryLimit::MAX))?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.max")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "max\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_memory_max(mut self, limit: MemoryLimit) -> Self {
        self.memory_max = Some(limit);
        self
    }

    /// Set `memory.stat`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"app.slice",
    ///     Cgroup::new().with_memory_stat(MemoryStat::new().with_anonymous(100)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "anon 100\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_memory_stat(mut self, stat: MemoryStat) -> Self {
        self.memory_stat = Some(stat);
        self
    }

    /// Set `memory.events`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"app.slice",
    ///     Cgroup::new().with_memory_events(MemoryEvents::new().with_oom_kill(1)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom_kill 1\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_memory_events(mut self, events: MemoryEvents) -> Self {
        self.memory_events = Some(events);
        self
    }

    /// Set `memory.events.local`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"app.slice",
    ///     Cgroup::new().with_memory_events_local(MemoryEvents::new().with_oom(1)),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events.local")?
    ///     .read_to_string(&mut text)?;
    /// assert!(text.contains("oom 1\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub const fn with_memory_events_local(mut self, events: MemoryEvents) -> Self {
        self.memory_events_local = Some(events);
        self
    }

    /// Set `cgroup.controllers` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"", |cg| { cg.set_controllers(["memory"]); })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/cgroup.controllers")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "memory\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_controllers<I, S>(&mut self, controllers: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.controllers = Some(controllers.into_iter().map(Into::into).collect());
        self
    }

    /// Remove `cgroup.controllers` in place, which is not there by default. A
    /// real cgroup always has it, and it is empty if there are no controllers.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_controllers(["cpu"]))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_controllers(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/cgroup.controllers"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_controllers(&mut self) -> &mut Self {
        self.controllers = None;
        self
    }

    /// Set `cgroup.procs` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_processes(&[42]); })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/cgroup.procs")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "42\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_processes(&mut self, procs: &[u32]) -> &mut Self {
        self.procs = Some(procs.to_vec());
        self
    }

    /// Remove `cgroup.procs` in place, which is not there by default. A real
    /// cgroup without processes has the file, and it is empty.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_processes(&[1]))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_processes(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/cgroup.procs"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_processes(&mut self) -> &mut Self {
        self.procs = None;
        self
    }

    /// Set `memory.current` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_current(2048); })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.current")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "2048\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_current(&mut self, bytes: u64) -> &mut Self {
        self.memory_current = Some(bytes);
        self
    }

    /// Remove `memory.current` in place, which is not there by default, like in
    /// the root cgroup and where the memory controller is not enabled.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_current(1))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_memory_current(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/memory.current"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_current(&mut self) -> &mut Self {
        self.memory_current = None;
        self
    }

    /// Set `memory.max` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryLimit};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_max(MemoryLimit::MAX); })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.max")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "max\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_max(&mut self, limit: MemoryLimit) -> &mut Self {
        self.memory_max = Some(limit);
        self
    }

    /// Remove `memory.max` in place, which is not there by default, like in the
    /// root cgroup and where the memory controller is not enabled. A cgroup that
    /// has the controller but no limit has [`MemoryLimit::MAX`] instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup, MemoryLimit};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_max(MemoryLimit::MAX))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_memory_max(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/memory.max"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_max(&mut self) -> &mut Self {
        self.memory_max = None;
        self
    }

    /// Set `memory.stat` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_stat(MemoryStat::new().with_shared(64));
    /// })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "shmem 64\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_stat(&mut self, stat: MemoryStat) -> &mut Self {
        self.memory_stat = Some(stat);
        self
    }

    /// Remove `memory.stat` in place, which is not there by default, like where
    /// the memory controller is not enabled.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_stat(MemoryStat::new()))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_memory_stat(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/memory.stat"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_stat(&mut self) -> &mut Self {
        self.memory_stat = None;
        self
    }

    /// Set `memory.events` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_events(MemoryEvents::new().with_oom_kill(3));
    /// })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom_kill 3\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_events(&mut self, events: MemoryEvents) -> &mut Self {
        self.memory_events = Some(events);
        self
    }

    /// Remove `memory.events` in place, which is not there by default, like in
    /// the root cgroup and where the memory controller is not enabled.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_events(MemoryEvents::new()))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_memory_events(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/memory.events"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_events(&mut self) -> &mut Self {
        self.memory_events = None;
        self
    }

    /// Set `memory.events.local` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_events_local(MemoryEvents::new().with_oom(1));
    /// })?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events.local")?
    ///     .read_to_string(&mut text)?;
    /// assert!(text.contains("oom 1\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_events_local(&mut self, events: MemoryEvents) -> &mut Self {
        self.memory_events_local = Some(events);
        self
    }

    /// Remove `memory.events.local` in place, which is not there by default, like
    /// in the root cgroup and where the memory controller is not enabled.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_events_local(MemoryEvents::new()))?;
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.clear_memory_events_local(); })?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice/memory.events.local"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_memory_events_local(&mut self) -> &mut Self {
        self.memory_events_local = None;
        self
    }

    fn read_file(&self, name: &[u8]) -> Option<Vec<u8>> {
        match name {
            b"cgroup.controllers" => self
                .controllers
                .as_ref()
                .map(|list| format!("{}\n", list.join(" ")).into_bytes()),
            b"cgroup.procs" => self.procs.as_ref().map(|pids| {
                let mut out = String::new();

                for pid in pids {
                    let _ = writeln!(out, "{pid}");
                }

                out.into_bytes()
            }),
            b"memory.current" => self
                .memory_current
                .map(|bytes| format!("{bytes}\n").into_bytes()),
            b"memory.max" => self.memory_max.map(MemoryLimit::format),
            b"memory.stat" => self.memory_stat.as_ref().map(MemoryStat::format),
            b"memory.events" => self.memory_events.map(MemoryEvents::format),
            b"memory.events.local" => self.memory_events_local.map(MemoryEvents::format),
            _ => None,
        }
    }

    /// One of the files in its directory, which is written out from what it is
    /// now.
    fn file(self: &Arc<Self>, name: &[u8]) -> Option<Entry> {
        let name = CGROUP_FILES.into_iter().find(|file| *file == name)?;

        let present = match name {
            b"cgroup.controllers" => self.controllers.is_some(),
            b"cgroup.procs" => self.procs.is_some(),
            b"memory.current" => self.memory_current.is_some(),
            b"memory.max" => self.memory_max.is_some(),
            b"memory.stat" => self.memory_stat.is_some(),
            b"memory.events" => self.memory_events.is_some(),
            b"memory.events.local" => self.memory_events_local.is_some(),
            _ => false,
        };

        let cgroup = self.clone();
        present.then(|| Entry::file(move || cgroup.read_file(name).unwrap_or_default()))
    }

    /// The files in its directory.
    fn files(self: &Arc<Self>) -> impl Iterator<Item = (Name, Entry)> {
        CGROUP_FILES
            .into_iter()
            .filter_map(|name| Some((Name::from(name), self.file(name)?)))
    }
}

/// Where the cgroups are in the mount.
const CGROUPS: [&[u8]; 2] = [b"fs", b"cgroup"];

/// What the files in the directory of a cgroup can be called.
const CGROUP_FILES: [&[u8]; 7] = [
    b"cgroup.controllers",
    b"cgroup.procs",
    b"memory.current",
    b"memory.max",
    b"memory.stat",
    b"memory.events",
    b"memory.events.local",
];

#[derive(Debug, Default)]
struct SysState {
    online_cpus: Option<Arc<[usize]>>,
    possible_cpus: Option<Arc<[usize]>>,
    present_cpus: Option<Arc<[usize]>>,
    cgroups: BTreeMap<Vec<Name>, Arc<Cgroup>>,
    raw: Raw,
}

impl SysFs {
    pub(crate) fn new(mount: MountPoint) -> Self {
        Self {
            inner: Arc::default(),
            mount: Some(mount),
        }
    }

    #[cfg(test)]
    pub(crate) fn mount(&self) -> &MountPoint {
        self.mount.as_ref().unwrap()
    }

    /// Have one of the lists of CPUs be `cpus`, or not be there.
    fn set_cpus(
        &self,
        cpus: Option<&[usize]>,
        list: impl Fn(&mut SysState) -> &mut Option<Arc<[usize]>>,
    ) -> io::Result<()> {
        let mut state = guard(&self.inner);
        let mount = self.mount.as_ref();
        let cpus = cpus.map(Arc::from);
        update(
            mount,
            &mut *state,
            &[],
            &[b"devices"],
            cpus,
            |state, cpus| mem::replace(list(state), cpus),
        )?;

        Ok(())
    }

    /// Have there be a cgroup or not, and give whether there was one. Only its own
    /// directory is looked at for it.
    fn replace_cgroup(
        &self,
        state: &mut SysState,
        names: &Vec<Name>,
        cgroup: Option<Cgroup>,
    ) -> io::Result<bool> {
        let mut path = Vec::from(CGROUPS.map(Name::from));
        path.extend(names.iter().cloned());
        let mount = self.mount.as_ref();
        let cgroup = cgroup.map(Arc::new);
        let had = update(
            mount,
            state,
            &path,
            &CGROUP_FILES,
            cgroup,
            |state, cgroup| swap(&mut state.cgroups, names, cgroup),
        )?;

        Ok(had.is_some())
    }

    /// Set `<mount>/devices/system/cpu/online`, given in any order.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_online_cpus(&[0, 1, 2, 3])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/online")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0-3\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_online_cpus(&self, cpus: &[usize]) -> io::Result<()> {
        self.set_cpus(Some(cpus), |state| &mut state.online_cpus)
    }

    /// Remove `<mount>/devices/system/cpu/online`, which is not there to begin
    /// with. The directories that it is in go along with it if nothing else is in
    /// them.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_online_cpus(&[0, 1])?;
    /// sysfs.clear_online_cpus()?;
    /// assert!(!fs.exists(b"/sys/devices"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_online_cpus(&self) -> io::Result<()> {
        self.set_cpus(None, |state| &mut state.online_cpus)
    }

    /// Set `<mount>/devices/system/cpu/possible`, given in any order.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_possible_cpus(&[0, 2, 3, 5])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/possible")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0,2-3,5\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_possible_cpus(&self, cpus: &[usize]) -> io::Result<()> {
        self.set_cpus(Some(cpus), |state| &mut state.possible_cpus)
    }

    /// Remove `<mount>/devices/system/cpu/possible`, which is not there to begin
    /// with. The directories that it is in go along with it if nothing else is in
    /// them.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_possible_cpus(&[0, 1])?;
    /// sysfs.clear_possible_cpus()?;
    /// assert!(!fs.exists(b"/sys/devices"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_possible_cpus(&self) -> io::Result<()> {
        self.set_cpus(None, |state| &mut state.possible_cpus)
    }

    /// Set `<mount>/devices/system/cpu/present`, given in any order.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_present_cpus(&[0, 1])?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/present")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0-1\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_present_cpus(&self, cpus: &[usize]) -> io::Result<()> {
        self.set_cpus(Some(cpus), |state| &mut state.present_cpus)
    }

    /// Remove `<mount>/devices/system/cpu/present`, which is not there to begin
    /// with. The directories that it is in go along with it if nothing else is in
    /// them.
    ///
    /// # Errors
    ///
    /// Fails if the filesystem can't be made to match, which is not expected, and
    /// changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_present_cpus(&[0, 1])?;
    /// sysfs.clear_present_cpus()?;
    /// assert!(!fs.exists(b"/sys/devices"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn clear_present_cpus(&self) -> io::Result<()> {
        self.set_cpus(None, |state| &mut state.present_cpus)
    }

    /// Insert or replace the cgroup at `<mount>/fs/cgroup/<path>`.
    ///
    /// Pass `b""` or `b"/"` for the root cgroup; a leading `/` makes no
    /// difference. Ancestors that have not been set are empty directories apart
    /// from what is below them.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255. Otherwise it fails if the filesystem can't be made
    /// to match, which is not expected. Either way it changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(
    ///     b"user.slice/app.slice",
    ///     Cgroup::new().with_memory_current(1024),
    /// )?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/user.slice/app.slice/memory.current")?
    ///     .read_to_string(&mut text)?;
    /// assert_eq!(text, "1024\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_cgroup(&self, path: impl AsRef<Path>, cgroup: Cgroup) -> io::Result<()> {
        let names = relative(path.as_ref())?;
        self.replace_cgroup(&mut guard(&self.inner), &names, Some(cgroup))?;
        Ok(())
    }

    /// Mutate the cgroup at `<mount>/fs/cgroup/<path>` in place, returning
    /// `true` if one existed, which does not include ancestors that have not been
    /// set.
    ///
    /// The handle is locked while `f` runs, so using it or a clone of it in there
    /// is a deadlock. The filesystem can be used, and has the cgroup as it was.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255. Otherwise it fails if the filesystem can't be made
    /// to match, which is not expected. Either way it changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_current(100))?;
    /// assert!(sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_current(200); })?);
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.current")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "200\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn edit_cgroup(
        &self,
        path: impl AsRef<Path>,
        f: impl FnOnce(&mut Cgroup),
    ) -> io::Result<bool> {
        let names = relative(path.as_ref())?;
        let mut state = guard(&self.inner);

        let Some(cgroup) = state.cgroups.get(&names) else {
            return Ok(false);
        };

        let mut cgroup = Cgroup::clone(cgroup);
        f(&mut cgroup);
        self.replace_cgroup(&mut state, &names, Some(cgroup))
    }

    /// Remove the cgroup at `<mount>/fs/cgroup/<path>`, returning `true` if one
    /// existed, which does not include ancestors that have not been set. Those
    /// below it stay, and so does its directory if there are any.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255. Otherwise it fails if the filesystem can't be made
    /// to match, which is not expected. Either way it changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new())?;
    /// sysfs.remove_cgroup(b"app.slice")?;
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_cgroup(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        let names = relative(path.as_ref())?;
        self.replace_cgroup(&mut guard(&self.inner), &names, None)
    }

    /// Have there be a raw file or not, and give whether there was one.
    fn replace_raw(&self, path: &Path, data: Option<Arc<Vec<u8>>>) -> io::Result<bool> {
        let path = raw_path(path)?;
        let mut state = guard(&self.inner);
        let mount = self.mount.as_ref();
        let had = update(mount, &mut *state, &path, &[], data, |state, data| {
            swap(&mut state.raw, &path, data)
        })?;

        Ok(had.is_some())
    }

    /// Set raw bytes for an arbitrary mount-relative file path (creating
    /// intermediate directories automatically).
    ///
    /// This replaces a structured entry at the same path, see
    /// [precedence](crate::unix::ProcFs#precedence).
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` is empty, has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255. Otherwise it fails if the filesystem can't be made
    /// to match, which is not expected. Either way it changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_raw(b"kernel/mm/transparent_hugepage/enabled", b"[madvise]\n".to_vec())?;
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/kernel/mm/transparent_hugepage/enabled")?
    ///     .read_to_string(&mut text)?;
    /// assert_eq!(text, "[madvise]\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_raw(&self, path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> io::Result<()> {
        self.replace_raw(path.as_ref(), Some(Arc::new(data.into())))?;
        Ok(())
    }

    /// Remove a raw file previously added with [`Self::set_raw`], which brings back
    /// a structured entry that it replaced.
    ///
    /// Returns `true` if there was one at that path.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::InvalidInput`] if `path` is empty, has a `.` or `..`
    /// component, contains a NUL byte, or is longer than 4095 bytes or has a
    /// component longer than 255. Otherwise it fails if the filesystem can't be made
    /// to match, which is not expected. Either way it changes nothing then.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_raw(b"class/net/lo/mtu", b"65536\n".to_vec())?;
    /// sysfs.remove_raw(b"class/net/lo/mtu")?;
    /// assert!(!fs.exists(b"/sys/class/net/lo/mtu"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_raw(&self, path: impl AsRef<Path>) -> io::Result<bool> {
        self.replace_raw(path.as_ref(), None)
    }
}

impl SysState {
    /// The directory `devices`, which only has the lists of CPUs in it.
    fn devices(&self) -> Option<Entry> {
        let files = [
            (&b"online"[..], &self.online_cpus),
            (&b"possible"[..], &self.possible_cpus),
            (&b"present"[..], &self.present_cpus),
        ];

        let files = files.into_iter().filter_map(|(name, cpus)| {
            let cpus = cpus.clone()?;
            let write = move || format!("{}\n", format_cpu_list(&cpus)).into_bytes();
            Some((Name::from(name), Entry::file(write)))
        });

        let files = files.collect::<BTreeMap<_, _>>();

        if files.is_empty() {
            return None;
        }

        Some(directory(b"system", directory(b"cpu", Entry::Dir(files))))
    }

    /// What is at `path` from where the cgroups are.
    fn cgroup(&self, path: &[Name]) -> Option<Entry> {
        let mut entries = None;

        for (path, cgroup) in below(&self.cgroups, path) {
            add_cgroup(entries.get_or_insert_default(), path, cgroup);
        }

        if let Some(entries) = entries {
            return Some(Entry::Dir(entries));
        }

        let (name, cgroup) = path.split_last()?;
        self.cgroups.get(cgroup)?.file(name)
    }
}

impl Tree for SysState {
    fn raw(&self) -> &Raw {
        &self.raw
    }

    fn structured(&self, path: &[Name]) -> Option<Entry> {
        let (first, rest) = path.split_first()?;

        match (&**first, rest) {
            (b"devices", rest) => self.devices()?.inside(rest),
            (b"fs", []) => Some(directory(b"cgroup", self.cgroup(&[])?)),
            (b"fs", [name, rest @ ..]) if **name == *b"cgroup" => self.cgroup(rest),
            _ => None,
        }
    }

    fn structured_dir(&self, path: &[Name]) -> Option<bool> {
        // Without making everything that is in it.
        let cgroup = match path {
            [fs] if **fs == *b"fs" => Some(&[][..]),
            [fs, name, rest @ ..] if **fs == *b"fs" && **name == *b"cgroup" => Some(rest),
            _ => None,
        };

        if cgroup.is_some_and(|path| below(&self.cgroups, path).next().is_some()) {
            return Some(true);
        }

        let entry = self.structured(path)?;
        Some(matches!(entry, Entry::Dir(..)))
    }
}

/// A directory that only has `entry` in it.
fn directory(name: &[u8], entry: Entry) -> Entry {
    Entry::Dir(BTreeMap::from([(Name::from(name), entry)]))
}

/// Add the directory of a cgroup at `path`, which goes before a file of the
/// cgroup that it is in with the same name.
fn add_cgroup(mut entries: &mut BTreeMap<Name, Entry>, path: &[Name], cgroup: &Arc<Cgroup>) {
    for name in path {
        let entry = entries.entry(name.clone()).or_insert_with(Entry::empty);

        if !matches!(entry, Entry::Dir(..)) {
            *entry = Entry::empty();
        }

        let Entry::Dir(inside) = entry else {
            return;
        };

        entries = inside;
    }

    entries.extend(cgroup.files());
}
