use wasm_bindgen_futures::{JsFuture, spawn_local};
use yew::prelude::*;

use sockel::{Button, ButtonVariant, Card, CardGrid, Cluster, CodeSnippet, Gap, GridSize, Stack};

use crate::code::Rust;
use crate::{CRATE, DOCS, GITHUB, class};

const CARGO_ADD: &str = "cargo add terrarium";

/// Colours are custom properties, which `style/_index.scss` sets.
const ART: &str = include_str!("../art/terrarium.svg");

const INSTALL: &str = r#"use std::io::{self, ErrorKind::AlreadyExists, Write};
use std::path::Path;

use terrarium::Filesystem;

/// Write a configuration, unless there already is one.
fn install(fs: &dyn Filesystem, dir: &Path) -> io::Result<()> {
    fs.create_dir_all(dir)?;

    match fs.create(&dir.join("config.toml")) {
        Ok(mut file) => file.write_all(b"verbose = true\n"),
        Err(e) if e.kind() == AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}"#;

struct Kind {
    name: &'static str,
    title: &'static str,
    about: &'static str,
    docs: &'static str,
    code: &'static str,
}

const KINDS: &[Kind] = &[
    Kind {
        name: "RealFs",
        title: "The real thing",
        about: "The filesystem of the operating system. It calls the C library and the Windows API \
                directly, so a path doesn't have to be allocated to be used.",
        docs: "https://docs.rs/terrarium/latest/terrarium/struct.RealFs.html",
        code: r#"use terrarium::RealFs;

install(&RealFs, Path::new("/etc/app"))?;"#,
    },
    Kind {
        name: "MemoryFs",
        title: "A disk in memory, for tests",
        about: "It behaves like the real one on the platform it is built for, which is checked by \
                running the same tests against both. Tell it to fail, and see what your code does \
                when the disk is full.",
        docs: "https://docs.rs/terrarium/latest/terrarium/struct.MemoryFs.html",
        code: r#"use terrarium::MemoryFs;

let fs = MemoryFs::new();
install(&fs, Path::new("/app"))?;

let config = fs.metadata(Path::new("/app/config.toml"))?;
assert_eq!(config.len(), 15);

// And when the disk is full?
let _ = fs.fail(0, 1);
assert!(install(&fs, Path::new("/next")).is_err());"#,
    },
    Kind {
        name: "StagedFs",
        title: "Look before it happens",
        about: "It goes on top of any other filesystem and holds on to every change instead of \
                making it. See what would change, then apply it. If something else changed the \
                filesystem below in the meantime, nothing is done at all.",
        docs: "https://docs.rs/terrarium/latest/terrarium/struct.StagedFs.html",
        code: r#"use std::sync::Arc;
use terrarium::{RealFs, StagedFs};

let staged = StagedFs::new(Arc::new(RealFs));
install(&staged, Path::new("/etc/app"))?;

for change in staged.changes()? {
    println!("{:?} {}", change.change, change.path.display());
}

// Created /etc/app
// Created /etc/app/config.toml
staged.apply()?;"#,
    },
];

const WINDOWS: &str = r#"use terrarium::windows;

let w = |path: &str| path.encode_utf16().collect::<Vec<_>>();

// This is Windows, wherever it runs.
let fs = windows::Memory::new();
fs.put(&w(r"C:\Projects\Notes.txt"), b"hello")?;
fs.set_current_dir(&w(r"C:\projects"))?;

// The current directory of `C:`, by a name of another case.
assert_eq!(fs.metadata(&w("C:NOTES.TXT"))?.len(), 5);

// `missing` is taken away by `..` before it is looked for.
let path = w("C:/missing/../projects/notes.txt");
assert_eq!(fs.metadata(&path)?.len(), 5);"#;

/// What makes code that touches files hard to trust.
const TROUBLES: &[(&str, &str)] = &[
    (
        "Tests need a disk",
        "Every test makes a temporary directory, cleans up after itself, and hopes that nothing \
         else gets in the way.",
    ),
    (
        "Failures are hard to bring about",
        "There is no easy way to make the disk fill up halfway through a write, or a file \
         change while it is being replaced.",
    ),
    (
        "Other platforms are far away",
        "How Windows treats a path is found out by whoever runs it there, long after it was \
         written.",
    ),
    (
        "Mistakes are for real",
        "A bug in an installer or a migration takes somebody's files with it.",
    ),
];

const STRENGTHS: &[(&str, &str)] = &[
    (
        "One trait",
        "Code is written against Filesystem, usually as &dyn Filesystem, and doesn't know which \
         one it was given.",
    ),
    (
        "Every platform, on any machine",
        "Unix and Windows behaviour are tested in ordinary tests, on whatever machine runs \
         them, in no time.",
    ),
    (
        "Paths are never lossy",
        "A path is bytes on Unix and 16-bit units on Windows, valid or not, and is never turned \
         into a string along the way.",
    ),
    (
        "Checked before it is applied",
        "Everything a staged change relies on is checked before it is applied, and again before \
         each step that relies on it.",
    ),
    (
        "Fails when asked to",
        "A filesystem in memory can be told to fail after a number of changes, as if the disk \
         was full, or of reads, with the error of your choice.",
    ),
    (
        "No panics",
        "Lints keep unwrap, expect and panics out of the library, which returns an error \
         instead.",
    ),
];

#[derive(Properties, PartialEq)]
struct CommandProps {
    text: AttrValue,
}

/// A command with a button which copies it.
#[function_component]
fn Command(props: &CommandProps) -> Html {
    let label = use_state(|| "Copy");

    let onclick = {
        let label = label.clone();
        let text = props.text.clone();

        Callback::from(move |_: MouseEvent| {
            let Some(window) = web_sys::window() else {
                return;
            };

            let promise = window.navigator().clipboard().write_text(&text);
            let label = label.clone();

            spawn_local(async move {
                match JsFuture::from(promise).await {
                    Ok(_) => label.set("Copied"),
                    Err(_) => label.set("Press Ctrl+C"),
                }
            });
        })
    };

    html! {
        <Cluster nowrap=true>
            <CodeSnippet code={props.text.clone()} class={classes!(class::CODE, class::COMMAND)} />
            <Button {onclick}>{ *label }</Button>
        </Cluster>
    }
}

#[derive(Properties, PartialEq)]
struct SectionProps {
    title: &'static str,
    #[prop_or_default]
    id: Option<&'static str>,
    children: Html,
}

/// A part of the page under a heading.
#[function_component]
fn Section(props: &SectionProps) -> Html {
    html! {
        <section class={class::SECTION} id={props.id}>
            <Stack gap={Gap::Wide} class={class::PAGE}>
                <h2 class={class::HEADING}>{ props.title }</h2>
                { props.children.clone() }
            </Stack>
        </section>
    }
}

#[function_component]
pub fn Home() -> Html {
    html! {
        <main>
            <div class={classes!(class::BAND, class::LEAD)}>
                <section class={class::SECTION}>
                    <div class={classes!(class::PAGE, class::SPLIT, class::MIDDLE)}>
                        <Stack gap={Gap::Wide}>
                            <p class={class::EYEBROW}>{ "A filesystem abstraction for Rust" }</p>
                            <h1 class={class::TITLE}>
                                { "Files, " }<span class={class::GLASS}>{ "under glass" }</span>
                            </h1>
                            <p class={class::PITCH}>
                                { "Write the code that works with files once. Then give it the \
                                   real filesystem, one in memory for its tests, or one that holds \
                                   on to every change until it has been looked at, and only then \
                                   makes it." }
                            </p>
                            <Cluster>
                                <Button variant={ButtonVariant::Primary} href={DOCS}>{ "Read the docs" }</Button>
                                <Button variant={ButtonVariant::Ghost} href="#shell">{ "Try the shell" }</Button>
                                <Button variant={ButtonVariant::Ghost} href={GITHUB}>{ "GitHub" }</Button>
                            </Cluster>
                            <Command text={CARGO_ADD} />
                        </Stack>
                        <div class={class::ART}>
                            { Html::from_html_unchecked(AttrValue::Static(ART)) }
                        </div>
                    </div>
                </section>
            </div>

            <Section title="Code that touches files is hard to trust" id="why">
                <div class={class::SPLIT}>
                    <Stack>
                        <p class={class::QUIET}>
                            { "It is tested against a temporary directory, if at all, and only on \
                               the platform it was written on. The cases that matter the most are \
                               the hardest to bring about: a full disk, a file that something else \
                               changed in the meantime, a name that isn't valid UTF-8, or two names \
                               that only differ by case on Windows." }
                        </p>
                        <p class={class::QUIET}>
                            { "And when it is wrong, it is wrong on somebody's real files." }
                        </p>
                    </Stack>
                    <dl class={class::TERMS}>
                        { for TROUBLES.iter().map(|(what, why)| html! {
                            <>
                                <dt class={class::TERM}>{ *what }</dt>
                                <dd class={class::MEANING}>{ *why }</dd>
                            </>
                        }) }
                    </dl>
                </div>
            </Section>

            <Section title="One trait, three filesystems" id="filesystems">
                <div class={classes!(class::SPLIT, class::LEAN)}>
                    <Stack>
                        <p class={class::QUIET}>
                            { "Code that works with files takes a " }
                            <a href="https://docs.rs/terrarium/latest/terrarium/trait.Filesystem.html">
                                { "Filesystem" }
                            </a>
                            { ". It has what std::fs has: reading and writing, directories, links, \
                               metadata, renames and locks." }
                        </p>
                        <p class={class::QUIET}>
                            { "It doesn't know which filesystem it was given, so the same function \
                               is run for real, tested in memory, and staged when its changes need \
                               to be seen first." }
                        </p>
                    </Stack>
                    <Rust code={INSTALL} />
                </div>
                { for KINDS.iter().map(|kind| html! {
                    <div class={classes!(class::SPLIT, class::LEAN)}>
                        <Stack>
                            <p class={classes!(class::EYEBROW, class::TYPE)}>{ kind.name }</p>
                            <h3 class={class::SUBHEADING}>{ kind.title }</h3>
                            <p class={class::QUIET}>{ kind.about }</p>
                            <a href={kind.docs}>{ format!("{} on docs.rs", kind.name) }</a>
                        </Stack>
                        <Rust code={kind.code} />
                    </div>
                }) }
            </Section>

            <div class={classes!(class::BAND, class::SUNK)}>
                <Section title="Windows, tested on Linux" id="platforms">
                    <div class={classes!(class::SPLIT, class::LEAN)}>
                        <Stack>
                            <p class={class::QUIET}>
                                { "The filesystems in memory are accurate rather than just \
                                   convenient, and the one for Windows is there on every platform. \
                                   Each drive has a current directory of its own, both separators \
                                   work, names that only differ by case are the same name, and what \
                                   fails, fails like it does on Windows." }
                            </p>
                            <p class={class::QUIET}>
                                { "The one for Unix does the same the other way around: files \
                                   have permission bits, and .. after a symbolic link goes to the \
                                   parent of what it leads to." }
                            </p>
                            <p class={class::QUIET}>
                                { "How close they are to the real thing is checked by running the \
                                   same tests against them and against the real filesystem of each \
                                   platform." }
                            </p>
                        </Stack>
                        <Rust code={WINDOWS} />
                    </div>
                </Section>
            </div>

            <Section title="Made to be trusted" id="strengths">
                <CardGrid size={GridSize::Wide}>
                    { for STRENGTHS.iter().map(|(title, text)| html! {
                        <Card tag="li">
                            <Stack gap={Gap::Tight}>
                                <h3 class={class::SUBHEADING}>{ *title }</h3>
                                <p class={class::QUIET}>{ *text }</p>
                            </Stack>
                        </Card>
                    }) }
                </CardGrid>
            </Section>

            <div class={classes!(class::BAND, class::SUNK)}>
                <Section title="Try it in your browser" id="shell">
                    <p class={class::STAGED}>
                        { "A shell over a staged filesystem in memory, with Unix and Windows \
                           commands, is being planted here." }
                    </p>
                </Section>
            </div>

            <div class={classes!(class::BAND, class::STRONG)}>
                <Section title="Get started" id="start">
                    <div class={class::SPLIT}>
                        <Stack>
                            <h3 class={class::SUBHEADING}>{ "Add it to your project" }</h3>
                            <Command text={CARGO_ADD} />
                            <p class={class::QUIET}>
                                { "The filesystems in memory and staging are features which are on \
                                   by default, and can be left out when only the real filesystem is \
                                   needed." }
                            </p>
                        </Stack>
                        <Stack>
                            <p class={class::QUIET}>
                                { "The " }<a href={DOCS}>{ "documentation" }</a>
                                { " covers every public item, with examples." }
                            </p>
                            <p class={class::QUIET}>
                                { "The source is on " }<a href={GITHUB}>{ "GitHub" }</a>
                                { ", and releases are on " }<a href={CRATE}>{ "crates.io" }</a>
                                { "." }
                            </p>
                        </Stack>
                    </div>
                </Section>
            </div>
        </main>
    }
}
