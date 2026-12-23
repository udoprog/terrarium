//! The commands of the Windows shell, which read like `cmd.exe`'s.

use std::io::{self, ErrorKind, Read, Write};

use terrarium::Kind;
use terrarium::windows;

use super::{World, file_name, join, parent, same_name, show, units};
use crate::shell::Io;
use crate::shell::text::{columns, date, wildcard, windows_error};

const SYNTAX: &str = "The syntax of the command is incorrect.";

/// Split `args` into the switches among them, in lower case, and the rest,
/// saying so and giving up at one that is not `allowed`.
fn switches<'a>(args: &'a [String], allowed: &str, io: &mut Io) -> Option<(String, Vec<&'a str>)> {
    let mut flags = String::new();
    let mut operands = Vec::new();

    for arg in args {
        let Some(switch) = arg.strip_prefix('/') else {
            operands.push(arg.as_str());
            continue;
        };

        let switch = switch.to_lowercase();
        let mut chars = switch.chars();

        match (chars.next(), chars.next()) {
            (Some(c), None) if allowed.contains(c) => flags.push(c),
            _ => {
                io.error(&format!("Invalid switch - \"{switch}\"."));
                return None;
            }
        }
    }

    Some((flags, operands))
}

/// `n` with a comma between each group of three digits, as `dir` writes it.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len().saturating_mul(4) / 3);

    for (at, c) in digits.chars().enumerate() {
        if at > 0 && digits.len().saturating_sub(at) % 3 == 0 {
            out.push(',');
        }

        out.push(c);
    }

    out
}

/// Whether `arg` names its last part with `*` or `?`.
fn is_pattern(arg: &str) -> bool {
    arg.rsplit(['\\', '/'])
        .next()
        .is_some_and(|name| name.contains(['*', '?']))
}

/// Whether `name` matches `pattern` as `cmd.exe` matches them: ignoring
/// case, with `*.*` matching everything.
fn matches(pattern: &str, name: &str) -> bool {
    pattern == "*.*" || wildcard(pattern, name, true)
}

/// Something found in a directory, to be listed.
struct Found {
    name: Vec<u16>,
    path: Vec<u16>,
    metadata: windows::Metadata,
}

impl World {
    /// What `arg` names: everything in its directory that matches it when it
    /// is a pattern, else what is at it. The directory is the first part.
    fn find(&self, arg: &str) -> io::Result<(Vec<u16>, Vec<Found>)> {
        let path = self.path(arg);

        if !is_pattern(arg) {
            let metadata = self.fs.symlink_metadata(&path)?;
            let dir = parent(&path).unwrap_or_else(|| path.clone());
            let name = file_name(&self.cased(&path)).to_vec();
            return Ok((
                dir,
                vec![Found {
                    name,
                    path,
                    metadata,
                }],
            ));
        }

        let dir = parent(&path).unwrap_or_else(|| path.clone());
        let pattern = show(file_name(&path));
        let mut found = Vec::new();

        for entry in self.fs.read_dir(&dir)? {
            let entry = entry?;

            if !matches(&pattern, &show(entry.file_name())) {
                continue;
            }

            found.push(Found {
                name: entry.file_name().to_vec(),
                path: entry.path().into_vec(),
                metadata: entry.metadata()?,
            });
        }

        sort(&mut found);
        Ok((dir, found))
    }

    /// The files `arg` names: those that match a pattern, those in a
    /// directory, or the one file.
    fn files(&self, arg: &str) -> io::Result<Vec<Found>> {
        let path = self.path(arg);

        if !is_pattern(arg) && self.is_dir(&path) {
            let mut found = self.entries(&path)?;
            found.retain(|found| !self.is_dir(&found.path));
            return Ok(found);
        }

        let (_, mut found) = self.find(arg)?;
        found.retain(|found| !self.is_dir(&found.path));

        if found.is_empty() {
            return Err(io::Error::from(ErrorKind::NotFound));
        }

        Ok(found)
    }

    /// What is in a directory, in order.
    fn entries(&self, dir: &[u16]) -> io::Result<Vec<Found>> {
        let mut found = Vec::new();

        for entry in self.fs.read_dir(dir)? {
            let entry = entry?;
            found.push(Found {
                name: entry.file_name().to_vec(),
                path: entry.path().into_vec(),
                metadata: entry.metadata()?,
            });
        }

        sort(&mut found);
        Ok(found)
    }

    fn read(&self, path: &[u16]) -> io::Result<Vec<u8>> {
        if self.is_dir(path) {
            return Err(io::Error::from(ErrorKind::PermissionDenied));
        }

        let mut data = Vec::new();
        self.fs.open(path)?.read_to_end(&mut data)?;
        Ok(data)
    }

    pub(super) fn cd(&mut self, args: &[String], io: &mut Io) -> u32 {
        // `cd` takes the rest of the line as the path, spaces and all, and
        // `/d` is for changing the drive too.
        let args: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|arg| !arg.eq_ignore_ascii_case("/d"))
            .collect();

        if args.is_empty() {
            io.line(&show(&self.cwd));
            return 0;
        }

        let path = self.path(&args.join(" "));

        match self.fs.metadata(&path) {
            Ok(metadata) if metadata.kind() == Kind::Dir => {
                self.cwd = self.cased(&path);
                0
            }
            Ok(_) => {
                io.error("The directory name is invalid.");
                1
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                io.error("The system cannot find the path specified.");
                1
            }
            Err(error) => {
                io.error(&windows_error(&error));
                1
            }
        }
    }

    pub(super) fn copy(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((_, operands)) = switches(args, "y", io) else {
            return 1;
        };

        let (source, dest) = match operands.as_slice() {
            [source] => (*source, "."),
            [source, dest] => (*source, *dest),
            _ => {
                io.error(SYNTAX);
                return 1;
            }
        };

        let sources = match self.files(source) {
            Ok(sources) => sources,
            Err(error) => {
                io.error(&self.error(&self.path(source), &error));
                io.line("        0 file(s) copied.");
                return 1;
            }
        };

        let dest = self.path(dest);
        let into = self.is_dir(&dest);
        let mut copied = 0usize;
        let mut status = 0;

        if !into && sources.len() > 1 {
            // Copying many files to one puts them together, one after another.
            let mut data = Vec::new();

            for found in &sources {
                io.line(&show(&found.name));

                match self.read(&found.path) {
                    Ok(more) => data.extend_from_slice(&more),
                    Err(error) => {
                        io.error(&windows_error(&error));
                        return 1;
                    }
                }
            }

            if let Err(error) = self.write(&dest, &data) {
                io.error(&self.error(&dest, &error));
                io.line("        0 file(s) copied.");
                return 1;
            }

            io.line("        1 file(s) copied.");
            return 0;
        }

        for found in &sources {
            let to = if into {
                join(&dest, &found.name)
            } else {
                dest.clone()
            };

            if self.is_same(&found.path, &to) {
                io.error("The file cannot be copied onto itself.");
                status = 1;
                continue;
            }

            if sources.len() > 1 {
                io.line(&show(&found.name));
            }

            match self.copy_file(&found.path, &to) {
                Ok(()) => copied = copied.saturating_add(1),
                Err(error) => {
                    io.error(&self.error(&to, &error));
                    status = 1;
                }
            }
        }

        io.line(&format!("        {copied} file(s) copied."));
        status
    }

    /// Whether both paths lead to the same file.
    fn is_same(&self, a: &[u16], b: &[u16]) -> bool {
        match (self.fs.metadata(a), self.fs.metadata(b)) {
            (Ok(a), Ok(b)) => a.id() == b.id(),
            _ => false,
        }
    }

    /// Copy a file, replacing what is in the one at `to` if there is one.
    fn copy_file(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        if self.fs.metadata(to).is_err() {
            return self.fs.copy(from, to);
        }

        self.write(to, &self.read(from)?)
    }

    /// Write a file, replacing what is in it if it is there.
    fn write(&self, path: &[u16], data: &[u8]) -> io::Result<()> {
        let mut options = windows::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        self.fs.open_with(path, &options)?.write_all(data)
    }

    pub(super) fn del(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((_, operands)) = switches(args, "qf", io) else {
            return 1;
        };

        if operands.is_empty() {
            io.error(SYNTAX);
            return 1;
        }

        let mut status = 0;

        for operand in operands {
            let files = match self.files(operand) {
                Ok(files) => files,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    io.error(&format!(
                        "Could Not Find {}",
                        show(self.cased(&self.path(operand)))
                    ));
                    status = 1;
                    continue;
                }
                Err(error) => {
                    io.error(&windows_error(&error));
                    status = 1;
                    continue;
                }
            };

            for found in files {
                if let Err(error) = self.fs.remove_file(&found.path) {
                    io.error(&format!(
                        "{} - {}",
                        show(&found.path),
                        windows_error(&error)
                    ));
                    status = 1;
                }
            }
        }

        status
    }

    pub(super) fn dir(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((flags, operands)) = switches(args, "bw", io) else {
            return 1;
        };

        let operands = if operands.is_empty() {
            vec!["."]
        } else {
            operands
        };

        let bare = flags.contains('b');
        let wide = flags.contains('w');
        let mut status = 0;

        for operand in operands {
            let path = self.path(operand);

            let listing = if !is_pattern(operand) && self.is_dir(&path) {
                self.entries(&path).map(|found| (path.clone(), found, true))
            } else {
                self.find(operand).map(|(dir, found)| (dir, found, false))
            };

            let (dir, mut found, whole) = match listing {
                Ok(listing) => listing,
                Err(error) if error.kind() == ErrorKind::NotFound => (path, Vec::new(), false),
                Err(error) => {
                    io.error(&windows_error(&error));
                    status = 1;
                    continue;
                }
            };

            if found.is_empty() && !whole {
                io.error("File Not Found");
                status = 1;
                continue;
            }

            if bare {
                for found in &found {
                    io.line(&show(&found.name));
                }

                continue;
            }

            io.line(" Volume in drive C has no label.");
            io.line(" Volume Serial Number is 7E44-1F2A");
            io.line("");
            io.line(&format!(" Directory of {}", show(self.cased(&dir))));
            io.line("");

            if whole && parent(&dir).is_some() {
                for name in ["..", "."] {
                    if let Ok(metadata) = self.fs.metadata(join(&dir, &units(name))) {
                        found.insert(
                            0,
                            Found {
                                name: units(name),
                                path: dir.clone(),
                                metadata,
                            },
                        );
                    }
                }
            }

            let (mut files, mut dirs, mut bytes) = (0usize, 0usize, 0u64);
            let mut names = Vec::new();

            for found in &found {
                let kind = found.metadata.kind();
                let name = show(&found.name);

                if kind == Kind::Dir || self.is_link_dir(&found.path) {
                    dirs = dirs.saturating_add(1);
                } else {
                    files = files.saturating_add(1);
                    bytes = bytes.saturating_add(found.metadata.len());
                }

                if wide {
                    names.push(if kind == Kind::Dir {
                        format!("[{name}]")
                    } else {
                        name
                    });
                    continue;
                }

                let (month, day, year, hour, minute) = {
                    let (year, month, day, hour, minute, _) =
                        date(found.metadata.modified().to_unix());
                    (month, day, year, hour, minute)
                };

                let what = match kind {
                    Kind::Dir => format!("{:<15}{name}", "<DIR>"),
                    Kind::Symlink => {
                        let tag = if self.is_link_dir(&found.path) {
                            "<SYMLINKD>"
                        } else {
                            "<SYMLINK>"
                        };

                        let target = self.fs.read_link(&found.path).unwrap_or_default();
                        format!("{tag:<15}{name} [{}]", show(&target))
                    }
                    _ => format!("{:>14} {name}", thousands(found.metadata.len())),
                };

                io.line(&format!(
                    "{month:02}/{day:02}/{year:04}  {hour:02}:{minute:02}    {what}"
                ));
            }

            if wide {
                io.out(columns(&names, io.width()).as_bytes());
            }

            io.line(&format!(
                "{files:>16} File(s) {:>14} bytes",
                thousands(bytes)
            ));
            io.line(&format!("{dirs:>16} Dir(s)"));
        }

        status
    }

    fn is_link_dir(&self, path: &[u16]) -> bool {
        self.fs.is_symlink_dir(path).unwrap_or(false)
    }

    pub(super) fn mkdir(&self, args: &[String], io: &mut Io) -> u32 {
        if args.is_empty() {
            io.error(SYNTAX);
            return 1;
        }

        let mut status = 0;

        for arg in args {
            let path = self.path(arg);

            if self.fs.symlink_metadata(&path).is_ok() {
                io.error(&format!("A subdirectory or file {arg} already exists."));
                status = 1;
                continue;
            }

            if let Err(error) = self.fs.create_dir_all(&path) {
                io.error(&windows_error(&error));
                status = 1;
            }
        }

        status
    }

    pub(super) fn mklink(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((flags, operands)) = switches(args, "dh", io) else {
            return 1;
        };

        let [link, target] = operands.as_slice() else {
            io.out(MKLINK.as_bytes());
            return 1;
        };

        let path = self.path(link);

        let (result, what) = if flags.contains('h') {
            (
                self.fs.hard_link(self.path(target), &path),
                "Hardlink created for",
            )
        } else {
            let target: Vec<u16> = units(target)
                .into_iter()
                .map(|unit| {
                    if unit == super::SLASH {
                        super::SEPARATOR
                    } else {
                        unit
                    }
                })
                .collect();

            let result = if flags.contains('d') {
                self.fs.symlink_dir(&target, &path)
            } else {
                self.fs.symlink_file(&target, &path)
            };

            (result, "symbolic link created for")
        };

        match result {
            Ok(()) => {
                io.line(&format!("{what} {link} <<===>> {target}"));
                0
            }
            Err(error) => {
                io.error(&self.error(&path, &error));
                1
            }
        }
    }

    pub(super) fn mv(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((_, operands)) = switches(args, "y", io) else {
            return 1;
        };

        let [source, dest] = operands.as_slice() else {
            io.error(SYNTAX);
            return 1;
        };

        let sources = match self.find(source) {
            Ok((_, sources)) if !sources.is_empty() => sources,
            Ok(_) => {
                io.error("The system cannot find the file specified.");
                return 1;
            }
            Err(error) => {
                io.error(&self.error(&self.path(source), &error));
                return 1;
            }
        };

        let dest = self.path(dest);
        let into = self.is_dir(&dest);

        if !into && sources.len() > 1 {
            io.error("Cannot move multiple files to a single file.");
            return 1;
        }

        let (mut files, mut dirs, mut status) = (0usize, 0usize, 0);

        for found in &sources {
            let to = if into && !same_name(&found.path, &dest) {
                join(&dest, &found.name)
            } else {
                dest.clone()
            };

            match self.fs.rename(&found.path, &to) {
                Ok(()) if found.metadata.kind() == Kind::Dir => dirs = dirs.saturating_add(1),
                Ok(()) => files = files.saturating_add(1),
                Err(error) => {
                    io.error(&self.error(&to, &error));
                    status = 1;
                }
            }
        }

        if dirs > 0 {
            io.line(&format!("        {dirs} dir(s) moved."));
        }

        if files > 0 || dirs == 0 {
            io.line(&format!("        {files} file(s) moved."));
        }

        status
    }

    pub(super) fn ren(&self, args: &[String], io: &mut Io) -> u32 {
        let [source, name] = args else {
            io.error(SYNTAX);
            return 1;
        };

        if name.contains(['\\', '/', ':']) {
            io.error(SYNTAX);
            return 1;
        }

        let from = self.path(source);

        if self.fs.symlink_metadata(&from).is_err() {
            io.error("The system cannot find the file specified.");
            return 1;
        }

        let Some(dir) = parent(&from) else {
            io.error(SYNTAX);
            return 1;
        };

        let to = join(&dir, &units(name));

        // A name that differs only by case is the same one, which can be
        // renamed to how it is written now.
        if !same_name(&from, &to) && self.fs.symlink_metadata(&to).is_ok() {
            io.error("A duplicate file name exists, or the file cannot be found.");
            return 1;
        }

        match self.fs.rename(&from, &to) {
            Ok(()) => 0,
            Err(error) => {
                io.error(&windows_error(&error));
                1
            }
        }
    }

    pub(super) fn rmdir(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((flags, operands)) = switches(args, "sq", io) else {
            return 1;
        };

        if operands.is_empty() {
            io.error(SYNTAX);
            return 1;
        }

        let recursive = flags.contains('s');
        let mut status = 0;

        for operand in operands {
            let path = self.path(operand);

            let metadata = match self.fs.symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    io.error(&self.error(&path, &error));
                    status = 1;
                    continue;
                }
            };

            let link = self.is_link_dir(&path);

            if metadata.kind() != Kind::Dir && !link {
                io.error("The directory name is invalid.");
                status = 1;
                continue;
            }

            let cwd = self.cased(&self.cwd);
            let path = self.cased(&path);

            if !link && (same_name(&cwd, &path) || inside(&cwd, &path)) {
                io.error(
                    "The process cannot access the file because it is being used by another process.",
                );
                status = 1;
                continue;
            }

            let result = if recursive && !link {
                self.fs.remove_dir_all(&path)
            } else {
                self.fs.remove_dir(&path)
            };

            if let Err(error) = result {
                io.error(&windows_error(&error));
                status = 1;
            }
        }

        status
    }

    pub(super) fn tree(&self, args: &[String], io: &mut Io) -> u32 {
        let Some((flags, operands)) = switches(args, "fa", io) else {
            return 1;
        };

        let path = match operands.as_slice() {
            [] => self.cwd.clone(),
            [dir] => self.path(dir),
            _ => {
                io.error(&format!(
                    "Too many parameters - {}",
                    operands.get(1).unwrap_or(&"")
                ));
                return 1;
            }
        };

        if !self.is_dir(&path) {
            io.error(&format!("Invalid path - {}", show(&path).to_uppercase()));
            return 1;
        }

        let (branch, last, bar) = if flags.contains('a') {
            ("+---", "\\---", "|   ")
        } else {
            ("├───", "└───", "│   ")
        };

        io.line("Folder PATH listing");
        io.line("Volume serial number is 7E44-1F2A");
        io.line(&show(self.cased(&path)).to_uppercase());

        let shape = Shape {
            files: flags.contains('f'),
            branch,
            last,
            bar,
        };

        if !self.branch(&path, "", &shape, io) {
            io.line("No subfolders exist ");
        }

        0
    }

    /// What is in `path`, below `prefix`, and whether there are directories
    /// in it.
    fn branch(&self, path: &[u16], prefix: &str, shape: &Shape, io: &mut Io) -> bool {
        let Ok(entries) = self.entries(path) else {
            return false;
        };

        let (dirs, files): (Vec<Found>, Vec<Found>) = entries
            .into_iter()
            .partition(|found| found.metadata.kind() == Kind::Dir || self.is_link_dir(&found.path));

        if shape.files && !files.is_empty() {
            let bar = if dirs.is_empty() { "    " } else { shape.bar };

            for found in &files {
                io.line(&format!("{prefix}{bar}{}", show(&found.name)));
            }

            io.line(format!("{prefix}{bar}").trim_end());
        }

        let count = dirs.len();

        for (n, found) in dirs.iter().enumerate() {
            let end = n.saturating_add(1) == count;
            let (branch, next) = if end {
                (shape.last, "    ")
            } else {
                (shape.branch, shape.bar)
            };

            io.line(&format!("{prefix}{branch}{}", show(&found.name)));

            // Links are listed but not followed, so a tree never goes round.
            if found.metadata.kind() == Kind::Dir {
                self.branch(&found.path, &format!("{prefix}{next}"), shape, io);
            }
        }

        count > 0
    }

    pub(super) fn type_command(&self, args: &[String], io: &mut Io) -> u32 {
        if args.is_empty() {
            io.error(SYNTAX);
            return 1;
        }

        let mut status = 0;

        for arg in args {
            let found = if is_pattern(arg) {
                self.files(arg).map(|found| {
                    found
                        .into_iter()
                        .map(|found| found.path)
                        .collect::<Vec<_>>()
                })
            } else {
                Ok(vec![self.path(arg)])
            };

            let paths = match found {
                Ok(paths) => paths,
                Err(error) => {
                    io.error(&self.error(&self.path(arg), &error));
                    status = 1;
                    continue;
                }
            };

            for path in paths {
                match self.read(&path) {
                    Ok(data) => io.out(&data),
                    Err(error) => {
                        io.error(&self.error(&path, &error));
                        status = 1;
                    }
                }
            }
        }

        status
    }
}

struct Shape {
    files: bool,
    branch: &'static str,
    last: &'static str,
    bar: &'static str,
}

/// Whether `path` is somewhere inside of `dir`.
fn inside(path: &[u16], dir: &[u16]) -> bool {
    let mut prefix = dir.to_vec();

    if !prefix.ends_with(&[super::SEPARATOR]) {
        prefix.push(super::SEPARATOR);
    }

    path.len() > prefix.len()
        && path
            .get(..prefix.len())
            .is_some_and(|start| same_name(start, &prefix))
}

/// In the order `dir` lists them, which ignores case.
fn sort(found: &mut [Found]) {
    found.sort_by_cached_key(|found| show(&found.name).to_uppercase());
}

const MKLINK: &str = "\
Creates a symbolic link.

MKLINK [[/D] | [/H]] Link Target

        /D      Creates a directory symbolic link.  Default is a file
                symbolic link.
        /H      Creates a hard link instead of a symbolic link.
        Link    Specifies the new symbolic link name.
        Target  Specifies the path (relative or absolute) that the new link
                refers to.
";

#[cfg(test)]
mod tests {
    use super::{matches, thousands};

    #[test]
    fn numbers() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn patterns() {
        assert!(matches("*.*", "README"));
        assert!(matches("*.TXT", "notes.txt"));
        assert!(!matches("*.txt", "notes.csv"));
    }
}
