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

//! What the threads of a group have used together, so that nobody gets more CPU for having more
//! threads: docs/adr/0012.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::ops::Range;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::Importance;
use crate::growing::Growing;
use crate::locks::{Exclusive, Locks};

/// A group of threads that never competes as more than one for each CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareId(u32);

impl ShareId {
    /// For threads that compete each one on its own.
    pub const NONE: Self = Self(0);

    /// What is in the background counts apart, so that it does not hold the rest back.
    pub fn part(self, importance: Importance) -> Part {
        let Self(share) = self;
        Part(if self == Self::NONE { 0 } else { share * 2 + u32::from(importance == Importance::Background) })
    }
}

/// The threads of a share that have the same importance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part(pub u32);

impl Part {
    /// For all the threads without a share.
    pub const NONE: Self = Self(0);
}

/// What a thread has used, to compare it with others. The one that has used less comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim {
    /// The most of what the thread has used, and of what its part of a share has.
    pub used: u64,
    pub part: Part,
    /// What it has used, only to compare it with others of the same part.
    pub own: u64,
}

impl Claim {
    /// To choose among several.
    pub fn rank(&self) -> (u64, u64) {
        (self.used, self.own)
    }

    /// Whether this one deserves a CPU at least this much more.
    pub fn is_before(&self, other: &Self, margin: u64) -> bool {
        let is_same = self.part == other.part;
        let [this, other] = if is_same { [self.own, other.own] } else { [self.used, other.used] };
        this + margin <= other
    }
}

/// Threads of several CPUs change this, so nothing else is in the same part of the memory.
#[repr(align(64))]
pub struct Together {
    /// What they have used, as if there were one in each CPU: the total divided by the number of CPUs.
    used: AtomicU64,
    /// As the level of all the threads, but only for what these have used on their own.
    level: AtomicU64,
}

struct Share {
    /// Its threads, and one more until [`Shares::leave`].
    members: AtomicU32,
    parts: [Together; 2],
}

pub struct Shares<W: Locks> {
    list: Growing<Share>,
    free: W::Lock<Vec<u32>>,
    /// Where all the levels start.
    level: u64,
    locks: PhantomData<fn() -> W>,
}

impl<W: Locks> Shares<W> {
    pub fn new(level: u64) -> Self {
        Self { list: Growing::new(), free: Exclusive::new(Vec::new()), level, locks: PhantomData }
    }

    /// See [`Growing::size`].
    pub fn size(&self) -> usize {
        self.list.size()
    }

    /// A new one, if there is room for it.
    pub fn open(&self) -> Option<ShareId> {
        let number = self.free.lock().pop()?;
        let share = self.list.get(number as usize).expect("it was free");
        for Together { used, level } in &share.parts {
            used.store(0, Ordering::Relaxed);
            level.store(self.level, Ordering::Relaxed);
        }
        share.members.store(1, Ordering::Relaxed);
        Some(ShareId(number))
    }

    /// The parts that there will be after [`Self::grow`].
    pub fn parts_after_growing(&self) -> usize {
        2 * self.list.next().end
    }

    /// Only one at a time can do this.
    pub fn grow(&self) -> Result<(), TryReserveError> {
        let Range { start, end } = self.list.next();
        let mut free = self.free.lock();
        let room = end - free.len();
        free.try_reserve(room)?;
        self.list.grow(|| Share {
            members: AtomicU32::new(0),
            parts: [(); 2].map(|()| Together { used: AtomicU64::new(0), level: AtomicU64::new(0) }),
        })?;
        // The first number is for those that are in none.
        free.extend((start.max(1)..end).rev().map(|number| number as u32));
        Ok(())
    }

    /// There is another thread in it.
    pub fn enter(&self, ShareId(number): ShareId) {
        if number != 0 {
            W::pause();
            let share = self.list.get(number as usize).expect("it is open");
            let before = share.members.fetch_add(1, Ordering::Relaxed);
            assert_ne!(before, 0, "it is closed");
        }
    }

    /// For each thread that ends, and once for whoever opened it. The last one leaves it free.
    pub fn leave(&self, ShareId(number): ShareId) {
        if number != 0 {
            W::pause();
            let share = self.list.get(number as usize).expect("it was open");
            // The last one sees all that the others did here.
            if share.members.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.free.lock().push(number);
            }
        }
    }

    fn together(&self, Part(number): Part) -> Option<&Together> {
        if number == 0 {
            return None;
        }
        W::pause();
        Some(&self.list.get(number as usize / 2).expect("it is open").parts[number as usize % 2])
    }

    /// With what its part has used until now.
    pub fn complete(&self, claim: Claim) -> Claim {
        let together = self.together(claim.part).map_or(0, |part| part.used.load(Ordering::Relaxed));
        Claim { used: claim.used.max(together), ..claim }
    }

    /// `None` if the threads are each one on its own.
    pub fn level(&self, part: Part) -> Option<u64> {
        self.together(part).map(|part| part.level.load(Ordering::Relaxed))
    }

    /// If it is less than this. A little less does not matter, and writing slows the others down.
    pub fn raise_level(&self, part: Part, level: u64, step: u64) {
        if let Some(part) = self.together(part)
            && part.level.load(Ordering::Relaxed) + step <= level
        {
            part.level.fetch_max(level, Ordering::Relaxed);
        }
    }

    /// Nobody is owed more than what is missing until `least`.
    pub fn charge(&self, part: Part, used: u64, least: u64) {
        if let Some(part) = self.together(part)
            && part.used.fetch_add(used, Ordering::Relaxed) + used < least
        {
            part.used.fetch_max(least, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn free(&self) -> usize {
        self.free.lock().len()
    }
}
