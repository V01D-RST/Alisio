//! Starts other programs. The kernel only knows how to start the first one.

use core::fmt;

use alisio_abi::archive::{self, ArchiveError};
use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;
use alisio_elf::image::{self, ImageError, Part};
use alisio_elf::{Elf, ElfError};

use crate::groups::{OWN, create_group, set_limit};
use crate::messages::{Own, create_channel, send};
use crate::objects::*;

/// Why a program cannot start. Nothing is left of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    Archive(ArchiveError),
    Corrupt(ElfError),
    Refused(ImageError),
    Kernel(Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Archive(ArchiveError::Damaged) => write!(f, "the file with the programs is damaged"),
            Self::Archive(ArchiveError::Missing) => write!(f, "it is not in the file with the programs"),
            Self::Corrupt(e) => write!(f, "it is not a valid program: {e:?}"),
            Self::Refused(e) => write!(f, "it is not safe to run: {e:?}"),
            Self::Kernel(e) => write!(f, "the kernel says {e:?}"),
        }
    }
}

impl From<Error> for StartError {
    fn from(error: Error) -> Self {
        Self::Kernel(error)
    }
}

/// The most that a program can have, with everything that it starts.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// In bytes. It includes what the kernel needs for it.
    pub memory: u64,
    pub threads: u64,
}

/// A program that this one has started.
pub struct Child {
    /// With that program, and nothing else. They end when nobody has this.
    pub group: Owned,
    pub process: Owned,
    /// The other side is what it has got.
    pub channel: Owned,
}

/// The archive that the first program gets, which will be at `place` for ever.
pub fn archive(own: &Own, place: u64) -> Result<&'static [u8], StartError> {
    let first = own.first.ok_or(StartError::Archive(ArchiveError::Damaged))?;
    let (memory, len) = (first.archive, first.archive_len);
    if len == 0 {
        return Ok(&[]);
    }
    map(own.space, place, memory, 0, len.next_multiple_of(PAGE_SIZE), Rights::READ)?;
    // SAFETY: that much has just been put there, and nobody can write in it, nor take it away
    // without a promise that nothing uses it.
    Ok(unsafe { core::slice::from_raw_parts(place as *const u8, len as usize) })
}

/// Starts the program with that name in the archive, or fails without leaving anything behind. What it
/// has counts for a group of its own.
/// `space` is the one of this program, and there must be nothing at `place`, for a moment, in as
/// many addresses as the program has.
pub fn start(
    space: Handle,
    place: u64,
    archive: &[u8],
    name: &str,
    number: u64,
    limits: Limits,
) -> Result<Child, StartError> {
    let file = archive::find(archive, name).map_err(StartError::Archive)?;
    let elf = Elf::parse(file).map_err(StartError::Corrupt)?;
    let parts = image::parts(&elf).map_err(StartError::Refused)?;
    let group = Owned::new(create_group(OWN)?);
    set_limit(group.get(), MEMORY, limits.memory)?;
    set_limit(group.get(), THREADS, limits.threads)?;
    let its_space = Owned::new(create_space_in(group.get())?);
    for Part { addresses, contents, rights } in parts {
        let size = addresses.end - addresses.start;
        let memory = Owned::new(create_memory_in(group.get(), size)?);
        write(space, place, memory.get(), contents)?;
        map(its_space.get(), addresses.start, memory.get(), 0, size, rights)?;
    }
    let process = Owned::new(create_process_in(group.get(), its_space.get())?);
    let [channel, its_channel] = create_channel()?.map(Owned::new);
    let its_process = Owned::new(copy(process.get(), first_rights::PROCESS)?);
    let mut letter = Letter::EMPTY;
    letter.write(&[], &[its_process.get(), its_space.get()]);
    send(channel.get(), &letter)?;
    [its_process, its_space].into_iter().for_each(|sent| _ = sent.release());
    let (code, given) = (elf.entry(), Some(its_channel.get()));
    let start = Start { code, stack: STACK_END, number, given, is_background: false };
    // SAFETY: it is another program.
    let thread = unsafe { start_thread(process.get(), start) }?;
    its_channel.release();
    drop(Owned::new(thread));
    Ok(Child { group, process, channel })
}

/// Writes at the beginning of a memory that is not in this space.
fn write(space: Handle, place: u64, memory: Handle, contents: &[u8]) -> Result<(), Error> {
    if contents.is_empty() {
        return Ok(());
    }
    let size = (contents.len() as u64).next_multiple_of(PAGE_SIZE);
    map(space, place, memory, 0, size, Rights::READ.and(Rights::WRITE))?;
    // SAFETY: that much has just been put there, only this knows it, and then nobody uses it.
    unsafe {
        (place as *mut u8).copy_from_nonoverlapping(contents.as_ptr(), contents.len());
        unmap(space, place, size)
    }
}
