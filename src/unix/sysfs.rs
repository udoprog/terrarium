//! Structured virtual sysfs mount for [`unix::Memory`](crate::unix::Memory).
//!
//! Mounted at a configurable directory with
//! [`unix::Memory::add_sysfs`](crate::unix::Memory::add_sysfs) on every
//! platform (or [`Memory::add_sysfs`](crate::Memory::add_sysfs) on Unix). CPU
//! topology attributes and cgroup v2 hierarchy files are synthesized
//! dynamically on read from the structured state held by [`SysFs`].

use core::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Kind;
use crate::shared::guard;
use crate::unix::Path;
use crate::unix::memory::mount::{Name, Raw, Tree, VirtualEntry, format_cpu_list, split_relative};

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
/// It is read-only, and its [files], [precedence], [times] and [staging] work
/// like those of a [`ProcFs`].
///
/// [`ProcFs`]: crate::unix::ProcFs
/// [files]: crate::unix::ProcFs#files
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
/// sysfs.set_online_cpus(Some(&[0, 1, 2, 3]));
/// sysfs.set_cgroup(
///     b"user.slice/app.slice",
///     Cgroup::new()
///         .with_memory_current(4096)
///         .with_memory_max(MemoryLimit::MAX),
/// );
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
/// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_max(MemoryLimit::bytes(4096)));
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
/// );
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new()));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_anonymous(512)));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_file(1024)));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_stat(MemoryStat::new().with_shared(256)));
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
    /// );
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
/// );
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_low(3)));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_high(4)));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_max(9)));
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_memory_events(MemoryEvents::new().with_oom(2)));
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
    /// );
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
    /// );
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
/// );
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
    /// sysfs.set_cgroup(b"empty.slice", Cgroup::new());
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
    /// sysfs.set_cgroup(b"", Cgroup::new().with_controllers(["cpu", "memory", "pids"]));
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
        self.set_controllers(Some(controllers));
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
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_processes(&[100, 101]));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/cgroup.procs")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "100\n101\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_processes(mut self, procs: &[u32]) -> Self {
        self.set_processes(Some(procs));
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
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_current(4096));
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
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_max(MemoryLimit::MAX));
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
    /// );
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
    /// );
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
    /// );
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

    /// Set or clear `cgroup.controllers` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"", Cgroup::new());
    /// sysfs.edit_cgroup(b"", |cg| { cg.set_controllers(Some(["memory"])); });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/cgroup.controllers")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "memory\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_controllers<I, S>(&mut self, controllers: Option<I>) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.controllers = controllers.map(|items| items.into_iter().map(Into::into).collect());
        self
    }

    /// Set or clear `cgroup.procs` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_processes(Some(&[42])); });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/cgroup.procs")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "42\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_processes(&mut self, procs: Option<&[u32]>) -> &mut Self {
        self.procs = procs.map(<[u32]>::to_vec);
        self
    }

    /// Set or clear `memory.current` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_current(Some(2048)); });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.current")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "2048\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_current(&mut self, bytes: Option<u64>) -> &mut Self {
        self.memory_current = bytes;
        self
    }

    /// Set or clear `memory.max` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryLimit};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_max(Some(MemoryLimit::MAX)); });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.max")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "max\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_max(&mut self, limit: Option<MemoryLimit>) -> &mut Self {
        self.memory_max = limit;
        self
    }

    /// Set or clear `memory.stat` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryStat};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_stat(Some(MemoryStat::new().with_shared(64)));
    /// });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.stat")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "shmem 64\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_stat(&mut self, stat: Option<MemoryStat>) -> &mut Self {
        self.memory_stat = stat;
        self
    }

    /// Set or clear `memory.events` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_events(Some(MemoryEvents::new().with_oom_kill(3)));
    /// });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events")?.read_to_string(&mut text)?;
    /// assert!(text.contains("oom_kill 3\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_events(&mut self, events: Option<MemoryEvents>) -> &mut Self {
        self.memory_events = events;
        self
    }

    /// Set or clear `memory.events.local` in place.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup, MemoryEvents};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.edit_cgroup(b"app.slice", |cg| {
    ///     cg.set_memory_events_local(Some(MemoryEvents::new().with_oom(1)));
    /// });
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.events.local")?
    ///     .read_to_string(&mut text)?;
    /// assert!(text.contains("oom 1\n"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_memory_events_local(&mut self, events: Option<MemoryEvents>) -> &mut Self {
        self.memory_events_local = events;
        self
    }

    fn has_file(&self, name: &[u8]) -> bool {
        match name {
            b"cgroup.controllers" => self.controllers.is_some(),
            b"cgroup.procs" => self.procs.is_some(),
            b"memory.current" => self.memory_current.is_some(),
            b"memory.max" => self.memory_max.is_some(),
            b"memory.stat" => self.memory_stat.is_some(),
            b"memory.events" => self.memory_events.is_some(),
            b"memory.events.local" => self.memory_events_local.is_some(),
            _ => false,
        }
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

    fn insert_files(&self, entries: &mut BTreeMap<Name, Kind>) {
        let files = [
            (self.controllers.is_some(), &b"cgroup.controllers"[..]),
            (self.procs.is_some(), &b"cgroup.procs"[..]),
            (self.memory_current.is_some(), &b"memory.current"[..]),
            (self.memory_max.is_some(), &b"memory.max"[..]),
            (self.memory_stat.is_some(), &b"memory.stat"[..]),
            (self.memory_events.is_some(), &b"memory.events"[..]),
            (
                self.memory_events_local.is_some(),
                &b"memory.events.local"[..],
            ),
        ];

        for (present, name) in files {
            if present {
                entries.insert(Name::from(name), Kind::File);
            }
        }
    }
}

#[derive(Debug, Default)]
struct SysState {
    online_cpus: Option<Vec<usize>>,
    possible_cpus: Option<Vec<usize>>,
    present_cpus: Option<Vec<usize>>,
    cgroups: BTreeMap<Vec<Name>, Cgroup>,
    raw: Raw,
}

impl SysFs {
    /// Construct an empty, unmounted `SysFs` handle.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Set or remove `<mount>/devices/system/cpu/online`, given in any order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_online_cpus(Some(&[0, 1, 2, 3]));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/online")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0-3\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_online_cpus(&self, cpus: Option<&[usize]>) {
        let mut state = guard(&self.inner);
        state.online_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Set or remove `<mount>/devices/system/cpu/possible`, given in any order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_possible_cpus(Some(&[0, 2, 3, 5]));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/possible")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0,2-3,5\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_possible_cpus(&self, cpus: Option<&[usize]>) {
        let mut state = guard(&self.inner);
        state.possible_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Set or remove `<mount>/devices/system/cpu/present`, given in any order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_present_cpus(Some(&[0, 1]));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/devices/system/cpu/present")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "0-1\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_present_cpus(&self, cpus: Option<&[usize]>) {
        let mut state = guard(&self.inner);
        state.present_cpus = cpus.map(<[usize]>::to_vec);
    }

    /// Insert or replace the cgroup at `<mount>/fs/cgroup/<path>`.
    ///
    /// Pass `b""` or `b"/"` for the root cgroup; a leading `/` makes no
    /// difference. Ancestors that have not been set are empty directories apart
    /// from what is below them. Returns `false` and does nothing if `path` has a
    /// `.` or `..` component or contains a NUL byte.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// assert!(sysfs.set_cgroup(
    ///     b"user.slice/app.slice",
    ///     Cgroup::new().with_memory_current(1024),
    /// ));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/user.slice/app.slice/memory.current")?
    ///     .read_to_string(&mut text)?;
    /// assert_eq!(text, "1024\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_cgroup(&self, path: impl AsRef<Path>, cgroup: Cgroup) -> bool {
        let Some(components) = split_relative(path.as_ref()) else {
            return false;
        };

        let mut state = guard(&self.inner);
        state.cgroups.insert(components, cgroup);
        true
    }

    /// Mutate the cgroup at `<mount>/fs/cgroup/<path>` in place, returning
    /// `true` if one existed, which does not include ancestors that have not been
    /// set.
    ///
    /// The mount is locked while `f` runs, so using it in there, through a handle
    /// or the filesystem, is a deadlock.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new().with_memory_current(100));
    /// assert!(sysfs.edit_cgroup(b"app.slice", |cg| { cg.set_memory_current(Some(200)); }));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/fs/cgroup/app.slice/memory.current")?.read_to_string(&mut text)?;
    /// assert_eq!(text, "200\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn edit_cgroup(&self, path: impl AsRef<Path>, f: impl FnOnce(&mut Cgroup)) -> bool {
        let Some(components) = split_relative(path.as_ref()) else {
            return false;
        };

        let mut state = guard(&self.inner);

        match state.cgroups.get_mut(&components) {
            Some(cgroup) => {
                f(cgroup);
                true
            }
            None => false,
        }
    }

    /// Remove the cgroup at `<mount>/fs/cgroup/<path>`. Those below it stay, and
    /// so does its directory if there are any.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix::{self, Cgroup};
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_cgroup(b"app.slice", Cgroup::new());
    /// sysfs.remove_cgroup(b"app.slice");
    /// assert!(!fs.exists(b"/sys/fs/cgroup/app.slice"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_cgroup(&self, path: impl AsRef<Path>) {
        if let Some(components) = split_relative(path.as_ref()) {
            guard(&self.inner).cgroups.remove(&components);
        }
    }

    /// Set raw bytes for an arbitrary mount-relative file path (creating
    /// intermediate directories automatically).
    ///
    /// This replaces a structured entry at the same path, see
    /// [precedence](crate::unix::ProcFs#precedence). Returns `false` and does
    /// nothing if `path` is empty, has a `.` or `..` component, or contains a NUL
    /// byte.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Read;
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// assert!(sysfs.set_raw(b"kernel/mm/transparent_hugepage/enabled", b"[madvise]\n".to_vec()));
    ///
    /// let mut text = String::new();
    /// fs.open(b"/sys/kernel/mm/transparent_hugepage/enabled")?
    ///     .read_to_string(&mut text)?;
    /// assert_eq!(text, "[madvise]\n");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn set_raw(&self, path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> bool {
        let Some(components) = split_relative(path.as_ref()).filter(|parts| !parts.is_empty())
        else {
            return false;
        };

        let mut state = guard(&self.inner);
        state.raw.insert(components, Arc::new(data.into()));
        true
    }

    /// Remove a raw file previously added with [`Self::set_raw`], which brings back
    /// a structured entry that it replaced.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium::unix;
    ///
    /// let fs = unix::Memory::new();
    /// let sysfs = fs.add_sysfs(b"/sys")?;
    /// sysfs.set_raw(b"class/net/lo/mtu", b"65536\n".to_vec());
    /// sysfs.remove_raw(b"class/net/lo/mtu");
    /// assert!(!fs.exists(b"/sys/class/net/lo/mtu"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn remove_raw(&self, path: impl AsRef<Path>) {
        if let Some(components) = split_relative(path.as_ref()).filter(|parts| !parts.is_empty()) {
            guard(&self.inner).raw.remove(&components);
        }
    }

    pub(crate) fn with_tree<T>(&self, f: impl FnOnce(&dyn Tree) -> T) -> T {
        f(&*guard(&self.inner))
    }
}

impl SysState {
    fn has_cpu(&self) -> bool {
        self.online_cpus.is_some() || self.possible_cpus.is_some() || self.present_cpus.is_some()
    }

    fn has_cgroup_dir(&self, rel: &[Name]) -> bool {
        if self.cgroups.contains_key(rel) {
            return true;
        }

        self.cgroups
            .keys()
            .any(|key| key.len() > rel.len() && key.get(..rel.len()) == Some(rel))
    }
}

impl Tree for SysState {
    fn raw(&self) -> &Raw {
        &self.raw
    }

    fn lookup_structured(&self, components: &[Name]) -> Option<VirtualEntry> {
        match components {
            [] => Some(VirtualEntry::Dir),
            [a] if &**a == b"devices" => self.has_cpu().then_some(VirtualEntry::Dir),
            [a, b] if &**a == b"devices" && &**b == b"system" => {
                self.has_cpu().then_some(VirtualEntry::Dir)
            }
            [a, b, c] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                self.has_cpu().then_some(VirtualEntry::Dir)
            }
            [a, b, c, d] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                let present = match &**d {
                    b"online" => self.online_cpus.is_some(),
                    b"possible" => self.possible_cpus.is_some(),
                    b"present" => self.present_cpus.is_some(),
                    _ => false,
                };
                present.then_some(VirtualEntry::File)
            }
            [a] if &**a == b"fs" => (!self.cgroups.is_empty()).then_some(VirtualEntry::Dir),
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                if self.cgroups.is_empty() {
                    return None;
                }

                if self.has_cgroup_dir(rest) {
                    return Some(VirtualEntry::Dir);
                }

                let (file_name, parent) = rest.split_last()?;
                let cgroup = self.cgroups.get(parent)?;
                cgroup.has_file(file_name).then_some(VirtualEntry::File)
            }
            _ => None,
        }
    }

    fn read_structured(&self, components: &[Name]) -> Option<Vec<u8>> {
        match components {
            [a, b, c, d] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                let cpus = match &**d {
                    b"online" => self.online_cpus.as_deref()?,
                    b"possible" => self.possible_cpus.as_deref()?,
                    b"present" => self.present_cpus.as_deref()?,
                    _ => return None,
                };
                Some(format!("{}\n", format_cpu_list(cpus)).into_bytes())
            }
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                let (file_name, parent) = rest.split_last()?;
                self.cgroups.get(parent)?.read_file(file_name)
            }
            _ => None,
        }
    }

    fn structured_children(&self, dir: &[Name], entries: &mut BTreeMap<Name, Kind>) {
        match dir {
            [] => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"devices"[..]), Kind::Dir);
                }

                if !self.cgroups.is_empty() {
                    entries.insert(Name::from(&b"fs"[..]), Kind::Dir);
                }
            }
            [a] if &**a == b"devices" => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"system"[..]), Kind::Dir);
                }
            }
            [a, b] if &**a == b"devices" && &**b == b"system" => {
                if self.has_cpu() {
                    entries.insert(Name::from(&b"cpu"[..]), Kind::Dir);
                }
            }
            [a, b, c] if &**a == b"devices" && &**b == b"system" && &**c == b"cpu" => {
                if self.online_cpus.is_some() {
                    entries.insert(Name::from(&b"online"[..]), Kind::File);
                }

                if self.possible_cpus.is_some() {
                    entries.insert(Name::from(&b"possible"[..]), Kind::File);
                }

                if self.present_cpus.is_some() {
                    entries.insert(Name::from(&b"present"[..]), Kind::File);
                }
            }
            [a] if &**a == b"fs" => {
                if !self.cgroups.is_empty() {
                    entries.insert(Name::from(&b"cgroup"[..]), Kind::Dir);
                }
            }
            [a, b, rest @ ..] if &**a == b"fs" && &**b == b"cgroup" => {
                if let Some(cgroup) = self.cgroups.get(rest) {
                    cgroup.insert_files(entries);
                }

                let depth = rest.len();

                for key in self.cgroups.keys() {
                    if key.len() > depth
                        && key.get(..depth) == Some(rest)
                        && let Some(child) = key.get(depth)
                    {
                        entries.insert(child.clone(), Kind::Dir);
                    }
                }
            }
            _ => {}
        }
    }
}
