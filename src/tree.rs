use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use alloc::borrow::ToOwned;
#[cfg(feature = "staged")]
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
#[cfg(feature = "staged")]
use std::collections::HashMap;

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
    fn child(
        &mut self,
        parent: &Self::Node,
        name: &OsString,
        path: &Path,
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
                let Some((stored, next)) = graph.child(&current, &name, &out)? else {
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

/// The part of a filesystem graph which is addressed by paths.
///
/// `MemoryFs` addresses its graph by node ids, while overlays also need to
/// remember sparse path entries. Keeping that path layer here lets the two
/// filesystem implementations share the mechanics for moving subtrees.
#[cfg(feature = "staged")]
pub(crate) struct PathTree<T, D> {
    nodes: BTreeMap<PathBuf, T>,
    dirs: HashMap<PathBuf, (PathBuf, D)>,
}

#[cfg(feature = "staged")]
pub(crate) struct Detached<T> {
    pub(crate) root: Option<T>,
    pub(crate) inside: Vec<(PathBuf, T)>,
}

#[cfg(feature = "staged")]
impl<T, D> Default for PathTree<T, D> {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::new(),
            dirs: HashMap::new(),
        }
    }
}

#[cfg(feature = "staged")]
impl<T, D> PathTree<T, D> {
    pub(crate) fn node(&self, path: &Path) -> Option<&T> {
        self.nodes.get(path)
    }

    pub(crate) fn nodes(&self) -> impl Iterator<Item = (&PathBuf, &T)> {
        self.nodes.iter()
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.nodes.contains_key(path)
    }

    pub(crate) fn insert(&mut self, path: PathBuf, node: T) {
        self.nodes.insert(path, node);
    }

    pub(crate) fn remove(&mut self, path: &Path) -> Option<T> {
        self.nodes.remove(path)
    }

    pub(crate) fn dir(&self, path: &Path) -> Option<&(PathBuf, D)> {
        self.dirs.get(path)
    }

    pub(crate) fn insert_dir(&mut self, path: PathBuf, value: (PathBuf, D)) {
        self.dirs.insert(path, value);
    }

    pub(crate) fn clear_dirs(&mut self) {
        self.dirs.clear();
    }

    /// Every explicitly represented node inside `dir`.
    pub(crate) fn inside<'a>(
        &'a self,
        dir: &'a Path,
    ) -> impl Iterator<Item = (&'a PathBuf, &'a T)> {
        self.nodes
            .range(dir.to_owned()..)
            .take_while(move |(path, _)| path.starts_with(dir))
            .filter(move |(path, _)| *path != dir)
    }

    /// Detach a node and every explicitly represented descendant.
    pub(crate) fn detach(&mut self, dir: &Path) -> Detached<T> {
        let paths = self
            .inside(dir)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();

        let inside = paths
            .into_iter()
            .filter_map(|path| {
                let node = self.nodes.remove(&path)?;
                Some((path.strip_prefix(dir).ok()?.to_owned(), node))
            })
            .collect();
        let root = self.nodes.remove(dir);
        Detached { root, inside }
    }

    /// Detach only descendants, preserving the compatibility shape needed by
    /// path overlays that replace a root node separately.
    pub(crate) fn take(&mut self, dir: &Path) -> Vec<(PathBuf, T)> {
        self.detach(dir).inside
    }

    /// Attach a detached node tree at `path`, replacing anything there.
    pub(crate) fn attach(&mut self, path: &Path, detached: Detached<T>) {
        self.detach(path);

        if let Some(root) = detached.root {
            self.nodes.insert(path.to_owned(), root);
        }

        for (rest, node) in detached.inside {
            self.nodes.insert(path.join(rest), node);
        }
    }
}
