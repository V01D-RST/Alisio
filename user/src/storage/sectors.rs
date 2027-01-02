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

//! A partition as the library of files wants it: see [`alisio_fat::Disk`].

use core::sync::atomic::AtomicU32;

use alisio_abi::program::*;

use super::SECTOR;
use super::door::{Failure, Piece, Volume};
use crate::birth::Own;
use crate::objects::{Owned, create_memory, map};
use crate::usb::memory::{PAGE, Shared};

/// Nothing else in the program uses these addresses, so there can only be one of these.
const SHARED: u64 = 0x1_0000_0000;

/// Whoever drives the disk moves the data to and from a page of this program, and from there it is copied.
#[derive(Debug)]
pub struct Sectors {
    volume: Volume,
    count: u64,
    page: &'static [AtomicU32],
    loan: u8,
}

impl Sectors {
    /// The partition that the program has to use.
    pub fn open(own: &Own) -> Result<Self, Failure> {
        let volume = Volume::open(own)?;
        let count = volume.describe()?.partition.count;
        let memory = Owned::new(create_memory(PAGE as u64)?);
        map(own.space, SHARED, memory.get(), 0, PAGE as u64, Rights::READ.and(Rights::WRITE))?;
        let loan = volume.lend(memory.get(), 1)?;
        // SAFETY: it is there, with zeros, and nothing takes it away. Both sides only see it as atomics.
        let page =
            unsafe { core::slice::from_raw_parts(SHARED as *const AtomicU32, PAGE / size_of::<u32>()) };
        Ok(Self { volume, count, page, loan })
    }

    fn shared(&self) -> Shared<'_> {
        // Only the driver knows where it is for the controller.
        Shared::new(self.page, &[0])
    }

    /// Each part of something that is in the disk from that sector, and where it is.
    fn pieces(&self, first: u64, len: usize) -> impl Iterator<Item = Piece> {
        let parts = (0..len).step_by(PAGE).map(move |start| (start, (len - start).min(PAGE)));
        parts.map(move |(start, len)| Piece {
            first: first + (start / SECTOR) as u64,
            count: (len / SECTOR) as u32,
            loan: self.loan,
            offset: 0,
        })
    }
}

impl alisio_fat::Disk for &Sectors {
    type Error = Failure;

    fn count(&self) -> u64 {
        self.count
    }

    fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), Failure> {
        for (piece, part) in self.pieces(first, buffer.len()).zip(buffer.chunks_mut(PAGE)) {
            self.volume.read(piece)?;
            self.shared().read_bytes(0, part);
        }
        Ok(())
    }

    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Failure> {
        for (piece, part) in self.pieces(first, bytes.len()).zip(bytes.chunks(PAGE)) {
            self.shared().write_bytes(0, part);
            self.volume.write(piece)?;
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), Failure> {
        self.volume.sync()
    }
}

const _: () = assert!(alisio_fat::SECTOR == SECTOR);
