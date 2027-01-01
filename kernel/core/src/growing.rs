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

//! An array that grows without moving what it has, so others can use it meanwhile.
#![allow(unsafe_code)]

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::ops::Range;
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

/// How many there are in the first part. Each one has twice as many as the one before.
const FIRST: usize = 64;

pub struct Growing<T> {
    /// Null until they exist. Then, they never change.
    parts: [AtomicPtr<T>; 24],
}

// SAFETY: it gives out what it has only as `&T`, and drops it only with nobody using it.
unsafe impl<T: Send + Sync> Sync for Growing<T> {}
// SAFETY: it owns what it has.
unsafe impl<T: Send> Send for Growing<T> {}

/// The numbers of those in a part.
const fn numbers(part: usize) -> Range<usize> {
    FIRST * ((1 << part) - 1)..FIRST * ((1 << (part + 1)) - 1)
}

impl<T> Growing<T> {
    pub const fn new() -> Self {
        Self { parts: [const { AtomicPtr::new(ptr::null_mut()) }; 24] }
    }

    pub fn get(&self, number: usize) -> Option<&T> {
        let part = (number / FIRST + 1).ilog2() as usize;
        let start = self.parts.get(part)?.load(Ordering::Acquire);
        // SAFETY: if it is not null, that part exists, with all of these numbers, until this is
        // dropped.
        (!start.is_null()).then(|| unsafe { &*start.add(number - numbers(part).start) })
    }

    /// The numbers that the next [`Self::grow`] will add.
    pub fn next(&self) -> Range<usize> {
        let is_missing = |part: &AtomicPtr<T>| part.load(Ordering::Acquire).is_null();
        numbers(self.parts.iter().position(is_missing).expect("nobody needs so many"))
    }

    /// The memory of its parts, for the tests of the kernel: each one is in a block of `2^n` bytes.
    pub fn size(&self) -> usize {
        let parts = self.parts.iter().take_while(|part| !part.load(Ordering::Acquire).is_null());
        parts.enumerate().map(|(part, _)| (numbers(part).len() * size_of::<T>()).next_power_of_two()).sum()
    }

    /// Only one at a time can do this.
    pub fn grow(&self, make: impl FnMut() -> T) -> Result<(), TryReserveError> {
        let range = self.next();
        let mut part = Vec::new();
        part.try_reserve_exact(range.len())?;
        part.resize_with(range.len(), make);
        let part = part.into_raw_parts().0;
        let place = &self.parts[(range.start / FIRST + 1).ilog2() as usize];
        let before = place.swap(part, Ordering::Release);
        assert!(before.is_null(), "two made it grow at once");
        Ok(())
    }
}

impl<T> Drop for Growing<T> {
    fn drop(&mut self) {
        for (number, part) in self.parts.iter_mut().enumerate() {
            let len = numbers(number).len();
            if !part.get_mut().is_null() {
                // SAFETY: `grow` made it, with this length and nothing else reserved.
                drop(unsafe { Vec::from_raw_parts(*part.get_mut(), len, len) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;

    #[test]
    fn what_it_has_stays_where_it_is() {
        let witness = Arc::new(());
        let list = Growing::new();
        assert!(list.get(0).is_none());
        let mut places = Vec::new();
        for round in 0..5 {
            assert_eq!(list.next(), 64 * ((1 << round) - 1)..64 * ((2 << round) - 1));
            let mut number = list.next().start;
            let make = || {
                number += 1;
                (number - 1, witness.clone())
            };
            list.grow(make).unwrap();
            assert_eq!(list.size(), 1024 * ((2 << round) - 1));
            places.extend(
                (places.len()..list.next().start).map(|number| ptr::from_ref(list.get(number).unwrap())),
            );
        }
        assert_eq!(places.len(), 64 * 31);
        for (number, place) in places.iter().enumerate() {
            assert_eq!(
                (list.get(number).unwrap().0, ptr::from_ref(list.get(number).unwrap())),
                (number, *place)
            );
        }
        assert!(list.get(places.len()).is_none() && list.get(usize::MAX / 2).is_none());
        assert_eq!(Arc::strong_count(&witness), places.len() + 1);
        drop(list);
        assert_eq!(Arc::strong_count(&witness), 1);

        // A block is never of 3000 bytes.
        let list = Growing::new();
        assert_eq!(list.size(), 0);
        list.grow(|| [0u8; 47]).unwrap();
        assert_eq!(list.size(), 4096);
    }
}
