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

//! FAT32, only as far as it takes to add files to a directory of a volume without any danger for what there is
//! (docs/adr/0019).
//!
//! It is written with "FAT32 File System Specification", version 1.03, of Microsoft, which is what "FAT32" means
//! in the comments, with the name of the part.
//!
//! The power can go away at any moment, and then nobody knows which of the last sectors were written, so:
//! - What there was is never written again: neither the contents of the other files, nor the sectors of the table
//!   where they are, nor any directory but the one of the new files. See [`Volume::create`].
//! - Each thing is safe before anything else leads to it: see [`Volume::append`].
//!
//! This believes that a sector is written whole or not at all.
#![cfg_attr(not(test), no_std)]

use core::fmt;

mod files;
mod names;
#[cfg(test)]
mod tests;
mod volume;

pub use files::NewFile;
pub use names::Name;
pub use volume::{Directory, Volume};

/// The bytes of each one. There are others, but not in the disks that this system uses.
pub const SECTOR: usize = 512;
/// How much is read or written at once, if it is together.
pub(crate) const PIECE: usize = 8 * SECTOR;

/// Where the volume is: a partition.
pub trait Disk {
    type Error;

    /// How many sectors it has.
    fn count(&self) -> u64;
    /// Some sectors, as many as fit in `buffer`.
    fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), Self::Error>;
    /// `bytes` are whole sectors. They could be written later than others that come after.
    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Self::Error>;
    /// If this goes well, all that was written is there even if the power goes away.
    fn sync(&mut self) -> Result<(), Self::Error>;
}

/// Why something cannot be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem<E> {
    Disk(E),
    /// It is not FAT32, or it uses something that this does not know.
    Unknown,
    /// What it says makes no sense.
    Damaged,
    /// That directory is not there.
    Missing,
    /// There already is something with that name.
    Repeated,
    /// There is no room for the contents, or for another name.
    Full,
}

impl<E> From<E> for Problem<E> {
    fn from(error: E) -> Self {
        Self::Disk(error)
    }
}

impl<E: fmt::Display> fmt::Display for Problem<E> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Disk(error) => error.fmt(f),
            Self::Unknown => f.write_str("it does not have a FAT32 volume that this understands"),
            Self::Damaged => f.write_str("the FAT32 volume is damaged"),
            Self::Missing => f.write_str("the directory is not there"),
            Self::Repeated => f.write_str("there already is a file with that name"),
            Self::Full => f.write_str("it is full"),
        }
    }
}
