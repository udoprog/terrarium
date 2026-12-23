//! The commands of the Unix shell, which read like GNU's.

use std::io::{self, ErrorKind, Read, Write};

use terrarium::unix;

use super::{System, World, join, show};
use crate::shell::Io;
use crate::shell::text::{
    Kind, columns, kind_name, lines, long_date, mode_string, short_date, unix_error, wildcard,
};

/// Split `args` into the letters of the options among them and the rest,
/// saying so and giving up at a letter that is not `allowed`.
fn options<'a>(
    name: &str,
    args: &'a [String],
    allowed: &str,
    io: &mut Io,
) -> Option<(String, Vec<&'a str>)> {
    let mut flags = String::new();
    let mut operands = Vec::new();
    let mut done = false;

    for arg in args {
        if !done && arg == "--" {
            done = true;
            continue;
        }

        if let Some(letters) = arg
            .strip_prefix('-')
            .filter(|letters| !done && !letters.is_empty())
        {
            for c in letters.chars() {
                if !allowed.contains(c) {
                    io.error(&format!("{name}: invalid option -- '{c}'"));
                    return None;
                }

                flags.push(c);
            }

            continue;
        }

        operands.push(arg.as_str());
    }

    Some((flags, operands))
}

/// The last name in a path as it was written.
fn basename(arg: &str) -> &str {
    let arg = arg.trim_end_matches('/');
    arg.rsplit('/').next().unwrap_or(arg)
}

/// `path` with `.` and `..` worked out from the names alone, like `cd` does.
fn lexical(path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();

    for part in path.split(|&b| b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }

    let mut out = Vec::new();

    for part in parts {
        out.push(b'/');
        out.extend_from_slice(part);
    }

    if out.is_empty() {
        out.push(b'/');
    }

    out
}

/// A mode such as `755`, `u+x` or `go-w,a+r`, applied to `mode`.
fn parse_mode(spec: &str, mode: u32, is_dir: bool) -> Option<u32> {
    if !spec.is_empty() && spec.chars().all(|c| c.is_digit(8)) {
        return u32::from_str_radix(spec, 8)
            .ok()
            .filter(|mode| *mode <= 0o7777);
    }

    let mut mode = mode;

    for clause in spec.split(',') {
        let at = clause.find(['+', '-', '='])?;
        let (who, rest) = clause.split_at(at);
        let mut chars = rest.chars();
        let op = chars.next()?;

        let mut mask = 0u32;

        for c in who.chars() {
            mask |= match c {
                'u' => 0o4700,
                'g' => 0o2070,
                'o' => 0o1007,
                'a' => 0o7777,
                _ => return None,
            };
        }

        if who.is_empty() {
            mask = 0o7777;
        }

        let mut bits = 0u32;

        for c in chars {
            bits |= match c {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                'X' if is_dir || mode & 0o111 != 0 => 0o111,
                'X' => 0,
                's' => 0o6000,
                't' => 0o1000,
                _ => return None,
            };
        }

        let bits = bits & mask;

        mode = match op {
            '+' => mode | bits,
            '-' => mode & !bits,
            _ => (mode & !(mask & 0o777)) | bits,
        };
    }

    Some(mode)
}

/// How wide the widest of `numbers` is.
fn width(numbers: impl IntoIterator<Item = u64>) -> usize {
    numbers
        .into_iter()
        .map(|n| n.to_string().len())
        .max()
        .unwrap_or(1)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl World {
    /// What is in a file, which is an error for a directory.
    fn read(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        if self.is_dir(path) {
            return Err(io::Error::from(ErrorKind::IsADirectory));
        }

        let mut data = Vec::new();
        self.fs.open(path)?.read_to_end(&mut data)?;
        Ok(data)
    }

    pub(super) fn cd(&mut self, args: &[String], io: &mut Io) -> u8 {
        let target = match args {
            [] => self.var("HOME").unwrap_or_default(),
            [dir] if dir == "-" => {
                let old = self.var("OLDPWD").unwrap_or_default();
                io.line(&old);
                old
            }
            [dir] => dir.clone(),
            _ => {
                io.error(&self.shell_error(Some("cd"), None, "too many arguments"));
                return 1;
            }
        };

        let path = lexical(&self.path(&target));

        match self.fs.metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                self.set_cwd(path);
                0
            }
            Ok(_) => {
                io.error(&self.shell_error(Some("cd"), Some(&target), "Not a directory"));
                1
            }
            Err(error) => {
                let text = unix_error(&error);
                io.error(&self.shell_error(Some("cd"), Some(&target), &text));
                1
            }
        }
    }

    pub(super) fn cat(&self, args: &[String], io: &mut Io) -> u8 {
        let mut status = 0;

        for arg in args {
            match self.read(&self.path(arg)) {
                Ok(data) => io.out(&data),
                Err(error) => {
                    io.error(&format!("cat: {arg}: {}", unix_error(&error)));
                    status = 1;
                }
            }
        }

        status
    }

    pub(super) fn chmod(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((spec, paths)) = args.split_first() else {
            io.error("chmod: missing operand");
            return 1;
        };

        if paths.is_empty() {
            io.error(&format!("chmod: missing operand after '{spec}'"));
            return 1;
        }

        let mut status = 0;

        for arg in paths {
            let path = self.path(arg);

            let metadata = match self.fs.metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    io.error(&format!(
                        "chmod: cannot access '{arg}': {}",
                        unix_error(&error)
                    ));
                    status = 1;
                    continue;
                }
            };

            let Some(mode) = parse_mode(spec, metadata.permissions().mode(), metadata.is_dir())
            else {
                io.error(&format!("chmod: invalid mode: '{spec}'"));
                return 1;
            };

            if let Err(error) = self
                .fs
                .set_permissions(&path, unix::Permissions::from_mode(mode))
            {
                io.error(&format!(
                    "chmod: changing permissions of '{arg}': {}",
                    unix_error(&error)
                ));
                status = 1;
            }
        }

        status
    }

    /// Where each of `sources` goes when moved or copied to `dest`, or `None`
    /// once that has been said to be impossible.
    fn targets<'a>(
        &self,
        name: &str,
        operands: &[&'a str],
        io: &mut Io,
    ) -> Option<Vec<(&'a str, String)>> {
        let Some((dest, sources)) = operands.split_last() else {
            io.error(&format!("{name}: missing file operand"));
            return None;
        };

        if sources.is_empty() {
            io.error(&format!(
                "{name}: missing destination file operand after '{dest}'"
            ));
            return None;
        }

        let into = self.is_dir(&self.path(dest));

        if sources.len() > 1 && !into {
            io.error(&format!("{name}: target '{dest}' is not a directory"));
            return None;
        }

        Some(
            sources
                .iter()
                .map(|source| {
                    let to = if into {
                        format!("{}/{}", dest.trim_end_matches('/'), basename(source))
                    } else {
                        String::from(*dest)
                    };

                    (*source, to)
                })
                .collect(),
        )
    }

    pub(super) fn cp(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("cp", args, "rRa", io) else {
            return 1;
        };

        let recursive = !flags.is_empty();

        let Some(targets) = self.targets("cp", &operands, io) else {
            return 1;
        };

        let mut status = 0;

        for (source, to) in targets {
            let from = self.path(source);
            let dest = self.path(&to);

            let metadata = if recursive {
                self.fs.symlink_metadata(&from)
            } else {
                self.fs.metadata(&from)
            };

            let metadata = match metadata {
                Ok(metadata) => metadata,
                Err(error) => {
                    io.error(&format!(
                        "cp: cannot stat '{source}': {}",
                        unix_error(&error)
                    ));
                    status = 1;
                    continue;
                }
            };

            if self.is_same(&metadata, &from, &dest) {
                io.error(&format!("cp: '{source}' and '{to}' are the same file"));
                status = 1;
                continue;
            }

            if metadata.is_dir() {
                if !recursive {
                    io.error(&format!(
                        "cp: -r not specified; omitting directory '{source}'"
                    ));
                    status = 1;
                    continue;
                }

                let from = lexical(&from);
                let dest = lexical(&dest);

                if dest.starts_with(&from) && dest.get(from.len()) == Some(&b'/') {
                    io.error(&format!(
                        "cp: cannot copy a directory, '{source}', into itself, '{to}'"
                    ));
                    status = 1;
                    continue;
                }

                if let Err(error) = self.copy_tree(&from, &dest) {
                    io.error(&format!(
                        "cp: cannot copy '{source}': {}",
                        unix_error(&error)
                    ));
                    status = 1;
                }

                continue;
            }

            if let Err(error) = self.copy_one(Kind::from(metadata.file_type()), &from, &dest) {
                io.error(&format!("cp: cannot create '{to}': {}", unix_error(&error)));
                status = 1;
            }
        }

        status
    }

    /// Whether copying what is at `from`, which has `metadata`, to `to` would
    /// replace it with itself, or with a link to itself.
    fn is_same(&self, metadata: &unix::Metadata, from: &[u8], to: &[u8]) -> bool {
        let there = if metadata.is_symlink() {
            self.fs.symlink_metadata(to)
        } else {
            self.fs.metadata(to)
        };

        let Ok(there) = there else {
            return false;
        };

        there.id() == metadata.id()
            || self
                .fs
                .metadata(from)
                .is_ok_and(|target| target.id() == there.id())
    }

    /// Copy something, replacing a file that is at `to`: a link takes its
    /// place, and anything else is written into it, so that it keeps its mode.
    fn copy_one(&self, kind: Kind, from: &[u8], to: &[u8]) -> io::Result<()> {
        match kind {
            Kind::Symlink => {
                let target = self.fs.read_link(from)?;

                match self.fs.symlink_metadata(to) {
                    Ok(there) if there.is_dir() => {
                        return Err(io::Error::from(ErrorKind::IsADirectory));
                    }
                    Ok(_) => self.fs.remove_file(to)?,
                    Err(_) => {}
                }

                self.fs.symlink(&target, to)
            }
            Kind::Dir => self.copy_tree(from, to),
            _ if self.fs.metadata(to).is_ok() => {
                let data = self.read(from)?;
                let mut options = unix::OpenOptions::new();
                options.write(true).truncate(true);
                self.fs.open_with(to, &options)?.write_all(&data)
            }
            _ => self.fs.copy(from, to),
        }
    }

    fn copy_tree(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        if !self.is_dir(to) {
            self.fs.create_dir_with(to, &unix::DirBuilder::new())?;
            self.fs
                .set_permissions(to, self.fs.metadata(from)?.permissions())?;
        }

        for entry in self.fs.read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            let kind = Kind::from(self.fs.symlink_metadata(entry.path())?.file_type());
            self.copy_one(kind, entry.path().as_bytes(), &join(to, name))?;
        }

        Ok(())
    }

    pub(super) fn export(&mut self, args: &[String], io: &mut Io) -> u8 {
        if args.is_empty() {
            for (name, value) in &self.env {
                io.line(&match self.system {
                    System::Linux => format!("declare -x {name}=\"{value}\""),
                    System::Macos => format!("{name}={value}"),
                });
            }

            return 0;
        }

        let mut status = 0;

        for arg in args {
            let (name, value) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg.as_str(), None),
            };

            let valid = name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');

            if !valid {
                io.error(&match self.system {
                    System::Linux => format!("bash: export: '{arg}': not a valid identifier"),
                    System::Macos => format!("export: not an identifier: {name}"),
                });
                status = 1;
                continue;
            }

            if let Some(value) = value {
                self.env.insert(String::from(name), String::from(value));
            }
        }

        status
    }

    pub(super) fn find(&self, args: &[String], io: &mut Io) -> u8 {
        let split = args
            .iter()
            .position(|arg| arg.starts_with('-'))
            .unwrap_or(args.len());
        let (starts, mut rest) = args.split_at(split);

        let mut name = None;
        let mut kind = None;

        while let Some((predicate, after)) = rest.split_first() {
            let Some((value, after)) = after.split_first() else {
                io.error(&format!("find: missing argument to '{predicate}'"));
                return 1;
            };

            match predicate.as_str() {
                "-name" => name = Some((value.as_str(), false)),
                "-iname" => name = Some((value.as_str(), true)),
                "-type" => {
                    kind = Some(match value.as_str() {
                        "f" => Kind::File,
                        "d" => Kind::Dir,
                        "l" => Kind::Symlink,
                        _ => {
                            io.error(&format!("find: Unknown argument to -type: {value}"));
                            return 1;
                        }
                    });
                }
                _ => {
                    io.error(&format!("find: unknown predicate '{predicate}'"));
                    return 1;
                }
            }

            rest = after;
        }

        let starts: Vec<&str> = if starts.is_empty() {
            vec!["."]
        } else {
            starts.iter().map(String::as_str).collect()
        };

        let mut status = 0;

        for start in starts {
            let path = self.path(start);

            if let Err(error) = self.fs.symlink_metadata(&path) {
                io.error(&format!("find: '{start}': {}", unix_error(&error)));
                status = 1;
                continue;
            }

            let mut stack = vec![(String::from(start), path)];

            while let Some((written, path)) = stack.pop() {
                let Ok(metadata) = self.fs.symlink_metadata(&path) else {
                    continue;
                };

                let shown = basename(&written);
                let named = name.is_none_or(|(pattern, fold)| wildcard(pattern, shown, fold));

                if named && kind.is_none_or(|kind| kind == Kind::from(metadata.file_type())) {
                    io.line(&written);
                }

                if !metadata.is_dir() {
                    continue;
                }

                let Ok(entries) = self.fs.read_dir(&path) else {
                    continue;
                };

                let mut children: Vec<(String, Vec<u8>)> = entries
                    .filter_map(Result::ok)
                    .map(|entry| {
                        let written = format!(
                            "{}/{}",
                            written.trim_end_matches('/'),
                            show(entry.file_name())
                        );
                        (written, entry.path().into_vec())
                    })
                    .collect();

                children.sort();
                stack.extend(children.into_iter().rev());
            }
        }

        status
    }

    pub(super) fn head_tail(&self, head: bool, args: &[String], io: &mut Io) -> u8 {
        let name = if head { "head" } else { "tail" };
        let mut count = 10usize;
        let mut files = Vec::new();
        let mut args = args.iter();

        while let Some(arg) = args.next() {
            let number = if arg == "-n" {
                let Some(value) = args.next() else {
                    io.error(&format!("{name}: option requires an argument -- 'n'"));
                    return 1;
                };

                Some(value.as_str())
            } else if let Some(value) = arg.strip_prefix("-n") {
                Some(value)
            } else if let Some(value) = arg.strip_prefix('-').filter(|value| !value.is_empty()) {
                Some(value)
            } else {
                files.push(arg.as_str());
                None
            };

            if let Some(number) = number {
                let Ok(number) = number.parse() else {
                    io.error(&format!("{name}: invalid number of lines: '{number}'"));
                    return 1;
                };

                count = number;
            }
        }

        let mut status = 0;
        let headers = files.len() > 1;

        for (n, file) in files.iter().enumerate() {
            let data = match self.read(&self.path(file)) {
                Ok(data) => data,
                Err(error) => {
                    io.error(&format!(
                        "{name}: cannot open '{file}' for reading: {}",
                        unix_error(&error)
                    ));
                    status = 1;
                    continue;
                }
            };

            if headers {
                if n > 0 {
                    io.out(b"\n");
                }

                io.line(&format!("==> {file} <=="));
            }

            let lines = lines(&data);

            let shown = if head {
                lines.get(..count.min(lines.len()))
            } else {
                lines.get(lines.len().saturating_sub(count)..)
            };

            for line in shown.unwrap_or_default() {
                io.out(line);
            }
        }

        status
    }

    pub(super) fn ln(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("ln", args, "s", io) else {
            return 1;
        };

        let symbolic = flags.contains('s');

        let (target, name) = match operands.as_slice() {
            [] => {
                io.error("ln: missing file operand");
                return 1;
            }
            [target] => (*target, String::from(basename(target))),
            [target, name] => (*target, String::from(*name)),
            _ => {
                io.error("ln: extra operand");
                return 1;
            }
        };

        let name = if self.is_dir(&self.path(&name)) {
            format!("{}/{}", name.trim_end_matches('/'), basename(target))
        } else {
            name
        };

        let path = self.path(&name);

        let result = if symbolic {
            self.fs.symlink(target.as_bytes(), &path)
        } else {
            self.fs.hard_link(self.path(target), &path)
        };

        match result {
            Ok(()) => 0,
            Err(error) if symbolic => {
                io.error(&format!(
                    "ln: failed to create symbolic link '{name}': {}",
                    unix_error(&error)
                ));
                1
            }
            Err(error) => {
                io.error(&format!(
                    "ln: failed to create hard link '{name}' => '{target}': {}",
                    unix_error(&error)
                ));
                1
            }
        }
    }

    pub(super) fn ls(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("ls", args, "laAd1F", io) else {
            return 2;
        };

        let long = flags.contains('l');
        let itself = flags.contains('d');
        let operands = if operands.is_empty() {
            vec!["."]
        } else {
            operands
        };

        let mut status = 0;
        let mut files = Vec::new();
        let mut dirs = Vec::new();

        for operand in &operands {
            let path = self.path(operand);

            let metadata = if long || itself {
                self.fs.symlink_metadata(&path)
            } else {
                self.fs
                    .metadata(&path)
                    .or_else(|_| self.fs.symlink_metadata(&path))
            };

            match metadata {
                Ok(metadata) if metadata.is_dir() && !itself => {
                    dirs.push((*operand, path));
                }
                Ok(_) => files.push((String::from(*operand), path)),
                Err(error) => {
                    io.error(&format!(
                        "ls: cannot access '{operand}': {}",
                        unix_error(&error)
                    ));
                    status = 2;
                }
            }
        }

        self.list(&files, &flags, io);

        for (n, (operand, path)) in dirs.iter().enumerate() {
            if n > 0 || !files.is_empty() {
                io.out(b"\n");
            }

            if operands.len() > 1 {
                io.line(&format!("{operand}:"));
            }

            let entries = match self.fs.read_dir(path) {
                Ok(entries) => entries,
                Err(error) => {
                    io.error(&format!(
                        "ls: cannot open directory '{operand}': {}",
                        unix_error(&error)
                    ));
                    status = 2;
                    continue;
                }
            };

            let mut names: Vec<(String, Vec<u8>)> = Vec::new();

            if flags.contains('a') {
                names.push((String::from("."), path.clone()));
                names.push((String::from(".."), join(path, b"..")));
            }

            let mut listed: Vec<(String, Vec<u8>)> = entries
                .filter_map(Result::ok)
                .map(|entry| (show(entry.file_name()), entry.path().into_vec()))
                .filter(|(name, _)| {
                    !name.starts_with('.') || flags.contains('a') || flags.contains('A')
                })
                .collect();

            listed.sort();
            names.extend(listed);
            self.list(&names, &flags, io);
        }

        status
    }

    /// List `entries` the way `ls` does with `flags`.
    fn list(&self, entries: &[(String, Vec<u8>)], flags: &str, io: &mut Io) {
        if entries.is_empty() {
            return;
        }

        let classify = |name: &str, metadata: Option<&unix::Metadata>| {
            let suffix = match metadata {
                Some(metadata) if flags.contains('F') => match Kind::from(metadata.file_type()) {
                    Kind::Dir => "/",
                    Kind::Symlink => "@",
                    Kind::File if metadata.executable() => "*",
                    _ => "",
                },
                _ => "",
            };

            format!("{name}{suffix}")
        };

        if !flags.contains('l') {
            let names: Vec<String> = entries
                .iter()
                .map(|(name, path)| classify(name, self.fs.symlink_metadata(path).ok().as_ref()))
                .collect();

            if flags.contains('1') {
                for name in names {
                    io.line(&name);
                }
            } else {
                io.out(columns(&names, io.width()).as_bytes());
            }

            return;
        }

        let found: Vec<_> = entries
            .iter()
            .filter_map(|(name, path)| Some((name, path, self.fs.symlink_metadata(path).ok()?)))
            .collect();

        let size = width(found.iter().map(|(_, _, metadata)| metadata.len()));

        for (name, path, metadata) in found {
            let owner = if path.starts_with(self.system.home()) {
                "guest"
            } else {
                "root"
            };

            let group = self.system.group(owner);

            let mut line = format!(
                "{} {owner:<5} {group:<5} {:>size$} {} {}",
                mode_string(
                    Kind::from(metadata.file_type()),
                    metadata.permissions().mode()
                ),
                metadata.len(),
                short_date(metadata.modified()),
                classify(name, Some(&metadata)),
            );

            if metadata.is_symlink()
                && let Ok(target) = self.fs.read_link(path)
            {
                line.push_str(" -> ");
                line.push_str(&show(&target));
            }

            io.line(&line);
        }
    }

    pub(super) fn mkdir(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("mkdir", args, "p", io) else {
            return 1;
        };

        if operands.is_empty() {
            io.error("mkdir: missing operand");
            return 1;
        }

        let mut status = 0;

        for operand in operands {
            let path = self.path(operand);

            let result = if flags.contains('p') {
                self.fs.create_dir_all(&path)
            } else {
                self.fs.create_dir_with(&path, &unix::DirBuilder::new())
            };

            if let Err(error) = result {
                io.error(&format!(
                    "mkdir: cannot create directory '{operand}': {}",
                    unix_error(&error)
                ));
                status = 1;
            }
        }

        status
    }

    pub(super) fn mv(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((_, operands)) = options("mv", args, "", io) else {
            return 1;
        };

        let Some(targets) = self.targets("mv", &operands, io) else {
            return 1;
        };

        let mut status = 0;

        for (source, to) in targets {
            let from = self.path(source);

            if let Err(error) = self.fs.symlink_metadata(&from) {
                io.error(&format!(
                    "mv: cannot stat '{source}': {}",
                    unix_error(&error)
                ));
                status = 1;
                continue;
            }

            if let Err(error) = self.fs.rename(&from, self.path(&to)) {
                io.error(&format!(
                    "mv: cannot move '{source}' to '{to}': {}",
                    unix_error(&error)
                ));
                status = 1;
            }
        }

        status
    }

    pub(super) fn readlink(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("readlink", args, "f", io) else {
            return 1;
        };

        if operands.is_empty() {
            io.error("readlink: missing operand");
            return 1;
        }

        let mut status = 0;

        for operand in operands {
            let path = self.path(operand);

            let target = if flags.contains('f') {
                self.fs.canonicalize(&path)
            } else {
                self.fs.read_link(&path)
            };

            match target {
                Ok(target) => io.line(&show(&target)),
                Err(_) => status = 1,
            }
        }

        status
    }

    pub(super) fn rm(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, operands)) = options("rm", args, "rRf", io) else {
            return 1;
        };

        let force = flags.contains('f');
        let recursive = flags.contains('r') || flags.contains('R');

        if operands.is_empty() && !force {
            io.error("rm: missing operand");
            return 1;
        }

        let mut status = 0;

        for operand in operands {
            if matches!(basename(operand), "." | "..") {
                io.error(&format!(
                    "rm: refusing to remove '.' or '..' directory: skipping '{operand}'"
                ));
                status = 1;
                continue;
            }

            let path = self.path(operand);

            if lexical(&path) == b"/" {
                io.error("rm: it is dangerous to operate recursively on '/'");
                status = 1;
                continue;
            }

            let result = match self.fs.symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() => {
                    if recursive {
                        self.fs.remove_dir_all(&path)
                    } else {
                        Err(io::Error::from(ErrorKind::IsADirectory))
                    }
                }
                Ok(_) => self.fs.remove_file(&path),
                Err(error) => Err(error),
            };

            match result {
                Ok(()) => {}
                Err(error) if force && error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    io.error(&format!(
                        "rm: cannot remove '{operand}': {}",
                        unix_error(&error)
                    ));
                    status = 1;
                }
            }
        }

        status
    }

    pub(super) fn rmdir(&self, args: &[String], io: &mut Io) -> u8 {
        if args.is_empty() {
            io.error("rmdir: missing operand");
            return 1;
        }

        let mut status = 0;

        for arg in args {
            if let Err(error) = self.fs.remove_dir(self.path(arg)) {
                io.error(&format!(
                    "rmdir: failed to remove '{arg}': {}",
                    unix_error(&error)
                ));
                status = 1;
            }
        }

        status
    }

    pub(super) fn stat(&self, args: &[String], io: &mut Io) -> u8 {
        if args.is_empty() {
            io.error("stat: missing operand");
            return 1;
        }

        let mut status = 0;

        for arg in args {
            let path = self.path(arg);

            let metadata = match self.fs.symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    io.error(&format!(
                        "stat: cannot statx '{arg}': {}",
                        unix_error(&error)
                    ));
                    status = 1;
                    continue;
                }
            };

            let kind = Kind::from(metadata.file_type());
            let mut file = String::from(arg);

            if kind == Kind::Symlink
                && let Ok(target) = self.fs.read_link(&path)
            {
                file = format!("'{arg}' -> '{}'", show(&target));
            }

            io.line(&format!("  File: {file}"));
            io.line(&format!(
                "  Size: {:<15} {}",
                metadata.len(),
                kind_name(kind)
            ));
            io.line(&format!(
                "Access: ({:04o}/{})",
                metadata.permissions().mode(),
                mode_string(kind, metadata.permissions().mode())
            ));
            io.line(&format!("Modify: {}", long_date(metadata.modified())));
            io.line(&format!("Change: {}", long_date(metadata.changed())));

            if kind == Kind::File
                && let Ok(capabilities) = self.fs.capabilities(&path)
                && !capabilities.is_empty()
            {
                io.line(&format!("  Caps: {}=ep", capabilities.argument()));
            }
        }

        status
    }

    pub(super) fn touch(&self, args: &[String], io: &mut Io) -> u8 {
        if args.is_empty() {
            io.error("touch: missing file operand");
            return 1;
        }

        let mut status = 0;

        for arg in args {
            let path = self.path(arg);

            let touched = if self.fs.metadata(&path).is_ok() {
                let times = unix::FileTimes::new().set_modified(self.now());
                self.fs.set_times(&path, times)
            } else {
                let mut options = unix::OpenOptions::new();
                options.write(true).create(true);
                self.fs.open_with(&path, &options).map(drop)
            };

            if let Err(error) = touched {
                io.error(&format!(
                    "touch: cannot touch '{arg}': {}",
                    unix_error(&error)
                ));
                status = 1;
            }
        }

        status
    }

    pub(super) fn tree(&self, args: &[String], io: &mut Io) -> u8 {
        let dirs: Vec<&str> = if args.is_empty() {
            vec!["."]
        } else {
            args.iter().map(String::as_str).collect()
        };

        let mut status = 0;
        let mut counts = (0usize, 0usize);

        for dir in dirs {
            let path = self.path(dir);

            if !self.is_dir(&path) {
                io.line(&format!("{dir}  [error opening dir]"));
                status = 2;
                continue;
            }

            io.line(dir);
            self.branch(&path, "", &mut counts, io);
        }

        io.out(b"\n");
        io.line(&format!(
            "{}, {}",
            plural(counts.0, "directory", "directories"),
            plural(counts.1, "file", "files")
        ));
        status
    }

    fn branch(&self, path: &[u8], prefix: &str, counts: &mut (usize, usize), io: &mut Io) {
        let Ok(entries) = self.fs.read_dir(path) else {
            return;
        };

        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = entries
            .filter_map(Result::ok)
            .map(|entry| (entry.file_name().to_vec(), entry.path().into_vec()))
            .filter(|(name, _)| !name.starts_with(b"."))
            .collect();

        entries.sort();
        let count = entries.len();

        for (n, (name, path)) in entries.into_iter().enumerate() {
            let last = n.saturating_add(1) == count;
            let (branch, next) = if last {
                ("└── ", "    ")
            } else {
                ("├── ", "│   ")
            };

            let Ok(metadata) = self.fs.symlink_metadata(&path) else {
                continue;
            };

            let mut line = format!("{prefix}{branch}{}", show(&name));

            if metadata.is_symlink()
                && let Ok(target) = self.fs.read_link(&path)
            {
                line.push_str(" -> ");
                line.push_str(&show(&target));
            }

            io.line(&line);

            if metadata.is_dir() {
                counts.0 = counts.0.saturating_add(1);
                self.branch(&path, &format!("{prefix}{next}"), counts, io);
            } else {
                counts.1 = counts.1.saturating_add(1);
            }
        }
    }

    pub(super) fn wc(&self, args: &[String], io: &mut Io) -> u8 {
        let Some((flags, files)) = options("wc", args, "lwc", io) else {
            return 1;
        };

        let shown: Vec<char> = if flags.is_empty() {
            vec!['l', 'w', 'c']
        } else {
            ['l', 'w', 'c']
                .into_iter()
                .filter(|c| flags.contains(*c))
                .collect()
        };

        let mut status = 0;
        let mut rows = Vec::new();
        let mut total = [0u64; 3];

        for file in &files {
            let data = match self.read(&self.path(file)) {
                Ok(data) => data,
                Err(error) => {
                    io.error(&format!("wc: {file}: {}", unix_error(&error)));
                    status = 1;
                    continue;
                }
            };

            let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
            let counts = [
                count(data.iter().filter(|&&b| b == b'\n').count()),
                count(
                    data.split(u8::is_ascii_whitespace)
                        .filter(|word| !word.is_empty())
                        .count(),
                ),
                count(data.len()),
            ];

            for (total, count) in total.iter_mut().zip(counts) {
                *total = total.saturating_add(count);
            }

            rows.push((counts, String::from(*file)));
        }

        if rows.len() > 1 {
            rows.push((total, String::from("total")));
        }

        let size = width(rows.iter().flat_map(|(counts, _)| counts.iter().copied()));

        for (counts, name) in rows {
            let mut line: Vec<String> = ['l', 'w', 'c']
                .into_iter()
                .zip(counts)
                .filter(|(letter, _)| shown.contains(letter))
                .map(|(_, count)| format!("{count:>size$}"))
                .collect();

            line.push(name);
            io.line(&line.join(" "));
        }

        status
    }
}

#[cfg(test)]
mod tests {
    use super::{lexical, parse_mode};

    #[test]
    fn lexical_paths() {
        assert_eq!(lexical(b"/a/./b/../c/"), b"/a/c");
        assert_eq!(lexical(b"/.."), b"/");
        assert_eq!(lexical(b"/"), b"/");
    }

    #[test]
    fn modes() {
        assert_eq!(parse_mode("755", 0o644, false), Some(0o755));
        assert_eq!(parse_mode("u+x", 0o644, false), Some(0o744));
        assert_eq!(parse_mode("+x", 0o644, false), Some(0o755));
        assert_eq!(parse_mode("go-r", 0o644, false), Some(0o600));
        assert_eq!(parse_mode("a=r", 0o755, false), Some(0o444));
        assert_eq!(parse_mode("u=rwx,g=rx,o=", 0o600, false), Some(0o750));
        assert_eq!(parse_mode("a+X", 0o644, true), Some(0o755));
        assert_eq!(parse_mode("a+X", 0o644, false), Some(0o644));
        assert_eq!(parse_mode("u+s", 0o755, false), Some(0o4755));
        assert_eq!(parse_mode("q+x", 0o644, false), None);
        assert_eq!(parse_mode("99", 0o644, false), None);
        assert_eq!(parse_mode("", 0o644, false), None);
    }
}
