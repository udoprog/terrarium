//! A filesystem in memory which behaves like one on Unix, where paths are
//! bytes, there is one root, and going up is done by what is there.

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex};

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

#[cfg(unix)]
use crate::capabilities::Capabilities;
use crate::platform::unix::{self, Parsed, Step};
use crate::shared::{MAX_FOLLOW, error, guard};
use crate::{File, Kind, Lock, Metadata};

use super::common::{self, Faults, Locked, NodeId, SharedFile};

type Name = Box<[u8]>;

/// Clones refer to the same filesystem.
#[derive(Clone, Default)]
pub(crate) struct UnixMemory {
    state: Arc<Mutex<State>>,
}

struct State {
    /// Every live node, including the root and nodes no longer reachable
    /// through a directory entry until they are pruned.
    nodes: HashMap<NodeId, Node>,
    root: NodeId,
    /// The names that lead to the current directory from the root.
    current: Vec<Name>,
    locks: HashMap<NodeId, Arc<Locked>>,
    faults: Faults<UnixMemory>,
    /// Every file that has been opened to read it.
    opened: Vec<Vec<Name>>,
    /// How many times something has been looked up with its metadata.
    looked: usize,
    /// Whether hard links can't be made, and things can't be exchanged.
    basic: bool,
    /// Whether names that differ only by case are different ones.
    case_sensitive: bool,
}

enum Node {
    Dir(NodeId, BTreeMap<Name, NodeId>),
    /// What it leads to, which is what it reads as.
    Symlink(NodeId, Box<[u8]>),
    File(SharedFile),
}

impl Node {
    fn id(&self) -> NodeId {
        match self {
            Self::Dir(id, _) | Self::Symlink(id, _) => *id,
            Self::File(file) => common::file_id(file),
        }
    }

    /// Has to come after something has got or lost a name.
    fn renamed(&self) {
        if let Self::File(file) = self {
            common::renamed(file);
        }
    }
}

impl Default for State {
    fn default() -> Self {
        let root = common::next_id();

        Self {
            nodes: HashMap::from([(root, Node::Dir(root, BTreeMap::new()))]),
            root,
            current: Vec::new(),
            locks: HashMap::new(),
            faults: Faults::default(),
            opened: Vec::new(),
            looked: 0,
            basic: false,
            case_sensitive: true,
        }
    }
}

/// The steps that lead to something from the root.
fn steps(names: &[Name]) -> Vec<Step> {
    names.iter().cloned().map(Step::Name).collect()
}

impl State {
    fn find(&self, id: NodeId) -> io::Result<&Node> {
        self.nodes
            .get(&id)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn is_dir(&self, id: NodeId) -> bool {
        matches!(self.nodes.get(&id), Some(Node::Dir(..)))
    }

    fn entries(&self, id: NodeId) -> io::Result<&BTreeMap<Name, NodeId>> {
        match self.find(id)? {
            Node::Dir(_, entries) => Ok(entries),
            _ => error(ErrorKind::NotADirectory),
        }
    }

    fn entries_mut(&mut self, id: NodeId) -> io::Result<&mut BTreeMap<Name, NodeId>> {
        match self.nodes.get_mut(&id) {
            Some(Node::Dir(_, entries)) => Ok(entries),
            Some(..) => error(ErrorKind::NotADirectory),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Add a node, which has no name until it is given one.
    fn insert(&mut self, node: Node) -> NodeId {
        let id = node.id();
        self.nodes.insert(id, node);
        id
    }

    /// Give something a name in a directory.
    fn name(&mut self, dir: NodeId, name: Name, id: NodeId) -> io::Result<()> {
        self.entries_mut(dir)?.insert(name, id);
        Ok(())
    }

    /// What is called `name` in a directory, and what it is called there,
    /// which can differ by case.
    fn lookup(&self, dir: NodeId, name: &[u8]) -> io::Result<Option<(Name, NodeId)>> {
        let entries = self.entries(dir)?;

        let found = if self.case_sensitive {
            entries.get_key_value(name)
        } else {
            entries
                .iter()
                .find(|(entry, _)| unix::same_name(entry, name))
        };

        Ok(found.map(|(name, id)| (name.clone(), *id)))
    }

    /// The steps from the root of a path.
    fn steps(&self, parsed: Parsed) -> Vec<Step> {
        let mut out = if parsed.absolute {
            Vec::new()
        } else {
            steps(&self.current)
        };

        out.extend(parsed.steps);
        out
    }

    /// What steps from the root lead to, and the names that lead there
    /// without links, which are there even if only the last one is not.
    /// `follow` is whether the last one is followed if it is a link.
    fn walk(&self, steps: Vec<Step>, follow: bool) -> io::Result<(Vec<Name>, Option<NodeId>)> {
        let mut current = self.root;
        let mut out = Vec::new();
        let mut trail = Vec::new();
        let mut pending = steps.into_iter().rev().collect::<Vec<_>>();
        let mut followed = 0;

        while let Some(step) = pending.pop() {
            if !self.is_dir(current) {
                return error(ErrorKind::NotADirectory);
            }

            let name = match step {
                Step::Current => continue,
                Step::Parent => {
                    if let Some(previous) = trail.pop() {
                        current = previous;
                        out.pop();
                    }

                    continue;
                }
                Step::Name(name) => name,
            };

            let last = pending.is_empty();

            let Some((stored, next)) = self.lookup(current, &name)? else {
                if last {
                    out.push(name);
                    return Ok((out, None));
                }

                return error(ErrorKind::NotFound);
            };

            match self.find(next)? {
                Node::Symlink(_, target) if follow || !last => {
                    followed += 1;

                    if followed > MAX_FOLLOW {
                        return Err(io::Error::other("too many levels of symbolic links"));
                    }

                    let parsed = unix::parse(target)?;
                    pending.extend(parsed.steps.into_iter().rev());

                    // What is relative is from the directory that the link
                    // is in, which is where this is.
                    if parsed.absolute {
                        current = self.root;
                        out.clear();
                        trail.clear();
                    }
                }
                _ => {
                    out.push(stored);
                    trail.push(current);
                    current = next;
                }
            }
        }

        Ok((out, Some(current)))
    }

    /// What a path leads to, and its names without links.
    fn resolve(&self, path: &[u8], follow: bool) -> io::Result<(Vec<Name>, NodeId)> {
        match self.walk(self.steps(unix::parse(path)?), follow)? {
            (names, Some(id)) => Ok((names, id)),
            (_, None) => error(ErrorKind::NotFound),
        }
    }

    /// The directory that the last name of a path is in, and that name.
    fn parent(&self, path: &[u8]) -> io::Result<(Vec<Name>, NodeId, Name)> {
        let (parsed, name) = unix::parse(path)?.split_last()?;
        self.parent_of(self.steps(parsed), name)
    }

    fn parent_of(&self, steps: Vec<Step>, name: Name) -> io::Result<(Vec<Name>, NodeId, Name)> {
        let (names, Some(dir)) = self.walk(steps, true)? else {
            return error(ErrorKind::NotFound);
        };

        if !self.is_dir(dir) {
            return error(ErrorKind::NotADirectory);
        }

        Ok((names, dir, name))
    }

    /// What is at the last name of a path, which is not followed if it is a
    /// link, and where it is.
    fn entry(&self, path: &[u8]) -> io::Result<(Vec<Name>, NodeId, Name, NodeId)> {
        let (names, dir, name) = self.parent(path)?;

        match self.lookup(dir, &name)? {
            Some((name, id)) => Ok((names, dir, name, id)),
            None => error(ErrorKind::NotFound),
        }
    }

    /// Where something new is to be made.
    fn vacant(&self, path: &[u8]) -> io::Result<(NodeId, Name)> {
        let (_, dir, name) = self.parent(path)?;
        self.vacant_in(dir, name)
    }

    fn vacant_in(&self, dir: NodeId, name: Name) -> io::Result<(NodeId, Name)> {
        if self.lookup(dir, &name)?.is_some() {
            return error(ErrorKind::AlreadyExists);
        }

        Ok((dir, name))
    }

    fn is_empty(&self, id: NodeId) -> bool {
        self.entries(id).is_ok_and(BTreeMap::is_empty)
    }

    fn paths(&self, names: &mut Vec<Name>, id: NodeId, out: &mut Vec<Vec<u8>>) {
        let Ok(entries) = self.entries(id) else {
            return;
        };

        for (name, child) in entries {
            names.push(name.clone());

            if self.is_dir(*child) {
                self.paths(names, *child, out);
            } else {
                out.push(unix::write(names));
            }

            names.pop();
        }
    }

    fn touch(&self, id: NodeId) {
        let Ok(node) = self.find(id) else {
            return;
        };

        node.renamed();

        if let Ok(entries) = self.entries(id) {
            for child in entries.values() {
                self.touch(*child);
            }
        }
    }

    fn prune(&mut self) {
        let mut live = HashSet::new();
        let mut queue = Vec::from([self.root]);

        while let Some(id) = queue.pop() {
            if !live.insert(id) {
                continue;
            }

            if let Ok(entries) = self.entries(id) {
                queue.extend(entries.values().copied());
            }
        }

        self.nodes.retain(|id, _| live.contains(id));
        self.locks.retain(|id, _| live.contains(id));
    }

    fn metadata(&mut self, id: NodeId) -> io::Result<Metadata> {
        self.looked = self.looked.saturating_add(1);

        Ok(match self.find(id)? {
            Node::Dir(id, _) => common::dir_metadata(*id),
            Node::Symlink(id, target) => common::link_metadata(*id, target.len() as u64),
            Node::File(file) => common::file_metadata(file),
        })
    }

    #[cfg(unix)]
    fn file(&self, id: NodeId) -> io::Result<&SharedFile> {
        match self.find(id)? {
            Node::File(file) => Ok(file),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    /// Make the directories that steps lead through.
    fn create_dirs(&mut self, steps: Vec<Step>) -> io::Result<()> {
        let count = steps.len();
        let mut at = Vec::new();

        for (n, step) in steps.into_iter().enumerate() {
            match step {
                Step::Parent => {
                    at.pop();
                    continue;
                }
                Step::Current => continue,
                Step::Name(name) => at.push(name),
            }

            let last = n + 1 == count;

            // Where it is can be somewhere else than the path says, after a
            // symbolic link.
            // What is not there, even on the way to where a link leads, is
            // made, unless something else is called that.
            let found = match self.walk(self::steps(&at), true) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok((Vec::new(), None)),
                found => found,
            };

            match found {
                Ok((found, Some(id))) if self.is_dir(id) => at = found,
                Ok((_, Some(..))) if last => return error(ErrorKind::AlreadyExists),
                Ok((_, Some(..))) => return error(ErrorKind::NotADirectory),
                Ok((_, None)) => {
                    let mut parent = at.clone();
                    let name = parent.pop().ok_or(ErrorKind::InvalidInput)?;
                    let (_, dir, name) = self.parent_of(self::steps(&parent), name)?;
                    let (dir, name) = self.vacant_in(dir, name)?;
                    let id = self.insert(Node::Dir(common::next_id(), BTreeMap::new()));
                    self.name(dir, name, id)?;
                }
                Err(e) if last => match self.walk(self::steps(&at), false) {
                    Ok((_, Some(..))) => return error(ErrorKind::AlreadyExists),
                    _ => return Err(e),
                },
                Err(e) => return Err(e),
            }
        }

        Ok(())
    }
}

impl UnixMemory {
    pub(crate) fn case_sensitive(&self, yes: bool) {
        guard(&self.state).case_sensitive = yes;
    }

    pub(crate) fn basic(&self, yes: bool) {
        guard(&self.state).basic = yes;
    }

    pub(crate) fn fail(&self, after: usize, times: usize) -> bool {
        guard(&self.state).faults.fail(after, times)
    }

    pub(crate) fn later(&self, after: usize, f: impl FnOnce(&Self) + Send + 'static) {
        guard(&self.state).faults.later(after, Box::new(f));
    }

    pub(crate) fn opened(&self) -> Vec<Vec<u8>> {
        let opened = core::mem::take(&mut guard(&self.state).opened);
        opened.iter().map(|names| unix::write(names)).collect()
    }

    pub(crate) fn looked(&self) -> usize {
        core::mem::take(&mut guard(&self.state).looked)
    }

    /// Has to come before anything is changed.
    fn change(&self) -> io::Result<()> {
        let due = guard(&self.state).faults.due();

        if let Some(due) = due {
            due(self);
        }

        guard(&self.state).faults.check()
    }

    pub(crate) fn put(&self, path: &[u8], data: &[u8]) -> io::Result<()> {
        let (parent, _) = unix::parse(path)?.split_last()?;
        self.change()?;

        let mut state = guard(&self.state);
        let steps = state.steps(parent);
        state.create_dirs(steps)?;

        if let (_, Some(id)) = state.walk(state.steps(unix::parse(path)?), true)? {
            match state.find(id)? {
                Node::File(file) => common::replace(file, data),
                _ => return error(ErrorKind::IsADirectory),
            }
        } else {
            let (dir, name) = state.vacant(path)?;
            let (_, file) = common::new_file(data.to_vec());
            let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
            state.name(dir, name, id)?;
        }

        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_executable(&self, path: &[u8], executable: bool) -> io::Result<()> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        common::set_executable(state.file(id)?, executable);
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn set_capabilities(&self, path: &[u8], names: &[&str]) -> io::Result<()> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        common::set_capabilities(state.file(id)?, names)
    }

    pub(crate) fn list(&self, dir: &[u8]) -> Vec<Vec<u8>> {
        let state = guard(&self.state);

        let Ok((mut names, id)) = state.resolve(dir, true) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        state.paths(&mut names, id, &mut out);
        out
    }

    pub(crate) fn current_dir(&self) -> Vec<u8> {
        unix::write(&guard(&self.state).current)
    }

    pub(crate) fn set_current_dir(&self, path: &[u8]) -> io::Result<()> {
        let mut state = guard(&self.state);
        let (names, id) = state.resolve(path, true)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        state.current = names;
        Ok(())
    }

    pub(crate) fn metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        state.metadata(id)
    }

    pub(crate) fn symlink_metadata(&self, path: &[u8]) -> io::Result<Metadata> {
        let mut state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;
        state.metadata(id)
    }

    pub(crate) fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, false)?;

        match state.find(id)? {
            Node::Symlink(_, target) => Ok(target.to_vec()),
            _ => error(ErrorKind::InvalidInput),
        }
    }

    pub(crate) fn canonicalize(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        let (names, _) = guard(&self.state).resolve(path, true)?;
        Ok(unix::write(&names))
    }

    pub(crate) fn read_dir(&self, path: &[u8]) -> io::Result<Vec<(Name, Kind)>> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;
        let mut out = Vec::new();

        for (name, id) in state.entries(id)? {
            let kind = match state.find(*id)? {
                Node::Dir(..) => Kind::Dir,
                Node::Symlink(..) => Kind::Symlink,
                Node::File(..) => Kind::File,
            };

            out.push((name.clone(), kind));
        }

        Ok(out)
    }

    #[cfg(unix)]
    pub(crate) fn capabilities(&self, path: &[u8]) -> io::Result<Capabilities> {
        let state = guard(&self.state);
        let (_, id) = state.resolve(path, true)?;

        Ok(match state.find(id)? {
            Node::File(file) => guard(file).capabilities,
            _ => Capabilities::NONE,
        })
    }

    pub(crate) fn create_dir_all(&self, path: &[u8]) -> io::Result<()> {
        let parsed = unix::parse(path)?;
        self.change()?;
        let mut state = guard(&self.state);
        let steps = state.steps(parsed);
        state.create_dirs(steps)
    }

    pub(crate) fn open(&self, path: &[u8]) -> io::Result<File> {
        let mut state = guard(&self.state);
        let (names, id) = state.resolve(path, true)?;

        let file = match state.find(id)? {
            Node::File(file) => file.clone(),
            _ => return error(ErrorKind::IsADirectory),
        };

        state.opened.push(names);
        Ok(common::reader(file))
    }

    /// Create a file, with `set` done to it first.
    fn create_file(
        &self,
        path: &[u8],
        set: impl FnOnce(&mut common::PlainMemoryFile),
    ) -> io::Result<File> {
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(path)?;

        let (_, mut file) = common::new_file(Vec::new());
        set(&mut file);
        let file = Arc::new(Mutex::new(file));
        let id = state.insert(Node::File(file.clone()));
        state.name(dir, name, id)?;

        let fs = self.clone();
        Ok(common::writer(file, move || fs.change()))
    }

    pub(crate) fn create(&self, path: &[u8]) -> io::Result<File> {
        self.create_file(path, |_| {})
    }

    #[cfg(unix)]
    pub(crate) fn create_executable(&self, path: &[u8]) -> io::Result<File> {
        self.create_file(path, |file| file.executable = true)
    }

    pub(crate) fn symlink(&self, target: &[u8], path: &[u8]) -> io::Result<()> {
        unix::parse(target)?;
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(path)?;
        let id = state.insert(Node::Symlink(common::next_id(), target.into()));
        state.name(dir, name, id)
    }

    pub(crate) fn hard_link(&self, original: &[u8], path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        let (_, id) = state.resolve(original, false)?;

        if state.is_dir(id) {
            return error(ErrorKind::PermissionDenied);
        }

        let (dir, name) = state.vacant(path)?;
        state.find(id)?.renamed();
        state.name(dir, name, id)
    }

    pub(crate) fn copy(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (dir, name) = state.vacant(to)?;
        let (_, id) = state.resolve(from, true)?;

        let (_, copy) = match state.find(id)? {
            Node::File(file) => common::copy_file(file)?,
            _ => return error(ErrorKind::IsADirectory),
        };

        let id = state.insert(Node::File(Arc::new(Mutex::new(copy))));
        state.name(dir, name, id)
    }

    pub(crate) fn rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (mut from_path, from_dir, from_name) = state.parent(from)?;
        let from_entry = state.lookup(from_dir, &from_name)?;
        let (mut to_path, to_dir, to_name) = state.parent(to)?;
        let existing = state.lookup(to_dir, &to_name)?;

        let Some((from_name, from_id)) = from_entry else {
            return error(ErrorKind::NotFound);
        };

        // The same name, which can be written with another case.
        if let Some((name, _)) = &existing
            && from_dir == to_dir
            && *name == from_name
        {
            if to_name != from_name {
                let entries = state.entries_mut(from_dir)?;
                entries.remove(&from_name);
                entries.insert(to_name, from_id);
                state.find(from_id)?.renamed();
            }

            return Ok(());
        }

        let dir = state.is_dir(from_id);
        from_path.push(from_name.clone());

        to_path.push(match &existing {
            Some((name, _)) => name.clone(),
            None => to_name.clone(),
        });

        if dir && to_path.starts_with(&from_path) {
            return error(ErrorKind::InvalidInput);
        }

        match (dir, existing.as_ref().map(|(_, id)| *id)) {
            // Both are names of the same file, which then keeps them.
            (false, Some(there)) if from_id == there => return Ok(()),
            (false, Some(id)) if state.is_dir(id) => return error(ErrorKind::IsADirectory),
            (true, Some(id)) if state.is_dir(id) && !state.is_empty(id) => {
                return error(ErrorKind::DirectoryNotEmpty);
            }
            (true, Some(id)) if !state.is_dir(id) => return error(ErrorKind::NotADirectory),
            _ => {}
        }

        state.find(from_id)?.renamed();

        if let Some((name, id)) = &existing {
            state.find(*id)?.renamed();
            state.entries_mut(to_dir)?.remove(name);
        }

        state.entries_mut(from_dir)?.remove(&from_name);
        state.name(to_dir, to_name, from_id)?;
        state.prune();
        Ok(())
    }

    pub(crate) fn exchange(&self, a: &[u8], b: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);

        if state.basic {
            return error(ErrorKind::Unsupported);
        }

        // Both lead somewhere before either has to be there.
        let (mut a_path, a_dir, a_name) = state.parent(a)?;
        let (mut b_path, b_dir, b_name) = state.parent(b)?;

        let Some((a_name, a_id)) = state.lookup(a_dir, &a_name)? else {
            return error(ErrorKind::NotFound);
        };

        let Some((b_name, b_id)) = state.lookup(b_dir, &b_name)? else {
            return error(ErrorKind::NotFound);
        };

        if a_dir == b_dir && a_name == b_name {
            return Ok(());
        }

        a_path.push(a_name.clone());
        b_path.push(b_name.clone());

        if a_path.starts_with(&b_path) || b_path.starts_with(&a_path) {
            return error(ErrorKind::InvalidInput);
        }

        state.find(a_id)?.renamed();
        state.find(b_id)?.renamed();
        state.name(a_dir, a_name, b_id)?;
        state.name(b_dir, b_name, a_id)
    }

    pub(crate) fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        match state.find(id)? {
            Node::Dir(..) => return error(ErrorKind::IsADirectory),
            node => node.renamed(),
        }

        state.entries_mut(dir)?.remove(&name);
        state.prune();
        Ok(())
    }

    pub(crate) fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        if !state.is_dir(id) {
            return error(ErrorKind::NotADirectory);
        }

        if !state.is_empty(id) {
            return error(ErrorKind::DirectoryNotEmpty);
        }

        state.entries_mut(dir)?.remove(&name);
        state.prune();
        Ok(())
    }

    pub(crate) fn remove_dir_all(&self, path: &[u8]) -> io::Result<()> {
        self.change()?;
        let mut state = guard(&self.state);
        let (_, dir, name, id) = state.entry(path)?;

        // A symbolic link is removed rather than what it leads to.
        if let Node::File(..) = state.find(id)? {
            return error(ErrorKind::NotADirectory);
        }

        state.touch(id);
        state.entries_mut(dir)?.remove(&name);
        state.prune();
        Ok(())
    }

    fn locked(&self, path: &[u8]) -> io::Result<Arc<Locked>> {
        let mut state = guard(&self.state);

        let id = if let (_, Some(id)) = state.walk(state.steps(unix::parse(path)?), true)? {
            id
        } else {
            let (dir, name) = state.vacant(path)?;
            let (_, file) = common::new_file(Vec::new());
            let id = state.insert(Node::File(Arc::new(Mutex::new(file))));
            state.name(dir, name, id)?;
            id
        };

        Ok(state.locks.entry(id).or_default().clone())
    }

    pub(crate) fn try_lock(&self, path: &[u8]) -> io::Result<Option<Lock>> {
        Ok(common::try_lock(self.locked(path)?))
    }

    pub(crate) fn lock(&self, path: &[u8]) -> io::Result<Lock> {
        Ok(common::lock(self.locked(path)?))
    }
}
