//! The layer below a filesystem in memory, when it is the upper layer of an
//! overlay.

use std::io;

use alloc::boxed::Box;
use alloc::vec::Vec;

use core::convert::Infallible;
use core::marker::PhantomData;

use crate::Capabilities;
use crate::metadata::Stat;
use crate::time::{Time, Times};
use crate::{File, FileId, Kind};

use super::common::NodeId;

/// What a filesystem in memory asks of the layer below it, when it is the
/// upper layer of an overlay. Whatever it does not have itself, it looks up
/// there, and it says what it has come to rely on being as it was found.
///
/// One that is not on top of anything is on top of [`NoLower`], which is
/// never asked anything.
/// What is in a directory, by name.
pub(crate) type Entries<U> = Vec<(Box<[U]>, Kind)>;

pub(crate) trait Lower: Send + 'static {
    /// Something that was found in the lower layer.
    type Origin: Copy + Eq + Send + 'static;
    /// What names are made of.
    type Unit: Copy + Ord + Send + 'static;

    /// The identity of something that is made in the upper layer, which is
    /// never that of something in the lower one.
    fn made(&self, id: NodeId) -> FileId;

    /// What the root that is written like this is in the lower layer, if it
    /// has it.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn root(&mut self, root: &[Self::Unit]) -> io::Result<Option<Self::Origin>>;

    /// The current directory of a drive, by its letter, if the lower layer is
    /// what has them, which only matters on Windows.
    ///
    /// # Errors
    ///
    /// If the lower layer can't say.
    fn current_dir_of(&self, drive: u8) -> io::Result<Option<Box<[Self::Unit]>>> {
        _ = drive;
        Ok(None)
    }

    /// What is called `name` in a directory, if anything.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn lookup(
        &mut self,
        dir: Self::Origin,
        name: &[Self::Unit],
    ) -> io::Result<Option<(Self::Origin, Kind)>>;

    /// What something that was looked up is called where it was found, if
    /// that can be written otherwise than it was looked up by.
    fn name(&self, _: Self::Origin) -> Option<&[Self::Unit]> {
        None
    }

    /// Everything that is in a directory.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn list(&mut self, dir: Self::Origin) -> io::Result<Entries<Self::Unit>>;

    /// Something that was listed in a directory.
    fn found(&mut self, dir: Self::Origin, name: &[Self::Unit], kind: Kind) -> Self::Origin;

    /// Whether something that was found is still there, which is only looked
    /// at again if nothing relies on it.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn refresh(&mut self, node: Self::Origin) -> io::Result<Fresh<Self::Origin>>;

    /// Whether something is relied on, so that it stays as it was found.
    fn kept(&self, node: Self::Origin) -> bool;

    /// Be told that something is relied on.
    ///
    /// # Errors
    ///
    /// If what is relied on has to be looked at, and can't be.
    fn rely(&mut self, rely: Rely<Self::Origin, Self::Unit>) -> io::Result<()>;

    /// What is known about something.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn metadata(&self, node: Self::Origin) -> io::Result<Stat>;

    /// What is known about the directory that is found by following `names` from
    /// `dir`, if one that is made there in the upper layer becomes that one
    /// rather than a new one. It does not if anything on the way there is
    /// among what is `used` for something else.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn becomes(
        &self,
        dir: Self::Origin,
        names: &[&[Self::Unit]],
        used: impl FnOnce() -> Vec<Self::Origin>,
    ) -> io::Result<Option<Stat>> {
        _ = (dir, names, used);
        Ok(None)
    }

    /// What a file is known as in the lower layer, if it has more than one name
    /// there, so that what is written by one of them is written to them all.
    fn shared(&self, node: Self::Origin) -> Option<FileId> {
        _ = node;
        None
    }

    /// Be told how many more names what is relied on has than it had, or fewer.
    fn linked(&mut self, node: Self::Origin, more: i64) {
        _ = (node, more);
    }

    /// What is known about something in the lower layer that has been opened,
    /// with the names that it has by now.
    fn opened(&self, metadata: Stat) -> Stat {
        metadata
    }

    /// Where a symbolic link leads.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn target(&self, node: Self::Origin) -> io::Result<Box<[Self::Unit]>>;

    /// Whether a symbolic link leads to a directory, which only matters on
    /// Windows.
    fn leads_to_dir(&self, node: Self::Origin) -> bool;

    /// Read a file.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be read.
    fn open(&self, node: Self::Origin) -> io::Result<File>;

    /// What a file is allowed to do when it runs, which only those on Unix
    /// have.
    ///
    /// # Errors
    ///
    /// If the lower layer can't be looked at.
    fn capabilities(&self, node: Self::Origin) -> io::Result<Capabilities> {
        _ = node;
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Set the permission bits of something, which only those that stage
    /// changes can do.
    ///
    /// # Errors
    ///
    /// If it can't be looked at, or can't be changed.
    fn set_mode(&mut self, node: Self::Origin, mode: u32) -> io::Result<()> {
        _ = (node, mode);
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Set whether something can only be read, which only those that stage
    /// changes on Windows can do.
    ///
    /// # Errors
    ///
    /// If it can't be looked at, or can't be changed.
    fn set_only_read(&mut self, node: Self::Origin, only_read: bool) -> io::Result<()> {
        _ = (node, only_read);
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Whether a file that can only be read can't be written to or replaced, and
    /// a directory can't be removed. What is staged can be, since it is not done
    /// to what is there itself.
    fn denies_only_read(&self) -> bool {
        true
    }

    /// The time that a change gets, if it goes by the clock of the lower
    /// layer rather than by that of the filesystem in memory.
    fn now(&self) -> Option<Time> {
        None
    }

    /// Set the times of something, which only those that stage changes can
    /// do.
    ///
    /// # Errors
    ///
    /// If it can't be looked at, or can't be changed.
    fn set_times(&mut self, node: Self::Origin, times: Times) -> io::Result<()> {
        _ = (node, times);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// What was found in the lower layer, looked at again.
pub(crate) enum Fresh<O> {
    /// It is still there.
    Same,
    /// There is nothing there any more.
    Gone,
    /// Something else is there now.
    Other(O, Kind),
}

/// Something that the upper layer has come to rely on in the lower one.
pub(crate) enum Rely<O, U> {
    /// That it is what it was found to be, since it has been moved, linked,
    /// copied, replaced or removed.
    Node(O),
    /// That it has got or lost a name.
    Touch(O),
    /// That what is in it is what it was, since it has been replaced or
    /// removed with everything in it.
    Listing(O),
    /// That it, and what it is in, is the directory that it was, since
    /// something has changed in it.
    Inside(O),
    /// That nothing is called this in it, since something has been made
    /// there.
    Vacant(O, Box<[U]>),
}

/// The lower layer of a filesystem that is not on top of anything.
pub(crate) struct NoLower<U> {
    _unit: PhantomData<fn() -> U>,
}

impl<U> Default for NoLower<U> {
    fn default() -> Self {
        Self { _unit: PhantomData }
    }
}

impl<U> Lower for NoLower<U>
where
    U: Copy + Ord + Send + 'static,
{
    type Origin = Infallible;
    type Unit = U;

    fn made(&self, id: NodeId) -> FileId {
        FileId::new(0, id.number)
    }

    fn root(&mut self, _: &[U]) -> io::Result<Option<Infallible>> {
        Ok(None)
    }

    fn lookup(&mut self, dir: Infallible, _: &[U]) -> io::Result<Option<(Infallible, Kind)>> {
        match dir {}
    }

    fn list(&mut self, dir: Infallible) -> io::Result<Vec<(Box<[U]>, Kind)>> {
        match dir {}
    }

    fn found(&mut self, dir: Infallible, _: &[U], _: Kind) -> Infallible {
        dir
    }

    fn refresh(&mut self, node: Infallible) -> io::Result<Fresh<Infallible>> {
        match node {}
    }

    fn kept(&self, node: Infallible) -> bool {
        match node {}
    }

    fn rely(&mut self, rely: Rely<Infallible, U>) -> io::Result<()> {
        match rely {
            Rely::Node(node)
            | Rely::Touch(node)
            | Rely::Listing(node)
            | Rely::Inside(node)
            | Rely::Vacant(node, _) => match node {},
        }
    }

    fn metadata(&self, node: Infallible) -> io::Result<Stat> {
        match node {}
    }

    fn target(&self, node: Infallible) -> io::Result<Box<[U]>> {
        match node {}
    }

    fn leads_to_dir(&self, node: Infallible) -> bool {
        match node {}
    }

    fn open(&self, node: Infallible) -> io::Result<File> {
        match node {}
    }
}
