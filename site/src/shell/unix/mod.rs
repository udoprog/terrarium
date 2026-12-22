//! A shell like bash on Linux, or like zsh on macOS, over a [`unix::Staged`]
//! on top of a [`unix::Memory`].

mod base;
mod commands;

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::UNIX_EPOCH;

use terrarium::unix;
use terrarium::{ChangeKind as Staged, Clock, Contents, Kind};

use super::changes::{self, Change, ChangeKind, Entry, Side};
use super::parse::{self, Dialect, TokenKind, Word};
use super::text::{unix_error, wildcard};
use super::{Completions, Io};

/// The commands there are, in order.
pub(crate) const COMMANDS: &[&str] = &[
    "apply", "cat", "cd", "chmod", "clear", "cp", "diff", "echo", "env", "export", "find", "head",
    "help", "history", "ln", "ls", "mkdir", "mv", "pwd", "readlink", "reset", "rm", "rmdir",
    "stat", "status", "tail", "touch", "tree", "wc",
];

/// Which Unix a shell is like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum System {
    /// Linux, with bash, over [`unix::Memory::new`].
    Linux,
    /// macOS, with zsh, over [`unix::Memory::new_apfs`].
    Macos,
}

impl System {
    pub(crate) fn home(self) -> &'static [u8] {
        match self {
            System::Linux => b"/home/guest",
            System::Macos => b"/Users/guest",
        }
    }

    /// The group of what `user` owns.
    fn group(self, user: &str) -> &str {
        match (self, user) {
            (System::Linux, _) => user,
            (System::Macos, "root") => "wheel",
            (System::Macos, _) => "staff",
        }
    }
}

pub(crate) struct World {
    system: System,
    base: unix::Memory,
    fs: unix::Staged,
    cwd: Vec<u8>,
    env: BTreeMap<String, String>,
    history: Vec<String>,
    status: u8,
}

impl World {
    pub(crate) fn new(system: System, clock: &Clock) -> Self {
        // Building the base only fails if it is written wrong, which the tests
        // catch; an empty filesystem is still a shell.
        let base = base::build(system, clock).unwrap_or_default();
        let fs = unix::Staged::new(base.clone());
        let home = show(system.home());

        let env: &[(&str, &str)] = match system {
            System::Linux => &[
                ("HOSTNAME", "terrarium"),
                ("LANG", "C.UTF-8"),
                ("PATH", "/usr/bin:/bin"),
                ("SHELL", "/bin/bash"),
            ],
            System::Macos => &[
                ("LANG", "en_US.UTF-8"),
                ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
                ("SHELL", "/bin/zsh"),
                ("TMPDIR", "/private/tmp/"),
            ],
        };

        let mut env: BTreeMap<String, String> = env
            .iter()
            .map(|(name, value)| (String::from(*name), String::from(*value)))
            .collect();

        for name in ["HOME", "OLDPWD", "PWD"] {
            env.insert(String::from(name), home.clone());
        }

        env.insert(String::from("USER"), String::from("guest"));

        Self {
            system,
            base,
            fs,
            cwd: system.home().to_vec(),
            env,
            history: Vec::new(),
            status: 0,
        }
    }

    /// What the shell prompts with: bash's `\u@\h:\w\$` on Linux, and zsh's
    /// `%n@%m %1~ %#` on macOS, which only shows the last name of where it is.
    pub(crate) fn prompt(&self) -> String {
        let dir = self.tilde(&self.cwd);

        match self.system {
            System::Linux => format!("guest@terrarium:{dir}$ "),
            System::Macos => {
                let last = match dir.rsplit_once('/') {
                    Some((_, last)) if !last.is_empty() => last,
                    _ => &dir,
                };

                format!("guest@terrarium {last} % ")
            }
        }
    }

    /// An error from the shell itself, or from its `builtin`, about `subject`,
    /// as bash or zsh words it.
    fn shell_error(&self, builtin: Option<&str>, subject: Option<&str>, text: &str) -> String {
        let mut out = String::new();

        match self.system {
            System::Linux => {
                out.push_str("bash: ");

                for part in builtin.into_iter().chain(subject) {
                    out.push_str(part);
                    out.push_str(": ");
                }

                out.push_str(text);
            }
            System::Macos => {
                out.push_str(builtin.unwrap_or("zsh"));
                out.push_str(": ");

                // zsh starts what the system says an error is in lower case.
                let mut chars = text.chars();

                if let Some(first) = chars.next() {
                    out.extend(first.to_lowercase());
                    out.push_str(chars.as_str());
                }

                if let Some(subject) = subject {
                    out.push_str(": ");
                    out.push_str(subject);
                }
            }
        }

        out
    }

    pub(crate) fn history(&self) -> &[String] {
        &self.history
    }

    /// A path with the home directory written as `~`.
    fn tilde(&self, path: &[u8]) -> String {
        let home = self.var("HOME").unwrap_or_default();
        let path = show(path);

        match path.strip_prefix(&home) {
            Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
                format!("~{rest}")
            }
            _ => path,
        }
    }

    fn var(&self, name: &str) -> Option<String> {
        match name {
            "?" => Some(self.status.to_string()),
            _ => self.env.get(name).cloned(),
        }
    }

    pub(crate) fn run(&mut self, line: &str, io: &mut Io) -> u8 {
        if line.trim().is_empty() {
            return self.status;
        }

        self.history.push(String::from(line));

        let commands = match parse::parse(line, Dialect::Unix, &|_| None) {
            Ok(commands) => commands,
            Err(error) => {
                io.error(&self.shell_error(None, None, &error.to_string()));
                self.status = 2;
                return self.status;
            }
        };

        for command in commands {
            let skip = match command.when {
                parse::When::Always => false,
                parse::When::Succeeded => self.status != 0,
                parse::When::Failed => self.status == 0,
            };

            if skip {
                continue;
            }

            // Read again as it runs, so that what it names is what the
            // commands before it left.
            let text = line.get(command.span.clone()).unwrap_or_default();
            let parsed = parse::parse(text, Dialect::Unix, &|name| self.var(name));

            let Some(command) = parsed.ok().and_then(|commands| commands.into_iter().next()) else {
                continue;
            };

            self.status = self.command(&command, io);
        }

        self.status
    }

    fn command(&mut self, command: &parse::Command, io: &mut Io) -> u8 {
        let words = self.expand(&command.words);

        let Some((name, args)) = words.split_first() else {
            return 0;
        };

        let Some(redirect) = &command.redirect else {
            return self.builtin(name, args, io);
        };

        let path = self.path(&redirect.path);
        let mut options = unix::OpenOptions::new();
        options.write(true).create(true);

        if redirect.append {
            options.append(true);
        } else {
            options.truncate(true);
        }

        let mut file = match self.fs.open_with(&path, &options) {
            Ok(file) => file,
            Err(error) => {
                io.error(&self.shell_error(None, Some(&redirect.path), &unix_error(&error)));
                return 1;
            }
        };

        io.capture();
        let status = self.builtin(name, args, io);
        let data = io.release();

        if let Err(error) = file.write_all(&data) {
            io.error(&self.shell_error(None, Some(&redirect.path), &unix_error(&error)));
            return 1;
        }

        status
    }

    fn builtin(&mut self, name: &str, args: &[String], io: &mut Io) -> u8 {
        match name {
            "apply" => self.apply(io),
            "cat" => self.cat(args, io),
            "cd" => self.cd(args, io),
            "chmod" => self.chmod(args, io),
            "clear" => {
                io.clear();
                0
            }
            "cp" => self.cp(args, io),
            "diff" => self.diff(io),
            "echo" => echo(args, io),
            "env" => {
                for (name, value) in &self.env {
                    io.line(&format!("{name}={value}"));
                }

                0
            }
            "export" => self.export(args, io),
            "find" => self.find(args, io),
            "head" => self.head_tail(true, args, io),
            "help" => help(io),
            "history" => {
                for (n, line) in self.history.iter().enumerate() {
                    io.line(&format!("{:>5}  {line}", n.saturating_add(1)));
                }

                0
            }
            "ln" => self.ln(args, io),
            "ls" => self.ls(args, io),
            "mkdir" => self.mkdir(args, io),
            "mv" => self.mv(args, io),
            "pwd" => {
                io.line(&show(&self.cwd));
                0
            }
            "readlink" => self.readlink(args, io),
            "reset" => self.reset(io),
            "rm" => self.rm(args, io),
            "rmdir" => self.rmdir(args, io),
            "stat" => self.stat(args, io),
            "status" => self.status_command(io),
            "tail" => self.head_tail(false, args, io),
            "touch" => self.touch(args, io),
            "tree" => self.tree(args, io),
            "wc" => self.wc(args, io),
            _ => {
                io.error(&self.shell_error(None, Some(name), "command not found"));
                127
            }
        }
    }

    /// The time that the shell's clock is at, in nanoseconds since the epoch.
    fn now(&self) -> i64 {
        self.base
            .clock()
            .time()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_nanos()).ok())
            .unwrap_or_default()
    }

    /// Where `arg` is, from the root.
    fn path(&self, arg: &str) -> Vec<u8> {
        if arg.starts_with('/') || arg.is_empty() {
            return arg.as_bytes().to_vec();
        }

        let mut path = self.cwd.clone();

        if !path.ends_with(b"/") {
            path.push(b'/');
        }

        path.extend_from_slice(arg.as_bytes());
        path
    }

    /// Words with the patterns among them replaced by what they match, like
    /// bash does. A pattern that matches nothing is left as it is.
    fn expand(&self, words: &[Word]) -> Vec<String> {
        let mut out = Vec::new();

        for word in words {
            if !word.glob {
                out.push(word.text.clone());
                continue;
            }

            let matches = self.glob(&word.text);

            if matches.is_empty() {
                out.push(word.text.clone());
            } else {
                out.extend(matches);
            }
        }

        out
    }

    fn glob(&self, pattern: &str) -> Vec<String> {
        let absolute = pattern.starts_with('/');
        // What has been matched so far, as it is written and as a path.
        let mut found = vec![(
            String::from(if absolute { "/" } else { "" }),
            if absolute {
                b"/".to_vec()
            } else {
                self.cwd.clone()
            },
        )];

        let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();

        for (n, part) in parts.iter().enumerate() {
            let last = n.saturating_add(1) == parts.len();
            let mut next = Vec::new();

            for (written, path) in found {
                let join = |name: &str| {
                    let mut written = written.clone();

                    if !written.is_empty() && !written.ends_with('/') {
                        written.push('/');
                    }

                    written.push_str(name);
                    (written, join(&path, name.as_bytes()))
                };

                if !part.contains(['*', '?']) {
                    let (written, path) = join(part);

                    if last || self.fs.metadata(&path).is_ok() {
                        next.push((written, path));
                    }

                    continue;
                }

                let Ok(entries) = self.fs.read_dir(&path) else {
                    continue;
                };

                let mut names: Vec<String> = entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| String::from_utf8(entry.file_name().to_vec()).ok())
                    .filter(|name| !name.starts_with('.') || part.starts_with('.'))
                    .filter(|name| wildcard(part, name, false))
                    .collect();

                names.sort();
                next.extend(names.iter().map(|name| join(name)));
            }

            found = next;
        }

        if parts.is_empty() {
            return Vec::new();
        }

        let mut found: Vec<String> = found
            .into_iter()
            .filter(|(_, path)| self.fs.symlink_metadata(path).is_ok())
            .map(|(written, _)| written)
            .collect();
        found.sort();
        found
    }

    pub(crate) fn complete(&self, line: &str, caret: usize) -> Completions {
        let Some(before) = line.get(..caret) else {
            return Completions::default();
        };

        let Ok(tokens) = parse::lex(before, Dialect::Unix, &|name| self.var(name), true) else {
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
            COMMANDS
                .iter()
                .filter(|name| name.starts_with(&text))
                .map(|name| format!("{name} "))
                .collect()
        } else {
            let raw = before.get(start..).unwrap_or_default();
            self.complete_path(raw, &text)
        };

        Completions { start, candidates }
    }

    fn complete_path(&self, raw: &str, text: &str) -> Vec<String> {
        let (dir, prefix) = match text.rfind('/') {
            Some(at) => text.split_at(at.saturating_add(1)),
            None => ("", text),
        };

        let listed = self.path(if dir.is_empty() { "." } else { dir });

        let Ok(entries) = self.fs.read_dir(&listed) else {
            return Vec::new();
        };

        let home = self.var("HOME").unwrap_or_default();

        let mut candidates: Vec<(String, String)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = String::from_utf8(entry.file_name().to_vec()).ok()?;

                if !name.starts_with(prefix) || (name.starts_with('.') && !prefix.starts_with('.'))
                {
                    return None;
                }

                let is_dir = self
                    .fs
                    .metadata(entry.path())
                    .is_ok_and(|metadata| metadata.kind() == Kind::Dir);

                let mut candidate = format!("{dir}{name}");

                if raw.starts_with('~')
                    && let Some(rest) = candidate.strip_prefix(&home)
                {
                    candidate = format!("~{rest}");
                }

                let mut candidate = escape(&candidate);

                if is_dir {
                    candidate.push('/');
                } else {
                    candidate.push(' ');
                }

                Some((name, candidate))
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
                before = Some(self.original(from.as_bytes())?);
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
    fn original(&self, path: &[u8]) -> io::Result<(Entry, Option<Vec<u8>>)> {
        let metadata = self.base.symlink_metadata(path)?;
        changes::entry(&Side {
            kind: metadata.kind(),
            len: metadata.len(),
            mode: Some(metadata.mode()),
            open: &|| self.base.open(path),
            target: &|| self.base.read_link(path).map(|target| show(&target)),
        })
    }

    fn status_command(&self, io: &mut Io) -> u8 {
        match self.changes() {
            Ok(changes) => {
                io.out(changes::status(&changes).as_bytes());
                0
            }
            Err(error) => {
                io.error(&format!("status: {}", unix_error(&error)));
                1
            }
        }
    }

    fn diff(&self, io: &mut Io) -> u8 {
        match self.changes() {
            Ok(changes) => {
                io.out(changes::diff(&changes).as_bytes());
                0
            }
            Err(error) => {
                io.error(&format!("diff: {}", unix_error(&error)));
                1
            }
        }
    }

    fn apply(&mut self, io: &mut Io) -> u8 {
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

    fn reset(&mut self, io: &mut Io) -> u8 {
        self.fs = unix::Staged::new(self.base.clone());
        self.leave_missing(io);
        0
    }

    /// Go up from the current directory until it is one that is there.
    fn leave_missing(&mut self, io: &mut Io) {
        let mut cwd = self.cwd.clone();

        while !self.is_dir(&cwd) {
            let Some(at) = cwd.iter().rposition(|&b| b == b'/') else {
                cwd = b"/".to_vec();
                break;
            };

            cwd.truncate(at.max(1));
        }

        if cwd != self.cwd {
            let text = format!("{} is gone, now in {}", show(&self.cwd), show(&cwd));
            io.error(&self.shell_error(None, None, &text));
            self.set_cwd(cwd);
        }
    }

    fn is_dir(&self, path: &[u8]) -> bool {
        self.fs
            .metadata(path)
            .is_ok_and(|metadata| metadata.kind() == Kind::Dir)
    }

    fn set_cwd(&mut self, cwd: Vec<u8>) {
        let old = core::mem::replace(&mut self.cwd, cwd);
        self.env.insert(String::from("OLDPWD"), show(&old));
        self.env.insert(String::from("PWD"), show(&self.cwd));
    }
}

fn side(contents: &Contents<unix::PathBuf>) -> io::Result<(Entry, Option<Vec<u8>>)> {
    let metadata = contents.metadata();
    changes::entry(&Side {
        kind: metadata.kind(),
        len: metadata.len(),
        mode: Some(metadata.mode()),
        open: &|| contents.open(),
        target: &|| contents.target().map(|target| show(&target)),
    })
}

/// A path for showing it.
pub(crate) fn show(path: impl AsRef<[u8]>) -> String {
    String::from_utf8_lossy(path.as_ref()).into_owned()
}

/// Something in a directory.
pub(crate) fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = dir.to_vec();

    if !path.ends_with(b"/") {
        path.push(b'/');
    }

    path.extend_from_slice(name);
    path
}

/// A word written so the shell reads it back as it is.
fn escape(word: &str) -> String {
    let mut out = String::with_capacity(word.len());

    for c in word.chars() {
        if c.is_whitespace() || "'\"\\$&|;<>*?()[]{}`!#".contains(c) {
            out.push('\\');
        }

        out.push(c);
    }

    out
}

fn echo(args: &[String], io: &mut Io) -> u8 {
    let (newline, args) = match args.split_first() {
        Some((first, rest)) if first == "-n" => (false, rest),
        _ => (true, args),
    };

    io.out(args.join(" ").as_bytes());

    if newline {
        io.out(b"\n");
    }

    0
}

fn help(io: &mut Io) -> u8 {
    io.out(HELP.as_bytes());
    0
}

const HELP: &str = "\
Everything here is staged on top of an in-memory filesystem.

  pwd, cd [DIR]              where you are, and going elsewhere
  ls [-laAd1F] [PATH...]     what is in a directory
  tree [DIR]                 what is in a directory, all the way down
  cat FILE...                what is in files
  head/tail [-n N] FILE...   the first or last lines of files
  wc [-lwc] FILE...          counting lines, words and bytes
  find [DIR] [-name PATTERN] [-type f|d|l]
  stat PATH...               all there is to know about something
  echo [-n] TEXT... [> FILE] printing, or writing to a file (>> appends)
  touch FILE...              making empty files, or setting when they were modified
  mkdir [-p] DIR...          making directories
  cp [-r] FROM... TO         copying, replacing what is in files
  mv FROM... TO              moving and renaming
  ln [-s] TARGET [NAME]      linking
  readlink [-f] PATH         where a link points
  chmod MODE PATH...         permission bits, like 755 or u+x
  rm [-rf] PATH...           removing
  rmdir DIR...               removing empty directories
  env, export NAME=VALUE     the environment
  history, clear, help

  status                     what is staged, one line per path
  diff                       what is staged, as a diff
  apply                      make what is staged the new base
  reset                      throw away what is staged

Commands run one after another with `;`, `&&` and `||`.
";
