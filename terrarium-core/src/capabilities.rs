//! Capabilities, which let a program do some of what only root can.
//!
//! They belong to the file of a program, and only root can give them to one.
//! Writing to the file takes them away, and so does replacing it.

use alloc::borrow::Cow;
use alloc::format;
use alloc::vec::Vec;
use std::string::String;

use core::error::Error;
use core::fmt;

/// The name of every capability, by its number.
pub(crate) const ALL: &[&str] = &[
    "cap_chown",
    "cap_dac_override",
    "cap_dac_read_search",
    "cap_fowner",
    "cap_fsetid",
    "cap_kill",
    "cap_setgid",
    "cap_setuid",
    "cap_setpcap",
    "cap_linux_immutable",
    "cap_net_bind_service",
    "cap_net_broadcast",
    "cap_net_admin",
    "cap_net_raw",
    "cap_ipc_lock",
    "cap_ipc_owner",
    "cap_sys_module",
    "cap_sys_rawio",
    "cap_sys_chroot",
    "cap_sys_ptrace",
    "cap_sys_pacct",
    "cap_sys_admin",
    "cap_sys_boot",
    "cap_sys_nice",
    "cap_sys_resource",
    "cap_sys_time",
    "cap_sys_tty_config",
    "cap_mknod",
    "cap_lease",
    "cap_audit_write",
    "cap_audit_control",
    "cap_setfcap",
    "cap_mac_override",
    "cap_mac_admin",
    "cap_syslog",
    "cap_wake_alarm",
    "cap_block_suspend",
    "cap_audit_read",
    "cap_perfmon",
    "cap_bpf",
    "cap_checkpoint_restore",
];

/// A set of Linux process capabilities.
///
/// # Examples
///
/// ```
/// use terrarium_core::Capabilities;
///
/// let capabilities = Capabilities::parse(["net_raw", "sys_admin"])?;
/// assert!(capabilities.has(Capabilities::named("cap_net_raw").unwrap()));
/// assert_eq!(
///     capabilities.argument(),
///     "cap_net_raw,cap_sys_admin",
/// );
/// # Ok::<(), terrarium_core::ParseCapabilitiesError>(())
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Capabilities {
    pub(crate) bits: u64,
}

impl Capabilities {
    /// An empty capability set.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// assert!(Capabilities::NONE.is_empty());
    /// ```
    pub const NONE: Self = Self { bits: 0 };

    /// The capability with a name, with or without `cap_` first, or with a
    /// number below 64, which is how one without a name here is written.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// assert!(Capabilities::named("CAP_NET_RAW").is_some());
    /// assert_eq!(Capabilities::named("13"), Capabilities::named("net_raw"));
    /// assert!(Capabilities::named("not_a_capability").is_none());
    /// ```
    #[must_use]
    pub fn named(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        let short = text.strip_prefix("cap_").unwrap_or(&text);

        let number = match short.parse::<u32>() {
            Ok(number) if short.bytes().all(|byte| byte.is_ascii_digit()) => number,
            _ => {
                let number = ALL
                    .iter()
                    .position(|name| name.strip_prefix("cap_") == Some(short))?;
                u32::try_from(number).ok()?
            }
        };

        Some(Self {
            bits: 1_u64.checked_shl(number)?,
        })
    }

    /// Parse the names of any number of them, which has to be at least one.
    /// Each is read like [`Self::named`] does.
    ///
    /// # Errors
    ///
    /// If one of them is not the name of a capability, or if there are none.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// let capabilities = Capabilities::parse(["net_raw", "cap_sys_admin"])?;
    /// assert_eq!(capabilities.names().count(), 2);
    /// # Ok::<(), terrarium_core::ParseCapabilitiesError>(())
    /// ```
    pub fn parse<'a>(
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, ParseCapabilitiesError> {
        let mut out = Self::NONE;

        for name in names {
            let found = Self::named(name).ok_or_else(|| ParseCapabilitiesError {
                unknown: Some(name.into()),
            })?;

            out = out.union(found);
        }

        if out.is_empty() {
            return Err(ParseCapabilitiesError { unknown: None });
        }

        Ok(out)
    }

    /// Those that a program has once it is started, going by what is stored
    /// along with its file. That is the `vfs_cap_data` of the kernel.
    ///
    /// Empty or unsupported data produces [`Capabilities::NONE`].
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// assert_eq!(Capabilities::from_file(&[]), Capabilities::NONE);
    /// ```
    pub fn from_file(data: &[u8]) -> Self {
        /// Whether a program starts out with using them, rather than having to
        /// ask for it.
        const EFFECTIVE: u32 = 1;

        let (words, _) = data.as_chunks();
        let mut words = words.iter().copied().map(u32::from_le_bytes);

        let Some(header) = words.next() else {
            return Self::NONE;
        };

        // The others are either from before there were this many, or only for
        // what is in a container.
        if header >> 24 != 2 || header & EFFECTIVE == 0 {
            return Self::NONE;
        }

        // What it can inherit comes after each half of what it is given.
        let low = words.next().unwrap_or_default();
        let high = words.nth(1).unwrap_or_default();
        Self {
            bits: u64::from(high) << 32 | u64::from(low),
        }
    }

    /// Whether this set contains no capabilities.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// assert!(Capabilities::NONE.is_empty());
    /// assert!(!Capabilities::named("net_raw").unwrap().is_empty());
    /// ```
    #[must_use]
    pub fn is_empty(self) -> bool {
        self == Self::NONE
    }

    /// Those that are in either of them.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// let raw = Capabilities::named("net_raw").unwrap();
    /// let admin = Capabilities::named("net_admin").unwrap();
    /// assert_eq!(raw.union(admin).names().count(), 2);
    /// ```
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            bits: self.bits | other.bits,
        }
    }

    /// Whether everything in `other` is in here.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// let all = Capabilities::parse(["net_raw", "net_admin"]).unwrap();
    /// let raw = Capabilities::named("net_raw").unwrap();
    /// assert!(all.has(raw));
    /// assert!(!raw.has(all));
    /// ```
    #[must_use]
    pub fn has(self, other: Self) -> bool {
        self.union(other) == self
    }

    /// The number of each of them.
    fn numbers(self) -> impl Iterator<Item = u32> {
        (0..u64::BITS).filter(move |number| self.bits >> number & 1 == 1)
    }

    /// How each of them is written, which is its number if it has no name here.
    fn written(self) -> impl Iterator<Item = Cow<'static, str>> {
        self.numbers().map(|number| match name(number) {
            Some(name) => Cow::Borrowed(name),
            None => Cow::Owned(format!("{number}")),
        })
    }

    /// Iterate over the canonical names in this set. One that was added to
    /// Linux after this was written has none, and is left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// let capabilities = Capabilities::parse(["net_raw", "net_admin"]).unwrap();
    /// assert_eq!(
    ///     capabilities.names().collect::<Vec<_>>(),
    ///     ["cap_net_admin", "cap_net_raw"],
    /// );
    /// ```
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        self.numbers().filter_map(name)
    }

    /// The names the way that they are written in commands. One without a name
    /// here is written as its number.
    ///
    /// # Examples
    ///
    /// ```
    /// use terrarium_core::Capabilities;
    ///
    /// let capabilities = Capabilities::parse(["net_raw", "net_admin"]).unwrap();
    /// assert_eq!(capabilities.argument(), "cap_net_admin,cap_net_raw");
    /// ```
    #[must_use]
    pub fn argument(self) -> String {
        self.written().collect::<Vec<_>>().join(",")
    }
}

impl fmt::Display for Capabilities {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        f.write_str(&self.written().collect::<Vec<_>>().join(", "))
    }
}

/// The name of a capability by its number, if it has one here.
fn name(number: u32) -> Option<&'static str> {
    ALL.get(usize::try_from(number).ok()?).copied()
}

/// What is wrong with the names given to [`Capabilities::parse`].
///
/// # Examples
///
/// ```
/// use terrarium_core::Capabilities;
///
/// let error = Capabilities::parse(["net_raw", "fly"]).unwrap_err();
/// assert_eq!(
///     error.to_string(),
///     "\"fly\" is not a capability, see `man capabilities` for what there is",
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseCapabilitiesError {
    /// What is not the name of one, unless there were no names at all.
    unknown: Option<String>,
}

impl fmt::Display for ParseCapabilitiesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.unknown {
            Some(name) => write!(
                f,
                "{name:?} is not a capability, see `man capabilities` for what there is"
            ),
            None => f.write_str("expected the name of a capability"),
        }
    }
}

impl Error for ParseCapabilitiesError {}
