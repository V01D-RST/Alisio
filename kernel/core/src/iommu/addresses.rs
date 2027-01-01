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

//! Which addresses a device can use for what it is lent.

use alloc::vec::Vec;
use core::ops::Range;

use alisio_abi::program::Error;

/// Those of a device, which have nothing to do with where the memory is in the computer. Only this gives
/// them, so a device never sees two things in the same place.
///
/// They are always some of those that the RAM has. Others could be of the registers of another device, and
/// what is between both could take them there without asking the unit.
pub struct Addresses {
    /// Sorted, and never one over another. There is something before the first gap, and after the last.
    used: Vec<Range<u64>>,
}

/// A mistake usually leads to 0 or near it, so nothing is there.
const FIRST: u64 = 1 << 20;

/// What is written here is an interrupt, and no unit translates it (3.15).
const INTERRUPTS: Range<u64> = 0xfee0_0000..0xfef0_0000;

impl Addresses {
    /// `ram` is sorted. The unit does not translate more than those `bits`, and what is `reserved` always is
    /// in its own address.
    pub fn new(
        ram: impl Iterator<Item = (u64, u64)>,
        bits: u32,
        reserved: &[Range<u64>],
    ) -> Result<Self, Error> {
        let mut used: Vec<Range<u64>> = Vec::new();
        let mut add = |range: Range<u64>| {
            used.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            used.push(range);
            Ok(())
        };
        let mut end = 0;
        for (start, next) in ram {
            add(end..start)?;
            end = next;
        }
        add(end.min(1 << bits)..u64::MAX)?;
        for range in reserved.iter().cloned().chain([0..FIRST, INTERRUPTS]) {
            add(range)?;
        }
        used.sort_unstable_by_key(|range| range.start);
        used.dedup_by(|next, last| {
            let is_joined = next.start <= last.end;
            if is_joined {
                last.end = last.end.max(next.end);
            }
            is_joined
        });
        Ok(Self { used })
    }

    /// The lowest ones that there are for `size` bytes, because some devices only have 32 bits for them.
    pub fn take(&mut self, size: u64) -> Result<u64, Error> {
        let gap = self.used.array_windows().position(|[one, next]| next.start - one.end >= size);
        let before = gap.ok_or(Error::OUT_OF_MEMORY)?;
        self.used.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.used[before].end;
        self.used.insert(before + 1, start..start + size);
        Ok(start)
    }

    /// Some that [`Self::take`] gave. Nothing can be there any more.
    pub fn give_back(&mut self, start: u64) {
        let index = self.used.binary_search_by_key(&start, |range| range.start);
        self.used.remove(index.expect("they were taken"));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::random::Random;
    use std::vec;

    const GIB: u64 = 1 << 30;

    /// As those of a laptop with 24 GiB.
    const RAM: [(u64, u64); 3] = [(0, 0xa_0000), (0x10_0000, 0x5000_0000), (4 * GIB, 26 * GIB)];

    fn all() -> Addresses {
        Addresses::new(RAM.into_iter(), 39, &[]).unwrap()
    }

    #[test]
    fn the_lowest_are_first_because_some_devices_cannot_use_others() {
        let mut addresses = all();
        assert_eq!(addresses.take(0x3000), Ok(0x10_0000), "not the first ones: 0 can be a mistake");
        assert_eq!(addresses.take(0x1000), Ok(0x10_3000));
        assert_eq!(addresses.take(0x5000), Ok(0x10_4000));
        addresses.give_back(0x10_3000);
        assert_eq!(addresses.take(0x2000), Ok(0x10_9000), "it does not fit in the hole");
        assert_eq!(addresses.take(0x1000), Ok(0x10_3000));
    }

    #[test]
    fn there_is_nothing_where_the_registers_of_a_device_can_be() {
        let mut addresses = all();
        assert_eq!(addresses.take(GIB), Ok(0x10_0000));
        assert_eq!(addresses.take(GIB), Ok(4 * GIB));
        assert_eq!(addresses.take(21 * GIB), Ok(5 * GIB));
        assert_eq!(addresses.take(GIB), Err(Error::OUT_OF_MEMORY));
        assert_eq!(addresses.take(0xf00_0000), Ok(0x4010_0000));
        assert_eq!(addresses.take(0x1000), Ok(0x4f10_0000));
    }

    #[test]
    fn a_unit_can_have_fewer_addresses_than_the_computer() {
        let mut addresses = Addresses::new(RAM.into_iter(), 32, &[]).unwrap();
        assert_eq!(addresses.take(0x5000_0000 - 0x10_0000), Ok(0x10_0000));
        assert_eq!(addresses.take(0x1000), Err(Error::OUT_OF_MEMORY));
        let mut addresses = Addresses::new(RAM.into_iter(), 24, &[]).unwrap();
        assert_eq!(addresses.take(0xf1_0000), Err(Error::OUT_OF_MEMORY));
        assert_eq!(addresses.take(0xf0_0000), Ok(0x10_0000));
    }

    #[test]
    fn what_the_firmware_uses_is_left_alone() {
        // One before all, two that overlap, and one that is not in the RAM.
        let reserved =
            [0x10_4000..0x10_6000, 0x9_0000..0x10_1000, 0x10_5000..0x10_8000, 0x6000_0000..0x7000_0000];
        let mut addresses = Addresses::new(RAM.into_iter(), 39, &reserved).unwrap();
        let taken: Vec<_> = (0..5).map(|_| addresses.take(0x1000).unwrap()).collect();
        assert_eq!(taken, [0x10_1000, 0x10_2000, 0x10_3000, 0x10_8000, 0x10_9000]);
    }

    #[test]
    fn the_messages_of_interrupts_have_their_own() {
        let mut addresses = Addresses::new([(0, 8 * GIB)].into_iter(), 39, &[]).unwrap();
        assert_eq!(addresses.take(0xfee0_0000 - 0x10_0000), Ok(0x10_0000));
        assert_eq!(addresses.take(0x1000), Ok(0xfef0_0000));
    }

    /// Against the simplest way to know what is free.
    #[test]
    fn nothing_is_given_twice() {
        const PAGES: u64 = 300;
        let mut random = Random(1);
        let ram = [(0x10_0000, 0x10_0000 + 100 * 0x1000), (0x20_0000, 0x20_0000 + (PAGES - 100) * 0x1000)];
        let place =
            |page: u64| if page < 100 { ram[0].0 + page * 0x1000 } else { ram[1].0 + (page - 100) * 0x1000 };
        for _ in 0..50 {
            let mut addresses = Addresses::new(ram.into_iter(), 39, &[]).unwrap();
            let mut model = vec![false; PAGES as usize];
            let mut taken = Vec::new();
            for _ in 0..300 {
                if random.below(3) > 0 {
                    let count = 1 + random.below(20);
                    let fits = |first: &u64| {
                        let last = first + count - 1;
                        last < PAGES
                            && place(last) - place(*first) == (count - 1) * 0x1000
                            && (*first..=last).all(|page| !model[page as usize])
                    };
                    let expected = (0..PAGES).find(fits);
                    let found = addresses.take(count * 0x1000);
                    assert_eq!(found.ok(), expected.map(place));
                    if let Some(first) = expected {
                        (first..first + count).for_each(|page| model[page as usize] = true);
                        taken.push((first, count));
                    }
                } else if !taken.is_empty() {
                    let (first, count) = taken.swap_remove(random.below(taken.len() as u64) as usize);
                    addresses.give_back(place(first));
                    (first..first + count).for_each(|page| model[page as usize] = false);
                }
            }
        }
    }
}
