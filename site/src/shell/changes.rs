//! What is staged, in a form for showing it: per path, what happened to it and
//! what it held before and after.

use std::io::{self, Read};

use similar::TextDiff;

use super::text::Kind;

/// Files over this many bytes are not shown as text.
const MOST: u64 = 256 * 1024;

/// What happened to a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    /// What is in it changed.
    Modified,
    /// It was moved here from `from`, and may have changed too.
    Moved {
        from: String,
    },
    /// It is something else now, like a file where there was a directory.
    Retyped,
    /// Only its permission bits or its times changed.
    Metadata,
}

/// What is at a path, on one side of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Dir,
    Text(String),
    /// Not text, or too big to show, with its size.
    Binary(u64),
    /// A symbolic link, and where it points.
    Link(String),
    Other,
}

/// One side of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub body: Body,
    /// Permission bits, which only Unix has.
    pub mode: Option<u32>,
}

/// What is staged to happen to one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The path, for showing; it may be lossy.
    pub path: String,
    pub kind: ChangeKind,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
}

/// What a filesystem says is at one side of a change, to be read into an
/// [`Entry`].
pub(crate) struct Side<'a> {
    pub(crate) kind: Kind,
    pub(crate) len: u64,
    pub(crate) mode: Option<u32>,
    pub(crate) open: &'a dyn Fn() -> io::Result<terrarium::File>,
    pub(crate) target: &'a dyn Fn() -> io::Result<String>,
}

/// Read one side of a change, and its bytes when it is a file, to compare.
pub(crate) fn entry(side: &Side<'_>) -> io::Result<(Entry, Option<Vec<u8>>)> {
    let (body, data) = match side.kind {
        Kind::Dir => (Body::Dir, None),
        Kind::Symlink => (Body::Link((side.target)()?), None),
        Kind::File if side.len > MOST => (Body::Binary(side.len), None),
        Kind::File => {
            let mut data = Vec::new();
            (side.open)()?.read_to_end(&mut data)?;

            let body = match core::str::from_utf8(&data) {
                Ok(text) if !text.contains('\0') => Body::Text(String::from(text)),
                _ => Body::Binary(u64::try_from(data.len()).unwrap_or(u64::MAX)),
            };

            (body, Some(data))
        }
        _ => (Body::Other, None),
    };

    let entry = Entry {
        body,
        mode: side.mode,
    };

    Ok((entry, data))
}

/// What a change that terrarium calls changed is, by what is on each side.
pub(crate) fn changed(
    before: &(Entry, Option<Vec<u8>>),
    after: &(Entry, Option<Vec<u8>>),
) -> ChangeKind {
    let same_kind = core::mem::discriminant(&kind_of(&before.0.body))
        == core::mem::discriminant(&kind_of(&after.0.body));

    if !same_kind {
        return ChangeKind::Retyped;
    }

    let same_contents = match (&before.1, &after.1) {
        (Some(a), Some(b)) => a == b,
        _ => before.0.body == after.0.body,
    };

    if same_contents {
        ChangeKind::Metadata
    } else {
        ChangeKind::Modified
    }
}

fn kind_of(body: &Body) -> Kind {
    match body {
        Body::Dir => Kind::Dir,
        Body::Text(_) | Body::Binary(_) => Kind::File,
        Body::Link(_) => Kind::Symlink,
        Body::Other => Kind::Other,
    }
}

/// The changes, one per line, like `git status --short`.
pub(crate) fn status(changes: &[Change]) -> String {
    if changes.is_empty() {
        return String::from("nothing staged\n");
    }

    let mut out = String::new();

    for change in changes {
        let line = match &change.kind {
            ChangeKind::Added => format!("A  {}{}", change.path, slash(change.after.as_ref())),
            ChangeKind::Removed => format!("D  {}{}", change.path, slash(change.before.as_ref())),
            ChangeKind::Modified => format!("M  {}", change.path),
            ChangeKind::Moved { from } => format!("R  {from} -> {}", change.path),
            ChangeKind::Retyped => format!("T  {}", change.path),
            ChangeKind::Metadata => {
                format!(
                    "m  {} ({})",
                    change.path,
                    modes(change).unwrap_or_else(|| String::from("times"))
                )
            }
        };

        out.push_str(&line);
        out.push('\n');
    }

    out
}

fn slash(entry: Option<&Entry>) -> &'static str {
    match entry.map(|entry| &entry.body) {
        Some(Body::Dir) => "/",
        _ => "",
    }
}

fn modes(change: &Change) -> Option<String> {
    let before = change.before.as_ref()?.mode?;
    let after = change.after.as_ref()?.mode?;
    (before != after).then(|| format!("mode {before:o} -> {after:o}"))
}

/// The changes as a unified diff, like `git diff`.
pub(crate) fn diff(changes: &[Change]) -> String {
    let mut out = String::new();

    for change in changes {
        let before = change.before.as_ref();
        let after = change.after.as_ref();

        let from = match &change.kind {
            ChangeKind::Moved { from } => from.as_str(),
            _ => change.path.as_str(),
        };

        out.push_str(&format!("diff {from} {}\n", change.path));

        match &change.kind {
            ChangeKind::Moved { from } => {
                out.push_str(&format!("rename from {from}\nrename to {}\n", change.path));
            }
            ChangeKind::Added => out.push_str(&format!("new {}\n", describe(after))),
            ChangeKind::Removed => out.push_str(&format!("deleted {}\n", describe(before))),
            ChangeKind::Retyped => out.push_str(&format!(
                "was {}, now {}\n",
                describe(before),
                describe(after)
            )),
            ChangeKind::Modified | ChangeKind::Metadata => {}
        }

        if let (Some(a), Some(b)) = (
            before.and_then(|entry| entry.mode),
            after.and_then(|entry| entry.mode),
        ) && a != b
        {
            out.push_str(&format!("old mode {a:o}\nnew mode {b:o}\n"));
        }

        out.push_str(&contents(
            from,
            &change.path,
            before.map(|entry| &entry.body),
            after.map(|entry| &entry.body),
        ));
    }

    out
}

fn describe(entry: Option<&Entry>) -> String {
    match entry.map(|entry| (&entry.body, entry.mode)) {
        None => String::from("nothing"),
        Some((Body::Dir, _)) => String::from("directory"),
        Some((Body::Link(target), _)) => format!("symbolic link to {target}"),
        Some((Body::Other, _)) => String::from("special file"),
        Some((_, Some(mode))) => format!("file mode {mode:o}"),
        Some((_, None)) => String::from("file"),
    }
}

fn contents(from: &str, to: &str, before: Option<&Body>, after: Option<&Body>) -> String {
    fn text(body: Option<&Body>) -> Option<&str> {
        match body {
            Some(Body::Text(text)) => Some(text.as_str()),
            None | Some(Body::Dir | Body::Link(_) | Body::Other) => Some(""),
            Some(Body::Binary(_)) => None,
        }
    }

    let either_binary =
        matches!(before, Some(Body::Binary(_))) || matches!(after, Some(Body::Binary(_)));

    if either_binary {
        if before == after {
            return String::new();
        }

        return String::from("Binary files differ\n");
    }

    let (Some(old), Some(new)) = (text(before), text(after)) else {
        return String::new();
    };

    if old == new {
        return String::new();
    }

    let old_name = if matches!(before, Some(Body::Text(_))) {
        prefixed('a', from)
    } else {
        String::from("/dev/null")
    };

    let new_name = if matches!(after, Some(Body::Text(_))) {
        prefixed('b', to)
    } else {
        String::from("/dev/null")
    };

    TextDiff::from_lines(old, new)
        .unified_diff()
        .header(&old_name, &new_name)
        .to_string()
}

/// `path` as `git diff` names it on side `side`: `a/` or `b/` in front, from
/// the root, with a Windows drive and its backslashes written the way git
/// writes them.
fn prefixed(side: char, path: &str) -> String {
    if let Some(rest) = drive_relative(path) {
        return format!("{side}/{}", rest.replace('\\', "/"));
    }

    let path = path.strip_prefix('/').unwrap_or(path);
    format!("{side}/{path}")
}

/// What follows `C:\` in a path that starts with a drive.
fn drive_relative(path: &str) -> Option<&str> {
    let mut chars = path.char_indices();
    let (_, letter) = chars.next()?;
    let (_, colon) = chars.next()?;
    let (at, separator) = chars.next()?;

    if !letter.is_ascii_alphabetic() || colon != ':' || separator != '\\' {
        return None;
    }

    path.get(at.saturating_add(1)..)
}
