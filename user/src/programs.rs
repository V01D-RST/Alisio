// Copyright 2027 V01D-RST
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Starts other programs. The kernel only knows how to start the first one.

use core::fmt;

use alisio_abi::archive::{self, ArchiveError};
use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;
use alisio_elf::image::{self, ImageError, Part};
use alisio_elf::{Elf, ElfError};

use crate::birth::{Given, Own};
use crate::groups::{OWN, create_group, set_limit};
use crate::messages::{create_channel, send};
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

impl StartError {
    /// Whether it could start later: what it needs is all right.
    pub fn is_temporary(self) -> bool {
        matches!(self, Self::Kernel(_))
    }
}

/// How a program ended, to tell somebody.
#[derive(Clone, Copy, Debug)]
pub struct Ending(pub Status);

impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let detail = self.0.0 as u32;
        match self.0 {
            Status::KILLED => write!(f, "was ended by another program"),
            Status::OUT_OF_MEMORY => write!(f, "ran out of memory"),
            Status::DEVICE_FAILED => write!(f, "ended because its device tried something that it cannot do"),
            status if status == Status::exited(detail) => write!(f, "ended with code {detail}"),
            _ => write!(f, "failed with exception {detail}"),
        }
    }
}

/// The most that a program can have, with everything that it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// In bytes. It includes what the kernel needs for it.
    pub memory: u64,
    pub threads: u64,
}

/// A program that this one has started.
#[derive(Debug)]
pub struct Child {
    /// With that program, and nothing else. They end when nobody has this.
    pub group: Owned,
    pub process: Owned,
    /// The other side is what it has got.
    pub channel: Owned,
}

/// Addresses that programs do not use for anything else, for [`Starter::new`].
pub const ARCHIVE_ADDRESS: u64 = 0x1_0000_0000;
pub const PLACE: u64 = 0x2_0000_0000;

/// Starts programs, from an archive.
#[derive(Clone, Copy, Debug)]
pub struct Starter<'a> {
    /// The space of this program. There must be nothing at `place`, for a moment, in as many addresses as
    /// the largest program has.
    pub space: Handle,
    pub place: u64,
    pub archive: &'a [u8],
    pub cpus: u64,
}

impl Starter<'static> {
    /// With what this program has got. The archive will be at `archive` for ever. If a part of it is missing,
    /// there is nothing to start.
    pub fn new(own: &Own, archive: u64, place: u64) -> Result<Self, StartError> {
        let (space, cpus) = (own.space, own.cpus);
        let damaged = StartError::Archive(ArchiveError::Damaged);
        let (memory, len) = own.archive.filter(|(_, len)| *len > 0).ok_or(damaged)?;
        map(space, archive, memory, 0, len.next_multiple_of(PAGE_SIZE), Rights::READ)?;
        // SAFETY: that much has just been put there, and nobody can write in it, nor take it away
        // without a promise that nothing uses it.
        let archive = unsafe { core::slice::from_raw_parts(archive as *const u8, len as usize) };
        // Nobody has this name, but all the others are looked at.
        match archive::find(archive, "") {
            Err(ArchiveError::Damaged) => Err(damaged),
            _ => Ok(Self { space, place, archive, cpus }),
        }
    }
}

/// Starts only one, for a program that will not start others. Its addresses are as before.
pub fn start_one(
    own: &Own,
    name: &str,
    number: u64,
    limits: Limits,
    given: Given,
) -> Result<Child, StartError> {
    let starter = Starter::new(own, ARCHIVE_ADDRESS, PLACE)?;
    let result = starter.start(name, number, limits, given);
    let size = (starter.archive.len() as u64).next_multiple_of(PAGE_SIZE);
    // SAFETY: only the starter used it, and it goes no further than this.
    unsafe { unmap(own.space, ARCHIVE_ADDRESS, size) }?;
    result
}

impl Starter<'_> {
    /// Starts the program with that name, or fails without leaving anything behind. What it has counts for a
    /// group of its own.
    pub fn start(&self, name: &str, number: u64, limits: Limits, given: Given) -> Result<Child, StartError> {
        let file = archive::find(self.archive, name).map_err(StartError::Archive)?;
        let elf = Elf::parse(file).map_err(StartError::Corrupt)?;
        let parts = image::parts(&elf).map_err(StartError::Refused)?;
        let group = Owned::new(create_group(OWN)?);
        set_limit(group.get(), MEMORY, limits.memory)?;
        set_limit(group.get(), THREADS, limits.threads)?;
        let its_space = Owned::new(create_space_in(group.get())?);
        for Part { addresses, contents, rights } in parts {
            let size = addresses.end - addresses.start;
            let memory = Owned::new(create_memory_in(group.get(), size)?);
            write(self.space, self.place, memory.get(), contents)?;
            map(its_space.get(), addresses.start, memory.get(), 0, size, rights)?;
        }
        let process = Owned::new(create_process_in(group.get(), its_space.get())?);
        let [channel, its_channel] = create_channel()?.map(Owned::new);
        let its_process = Owned::new(copy(process.get(), first_rights::PROCESS)?);
        let mut letter = Letter::EMPTY;
        given.write(&mut letter, [its_process.get(), its_space.get()], self.cpus);
        send(channel.get(), &letter)?;
        [its_process, its_space].into_iter().for_each(|sent| _ = sent.release());
        given.release();
        let (code, own_channel) = (elf.entry(), Some(its_channel.get()));
        let start = Start { code, stack: STACK_END, number, given: own_channel, is_background: false };
        // SAFETY: it is another program.
        let thread = unsafe { start_thread(process.get(), start) }?;
        its_channel.release();
        drop(Owned::new(thread));
        Ok(Child { group, process, channel })
    }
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
