//! The filesystem the Unix shell starts with: a small Linux system with a
//! home directory to play in.

use std::io;

use terrarium::unix;

pub(crate) const HOME: &[u8] = b"/home/guest";

const WELCOME: &str = "\
Welcome to terrarium's Unix shell!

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
terrarium = \"0.6\"
";

const MAIN_RS: &str = "\
use std::path::Path;

use terrarium::{Filesystem, MemoryFs};

fn main() -> std::io::Result<()> {
    let fs = MemoryFs::new();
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
VERSION_ID=\"0.6\"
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

/// Build the base.
pub(crate) fn build() -> io::Result<unix::Memory> {
    let fs = unix::Memory::new();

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
        fs.set_mode(path, mode)?;
    }

    fs.set_capabilities(b"/usr/bin/ping", &["net_raw"])?;
    fs.symlink(b"usr/bin", b"/bin")?;
    fs.symlink(b"project/README.md", b"/home/guest/project.md")?;
    fs.set_current_dir(HOME)?;
    Ok(fs)
}
