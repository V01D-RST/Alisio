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

//! Which object is at each address of a space.

use alloc::vec::Vec;
use core::ops::Range;

use alisio_abi::program::Error;

/// Sorted by address, and never one over another.
pub struct Regions<T>(Vec<Region<T>>);

/// A part of an object, from `offset`, that is seen in these addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region<T> {
    pub addresses: Range<u64>,
    pub offset: u64,
    pub object: T,
}

impl<T> Region<T> {
    /// Which part of the object is at `address`, which must be here.
    pub fn offset_of(&self, address: u64) -> u64 {
        self.offset + (address - self.addresses.start)
    }

    /// Only some of its addresses.
    fn part(&self, addresses: Range<u64>) -> Self
    where
        T: Clone,
    {
        Self { offset: self.offset_of(addresses.start), object: self.object.clone(), addresses }
    }
}

impl<T> Default for Regions<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Regions<T> {
    /// Position of the first region that ends after `address`.
    fn first_after(&self, address: u64) -> usize {
        self.0.partition_point(|region| region.addresses.end <= address)
    }

    /// Fails if there is something in any of its addresses, which cannot be empty.
    pub fn insert(&mut self, region: Region<T>) -> Result<(), Error> {
        let Range { start, end } = region.addresses;
        assert!(start < end, "empty region");
        let index = self.first_after(start);
        if self.0.get(index).is_some_and(|next| next.addresses.start < end) {
            return Err(Error::BAD_ADDRESS);
        }
        self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.insert(index, region);
        Ok(())
    }

    /// How many addresses have something.
    pub fn total(&self) -> u64 {
        self.0.iter().map(|region| region.addresses.end - region.addresses.start).sum()
    }

    pub fn find(&self, address: u64) -> Option<&Region<T>> {
        self.0.get(self.first_after(address)).filter(|region| region.addresses.start <= address)
    }

    /// The first thing that there is from `address` on: the rest of the region that has it, or the
    /// next one.
    pub fn next_from(&self, address: u64) -> Option<Region<T>>
    where
        T: Clone,
    {
        let region = self.0.get(self.first_after(address))?;
        Some(region.part(region.addresses.start.max(address)..region.addresses.end))
    }

    /// Removes the first thing that there is in `addresses`, but no more than `limit` bytes of
    /// it. What is left of the region stays. `None` if there was nothing.
    ///
    /// A hole in the middle of a region needs memory, unlike the rest, and fails if this is not
    /// allowed to use more.
    pub fn take(
        &mut self,
        addresses: Range<u64>,
        limit: u64,
        can_grow: bool,
    ) -> Result<Option<Region<T>>, Error>
    where
        T: Clone,
    {
        let index = self.first_after(addresses.start);
        let Some(region) = self.0.get_mut(index).filter(|region| region.addresses.start < addresses.end)
        else {
            return Ok(None);
        };
        let whole = region.addresses.clone();
        let start = whole.start.max(addresses.start);
        let end = whole.end.min(addresses.end).min(start.saturating_add(limit));
        if (start, end) == (whole.start, whole.end) {
            return Ok(Some(self.0.remove(index)));
        }
        let taken = region.part(start..end);
        if start == whole.start {
            *region = region.part(end..whole.end);
        } else if end == whole.end {
            region.addresses.end = start;
        } else {
            let after = region.part(end..whole.end);
            let is_full = self.0.len() == self.0.capacity();
            if is_full && (!can_grow || self.0.try_reserve(1).is_err()) {
                return Err(Error::OUT_OF_MEMORY);
            }
            self.0[index].addresses.end = start;
            self.0.insert(index + 1, after);
        }
        Ok(Some(taken))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::random::Random;
    use alloc::rc::Rc;
    use std::vec;

    fn region(addresses: Range<u64>, offset: u64, object: char) -> Region<char> {
        Region { addresses, offset, object }
    }

    #[test]
    fn nothing_goes_over_something_else() {
        let mut regions = Regions::default();
        regions.insert(region(10..20, 0, 'a')).unwrap();
        regions.insert(region(30..40, 0, 'b')).unwrap();
        for occupied in [10..20, 5..11, 19..25, 12..13, 5..45, 29..31, 39..50, 15..35] {
            assert_eq!(regions.insert(region(occupied, 0, 'x')), Err(Error::BAD_ADDRESS));
        }
        regions.insert(region(20..30, 0, 'c')).unwrap();
        regions.insert(region(0..10, 0, 'd')).unwrap();
        let found: Vec<_> = [0, 9, 10, 19, 20, 29, 30, 39].map(|a| regions.find(a).unwrap().object).into();
        assert_eq!(found, ['d', 'd', 'a', 'a', 'c', 'c', 'b', 'b']);
        assert_eq!(regions.find(40), None);
    }

    #[test]
    fn a_hole_in_the_middle_leaves_both_sides() {
        let mut regions = Regions::default();
        regions.insert(region(100..200, 1000, 'a')).unwrap();
        assert_eq!(regions.take(130..150, 100, true), Ok(Some(region(130..150, 1030, 'a'))));
        assert_eq!(regions.0, [region(100..130, 1000, 'a'), region(150..200, 1050, 'a')]);
        assert_eq!(regions.take(130..150, 100, true), Ok(None));
        assert_eq!(regions.take(120..160, 100, true), Ok(Some(region(120..130, 1020, 'a'))));
        assert_eq!(regions.take(120..160, 100, true), Ok(Some(region(150..160, 1050, 'a'))));
        assert_eq!(regions.take(0..u64::MAX, 15, true), Ok(Some(region(100..115, 1000, 'a'))));
        assert_eq!(regions.0, [region(115..120, 1015, 'a'), region(160..200, 1060, 'a')]);
        assert_eq!(regions.total(), 45);
    }

    #[test]
    fn without_memory_only_holes_fail() {
        let mut regions = Regions::default();
        regions.insert(region(0..10, 0, 'a')).unwrap();
        while regions.0.len() < regions.0.capacity() {
            let start = regions.0.len() as u64 * 10;
            regions.insert(region(start..start + 10, 0, 'b')).unwrap();
        }
        let before = regions.0.clone();
        assert_eq!(regions.take(4..6, 100, false), Err(Error::OUT_OF_MEMORY));
        assert_eq!(regions.0, before, "nothing changed");
        assert_eq!(regions.take(0..2, 100, false), Ok(Some(region(0..2, 0, 'a'))));
        assert_eq!(regions.take(8..10, 100, false), Ok(Some(region(8..10, 8, 'a'))));
        assert_eq!(regions.take(4..6, 100, true), Ok(Some(region(4..6, 4, 'a'))));
        assert_eq!(regions.take(10..20, 100, false), Ok(Some(region(10..20, 0, 'b'))));
        assert_eq!(regions.take(20..23, 100, false).unwrap().unwrap().addresses, 20..23);
    }

    #[test]
    fn objects_are_free_when_nothing_of_them_is_left() {
        let object = Rc::new(());
        let mut regions = Regions::default();
        regions.insert(Region { addresses: 0..100, offset: 0, object: object.clone() }).unwrap();
        for start in (0..100).step_by(20) {
            drop(regions.take(start + 5..start + 15, 100, true).unwrap().unwrap());
        }
        assert_eq!(Rc::strong_count(&object), 7);
        while let Some(part) = regions.take(0..100, 100, true).unwrap() {
            drop(part);
        }
        assert_eq!(Rc::strong_count(&object), 1);
    }

    #[test]
    fn all_can_be_visited_even_if_they_change_meanwhile() {
        let mut regions = Regions::default();
        [10..20, 20..30, 50..60].into_iter().for_each(|r| regions.insert(region(r, 0, 'a')).unwrap());
        assert_eq!(regions.next_from(0), Some(region(10..20, 0, 'a')));
        assert_eq!(regions.next_from(20), Some(region(20..30, 0, 'a')));
        regions.take(10..30, 100, true).unwrap();
        regions.take(10..30, 100, true).unwrap();
        assert_eq!(regions.next_from(20), Some(region(50..60, 0, 'a')));
        // What was visited before is not visited again, even if now it is in a larger one.
        regions.insert(region(10..40, 5, 'b')).unwrap();
        assert_eq!(regions.next_from(20), Some(region(20..40, 15, 'b')));
        assert_eq!(regions.next_from(60), None);
    }

    /// Against the simplest way to know what is at each address.
    #[test]
    fn any_change_leaves_what_it_should() {
        const SIZE: u64 = 200;
        let mut random = Random(1);
        for round in 0..200 {
            let mut regions = Regions::default();
            let mut model: Vec<Option<(u32, u64)>> = vec![None; SIZE as usize];
            for step in 0..200u32 {
                let start = random.below(SIZE);
                let addresses = start..start + 1 + random.below((SIZE - start).min(60));
                let places = addresses.start as usize..addresses.end as usize;
                if random.below(3) > 0 {
                    let offset = random.below(1000);
                    let is_free = model[places.clone()].iter().all(Option::is_none);
                    let result = regions.insert(Region { addresses, offset, object: step });
                    assert_eq!(result.is_ok(), is_free, "round {round}, step {step}");
                    if is_free {
                        (offset..).zip(&mut model[places]).for_each(|(o, place)| *place = Some((step, o)));
                    }
                } else {
                    let limit = 1 + random.below(30);
                    while let Some(part) = regions.take(addresses.clone(), limit, true).unwrap() {
                        let Range { start, end } = part.addresses;
                        assert!(addresses.start <= start && end <= addresses.end && end - start <= limit);
                        for address in part.addresses.clone() {
                            let was = model[address as usize].take();
                            assert_eq!(was, Some((part.object, part.offset_of(address))));
                        }
                    }
                    assert!(model[places].iter().all(Option::is_none), "round {round}, step {step}");
                }
                for (address, expected) in (0..).zip(&model) {
                    let found = regions.find(address).map(|r| (r.object, r.offset_of(address)));
                    assert_eq!(found, *expected, "round {round}, step {step}, address {address}");
                }
            }
        }
    }
}
