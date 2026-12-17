//! A Unix shell and a Windows shell, each over its own staged filesystem on top
//! of an in-memory one, for the shell page to drive.
//!
//! Each shell keeps its own current directory, environment and history.
//! Everything that is done to its filesystem is staged: [`Shell::changes`]
//! says what, `apply` makes it the base and `reset` throws it away.

mod changes;
mod parse;
mod text;
mod unix;

use std::io;

pub use self::changes::{Body, Change, ChangeKind, Entry};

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

/// Both shells, one of which is in front.
pub struct Shell {
    unix: unix::World,
    width: usize,
}

impl Default for Shell {
    fn default() -> Self {
        Self::new()
    }
}

impl Shell {
    /// Both shells, each over its base, with nothing staged.
    pub fn new() -> Self {
        Self {
            unix: unix::World::new(),
            width: 80,
        }
    }

    /// Set how many columns the terminal has, for listings laid out in
    /// columns.
    pub fn set_width(&mut self, width: usize) {
        self.width = width.max(1);
    }

    /// What the shell prompts with.
    pub fn prompt(&self) -> String {
        self.unix.prompt()
    }

    /// Run a command line.
    pub fn run(&mut self, line: &str) -> Output {
        let mut io = Io::new(self.width);
        let status = self.unix.run(line, &mut io);
        io.finish(status)
    }

    /// What the word at `caret` (a byte offset into `line`) could be.
    pub fn complete(&self, line: &str, caret: usize) -> Completions {
        self.unix.complete(line, caret)
    }

    /// What is staged, in order.
    ///
    /// # Errors
    ///
    /// When something that is staged or below it can't be read.
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        self.unix.changes()
    }

    /// The command lines that were run, oldest first.
    pub fn history(&self) -> &[String] {
        self.unix.history()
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
