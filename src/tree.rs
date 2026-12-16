use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use alloc::borrow::ToOwned;
use alloc::vec::Vec;

use super::shared::{MAX_FOLLOW, error};

#[derive(Clone)]
pub(crate) enum Step {
    Name(OsString),
    Parent,
    Current,
}

pub(crate) type Target<T> = (Option<(PathBuf, T)>, Vec<Step>);

pub(crate) fn decompose(path: &Path, relative: bool) -> io::Result<(Option<PathBuf>, Vec<Step>)> {
    let mut root = PathBuf::new();
    let mut rooted = false;
    let mut steps = Vec::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => root.push(prefix.as_os_str()),
            Component::RootDir => {
                root.push(component.as_os_str());
                rooted = true;
            }
            Component::CurDir if relative => steps.push(Step::Current),
            Component::CurDir => {}
            Component::ParentDir => steps.push(Step::Parent),
            Component::Normal(name) => steps.push(Step::Name(name.to_owned())),
        }
    }

    if root.as_os_str().is_empty() && !relative {
        return error(ErrorKind::InvalidInput);
    }

    if !rooted && !root.as_os_str().is_empty() && !relative {
        return error(ErrorKind::InvalidInput);
    }

    Ok((rooted.then_some(root), steps))
}

pub(crate) trait Resolver {
    type Node: Clone;

    fn start(&mut self, path: &Path) -> io::Result<(PathBuf, Self::Node, Vec<Step>)>;
    /// What is called `name` in `parent`. `last` is whether this is what was
    /// asked for, rather than something on the way there.
    fn child(
        &mut self,
        parent: &Self::Node,
        name: &OsString,
        last: bool,
    ) -> io::Result<Option<(OsString, Self::Node)>>;
    fn is_dir(&self, node: &Self::Node) -> bool;
    fn is_symlink(&self, node: &Self::Node) -> bool;
    fn target(&mut self, node: &Self::Node) -> io::Result<Target<Self::Node>>;
    fn cache(&mut self, _path: &Path, _node: &Self::Node) {}
}

/// Resolve a filesystem path through one node graph.
pub(crate) fn resolve<R: Resolver>(
    graph: &mut R,
    path: &Path,
    follow: bool,
) -> io::Result<(PathBuf, Option<R::Node>)> {
    let (root, root_node, steps) = graph.start(path)?;
    let mut out = root;
    let mut trail = Vec::new();
    let mut current = root_node;
    let mut pending = steps.into_iter().rev().collect::<Vec<_>>();
    let mut followed = 0;

    while let Some(step) = pending.pop() {
        if !graph.is_dir(&current) {
            return error(ErrorKind::NotADirectory);
        }

        match step {
            Step::Current => {}
            Step::Parent => {
                if let Some(previous) = trail.pop() {
                    current = previous;
                    out.pop();
                }
            }
            Step::Name(name) => {
                out.push(&name);
                let Some((stored, next)) = graph.child(&current, &name, pending.is_empty())? else {
                    if pending.is_empty() {
                        return Ok((out, None));
                    }
                    return error(ErrorKind::NotFound);
                };
                out.pop();
                out.push(stored);

                if graph.is_symlink(&next) && (follow || !pending.is_empty()) {
                    followed += 1;

                    if followed > MAX_FOLLOW {
                        return Err(io::Error::other("too many levels of symbolic links"));
                    }

                    let (target_root, steps) = graph.target(&next)?;
                    pending.extend(steps.into_iter().rev());

                    if let Some((path, node)) = target_root {
                        out = path;
                        current = node;
                        trail.clear();
                    } else {
                        out.pop();
                    }
                } else {
                    trail.push(current.clone());
                    current = next;
                    if graph.is_dir(&current) {
                        graph.cache(&out, &current);
                    }
                }
            }
        }
    }

    Ok((out, Some(current)))
}
