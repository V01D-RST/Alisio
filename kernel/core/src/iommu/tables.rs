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

//! What a device sees at each address (3.7 and 9.8).

use alisio_abi::program::Error;

use super::Memory;

/// What a device can do with a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub read: bool,
    pub write: bool,
}

/// Page tables for a unit. They always have small pages.
#[derive(Debug)]
pub struct Tables {
    pub root: u64,
    /// From 3 to 5.
    pub levels: u32,
}

const READ: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
/// Of the next table, or of the page. The kernel never uses pages over this.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

const ENTRIES: u64 = 512;
const PAGE_BITS: u32 = 12;

/// Where the entry for an address is, in a table of that level. Those of the pages are of level 0.
fn entry_for(table: u64, level: u32, address: u64) -> u64 {
    table + (address >> (PAGE_BITS + 9 * level)) % ENTRIES * 8
}

impl Tables {
    /// Pages that putting that many bytes somewhere can need, at most. Not counting the first one.
    pub const fn most_pages(size: u64) -> u64 {
        // At each level, one more at each end.
        (size >> 21) + (size >> 30) + (size >> 39) + (size >> 48) + 4 * 2
    }

    /// Nothing is anywhere. `None` without memory.
    pub fn new(levels: u32, memory: &mut impl Memory) -> Option<Self> {
        Some(Self { root: memory.take_table()?, levels })
    }

    /// Puts these pages one after another from `start`, where there can be nothing. If there is no memory
    /// for the tables, some of them can be there.
    pub fn map(
        &mut self,
        start: u64,
        pages: impl Iterator<Item = u64>,
        access: Access,
        memory: &mut impl Memory,
    ) -> Result<(), Error> {
        let Access { read, write } = access;
        let flags = if read { READ } else { 0 } | if write { WRITE } else { 0 };
        for (address, page) in (start..).step_by(1 << PAGE_BITS).zip(pages) {
            let mut table = self.root;
            for level in (1..self.levels).rev() {
                let place = entry_for(table, level, address);
                let mut entry = memory.read(place);
                if entry == 0 {
                    // What can be done is the least of what all the levels allow.
                    entry = memory.take_table().ok_or(Error::OUT_OF_MEMORY)? | READ | WRITE;
                    memory.show(place, entry);
                }
                table = entry & ADDRESS;
            }
            let place = entry_for(table, 0, address);
            assert_eq!(memory.read(place), 0, "there is something at {address:#x}");
            memory.show(place, page | flags);
        }
        Ok(())
    }

    /// Takes away what is in that many pages from `start`. The unit can remember it until it is told to
    /// forget it. The tables stay for whatever comes next.
    pub fn unmap(&mut self, start: u64, count: u64, memory: &mut impl Memory) {
        for address in (start..).step_by(1 << PAGE_BITS).take(count as usize) {
            let mut table = Some(self.root);
            for level in (1..self.levels).rev() {
                let next = |table| memory.read(entry_for(table, level, address)) & ADDRESS;
                table = table.map(next).filter(|table| *table != 0);
            }
            if let Some(table) = table {
                memory.show(entry_for(table, 0, address), 0);
            }
        }
    }

    /// The unit must have forgotten them.
    pub fn free(self, memory: &mut impl Memory) {
        free(self.root, self.levels - 1, memory);
    }
}

/// Up to four times inside itself.
fn free(table: u64, level: u32, memory: &mut impl Memory) {
    if level > 0 {
        for place in (table..).step_by(8).take(ENTRIES as usize) {
            let next = memory.read(place) & ADDRESS;
            if next != 0 {
                free(next, level - 1, memory);
            }
        }
    }
    memory.free_page(table);
}
