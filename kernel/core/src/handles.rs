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

//! The objects that a program can use. It names them with numbers that only mean something
//! here, and each number allows some things and not others (docs/adr/0007).

use alloc::vec::Vec;

use alisio_abi::program::{Error, Handle, Rights};

/// More than any program should need. The table must fit in a block of the page allocator.
pub const MAX_HANDLES: usize = 1 << 16;

/// Bits of a handle: the lowest one is always 1, then the slot, and the generation.
const SLOT_SHIFT: u32 = 1;
const GENERATION_SHIFT: u32 = 17;
const GENERATIONS: u16 = 1 << 15;

const NO_SLOT: u32 = u32::MAX;

pub struct HandleTable<T> {
    /// Its length is always a power of 2, or 0.
    slots: Vec<Slot<T>>,
    /// The first of the free slots.
    free: u32,
    first_generation: u16,
}

struct Slot<T> {
    /// `None` if it is free, or while the object is on its way to another program.
    object: Option<T>,
    rights: Rights,
    /// It changes each time that a handle is closed, so that the next one is different. After
    /// 32768 times they repeat.
    generation: u16,
    next_free: u32,
}

impl<T> HandleTable<T> {
    /// `seed` is for the numbers to be different from those of other programs, so that a handle
    /// that ends where it should not is noticed. It is not for security: there is nothing that
    /// a program can do with the numbers of others.
    pub const fn new(seed: u64) -> Self {
        const { assert!(size_of::<Slot<T>>() * MAX_HANDLES <= 2 << 20, "there are no larger blocks") };
        // An odd number, so that neighbours are far apart and none repeats too soon.
        let first_generation = (seed.wrapping_mul(0x4f1b) % GENERATIONS as u64) as u16;
        Self { slots: Vec::new(), free: NO_SLOT, first_generation }
    }

    /// Makes room for some more, so that [`Self::insert`] does not fail.
    pub fn reserve(&mut self, count: usize) -> Result<(), Error> {
        let mut free = 0;
        let mut slot = self.free;
        while slot != NO_SLOT && free < count {
            free += 1;
            slot = self.slots[slot as usize].next_free;
        }
        while free < count {
            free += self.grow()?;
        }
        Ok(())
    }

    /// Returns how many it adds.
    fn grow(&mut self) -> Result<usize, Error> {
        let len = self.slots.len();
        let added = len.max(16);
        if len + added > MAX_HANDLES {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.slots.try_reserve_exact(added).map_err(|_| Error::OUT_OF_MEMORY)?;
        for slot in len..len + added {
            // The last one leads to those that were already free.
            let next_free = if slot + 1 == len + added { self.free } else { slot as u32 + 1 };
            let generation = self.first_generation;
            self.slots.push(Slot { object: None, rights: Rights::NONE, generation, next_free });
        }
        self.free = len as u32;
        Ok(added)
    }

    /// Gives a number to an object. If it cannot, the object comes back.
    pub fn insert(&mut self, object: T, rights: Rights) -> Result<Handle, (T, Error)> {
        if let Err(e) = self.reserve(1) {
            return Err((object, e));
        }
        let index = self.free;
        let slot = &mut self.slots[index as usize];
        self.free = slot.next_free;
        (slot.object, slot.rights) = (Some(object), rights);
        Ok(Handle(u32::from(slot.generation) << GENERATION_SHIFT | index << SLOT_SHIFT | 1))
    }

    /// The slot of a handle, if it is right.
    fn index(&self, handle: Handle) -> Result<usize, Error> {
        // The CPU could go on with a number that is out of the table before it notices. With
        // this, it would only find another of its own handles.
        let index = (handle.0 >> SLOT_SHIFT) as usize & (MAX_HANDLES - 1);
        let nearest = index & self.slots.len().wrapping_sub(1);
        let slot = self.slots.get(nearest).ok_or(Error::BAD_HANDLE)?;
        let generation = u32::from(slot.generation);
        let is_right = nearest == index
            && handle.0 & 1 == 1
            && handle.0 >> GENERATION_SHIFT == generation
            && slot.object.is_some();
        if is_right { Ok(nearest) } else { Err(Error::BAD_HANDLE) }
    }

    /// The object behind a handle, if `pick` accepts it and the handle allows `needed`.
    pub fn get<'a, U>(
        &'a self,
        handle: Handle,
        needed: Rights,
        pick: impl FnOnce(&'a T) -> Option<U>,
    ) -> Result<U, Error> {
        let slot = &self.slots[self.index(handle)?];
        let object = slot.object.as_ref().and_then(pick).ok_or(Error::WRONG_OBJECT)?;
        if slot.rights.include(needed) { Ok(object) } else { Err(Error::NO_PERMISSION) }
    }

    /// Another handle for the same object, which cannot allow more.
    pub fn copy(&mut self, handle: Handle, rights: Rights) -> Result<Handle, Error>
    where
        T: Clone,
    {
        let slot = &self.slots[self.index(handle)?];
        if !slot.rights.include(rights.and(Rights::COPY)) {
            return Err(Error::NO_PERMISSION);
        }
        let object = slot.object.clone().expect("`index` has checked it");
        self.insert(object, rights).map_err(|(_, e)| e)
    }

    /// Takes the object of a handle that allows `needed`. The number is not free yet: it must
    /// end in [`Self::put_back`] or in [`Self::release`]. Meanwhile, nobody can use it.
    pub fn take(&mut self, handle: Handle, needed: Rights) -> Result<(T, Rights), Error> {
        let index = self.index(handle)?;
        let slot = &mut self.slots[index];
        if !slot.rights.include(needed) {
            return Err(Error::NO_PERMISSION);
        }
        Ok((slot.object.take().expect("`index` has checked it"), slot.rights))
    }

    /// As if [`Self::take`] had never happened.
    pub fn put_back(&mut self, handle: Handle, object: T) {
        let slot = self.taken(handle);
        slot.object = Some(object);
    }

    /// Ends a handle after [`Self::take`].
    pub fn release(&mut self, handle: Handle) {
        let free = self.free;
        let slot = self.taken(handle);
        slot.generation = (slot.generation + 1) % GENERATIONS;
        slot.next_free = free;
        self.free = handle.0 >> SLOT_SHIFT & (MAX_HANDLES as u32 - 1);
    }

    fn taken(&mut self, handle: Handle) -> &mut Slot<T> {
        let slot = &mut self.slots[(handle.0 >> SLOT_SHIFT) as usize & (MAX_HANDLES - 1)];
        assert!(slot.object.is_none(), "it was not taken");
        slot
    }

    /// Forgets a handle, and returns the object.
    pub fn close(&mut self, handle: Handle) -> Result<T, Error> {
        let (object, _) = self.take(handle, Rights::NONE)?;
        self.release(handle);
        Ok(object)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::random::Random;
    use alloc::rc::Rc;
    use std::collections::HashMap;

    const ANY: fn(&u32) -> Option<u32> = |object| Some(*object);
    const RW: Rights = Rights::READ.and(Rights::WRITE);

    #[test]
    fn a_handle_only_allows_what_it_says() {
        let mut table = HandleTable::new(0);
        let handle = table.insert(7, RW).unwrap();
        assert_eq!(table.get(handle, Rights::NONE, ANY), Ok(7));
        assert_eq!(table.get(handle, RW, ANY), Ok(7));
        assert_eq!(table.get(handle, Rights::EXECUTE, ANY), Err(Error::NO_PERMISSION));
        assert_eq!(table.get(handle, RW.and(Rights::EXECUTE), ANY), Err(Error::NO_PERMISSION));
        assert_eq!(table.get(handle, RW, |_| None::<()>), Err(Error::WRONG_OBJECT));
        assert_eq!(table.take(handle, Rights::SEND), Err(Error::NO_PERMISSION));
        assert_eq!(table.copy(handle, Rights::READ), Err(Error::NO_PERMISSION), "it cannot be copied");
    }

    #[test]
    fn a_copy_never_allows_more() {
        let mut table = HandleTable::new(0);
        let first = table.insert(7, RW.and(Rights::COPY)).unwrap();
        let copy = table.copy(first, Rights::READ).unwrap();
        assert_ne!(first, copy);
        assert_eq!(table.get(copy, Rights::READ, ANY), Ok(7));
        assert_eq!(table.get(copy, Rights::WRITE, ANY), Err(Error::NO_PERMISSION));
        assert_eq!(table.copy(copy, Rights::NONE), Err(Error::NO_PERMISSION));
        for more in [Rights::EXECUTE, Rights::READ.and(Rights::SEND), Rights(1 << 31)] {
            assert_eq!(table.copy(first, more), Err(Error::NO_PERMISSION), "{more:?}");
        }
        assert_eq!(table.close(first), Ok(7));
        assert_eq!(table.get(copy, Rights::READ, ANY), Ok(7), "it does not depend on the first");
    }

    #[test]
    fn a_closed_handle_is_not_the_next_one() {
        let mut table = HandleTable::new(5);
        let first = table.insert(0, RW).unwrap();
        assert_eq!(table.close(first), Ok(0));
        for object in 1..u32::from(GENERATIONS) {
            let handle = table.insert(object, RW).unwrap();
            assert_ne!(handle, first);
            assert_eq!(table.get(first, Rights::NONE, ANY), Err(Error::BAD_HANDLE));
            assert_eq!(table.close(first), Err(Error::BAD_HANDLE));
            assert_eq!(table.close(handle), Ok(object));
            assert_eq!(table.close(handle), Err(Error::BAD_HANDLE));
        }
    }

    #[test]
    fn handles_of_different_programs_do_not_look_alike() {
        let mut seen = HashMap::new();
        for program in 0..u64::from(GENERATIONS) {
            let mut table = HandleTable::new(program);
            let handle = table.insert(0, RW).unwrap();
            assert_ne!(handle.0, 0);
            assert_eq!(seen.insert(handle, program), None, "programs {program} and {:?}", seen[&handle]);
        }
        let mut one = HandleTable::new(1);
        let handles: Vec<_> = (0..1000).map(|i| one.insert(i, RW).unwrap()).collect();
        let mut two = HandleTable::new(2);
        (0..1000).for_each(|i| assert!(two.insert(i, RW).is_ok()));
        assert!(handles.iter().all(|handle| two.get(*handle, Rights::NONE, ANY).is_err()));
    }

    #[test]
    fn a_handle_on_its_way_cannot_be_used() {
        let mut table = HandleTable::new(0);
        let handle = table.insert(7, RW).unwrap();
        assert_eq!(table.take(handle, RW), Ok((7, RW)));
        assert_eq!(table.get(handle, Rights::NONE, ANY), Err(Error::BAD_HANDLE));
        assert_eq!(table.close(handle), Err(Error::BAD_HANDLE));
        let other = table.insert(8, RW).unwrap();
        assert_ne!(other, handle);
        table.put_back(handle, 7);
        assert_eq!(table.get(handle, RW, ANY), Ok(7), "with the same rights");
        table.take(handle, RW).unwrap();
        table.release(handle);
        assert_eq!(table.get(handle, Rights::NONE, ANY), Err(Error::BAD_HANDLE));
    }

    #[test]
    fn there_is_a_limit() {
        let mut table = HandleTable::new(3);
        let object = Rc::new(());
        let handles: Vec<_> = (0..MAX_HANDLES).map(|_| table.insert(object.clone(), RW).unwrap()).collect();
        let (_, error) = table.insert(object.clone(), RW).unwrap_err();
        assert_eq!(error, Error::OUT_OF_MEMORY);
        assert_eq!(table.reserve(1), Err(Error::OUT_OF_MEMORY));
        table.close(handles[1000]).unwrap();
        table.insert(object.clone(), RW).unwrap();
        assert_eq!(Rc::strong_count(&object), MAX_HANDLES + 1);
        drop(table);
        assert_eq!(Rc::strong_count(&object), 1);
    }

    #[test]
    fn room_that_was_asked_for_is_there() {
        let mut table = HandleTable::new(0);
        table.reserve(40).unwrap();
        let capacity = table.slots.len();
        (0..40).for_each(|i| assert!(table.insert(i, RW).is_ok()));
        assert_eq!(table.slots.len(), capacity);
    }

    #[test]
    fn any_number_gets_the_right_answer() {
        const SEED: u64 = 13;
        let mut random = Random(SEED);
        let mut table = HandleTable::new(SEED);
        let mut open: Vec<(Handle, u32, Rights)> = Vec::new();
        let mut closed: Vec<Handle> = Vec::new();
        for step in 0..200_000u32 {
            let rights = Rights(random.below(256) as u32);
            let pick = |random: &mut Random, len: usize| random.below(len as u64) as usize;
            // Right, closed, almost right, or anything.
            let handle = match random.below(4) {
                0 | 1 if !open.is_empty() => open[pick(&mut random, open.len())].0,
                2 if !closed.is_empty() => closed[pick(&mut random, closed.len())],
                3 if !open.is_empty() => {
                    Handle(open[pick(&mut random, open.len())].0.0 ^ 1 << random.below(32))
                }
                _ => Handle(random.next() as u32),
            };
            let known = open.iter().position(|(other, ..)| *other == handle);
            let answer = |rights| match known {
                None => Err(Error::BAD_HANDLE),
                Some(i) if !open[i].2.include(rights) => Err(Error::NO_PERMISSION),
                Some(i) => Ok(open[i].1),
            };
            match random.below(8) {
                0 | 1 => {
                    let handle = table.insert(step, rights).unwrap();
                    assert!(open.iter().all(|(other, ..)| *other != handle), "step {step}");
                    closed.retain(|other| *other != handle);
                    open.push((handle, step, rights));
                }
                2 | 3 => {
                    let expected = answer(Rights::NONE);
                    assert_eq!(table.close(handle), expected, "step {step}");
                    if let Some(i) = known {
                        closed.push(open.swap_remove(i).0);
                    }
                }
                4 => {
                    let expected = answer(rights.and(Rights::COPY));
                    let copy = table.copy(handle, rights);
                    assert_eq!(copy.map(drop), expected.map(drop), "step {step}");
                    if let (Ok(copy), Ok(object)) = (copy, expected) {
                        closed.retain(|other| *other != copy);
                        open.push((copy, object, rights));
                    }
                }
                _ => assert_eq!(table.get(handle, rights, ANY), answer(rights), "step {step}"),
            }
            // So that there are never too many, but sometimes the table is almost empty.
            if open.len() > 300 {
                while open.len() > 3 {
                    let (handle, object, _) = open.pop().unwrap();
                    assert_eq!(table.close(handle), Ok(object));
                    closed.push(handle);
                }
                closed.truncate(500);
            }
        }
    }
}
