//! The filesystems the Unix shells start with: a small Linux system and a
//! small macOS one, each with a home directory to play in.

use std::io;

use terrarium::{Capabilities, Clock, unix};

use super::System;

const WELCOME: &str = "\
Welcome to terrarium's Linux shell!

Everything here lives in memory, and nothing you do is written to it
directly: it is staged on top, and the panel beside the terminal shows
what applying it would do.

Things to try:

  ls -la                      what is here, hidden files too
  tree project                the project, as a tree
  echo 'hello' > hello.txt    make a file
  mv notes.txt project/       move something
  chmod +x project/run.sh     make a script executable
  ln -s project/README.md r   link to something
  rm -r /var/log              remove a directory and all in it
  status                      what is staged, one line per path
  diff                        what is staged, as a diff
  apply                       make what is staged the new base
  reset                       throw away what is staged
  help                        every command there is
";

const NOTES: &str = "\
- water the plants
- read about overlay filesystems
- try `stat /usr/bin/ping` to see its capabilities
";

const BASHRC: &str = "\
# ~/.bashrc
export EDITOR=vi
alias ll='ls -l'
";

const PROFILE: &str = "\
# ~/.profile
if [ -f ~/.bashrc ]; then
    . ~/.bashrc
fi
";

const CARGO_TOML: &str = "\
[package]
name = \"garden\"
version = \"0.1.0\"
edition = \"2024\"

[dependencies]
terrarium = \"0.9\"
";

const MAIN_RS: &str = "\
use std::path::Path;

use terrarium::Memory;

fn main() -> std::io::Result<()> {
    let fs = Memory::new();
    fs.create_dir_all(Path::new(\"/garden/beds\"))?;
    fs.put(\"/garden/beds/tomatoes\", b\"six plants\")?;
    println!(\"{}\", fs.metadata(Path::new(\"/garden/beds/tomatoes\"))?.len());
    Ok(())
}
";

const PROJECT_README: &str = "\
# garden

Keeps track of what grows where, in a filesystem of its own.
";

const RUN_SH: &str = "\
#!/bin/sh
cargo run --release
";

const OS_RELEASE: &str = "\
NAME=\"Terrarium Linux\"
ID=terrarium
PRETTY_NAME=\"Terrarium Linux (in memory)\"
VERSION_ID=\"0.9\"
HOME_URL=\"https://udoprog.github.io/terrarium/\"
";

const PASSWD: &str = "\
root:x:0:0:root:/root:/bin/bash
guest:x:1000:1000:Guest:/home/guest:/bin/bash
";

const SYSLOG: &str = "\
Jan  1 00:00:01 terrarium kernel: Booting from memory
Jan  1 00:00:02 terrarium kernel: Mounted overlay on /
Jan  1 00:00:03 terrarium systemd[1]: Reached target Multi-User System
";

const AUTH_LOG: &str = "\
Jan  1 00:00:04 terrarium login[42]: session opened for user guest
";

/// Something that looks like the start of a program, which is not text.
const PROGRAM: &[u8] = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0";

/// Build the base of `system`, which goes by `clock`.
pub(crate) fn build(system: System, clock: &Clock) -> io::Result<unix::Memory> {
    match system {
        System::Linux => linux(clock),
        System::Macos => macos(clock),
    }
}

fn linux(clock: &Clock) -> io::Result<unix::Memory> {
    let fs = unix::Memory::new();
    fs.set_clock(clock.clone());

    let files: &[(&[u8], &[u8])] = &[
        (b"/etc/hostname", b"terrarium\n"),
        (b"/etc/os-release", OS_RELEASE.as_bytes()),
        (b"/etc/passwd", PASSWD.as_bytes()),
        (b"/home/guest/README", WELCOME.as_bytes()),
        (b"/home/guest/notes.txt", NOTES.as_bytes()),
        (b"/home/guest/.bashrc", BASHRC.as_bytes()),
        (b"/home/guest/.profile", PROFILE.as_bytes()),
        (b"/home/guest/project/Cargo.toml", CARGO_TOML.as_bytes()),
        (b"/home/guest/project/README.md", PROJECT_README.as_bytes()),
        (b"/home/guest/project/run.sh", RUN_SH.as_bytes()),
        (b"/home/guest/project/src/main.rs", MAIN_RS.as_bytes()),
        (b"/usr/bin/ls", PROGRAM),
        (b"/usr/bin/cat", PROGRAM),
        (b"/usr/bin/ping", PROGRAM),
        (b"/usr/bin/sudo", PROGRAM),
        (b"/var/log/syslog.log", SYSLOG.as_bytes()),
        (b"/var/log/auth.log", AUTH_LOG.as_bytes()),
    ];

    for (path, data) in files {
        fs.put(path, data)?;
    }

    fs.create_dir_all(b"/tmp")?;
    fs.create_dir_all(b"/root")?;
    fs.create_dir_all(b"/home/guest/.config")?;

    for (path, mode) in [
        (&b"/tmp"[..], 0o1777),
        (b"/root", 0o700),
        (b"/usr/bin/ls", 0o755),
        (b"/usr/bin/cat", 0o755),
        (b"/usr/bin/ping", 0o755),
        (b"/usr/bin/sudo", 0o4755),
        (b"/var/log/auth.log", 0o640),
    ] {
        fs.set_permissions(path, unix::Permissions::from_mode(mode))?;
    }

    let raw = Capabilities::parse(["net_raw"]).map_err(io::Error::other)?;
    fs.set_capabilities(b"/usr/bin/ping", raw)?;
    fs.symlink(b"usr/bin", b"/bin")?;
    fs.symlink(b"project/README.md", b"/home/guest/project.md")?;
    fs.set_current_dir(System::Linux.home())?;
    Ok(fs)
}

const MACOS_WELCOME: &str = "\
Welcome to terrarium's macOS shell!

Everything here lives in memory, and nothing you do is written to it
directly: it is staged on top, and the panel beside the terminal shows
what applying it would do. Like on APFS, names are the same whatever
their case.

Things to try:

  ls -la                      what is here, hidden files too
  echo hi > Notes.txt         write to notes.txt, which is there
  cat NOTES.TXT               any case will do
  mv notes.txt Notes.txt      rename, changing only the case
  touch straße; ls STRASSE    ß and SS are the same name too
  ls -l /                     /etc, /tmp and /var lead into /private
  status                      what is staged, one line per path
  diff                        what is staged, as a diff
  apply                       make what is staged the new base
  reset                       throw away what is staged
  help                        every command there is
";

const MACOS_NOTES: &str = "\
- water the plants
- read about overlay filesystems
- try `cat ~/NOTES.TXT`, which is this file
";

const ZSHRC: &str = "\
# ~/.zshrc
export EDITOR=vi
alias ll='ls -l'
";

const SYSTEM_VERSION: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<plist version=\"1.0\">
<dict>
	<key>ProductName</key>
	<string>macOS</string>
	<key>ProductVersion</key>
	<string>15.0</string>
</dict>
</plist>
";

const INFO_PLIST: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<plist version=\"1.0\">
<dict>
	<key>CFBundleExecutable</key>
	<string>terrarium</string>
	<key>CFBundleIdentifier</key>
	<string>io.github.udoprog.terrarium</string>
</dict>
</plist>
";

const MACOS_HOSTS: &str = "\
127.0.0.1	localhost
255.255.255.255	broadcasthost
::1             localhost
";

const SYSTEM_LOG: &str = "\
Jan  1 00:00:01 terrarium kernel[0]: Booting from memory
Jan  1 00:00:02 terrarium kernel[0]: APFS volume mounted on /
Jan  1 00:00:03 terrarium loginwindow[42]: Login window started
";

/// Something that looks like the start of a program for macOS, which is not
/// text.
const MACH_O: &[u8] = b"\xcf\xfa\xed\xfe\x0c\0\0\x01\0\0\0\0\x02\0\0\0";

fn macos(clock: &Clock) -> io::Result<unix::Memory> {
    let fs = unix::Memory::new_apfs();
    fs.set_clock(clock.clone());

    let files: &[(&[u8], &[u8])] = &[
        (b"/Users/guest/README", MACOS_WELCOME.as_bytes()),
        (b"/Users/guest/notes.txt", MACOS_NOTES.as_bytes()),
        (b"/Users/guest/.zshrc", ZSHRC.as_bytes()),
        (b"/Users/guest/project/Cargo.toml", CARGO_TOML.as_bytes()),
        (b"/Users/guest/project/README.md", PROJECT_README.as_bytes()),
        (b"/Users/guest/project/run.sh", RUN_SH.as_bytes()),
        (b"/Users/guest/project/src/main.rs", MAIN_RS.as_bytes()),
        (
            b"/Applications/Terrarium.app/Contents/Info.plist",
            INFO_PLIST.as_bytes(),
        ),
        (
            b"/Applications/Terrarium.app/Contents/MacOS/terrarium",
            MACH_O,
        ),
        (
            b"/System/Library/CoreServices/SystemVersion.plist",
            SYSTEM_VERSION.as_bytes(),
        ),
        (b"/bin/ls", MACH_O),
        (b"/bin/cat", MACH_O),
        (b"/bin/zsh", MACH_O),
        (b"/usr/bin/sudo", MACH_O),
        (b"/private/etc/hosts", MACOS_HOSTS.as_bytes()),
        (b"/private/var/log/system.log", SYSTEM_LOG.as_bytes()),
    ];

    for (path, data) in files {
        fs.put(path, data)?;
    }

    for dir in [
        &b"/private/tmp"[..],
        b"/private/var/root",
        b"/Users/guest/Desktop",
        b"/Users/guest/Documents",
    ] {
        fs.create_dir_all(dir)?;
    }

    for (path, mode) in [
        (&b"/private/tmp"[..], 0o1777),
        (b"/private/var/root", 0o700),
        (
            b"/Applications/Terrarium.app/Contents/MacOS/terrarium",
            0o755,
        ),
        (b"/bin/ls", 0o755),
        (b"/bin/cat", 0o755),
        (b"/bin/zsh", 0o755),
        (b"/usr/bin/sudo", 0o4755),
    ] {
        fs.set_permissions(path, unix::Permissions::from_mode(mode))?;
    }

    for (target, link) in [
        (&b"private/etc"[..], &b"/etc"[..]),
        (b"private/tmp", b"/tmp"),
        (b"private/var", b"/var"),
    ] {
        fs.symlink(target, link)?;
    }

    fs.set_current_dir(System::Macos.home())?;
    Ok(fs)
}
