//! The filesystem the Windows shell starts with: a small Windows system on NTFS,
//! with a user profile to play in.

use std::io;

use terrarium::{Clock, windows};

pub(crate) const HOME: &str = r"C:\Users\guest";

const WELCOME: &str = r"Welcome to terrarium's Windows shell!

Everything here lives in memory, and nothing you do is written to it
directly: it is staged on top, and the panel beside the terminal shows
what applying it would do. Names are the same whatever their case.

Things to try:

  dir                              what is here
  cd documents                     any case will do
  tree /f Projects                 the project, as a tree
  echo hello > hello.txt           make a file
  move Documents\Budget.csv .      move something
  ren readme.txt ReadMe.txt        rename, changing only the case
  mklink /d garden Projects\garden link to a directory
  rd /s Projects                   remove a directory and all in it
  status                           what is staged, one line per path
  diff                             what is staged, as a diff
  apply                            make what is staged the new base
  reset                            throw away what is staged
  help                             every command there is
";

const NOTES: &str = "\
- water the plants
- read about overlay filesystems
- try `dir \"C:\\Documents and Settings\"`, which leads elsewhere
";

const BUDGET: &str = "\
item,amount
seeds,12
soil,30
pots,18
";

const TODO: &str = "\
Repot the fern.
Label the seedlings.
";

const CARGO_TOML: &str = "\
[package]
name = \"garden\"
version = \"0.1.0\"
edition = \"2024\"

[dependencies]
terrarium = \"0.9\"
";

const MAIN_RS: &str = r#"use std::path::Path;

use terrarium::Memory;

fn main() -> std::io::Result<()> {
    let fs = Memory::new();
    fs.create_dir_all(Path::new(r"C:\garden\beds"))?;
    fs.put(r"C:\garden\beds\tomatoes", b"six plants")?;
    println!("{}", fs.metadata(Path::new(r"C:\garden\beds\tomatoes"))?.len());
    Ok(())
}
"#;

const PROJECT_README: &str = "\
# garden

Keeps track of what grows where, in a filesystem of its own.
";

const HOSTS: &str = "\
# Copyright (c) 1993-2009 Microsoft Corp.
#
# This is a sample HOSTS file used by Microsoft TCP/IP for Windows.

127.0.0.1       localhost
::1             localhost
";

const WIN_INI: &str = "\
; for 16-bit app support
[fonts]
[extensions]
[mci extensions]
[files]
[Mail]
MAPI=1
";

const PROGRAM_README: &str = "\
Terrarium for Windows

Staged and in-memory filesystems, which behave like Windows does.
";

/// Something that looks like the start of a program, which is not text.
const PROGRAM: &[u8] = b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xff\xff\0\0";

fn w(path: &str) -> Vec<u16> {
    path.encode_utf16().collect()
}

/// Build the base, which goes by `clock`.
pub(crate) fn build(clock: &Clock) -> io::Result<windows::Memory> {
    let fs = windows::Memory::new_ntfs();
    fs.set_clock(clock.clone());

    let files: &[(&str, &[u8])] = &[
        (r"C:\Users\guest\README.txt", WELCOME.as_bytes()),
        (r"C:\Users\guest\Documents\notes.txt", NOTES.as_bytes()),
        (r"C:\Users\guest\Documents\Budget.csv", BUDGET.as_bytes()),
        (r"C:\Users\guest\Desktop\To do.txt", TODO.as_bytes()),
        (
            r"C:\Users\guest\Projects\garden\Cargo.toml",
            CARGO_TOML.as_bytes(),
        ),
        (
            r"C:\Users\guest\Projects\garden\README.md",
            PROJECT_README.as_bytes(),
        ),
        (
            r"C:\Users\guest\Projects\garden\src\main.rs",
            MAIN_RS.as_bytes(),
        ),
        (r"C:\Windows\win.ini", WIN_INI.as_bytes()),
        (r"C:\Windows\System32\cmd.exe", PROGRAM),
        (r"C:\Windows\System32\notepad.exe", PROGRAM),
        (r"C:\Windows\System32\drivers\etc\hosts", HOSTS.as_bytes()),
        (r"C:\Program Files\Terrarium\terrarium.exe", PROGRAM),
        (
            r"C:\Program Files\Terrarium\README.txt",
            PROGRAM_README.as_bytes(),
        ),
    ];

    for (path, data) in files {
        fs.put(w(path), data)?;
    }

    for dir in [
        r"C:\Users\Public\Documents",
        r"C:\Users\guest\AppData\Local\Temp",
        r"C:\ProgramData",
    ] {
        fs.create_dir_all(w(dir))?;
    }

    fs.symlink_dir(w(r"C:\Users"), w(r"C:\Documents and Settings"))?;
    fs.symlink_dir(
        w(r"..\Projects\garden"),
        w(r"C:\Users\guest\Desktop\garden"),
    )?;
    fs.set_current_dir(w(HOME))?;
    Ok(fs)
}
