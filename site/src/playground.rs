//! The shell page: a terminal driving [`Shell`], beside a diff of what it has
//! staged.

use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

use yew::prelude::*;

use terrarium::Clock;

use sockel::{
    Button, ButtonSize, ButtonVariant, Choice, ChoiceOption, Cluster, DiffView, Gap, PromptLine,
    Stack, Terminal, TerminalHandle,
};

use crate::class;
use crate::shell::{self, Body, ChangeKind, Os, Output, Shell, Stream};

/// The terminal's rows, and its columns on a wide screen and a narrow one.
const ROWS: u16 = 24;
const WIDE: u16 = 80;
const NARROW: u16 = 48;

/// The widest a window is, in CSS pixels, for the narrow terminal.
const NARROW_BELOW: f64 = 640.0;

const UNIX_DOCS: &str = "https://docs.rs/terrarium/latest/terrarium/unix/struct.Staged.html";
const WINDOWS_DOCS: &str = "https://docs.rs/terrarium/latest/terrarium/windows/struct.Staged.html";
const CHANGES_DOCS: &str =
    "https://docs.rs/terrarium/latest/terrarium/unix/struct.Staged.html#method.changes";
const LINUX_DOCS: &str =
    "https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html#method.new";
const MACOS_DOCS: &str =
    "https://docs.rs/terrarium/latest/terrarium/unix/struct.Memory.html#method.new_apfs";
const NTFS_DOCS: &str =
    "https://docs.rs/terrarium/latest/terrarium/windows/struct.Memory.html#method.new_ntfs";

const LINUX_TRY: &[&str] = &[
    "ls -la",
    "echo hi > hello.txt",
    "mv notes.txt project/",
    "rm -r /var/log",
];

const MACOS_TRY: &[&str] = &[
    "ls -la",
    "echo hi > Notes.txt",
    "cat NOTES.TXT",
    "mv notes.txt Notes.txt",
];

const WINDOWS_TRY: &[&str] = &[
    "dir",
    "echo hi > hello.txt",
    "ren readme.txt ReadMe.txt",
    "rd /s Projects",
];

/// Every shell and a terminal for each, which keep what they show while
/// another one is in front.
struct Session {
    clock: Clock,
    shell: Shell,
    linux: TerminalHandle,
    macos: TerminalHandle,
    windows: TerminalHandle,
}

impl Session {
    fn new(cols: u16) -> Self {
        let clock = Clock::manual();
        catch_up(&clock);
        let mut shell = Shell::with_clock(&clock);
        shell.set_width(cols.into());

        let mut session = Self {
            clock,
            shell,
            linux: TerminalHandle::new(cols, ROWS),
            macos: TerminalHandle::new(cols, ROWS),
            windows: TerminalHandle::new(cols, ROWS),
        };

        session.shell.switch(Os::Windows);
        session.typed("type README.txt");
        session.shell.switch(Os::Macos);
        session.typed("cat README");
        session.shell.switch(Os::Linux);
        session.typed("cat README");
        session
    }

    fn terminal(&self) -> &TerminalHandle {
        match self.shell.os() {
            Os::Linux => &self.linux,
            Os::Macos => &self.macos,
            Os::Windows => &self.windows,
        }
    }

    fn prompt(&self) -> String {
        styled_prompt(self.shell.os(), &self.shell.prompt())
    }

    fn run(&mut self, line: &str) -> Output {
        catch_up(&self.clock);
        self.shell.run(line)
    }

    /// Run a line the terminal has already written after its prompt.
    fn submitted(&mut self, line: &str) {
        let output = self.run(line);
        show(self.terminal(), &output);
    }

    /// Run a line as if it was typed at the prompt.
    fn typed(&mut self, line: &str) {
        let prompt = self.prompt();
        let output = self.run(line);
        let terminal = self.terminal();

        if !output.clear {
            terminal.write(&format!("{prompt}{line}\r\n"));
        }

        show(terminal, &output);
    }

    /// What the word before the caret could be, as whole words: the shell
    /// completes from where its own idea of the word starts, the terminal
    /// replaces everything back to the whitespace before the caret.
    fn complete(&self, line: &PromptLine) -> Vec<String> {
        let before = line.before();
        let caret = before.len();
        let Some(word) = caret.checked_sub(line.word().len()) else {
            return Vec::new();
        };

        let completions = self.shell.complete(&line.line, caret);
        let start = completions.start;

        completions
            .candidates
            .into_iter()
            .filter_map(|candidate| {
                if start >= word {
                    let kept = before.get(word..start)?;
                    Some(format!("{kept}{candidate}"))
                } else {
                    let typed = before.get(start..word)?;
                    candidate.strip_prefix(typed).map(String::from)
                }
            })
            .collect()
    }

    fn changes(&self) -> Result<Rc<[sockel::Change]>, String> {
        match self.shell.changes() {
            Ok(changes) => Ok(changes.into_iter().map(change).collect()),
            Err(error) => Err(format!("What is staged can't be read: {error}")),
        }
    }
}

/// Move `clock` along to the browser's time, but never back.
fn catch_up(clock: &Clock) {
    let now = Duration::try_from_secs_f64(js_sys::Date::now() / 1_000.0)
        .ok()
        .and_then(|since| UNIX_EPOCH.checked_add(since));

    if let Some(now) = now
        && now > clock.time()
    {
        // Setting a manual clock only fails some 292 years from the epoch.
        let _ = clock.set(now);
    }
}

/// Write what a command line printed, its errors in red.
fn show(terminal: &TerminalHandle, output: &Output) {
    if output.clear {
        terminal.clear();
    }

    for chunk in &output.chunks {
        let text = chunk.text.replace('\n', "\r\n");

        match chunk.stream {
            Stream::Stdout => terminal.write(&text),
            Stream::Stderr => terminal.write(&format!("\x1b[31m{text}\x1b[m")),
        }
    }
}

/// The prompt in the colours of bash on Linux.
fn styled_prompt(os: Os, prompt: &str) -> String {
    if os == Os::Linux
        && let Some((user, rest)) = prompt.split_once(':')
        && let Some(dir) = rest.strip_suffix("$ ")
    {
        return format!("\x1b[1;32m{user}\x1b[m:\x1b[1;34m{dir}\x1b[m$ ");
    }

    prompt.to_owned()
}

/// A change as the diff view shows it.
fn change(change: shell::Change) -> sockel::Change {
    let kind = match &change.kind {
        ChangeKind::Added => sockel::ChangeKind::Added,
        ChangeKind::Removed => sockel::ChangeKind::Removed,
        ChangeKind::Modified => sockel::ChangeKind::Modified,
        ChangeKind::Moved { .. } => sockel::ChangeKind::Renamed,
        ChangeKind::Retyped => sockel::ChangeKind::TypeChanged,
        ChangeKind::Metadata => sockel::ChangeKind::Metadata,
    };

    let mut shown = sockel::Change::new(change.path, kind);

    if let ChangeKind::Moved { from } = change.kind {
        shown = shown.from(from);
    }

    let before = change.before.as_ref();
    let after = change.after.as_ref();

    let old_text = before.and_then(|entry| text(&entry.body));
    let new_text = after.and_then(|entry| text(&entry.body));

    // Text that is the same on both sides, as after a move or `chmod`, has no
    // diff to show.
    if old_text != new_text {
        if let Some(text) = old_text {
            shown = shown.old_text(text);
        }

        if let Some(text) = new_text {
            shown = shown.new_text(text);
        }
    }

    let old_mode = before.and_then(|entry| entry.mode);
    let new_mode = after.and_then(|entry| entry.mode);

    if before.is_some() && after.is_some() && old_mode != new_mode {
        shown = shown.detail(mode(old_mode), mode(new_mode));
    }

    let old_body = before.map(|entry| &entry.body);
    let new_body = after.map(|entry| &entry.body);
    let opaque = |body: Option<&Body>| matches!(body, Some(Body::Link(_) | Body::Binary(_)));

    if old_body != new_body && (opaque(old_body) || opaque(new_body)) {
        shown = shown.detail(describe(old_body), describe(new_body));
    }

    shown
}

fn text(body: &Body) -> Option<String> {
    match body {
        Body::Text(text) => Some(text.clone()),
        _ => None,
    }
}

fn mode(mode: Option<u32>) -> String {
    match mode {
        Some(mode) => format!("{mode:o}"),
        None => String::from("none"),
    }
}

/// What a side holds, for a change whose text doesn't say.
fn describe(body: Option<&Body>) -> String {
    match body {
        Some(Body::Link(target)) => format!("link to {target}"),
        Some(Body::Binary(len)) => format!("{len} bytes"),
        Some(Body::Dir) => String::from("directory"),
        Some(Body::Text(_)) => String::from("text"),
        Some(Body::Other) => String::from("other"),
        None => String::from("nothing"),
    }
}

/// How many columns fit the window, read once.
fn columns() -> u16 {
    let width = web_sys::window()
        .and_then(|window| window.inner_width().ok())
        .and_then(|width| width.as_f64());

    match width {
        Some(width) if width < NARROW_BELOW => NARROW,
        _ => WIDE,
    }
}

fn os_value(os: Os) -> AttrValue {
    AttrValue::Static(match os {
        Os::Linux => "linux",
        Os::Macos => "macos",
        Os::Windows => "windows",
    })
}

fn os_name(os: Os) -> &'static str {
    match os {
        Os::Linux => "Linux",
        Os::Macos => "macOS",
        Os::Windows => "Windows",
    }
}

#[function_component]
pub fn Playground() -> Html {
    let session = use_mut_ref(|| Session::new(columns()));
    let revision = use_state(|| 0u64);

    let bump = {
        let revision = revision.clone();
        move || revision.set(revision.wrapping_add(1))
    };

    let on_submit = {
        let session = session.clone();
        let bump = bump.clone();

        Callback::from(move |line: String| {
            session.borrow_mut().submitted(&line);
            bump();
        })
    };

    let on_complete = {
        let session = session.clone();
        Callback::from(move |line: PromptLine| session.borrow().complete(&line))
    };

    let typed = |line: &'static str| {
        let session = session.clone();
        let bump = bump.clone();

        Callback::from(move |_: MouseEvent| {
            session.borrow_mut().typed(line);
            bump();
        })
    };

    let on_os = {
        let session = session.clone();
        let bump = bump.clone();

        Callback::from(move |value: AttrValue| {
            let Some(os) = Os::ALL.into_iter().find(|&os| os_value(os) == value) else {
                return;
            };

            session.borrow_mut().shell.switch(os);
            bump();
        })
    };

    let current = session.borrow();
    let os = current.shell.os();

    let changes = use_memo((*revision, os_value(os)), |_| current.changes());

    let (title, suggestions) = match os {
        Os::Linux => ("guest@terrarium", LINUX_TRY),
        Os::Macos => ("guest — zsh", MACOS_TRY),
        Os::Windows => ("Command Prompt", WINDOWS_TRY),
    };

    let diff = match &*changes {
        Ok(changes) => html! {
            <DiffView changes={changes.clone()} label="Staged changes"
                empty="Nothing is staged. Change something in the terminal, and it shows up here." />
        },
        Err(error) => html! { <p class={class::QUIET}>{ error.clone() }</p> },
    };

    let history: Vec<AttrValue> = current
        .shell
        .history()
        .iter()
        .map(|line| AttrValue::from(line.clone()))
        .collect();

    let options = Os::ALL
        .into_iter()
        .map(|os| ChoiceOption::new(os_value(os), os_name(os)))
        .collect::<Vec<_>>();

    html! {
        <Stack gap={Gap::Wide}>
            <p class={class::QUIET}>
                { "Every command here is a call on a " }
                <a href={UNIX_DOCS}><code>{ "unix::Staged" }</code></a>
                { " or a " }
                <a href={WINDOWS_DOCS}><code>{ "windows::Staged" }</code></a>
                { " over a filesystem in memory, and the diff is what its " }
                <a href={CHANGES_DOCS}><code>{ "changes()" }</code></a>
                { " says. Nothing happens to the filesystem below until it is applied." }
            </p>
            <p class={class::QUIET}>
                { "Linux is over " }
                <a href={LINUX_DOCS}><code>{ "unix::Memory::new()" }</code></a>
                { ", macOS over " }
                <a href={MACOS_DOCS}><code>{ "unix::Memory::new_apfs()" }</code></a>
                { ", which ignores case like APFS, and Windows over " }
                <a href={NTFS_DOCS}><code>{ "windows::Memory::new_ntfs()" }</code></a>
                { ", which does what NTFS does." }
            </p>
            <Cluster>
                <Choice {options} value={os_value(os)} on_change={on_os} label="Shell" />
                <Cluster gap={Gap::Tight}>
                    <span class={class::QUIET}>{ "Try:" }</span>
                    { for suggestions.iter().map(|line| html! {
                        <Button variant={ButtonVariant::Ghost} size={ButtonSize::Small}
                            onclick={typed(line)}>
                            <code>{ *line }</code>
                        </Button>
                    }) }
                </Cluster>
            </Cluster>
            <div class={classes!(class::SPLIT, class::FRONT)}>
                <Terminal key={os_value(os).as_str()} handle={current.terminal().clone()}
                    {title} prompt={current.prompt()} {history} {on_submit}
                    on_complete={Some(on_complete)} />
                <Stack>
                    { diff }
                    <Cluster>
                        <Button variant={ButtonVariant::Primary} onclick={typed("apply")}>
                            { "Apply" }
                        </Button>
                        <Button variant={ButtonVariant::Ghost} onclick={typed("reset")}>
                            { "Reset" }
                        </Button>
                    </Cluster>
                </Stack>
            </div>
        </Stack>
    }
}
