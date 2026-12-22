//! A shell for each kind of filesystem terrarium simulates, each over its own
//! staged filesystem on top of an in-memory one, for the shell page to drive:
//! Linux, macOS and Windows. One of them is in front at a time.
//!
//! Each shell keeps its own current directory, environment and history.
//! Everything that is done to its filesystem is staged: [`Shell::changes`]
//! says what, `apply` makes it the base and `reset` throws it away.

mod changes;
mod parse;
mod text;
mod unix;
mod windows;

use std::io;

use terrarium::Clock;

pub use self::changes::{Body, Change, ChangeKind};

/// Where output went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Some of what a command line printed. Lines end with `\n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub stream: Stream,
    pub text: String,
}

/// What running a command line did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// What it printed, in order, after the screen was cleared if it was.
    pub chunks: Vec<Chunk>,
    /// Whether the screen is to be cleared before showing it.
    pub clear: bool,
    /// The exit status of the last command that ran.
    pub status: u8,
}

#[cfg(test)]
impl Output {
    /// Everything that was printed, of both streams.
    pub fn text(&self) -> String {
        self.chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect()
    }

    /// What was printed to `stream`.
    pub fn stream(&self, stream: Stream) -> String {
        self.chunks
            .iter()
            .filter(|chunk| chunk.stream == stream)
            .map(|chunk| chunk.text.as_str())
            .collect()
    }
}

/// What a word being typed could be completed to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completions {
    /// Where in the line, in bytes, the text that each candidate replaces
    /// starts. It ends at the caret.
    pub start: usize,
    /// What could be put there, in order. A directory ends with its
    /// separator.
    pub candidates: Vec<String>,
}

/// Which of the shells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Os {
    /// A shell like bash on Linux.
    #[default]
    Linux,
    /// A shell like zsh on macOS, on APFS.
    Macos,
    /// A shell like `cmd.exe` on Windows, on NTFS.
    Windows,
}

impl Os {
    /// Every shell there is, in the order they are offered.
    pub const ALL: [Os; 3] = [Os::Linux, Os::Macos, Os::Windows];
}

/// Every shell, one of which is in front.
pub struct Shell {
    linux: unix::World,
    macos: unix::World,
    windows: windows::World,
    os: Os,
    width: usize,
}

impl Shell {
    /// Every shell at a time that only moves by a nanosecond with each change:
    /// 2026-12-17 03:32:04.
    #[cfg(test)]
    pub fn new() -> Self {
        let clock = Clock::manual();
        let since = std::time::Duration::from_secs(1_797_478_324);
        clock.advance(since).unwrap();
        Self::with_clock(&clock)
    }

    /// Every shell, each over its base, with nothing staged. They all go by
    /// `clock`.
    pub fn with_clock(clock: &Clock) -> Self {
        Self {
            linux: unix::World::new(unix::System::Linux, clock),
            macos: unix::World::new(unix::System::Macos, clock),
            windows: windows::World::new(clock),
            os: Os::Linux,
            width: 80,
        }
    }

    /// Which shell is in front.
    pub fn os(&self) -> Os {
        self.os
    }

    /// Bring a shell to the front. Each keeps its own filesystem, directory,
    /// environment and history while another one is in front.
    pub fn switch(&mut self, os: Os) {
        self.os = os;
    }

    /// Set how many columns the terminal has, for listings laid out in
    /// columns.
    pub fn set_width(&mut self, width: usize) {
        self.width = width.max(1);
    }

    /// What the shell prompts with.
    pub fn prompt(&self) -> String {
        match self.os {
            Os::Linux => self.linux.prompt(),
            Os::Macos => self.macos.prompt(),
            Os::Windows => self.windows.prompt(),
        }
    }

    /// Run a command line.
    pub fn run(&mut self, line: &str) -> Output {
        let mut io = Io::new(self.width);
        let status = match self.os {
            Os::Linux => self.linux.run(line, &mut io),
            Os::Macos => self.macos.run(line, &mut io),
            Os::Windows => self.windows.run(line, &mut io),
        };
        io.finish(status)
    }

    /// What the word at `caret` (a byte offset into `line`) could be.
    pub fn complete(&self, line: &str, caret: usize) -> Completions {
        match self.os {
            Os::Linux => self.linux.complete(line, caret),
            Os::Macos => self.macos.complete(line, caret),
            Os::Windows => self.windows.complete(line, caret),
        }
    }

    /// What is staged in the shell in front, in order.
    ///
    /// # Errors
    ///
    /// When something that is staged or below it can't be read.
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        match self.os {
            Os::Linux => self.linux.changes(),
            Os::Macos => self.macos.changes(),
            Os::Windows => self.windows.changes(),
        }
    }

    /// The command lines that were run in the shell in front, oldest first.
    pub fn history(&self) -> &[String] {
        match self.os {
            Os::Linux => self.linux.history(),
            Os::Macos => self.macos.history(),
            Os::Windows => self.windows.history(),
        }
    }
}

/// Where a command's output goes while it runs.
pub(crate) struct Io {
    chunks: Vec<(Stream, Vec<u8>)>,
    /// Standard output that goes to a file rather than the screen.
    captured: Option<Vec<u8>>,
    clear: bool,
    width: usize,
}

impl Io {
    fn new(width: usize) -> Self {
        Self {
            chunks: Vec::new(),
            captured: None,
            clear: false,
            width,
        }
    }

    pub(crate) fn width(&self) -> usize {
        self.width
    }

    pub(crate) fn out(&mut self, data: &[u8]) {
        if let Some(captured) = &mut self.captured {
            captured.extend_from_slice(data);
            return;
        }

        self.push(Stream::Stdout, data);
    }

    pub(crate) fn line(&mut self, text: &str) {
        self.out(text.as_bytes());
        self.out(b"\n");
    }

    pub(crate) fn error(&mut self, text: &str) {
        self.push(Stream::Stderr, text.as_bytes());
        self.push(Stream::Stderr, b"\n");
    }

    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
        self.clear = true;
    }

    /// Send standard output to a buffer until [`Self::release`].
    pub(crate) fn capture(&mut self) {
        self.captured = Some(Vec::new());
    }

    pub(crate) fn release(&mut self) -> Vec<u8> {
        self.captured.take().unwrap_or_default()
    }

    fn push(&mut self, stream: Stream, data: &[u8]) {
        if data.is_empty() {
            return;
        }

        if let Some((last, buffer)) = self.chunks.last_mut()
            && *last == stream
        {
            buffer.extend_from_slice(data);
            return;
        }

        self.chunks.push((stream, data.to_vec()));
    }

    fn finish(self, status: u8) -> Output {
        let chunks = self
            .chunks
            .into_iter()
            .map(|(stream, data)| Chunk {
                stream,
                text: String::from_utf8_lossy(&data).into_owned(),
            })
            .collect();

        Output {
            chunks,
            clear: self.clear,
            status,
        }
    }
}

#[cfg(test)]
mod tests;
