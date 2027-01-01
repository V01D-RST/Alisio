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

//! Waiting for a word of memory to change. There can be as many words as bytes, so only those that
//! somebody waits for have a place, and they share a few locks.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry;
use alloc::sync::Arc;
use core::ops::DerefMut;
use core::sync::atomic::Ordering;

use super::line::{Line, Spot};
use super::loans::Debt;
use super::{Changed, Element, Outcome, Owner, Wait, Waiter, Waits, Word, World};
use crate::locks::{Exclusive, Key};

/// Two words that are not the same share a lock once in as many times as this.
pub const BUCKETS: usize = 256;

/// Some of the words. In different cache lines, so that a CPU does not slow down another one that
/// uses other words.
#[repr(align(64))]
pub struct Bucket<W: World> {
    key: Key,
    /// The list is of all, and each place, of the first one that waits there.
    places: BTreeMap<Word, Box<Place<W>>>,
}

struct Place<W: World> {
    /// Never empty.
    line: Line<W>,
    /// Only for those that wait for nothing else.
    debt: Debt<W>,
}

impl<W: World> Bucket<W> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { key: Key::new(), places: BTreeMap::new() }
    }

    fn first_for(&self, word: Word) -> Option<Spot<W>> {
        self.places.get(&word)?.line.first().cloned()
    }

    fn add(&mut self, word: Word, spot: Spot<W>, world: &W) -> &mut Place<W> {
        let place = match self.places.entry(word) {
            Entry::Occupied(place) => place.into_mut(),
            Entry::Vacant(vacant) => {
                let place = Box::new(Place { line: Line::new(), debt: Debt::new() });
                world.reserve_for_all(|| vacant.insert(place))
            }
        };
        place.line.add(&mut self.key, spot.clone());
        spot.entry().links.get_mut(&mut self.key).word = Some(word);
        place
    }

    #[cfg(test)]
    pub fn all(&self) -> impl Iterator<Item = (Word, alloc::vec::Vec<Spot<W>>)> {
        self.places.iter().map(|(word, place)| {
            let next = |spot: &Spot<W>| spot.entry().links.get(&self.key).next.clone();
            (*word, core::iter::successors(place.line.first().cloned(), next).collect())
        })
    }
}

/// Words that are next to each other must not end up together. Any odd numbers with their bits well
/// mixed would do.
pub(super) fn bucket_of(word: Word) -> usize {
    let mixed = word.memory.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ word.offset;
    (mixed.wrapping_mul(0xd6e8_feb8_6659_fd93) >> 56) as usize % BUCKETS
}

/// The locks of two words, which can be the same.
enum Pair<G> {
    One(G),
    Two(G, G),
}

impl<G: DerefMut> Pair<G> {
    fn from(&mut self) -> &mut G::Target {
        let (Self::One(from) | Self::Two(from, _)) = self;
        from
    }

    fn to(&mut self) -> &mut G::Target {
        let (Self::One(to) | Self::Two(_, to)) = self;
        to
    }
}

impl<W: World> Waits<'_, W> {
    /// See [`Waits::try_one`].
    pub(super) fn try_word(&mut self, wait: &Arc<Wait<W>>, index: usize, enters: bool) -> bool {
        let entry = &wait.entries[index];
        let Element::Same { word, place, size, value, owner } = &entry.element else {
            panic!("it is no word")
        };
        let number = bucket_of(*word);
        let mut bucket = self.table.buckets[number].lock();
        // Whoever changes it does so before it looks for somebody here. So either this sees the
        // change, or that one sees this.
        if self.world.read(*word, *place, *size) != *value {
            wait.end(Outcome::Ready(index));
            return true;
        }
        if enters {
            entry.bucket.store(number, Ordering::Relaxed);
            let place = bucket.add(*word, Spot { wait: wait.clone(), index }, &self.world);
            if wait.is_for_one() {
                let loans = &mut self.loans();
                place.debt.set_owner(owner.as_ref(), loans);
                place.debt.lend(&wait.waiter, loans);
            }
        }
        false
    }

    /// See [`Waits::leave`].
    pub(super) fn leave_word(&mut self, spot: &Spot<W>) {
        let entry = spot.entry();
        loop {
            W::pause();
            if entry.links.is_free() {
                return;
            }
            W::pause();
            // It can be moved until it is locked, but only once: nobody moves it after its wait is
            // over.
            let mut bucket = self.table.buckets[entry.bucket.load(Ordering::Relaxed)].lock();
            if entry.links.is_of(&bucket.key) {
                return self.remove(&mut bucket, spot);
            }
        }
    }

    fn remove(&mut self, bucket: &mut Bucket<W>, spot: &Spot<W>) {
        let word = spot.entry().links.get(&bucket.key).word.expect("it waits for a word");
        let Entry::Occupied(mut occupied) = bucket.places.entry(word) else { panic!("nobody waits there") };
        let place = occupied.get_mut();
        if spot.wait.is_for_one() {
            place.debt.end_loan(&spot.wait.waiter, &mut self.loans());
        }
        place.line.remove(&mut bucket.key, spot);
        if place.line.first().is_none() {
            occupied.remove();
        }
    }

    /// Wakes up those that wait for a word, up to `limit` and in order. Returns how many.
    pub fn wake(&mut self, word: Word, limit: usize, owner: Owner<W>) -> usize {
        let mut bucket = self.table.buckets[bucket_of(word)].lock();
        let (count, first) = self.wake_first(&mut bucket, word, limit);
        self.set_owner(&mut bucket, word, owner.known(first));
        count
    }

    fn wake_first(
        &mut self,
        bucket: &mut Bucket<W>,
        word: Word,
        limit: usize,
    ) -> (usize, Option<Arc<Waiter<W>>>) {
        let (mut count, mut first) = (0, None);
        while count < limit
            && let Some(spot) = bucket.first_for(word)
        {
            self.remove(bucket, &spot);
            if let Some(id) = spot.wait.end(Outcome::Ready(spot.index)) {
                self.world.wake(id);
                first.get_or_insert(spot.wait.waiter.clone());
                count += 1;
            }
        }
        (count, first)
    }

    /// If `from`, which must be a word, still has its value, wakes up the first ones that wait for
    /// it, and makes the next ones wait for `to` instead. Returns how many of each. This uses
    /// memory for a word.
    pub fn requeue(
        &mut self,
        from: &Element<W>,
        to: Word,
        wake: usize,
        limit: usize,
        owner: Owner<W>,
    ) -> Result<(usize, usize), Changed> {
        let Element::Same { word: from, place, size, value, .. } = *from else { panic!("it is not a word") };
        let lock = |number: usize| self.table.buckets[number].lock();
        let [first, last] = [bucket_of(from), bucket_of(to)];
        // Always in the same order.
        let mut buckets = match first.cmp(&last) {
            core::cmp::Ordering::Equal => Pair::One(lock(first)),
            core::cmp::Ordering::Less => {
                let from = lock(first);
                Pair::Two(from, lock(last))
            }
            core::cmp::Ordering::Greater => {
                let to = lock(last);
                Pair::Two(lock(first), to)
            }
        };
        if self.world.read(from, place, size) != value {
            return Err(Changed);
        }
        let (woken, first) = self.wake_first(buckets.from(), from, wake);
        let mut moved = 0;
        // Otherwise the first one would always be there.
        let limit = if from == to { 0 } else { limit };
        while moved < limit
            && let Some(spot) = buckets.from().first_for(from)
        {
            self.remove(buckets.from(), &spot);
            let state = spot.wait.waiter.state.lock();
            // It could be gone, and then nobody would take it out of there. If it goes later, it
            // will know where it is.
            if !state.is_pending(&spot.wait) {
                continue;
            }
            spot.entry().bucket.store(last, Ordering::Relaxed);
            let place = buckets.to().add(to, spot.clone(), &self.world);
            drop(state);
            if spot.wait.is_for_one() {
                place.debt.lend(&spot.wait.waiter, &mut self.loans());
            }
            moved += 1;
        }
        self.set_owner(buckets.to(), to, owner.known(first));
        Ok((woken, moved))
    }

    /// Everybody who only waits for that word lends its importance to another thread.
    fn set_owner(&mut self, bucket: &mut Bucket<W>, word: Word, owner: Option<Arc<Waiter<W>>>) {
        if let Some(place) = bucket.places.get_mut(&word) {
            place.debt.set_owner(owner.as_ref(), &mut self.loans());
        }
    }
}

/// The locks that are not of anything in particular. There is one for the whole system.
pub struct Table<W: World> {
    pub buckets: [W::Lock<Bucket<W>>; BUCKETS],
    pub loans: W::Lock<Key>,
    /// Whoever puts a side of a channel inside another channel.
    pub nesting: W::Lock<()>,
}

impl<W: World> Default for Table<W> {
    fn default() -> Self {
        let buckets = core::array::from_fn(|_| Exclusive::new(Bucket::new()));
        Self { buckets, loans: Exclusive::new(Key::new()), nesting: Exclusive::new(()) }
    }
}
