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

//! Where the registers of a device are: what the specification calls Base Address Registers.

use core::ops::Range;

use alisio_abi::boot::PAGE_SIZE;

use super::{COMMAND_MASTER, COMMAND_MEMORY, COMMAND_PORTS, Config, Function};

/// The most that a device can have.
pub const ZONES: usize = 6;

const FIRST: u16 = 0x10;

/// Registers of a device, one after another in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone {
    /// Physical. It always is a multiple of the size.
    pub address: u64,
    pub size: u64,
}

/// The first address that cannot be of a device: the kernel has no room for any more (see
/// `alisio_abi::boot::DIRECT_MAP_BASE`), and no computer that we know has so many.
const LIMIT: u64 = 1 << 46;

impl Zone {
    /// The pages for its driver. There is nothing in those where something is `hidden`, and `None` at all if
    /// there is something of another device, whose zones start at `others`: whoever has a page has all of it.
    pub fn pages(
        self,
        hidden: &Range<u64>,
        others: &[u64],
    ) -> Option<impl Iterator<Item = Option<u64>> + Clone> {
        let start = self.address / PAGE_SIZE * PAGE_SIZE;
        let end = (self.address + self.size).next_multiple_of(PAGE_SIZE);
        if others.iter().any(|other| (start..end).contains(other)) {
            return None;
        }
        let is_hidden = |page: u64| page < hidden.end && hidden.start < page + PAGE_SIZE;
        let pages = (start..end).step_by(PAGE_SIZE as usize);
        Some(pages.map(move |page| (!is_hidden(page)).then_some(page)))
    }
}

// The lowest bits of each address.
const IS_PORTS: u32 = 1 << 0;
const KIND: u32 = 0b11 << 1;
const IS_WIDE: u32 = 0b10 << 1;
const FLAGS: u32 = 0xf;

const fn offset(index: usize) -> u16 {
    FIRST + 4 * index as u16
}

impl<C: Config> Function<C> {
    /// Address of each zone in memory. Those that only are for the ports of old computers, or that the
    /// firmware left nowhere, are not here. One of 64 bits takes the place of the next.
    pub fn zone_addresses(&self) -> [Option<u64>; ZONES] {
        let mut addresses = [None; ZONES];
        // A bridge has other things after the second.
        let count = if self.is_bridge() { 2 } else { ZONES };
        let mut index = 0;
        while index < count {
            let low = self.0.read(offset(index));
            let is_wide = low & (IS_PORTS | KIND) == IS_WIDE;
            if is_wide && index + 1 == count {
                break; // there is no room for the other half
            }
            let high = if is_wide { self.0.read(offset(index + 1)) } else { 0 };
            let address = u64::from(high) << 32 | u64::from(low & !FLAGS);
            // All the bits are 1 if the device is gone.
            let is_right = low & IS_PORTS == 0 && address != 0;
            addresses[index] = is_right.then_some(address);
            index += if is_wide { 2 } else { 1 };
        }
        addresses
    }

    /// The zones, with their sizes. To know them, the addresses have to change for a moment, so this first
    /// makes the device stop answering, and leaves it like that.
    pub(super) fn measure_zones(&self) -> [Option<Zone>; ZONES] {
        self.set_command(0, COMMAND_MEMORY | COMMAND_PORTS | COMMAND_MASTER);
        let addresses = self.zone_addresses();
        core::array::from_fn(|index| {
            let address = addresses[index]?;
            // It remembers the bits that can change: the rest say how large it is.
            let probe = |at: u16| {
                let before = self.0.read(at);
                self.0.write(at, u32::MAX);
                let mask = self.0.read(at);
                self.0.write(at, before);
                (before, mask)
            };
            let (low, mask) = probe(offset(index));
            let high = if low & KIND == IS_WIDE { probe(offset(index + 1)).1 } else { u32::MAX };
            let mask = u64::from(high) << 32 | u64::from(mask & !FLAGS);
            let size = (!mask).wrapping_add(1);
            // Then, all of it is before the limit too.
            let is_right = size.is_power_of_two() && address.is_multiple_of(size) && address < LIMIT;
            is_right.then_some(Zone { address, size })
        })
    }
}
