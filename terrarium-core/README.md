# terrarium-core

[<img alt="github" src="https://img.shields.io/badge/github-udoprog/terrarium-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/terrarium)
[<img alt="crates.io" src="https://img.shields.io/crates/v/terrarium-core.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/terrarium-core)
[<img alt="site" src="https://img.shields.io/badge/site-terrarium--core-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/terrarium/)
[<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-terrarium--core-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/terrarium-core)
[<img alt="build status" src="https://img.shields.io/github/actions/workflow/status/udoprog/terrarium/ci.yml?branch=main&style=for-the-badge" height="20">](https://github.com/udoprog/terrarium/actions?query=branch%3Amain)

The filesystem handle of [terrarium], for libraries that work with any
filesystem.

This has [`Filesystem`] and the types that go with it, and nothing that
makes one. A library that takes a [`Filesystem`] depends on this, and
whoever uses it makes one with [terrarium], which has the filesystem of the
operating system, ones in memory, and ones that stage changes. All of them
turn into the [`Filesystem`] that is here.

This has no dependencies, and is meant to change as little as possible, so
that what a library exposes stays the same type when `terrarium` gets a new
version that is not compatible with the last.

<br>

## Usage

A library depends on this, and on [terrarium] only to be tested:

```toml
[dependencies]
terrarium-core = "1.1.0"

[dev-dependencies]
terrarium = "0.10.0"
```

This works with Rust 1.88 and later.

<br>

## Examples

A library only needs what is here:

```rust
use std::io;
use std::path::Path;

use terrarium_core::Filesystem;

/// Write a configuration, unless there already is one.
pub fn install(fs: &Filesystem, dir: &Path) -> io::Result<()> {
    let path = dir.join("config.toml");

    if fs.try_exists(&path)? {
        return Ok(());
    }

    fs.create_dir_all(dir)?;
    fs.write(&path, "verbose = true\n")
}

// What uses it decides what it works with, such as in a test.
let fs = Filesystem::from(terrarium::Memory::new());
install(&fs, Path::new("/app"))?;
assert_eq!(fs.read_to_string("/app/config.toml")?, "verbose = true\n");
```

<br>

## Paths on each platform

[`Filesystem`] takes a [`Path`], and behaves like the platform that this is
built for. [`unix`] and [`windows`] each have everything for one platform,
which is there on every other platform too, and whose paths are what they
are made of there: bytes on Unix and 16-bit units on Windows. The
[`Filesystem`] here turns into the one in the module for the platform that
this is built for, and back, with `From`.

Where it is built for neither of them, such as for WebAssembly, there is no
[`Filesystem`] here, and only the ones in [`unix`] and [`windows`].

<br>

## Features

* `std` and `alloc`, which are enabled by default and required.

[`Filesystem`]: https://docs.rs/terrarium-core/latest/terrarium_core/struct.Filesystem.html
[`unix`]: https://docs.rs/terrarium-core/latest/terrarium_core/unix/index.html
[`windows`]: https://docs.rs/terrarium-core/latest/terrarium_core/windows/index.html
[terrarium]: https://docs.rs/terrarium
[`Path`]: https://doc.rust-lang.org/std/path/struct.Path.html
