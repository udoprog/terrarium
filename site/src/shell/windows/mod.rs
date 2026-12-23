//! A shell like `cmd.exe` over a [`windows::Staged`] on top of a
//! [`windows::Memory`].

mod base;
mod commands;

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Write};

use terrarium::windows;
use terrarium::{ChangeKind as Staged, Clock, Contents};

use super::changes::{self, Change, ChangeKind, Entry, Side};
use super::parse::{self, Dialect, TokenKind};
use super::text::{Kind, windows_error};
use super::{Completions, Io};

/// The commands there are, in order.
pub(crate) const COMMANDS: &[&str] = &[
    "apply", "cd", "chdir", "cls", "copy", "del", "diff", "dir", "echo", "erase", "help", "md",
    "mkdir", "mklink", "move", "rd", "ren", "rename", "reset", "rmdir", "set", "status", "tree",
    "type",
];

const SEPARATOR: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;

pub(crate) struct World {
    base: windows::Memory,
    fs: windows::Staged,
    cwd: Vec<u16>,
    /// By their names in upper case, as `cmd.exe` looks them up, with the
    /// name as it was written.
    env: BTreeMap<String, (String, String)>,
    history: Vec<String>,
    errorlevel: u32,
}

impl World {
    pub(crate) fn new(clock: &Clock) -> Self {
        // Building the base only fails if it is written wrong, which the tests
        // catch; an empty filesystem is still a shell.
        let base = base::build(clock).unwrap_or_default();
        let fs = windows::Staged::new(base.clone());

        let mut world = Self {
            base,
            fs,
            cwd: units(base::HOME),
            env: BTreeMap::new(),
            history: Vec::new(),
            errorlevel: 0,
        };

        for (name, value) in [
            ("COMPUTERNAME", "TERRARIUM"),
            ("HOMEDRIVE", "C:"),
            ("HOMEPATH", r"\Users\guest"),
            ("OS", "Windows_NT"),
            ("Path", r"C:\Windows\system32;C:\Windows"),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
            ("ProgramFiles", r"C:\Program Files"),
            ("PROMPT", "$P$G"),
            ("SystemRoot", r"C:\Windows"),
            ("TEMP", r"C:\Users\guest\AppData\Local\Temp"),
            ("USERNAME", "guest"),
            ("USERPROFILE", base::HOME),
            ("windir", r"C:\Windows"),
        ] {
            world.set_var(name, value);
        }

        world
    }

    pub(crate) fn prompt(&self) -> String {
        format!("{}>", show(&self.cwd))
    }

    pub(crate) fn history(&self) -> &[String] {
        &self.history
    }

    fn var(&self, name: &str) -> Option<String> {
        if let Some((_, value)) = self.env.get(&name.to_uppercase()) {
            return Some(value.clone());
        }

        match name.to_uppercase().as_str() {
            "CD" => Some(show(&self.cwd)),
            "ERRORLEVEL" => Some(self.errorlevel.to_string()),
            _ => None,
        }
    }

    fn set_var(&mut self, name: &str, value: &str) {
        let key = name.to_uppercase();

        if value.is_empty() {
            self.env.remove(&key);
        } else {
            self.env
                .insert(key, (String::from(name), String::from(value)));
        }
    }

    pub(crate) fn run(&mut self, line: &str, io: &mut Io) -> u8 {
        if !line.trim().is_empty() {
            self.history.push(String::from(line));
            self.run_line(line, io);
        }

        u8::try_from(self.errorlevel).unwrap_or(u8::MAX)
    }

    fn run_line(&mut self, line: &str, io: &mut Io) {
        let commands = match parse::parse(line, Dialect::Windows, &|_| None) {
            Ok(commands) => commands,
            Err(error) => {
                io.error(&error);
                self.errorlevel = 255;
                return;
            }
        };

        for command in commands {
            let skip = match command.when {
                parse::When::Always => false,
                parse::When::Succeeded => self.errorlevel != 0,
                parse::When::Failed => self.errorlevel == 0,
            };

            if skip {
                continue;
            }

            // Read again as it runs, so that what it names is what the
            // commands before it left.
            let text = line.get(command.span.clone()).unwrap_or_default();
            let parsed = parse::parse(text, Dialect::Windows, &|name| self.var(name));

            let Some(command) = parsed.ok().and_then(|commands| commands.into_iter().next()) else {
                continue;
            };

            self.errorlevel = self.command(&command, text, io);
        }
    }

    fn command(&mut self, command: &parse::Command, text: &str, io: &mut Io) -> u32 {
        let words: Vec<String> = command.words.iter().map(|word| word.text.clone()).collect();

        let Some((name, args)) = words.split_first() else {
            return 0;
        };

        let Some(redirect) = &command.redirect else {
            return self.builtin(name, args, text, io);
        };

        let path = self.path(&redirect.path);
        let mut options = windows::OpenOptions::new();
        options.write(true).create(true);

        if redirect.append {
            options.append(true);
        } else {
            options.truncate(true);
        }

        let mut file = match self.fs.open_with(&path, &options) {
            Ok(file) => file,
            Err(error) => {
                io.error(&self.error(&path, &error));
                return 1;
            }
        };

        io.capture();
        let status = self.builtin(name, args, text, io);
        let data = io.release();

        if let Err(error) = file.write_all(&data) {
            io.error(&windows_error(&error));
            return 1;
        }

        status
    }

    fn builtin(&mut self, name: &str, args: &[String], text: &str, io: &mut Io) -> u32 {
        let lower = name.to_lowercase();

        if lower.starts_with("echo.") {
            return self.echo(text, true, io);
        }

        match lower.as_str() {
            "apply" => self.apply(io),
            "cd" | "chdir" => self.cd(args, io),
            "cls" => {
                io.clear();
                0
            }
            "copy" => self.copy(args, io),
            "del" | "erase" => self.del(args, io),
            "diff" => self.diff(io),
            "dir" => self.dir(args, io),
            "echo" => self.echo(text, false, io),
            "help" => {
                io.out(HELP.as_bytes());
                0
            }
            "md" | "mkdir" => self.mkdir(args, io),
            "mklink" => self.mklink(args, io),
            "move" => self.mv(args, io),
            "rd" | "rmdir" => self.rmdir(args, io),
            "ren" | "rename" => self.ren(args, io),
            "reset" => self.reset(io),
            "set" => self.set(args, io),
            "status" => self.status_command(io),
            "tree" => self.tree(args, io),
            "type" => self.type_command(args, io),
            _ if is_drive(name) => self.drive(name, io),
            _ => {
                io.error(&format!(
                    "'{name}' is not recognized as an internal or external command,\n\
                     operable program or batch file."
                ));
                9009
            }
        }
    }

    /// `echo`, which prints the rest of its line as it is written, quotes
    /// and all. `echo.` prints what follows the dot, even if that is nothing.
    fn echo(&self, text: &str, dotted: bool, io: &mut Io) -> u32 {
        let Ok(tokens) = parse::lex(text, Dialect::Windows, &|_| None, true) else {
            return 1;
        };

        let Some(first) = tokens.first() else {
            return 0;
        };

        // Everything after `echo` and a space or `echo.`, without the
        // redirection.
        let mut raw = String::new();
        let mut at = if dotted {
            first.span.start.saturating_add(5)
        } else {
            first.span.end
        };
        let mut tokens = tokens.iter().skip(1);

        while let Some(token) = tokens.next() {
            if matches!(token.kind, TokenKind::Redirect { .. }) {
                raw.push_str(text.get(at..token.span.start).unwrap_or_default());
                at = tokens.next().map_or(text.len(), |target| target.span.end);
            }
        }

        raw.push_str(text.get(at..).unwrap_or_default());

        let mut chars = raw.chars();
        let raw = match chars.next() {
            Some(c) if c.is_whitespace() && !dotted => chars.as_str(),
            _ => raw.as_str(),
        };

        let raw = raw.trim_end();

        if raw.is_empty() && !dotted {
            io.line("ECHO is on.");
        } else {
            io.line(&parse::verbatim(raw, &|name| self.var(name)));
        }

        0
    }

    fn drive(&self, name: &str, io: &mut Io) -> u32 {
        let wanted = units(name);

        if self.cwd.first().map(upper) == wanted.first().map(upper) {
            return 0;
        }

        io.error("The system cannot find the drive specified.");
        1
    }

    fn set(&mut self, args: &[String], io: &mut Io) -> u32 {
        let arg = args.join(" ");

        if let Some((name, value)) = arg.split_once('=') {
            if name.is_empty() {
                io.error("The syntax of the command is incorrect.");
                return 1;
            }

            self.set_var(name, value);
            return 0;
        }

        let prefix = arg.to_uppercase();
        let mut found = false;

        for (key, (name, value)) in &self.env {
            if key.starts_with(&prefix) {
                io.line(&format!("{name}={value}"));
                found = true;
            }
        }

        if found {
            return 0;
        }

        io.error(&format!("Environment variable {arg} not defined"));
        1
    }

    /// Where `arg` is, from the root of its drive, with `.` and `..` worked
    /// out from the names alone as Windows does.
    fn path(&self, arg: &str) -> Vec<u16> {
        let arg: Vec<u16> = arg
            .encode_utf16()
            .map(|unit| if unit == SLASH { SEPARATOR } else { unit })
            .collect();

        if arg.starts_with(&[SEPARATOR, SEPARATOR]) {
            return arg;
        }

        let drive: Vec<u16> = self.cwd.get(..2).unwrap_or_default().to_vec();

        let full = if is_drive_units(&arg) {
            let rest = arg.get(2..).unwrap_or_default();

            if rest.first() == Some(&SEPARATOR) {
                arg.clone()
            } else if arg.first().map(upper) == drive.first().map(upper) {
                join(&self.cwd, rest)
            } else {
                let mut full = arg.get(..2).unwrap_or_default().to_vec();
                full.push(SEPARATOR);
                full.extend_from_slice(rest);
                full
            }
        } else if arg.first() == Some(&SEPARATOR) {
            let mut full = drive;
            full.extend_from_slice(&arg);
            full
        } else {
            join(&self.cwd, &arg)
        };

        normalize(&full)
    }

    /// `path` with each name in it written the way it is in the filesystem,
    /// rather than the way it was typed.
    fn cased(&self, path: &[u16]) -> Vec<u16> {
        let (root, names) = split(path);
        let mut out: Vec<u16> = root.iter().map(|&unit| upper(&unit)).collect();
        out.push(SEPARATOR);

        for name in names {
            let found = self.fs.read_dir(&out).ok().and_then(|entries| {
                entries
                    .filter_map(Result::ok)
                    .find(|entry| same_name(entry.file_name(), name))
                    .map(|entry| entry.file_name().to_vec())
            });

            out = join(&out, found.as_deref().unwrap_or(name));
        }

        out
    }

    /// What `cmd.exe` says went wrong with `path`, telling a missing file from
    /// a missing directory leading to it.
    fn error(&self, path: &[u16], error: &io::Error) -> String {
        if error.kind() == ErrorKind::NotFound
            && let Some(parent) = parent(path)
            && !self.is_dir(&parent)
        {
            return String::from("The system cannot find the path specified.");
        }

        windows_error(error)
    }

    pub(crate) fn complete(&self, line: &str, caret: usize) -> Completions {
        let Some(before) = line.get(..caret) else {
            return Completions::default();
        };

        let Ok(tokens) = parse::lex(before, Dialect::Windows, &|name| self.var(name), true) else {
            return Completions::default();
        };

        let typing = tokens
            .last()
            .filter(|token| token.span.end == caret && matches!(token.kind, TokenKind::Word(_)));

        let (start, text, previous) = match typing {
            Some(token) => {
                let TokenKind::Word(word) = &token.kind else {
                    return Completions::default();
                };

                let previous = tokens.len().checked_sub(2).and_then(|n| tokens.get(n));
                (token.span.start, word.text.clone(), previous)
            }
            None => (caret, String::new(), tokens.last()),
        };

        let command = match previous.map(|token| &token.kind) {
            None | Some(TokenKind::Then | TokenKind::And | TokenKind::Or) => true,
            Some(TokenKind::Word(_) | TokenKind::Redirect { .. }) => false,
        };

        let candidates = if command {
            let text = text.to_lowercase();

            COMMANDS
                .iter()
                .filter(|name| name.starts_with(&text))
                .map(|name| format!("{name} "))
                .collect()
        } else {
            self.complete_path(&text)
        };

        Completions { start, candidates }
    }

    fn complete_path(&self, text: &str) -> Vec<String> {
        let (dir, prefix) = match text.rfind(['\\', '/']) {
            Some(at) => text.split_at(at.saturating_add(1)),
            None => ("", text),
        };

        let listed = if dir.is_empty() {
            self.cwd.clone()
        } else {
            self.path(dir)
        };

        let Ok(entries) = self.fs.read_dir(&listed) else {
            return Vec::new();
        };

        let prefix = prefix.to_uppercase();

        let mut candidates: Vec<(String, String)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = String::from_utf16(entry.file_name()).ok()?;

                if !name.to_uppercase().starts_with(&prefix) {
                    return None;
                }

                let is_dir = self.is_dir(entry.path().as_wide());
                let path = format!("{dir}{name}");
                let quote = path.contains([' ', '&', '^', '%', '(', ')', ',', ';', '=']);

                let candidate = match (quote, is_dir) {
                    (true, true) => format!("\"{path}\\\""),
                    (true, false) => format!("\"{path}\" "),
                    (false, true) => format!("{path}\\"),
                    (false, false) => format!("{path} "),
                };

                Some((name.to_uppercase(), candidate))
            })
            .collect();

        candidates.sort();
        candidates
            .into_iter()
            .map(|(_, candidate)| candidate)
            .collect()
    }

    pub(crate) fn changes(&self) -> io::Result<Vec<Change>> {
        let mut out = Vec::new();

        for change in self.fs.changes()? {
            let mut before = change.before.as_ref().map(side).transpose()?;

            // What was moved is compared with where it came from, unless
            // it replaced something.
            if before.is_none()
                && let Staged::Moved(from) = &change.change
            {
                before = Some(self.original(from.as_wide())?);
            }

            let after = change.after.as_ref().map(side).transpose()?;

            let kind = match change.change {
                Staged::Created => ChangeKind::Added,
                Staged::Removed => ChangeKind::Removed,
                Staged::Moved(from) => ChangeKind::Moved { from: show(&from) },
                Staged::Changed => match (&before, &after) {
                    (Some(before), Some(after)) => changes::changed(before, after),
                    _ => ChangeKind::Modified,
                },
            };

            out.push(Change {
                path: show(&change.path),
                kind,
                before: before.map(|(entry, _)| entry),
                after: after.map(|(entry, _)| entry),
            });
        }

        Ok(out)
    }

    /// What is at `path` in the base, below everything that is staged.
    fn original(&self, path: &[u16]) -> io::Result<(Entry, Option<Vec<u8>>)> {
        let metadata = self.base.symlink_metadata(path)?;
        changes::entry(&Side {
            kind: Kind::from(metadata.file_type()),
            len: metadata.len(),
            mode: None,
            open: &|| self.base.open(path),
            target: &|| self.base.read_link(path).map(|target| show(&target)),
        })
    }

    fn status_command(&self, io: &mut Io) -> u32 {
        match self.changes() {
            Ok(changes) => {
                io.out(changes::status(&changes).as_bytes());
                0
            }
            Err(error) => {
                io.error(&windows_error(&error));
                1
            }
        }
    }

    fn diff(&self, io: &mut Io) -> u32 {
        match self.changes() {
            Ok(changes) => {
                io.out(changes::diff(&changes).as_bytes());
                0
            }
            Err(error) => {
                io.error(&windows_error(&error));
                1
            }
        }
    }

    fn apply(&mut self, io: &mut Io) -> u32 {
        let count = self.fs.operations().len();

        match self.fs.apply() {
            Ok(()) => {
                let s = if count == 1 { "" } else { "s" };
                io.line(&format!("applied {count} operation{s}"));
                0
            }
            Err(error) => {
                io.error(&format!("apply: {error}: {}", error.reason));
                self.leave_missing(io);
                1
            }
        }
    }

    fn reset(&mut self, io: &mut Io) -> u32 {
        self.fs = windows::Staged::new(self.base.clone());
        self.leave_missing(io);
        0
    }

    /// Go up from the current directory until it is one that is there.
    fn leave_missing(&mut self, io: &mut Io) {
        let mut cwd = self.cwd.clone();

        while !self.is_dir(&cwd) {
            let Some(up) = parent(&cwd) else {
                break;
            };

            cwd = up;
        }

        if cwd != self.cwd {
            io.error(&format!(
                "{} is gone, now in {}",
                show(&self.cwd),
                show(&cwd)
            ));
            self.cwd = cwd;
        }
    }

    fn is_dir(&self, path: &[u16]) -> bool {
        self.fs
            .metadata(path)
            .is_ok_and(|metadata| metadata.is_dir())
    }
}

fn side(contents: &Contents<windows::PathBuf>) -> io::Result<(Entry, Option<Vec<u8>>)> {
    let metadata = contents.metadata();
    changes::entry(&Side {
        kind: Kind::from(metadata.file_type()),
        len: metadata.len(),
        mode: None,
        open: &|| contents.open(),
        target: &|| contents.target().map(|target| show(&target)),
    })
}

/// A path for showing it.
pub(crate) fn show(path: impl AsRef<[u16]>) -> String {
    String::from_utf16_lossy(path.as_ref())
}

pub(crate) fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Something in a directory.
pub(crate) fn join(dir: &[u16], name: &[u16]) -> Vec<u16> {
    let mut path = dir.to_vec();

    if !path.ends_with(&[SEPARATOR]) {
        path.push(SEPARATOR);
    }

    path.extend_from_slice(name);
    path
}

/// A unit in upper case, if it is an ASCII letter.
fn upper(unit: &u16) -> u16 {
    u8::try_from(*unit).map_or(*unit, |byte| u16::from(byte.to_ascii_uppercase()))
}

/// Whether two names are the same one, as Windows compares them.
pub(crate) fn same_name(a: &[u16], b: &[u16]) -> bool {
    show(a).to_uppercase() == show(b).to_uppercase()
}

/// Whether `name` is a drive, like `C:`.
fn is_drive(name: &str) -> bool {
    let units = units(name);
    units.len() == 2 && is_drive_units(&units)
}

fn is_drive_units(path: &[u16]) -> bool {
    matches!(path, [letter, colon, ..]
        if *colon == COLON && u8::try_from(*letter).is_ok_and(|letter| letter.is_ascii_alphabetic()))
}

/// The root of a path, like `C:`, and the names after it.
fn split(path: &[u16]) -> (&[u16], Vec<&[u16]>) {
    let root_len = if is_drive_units(path) { 2 } else { 0 };
    let (root, rest) = path.split_at(root_len.min(path.len()));
    let names = rest
        .split(|&unit| unit == SEPARATOR)
        .filter(|name| !name.is_empty())
        .collect();
    (root, names)
}

/// `path` with `.` and `..` worked out.
fn normalize(path: &[u16]) -> Vec<u16> {
    let (root, names) = split(path);
    let mut parts: Vec<&[u16]> = Vec::new();

    for name in names {
        match name {
            [0x2e] => {}
            [0x2e, 0x2e] => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }

    let mut out = root.to_vec();

    for part in &parts {
        out.push(SEPARATOR);
        out.extend_from_slice(part);
    }

    if parts.is_empty() {
        out.push(SEPARATOR);
    }

    out
}

/// The directory that `path` is in, unless it is a root.
pub(crate) fn parent(path: &[u16]) -> Option<Vec<u16>> {
    let (root, mut names) = split(path);
    names.pop()?;

    let mut out = root.to_vec();

    for name in &names {
        out.push(SEPARATOR);
        out.extend_from_slice(name);
    }

    if names.is_empty() {
        out.push(SEPARATOR);
    }

    Some(out)
}

/// The last name in `path`.
pub(crate) fn file_name(path: &[u16]) -> &[u16] {
    split(path).1.pop().unwrap_or_default()
}

const HELP: &str = r#"Everything here is staged on top of an in-memory filesystem, where
names are the same whatever their case.

  CD [path]                  where you are, and going elsewhere
  DIR [/B] [/W] [path]       what is in a directory, or what matches a pattern
  TREE [/F] [path]           the directories below one, and /F their files
  TYPE file...               what is in files
  ECHO text [> file]         printing, or writing to a file (>> appends)
  COPY [/Y] from [to]        copying files, always replacing those there are
  MOVE from to               moving files and directories
  REN path name              renaming
  DEL [/Q] path...           deleting files, or the files in a directory
  MD path...                 making directories
  RD [/S] [/Q] path...       removing directories, /S with all in them
  MKLINK [/D | /H] link to   linking, /D to a directory, /H a hard link
  SET [name[=value]]         the environment, used as %name%
  CLS, HELP

  STATUS                     what is staged, one line per path
  DIFF                       what is staged, as a diff
  APPLY                      make what is staged the new base
  RESET                      throw away what is staged

Commands run one after another with `&`, `&&` and `||`, and `*` and `?`
match names in DIR, TYPE, COPY, MOVE and DEL.
"#;
