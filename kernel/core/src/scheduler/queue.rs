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

use alloc::collections::TryReserveError;
use alloc::vec::Vec;

use super::Threads;
use super::share::{Claim, Part};
use crate::locks::Key;

const NONE: u32 = u32::MAX;

/// Threads in a queue, the lowest order first. All of it is in the threads themselves, so none of this
/// needs memory: see [`Links`].
///
/// It is a leftist heap (C. A. Crane, 1972). Each thread comes before those below it, and the shortest
/// way to an end is always to go to the second one below. That way has at most log2(n + 1) threads,
/// and everything here goes along it.
#[derive(Debug, Default)]
pub struct Queue(Option<(u64, u32)>);

/// What a thread knows about the queue where it is. It can only be in one at a time.
#[derive(Clone, Copy, Debug)]
pub struct Links {
    order: u64,
    above: u32,
    below: [u32; 2],
    /// How many threads there are in the shortest way to an end, with this one.
    depth: u32,
}

impl Links {
    pub const fn new(order: u64) -> Self {
        Self { order, above: NONE, below: [NONE; 2], depth: 1 }
    }
}

impl Queue {
    /// Its order, and which one it is.
    pub fn first(&self) -> Option<(u64, u32)> {
        self.0
    }

    pub fn add<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32, order: u64) {
        let mut tree = Tree { threads, key };
        *tree.links(thread) = Links::new(order);
        let first = self.0.map_or(NONE, |(_, first)| first);
        let first = tree.join([first, thread]);
        self.0 = tree.with_order(first);
    }

    /// The thread must be in this one.
    pub fn remove<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32) {
        let mut tree = Tree { threads, key };
        let Links { above, below, .. } = *tree.links(thread);
        let rest = tree.join(below);
        if above == NONE {
            assert_eq!(self.0.map(|(_, first)| first), Some(thread), "a thread was not where it said");
            self.0 = tree.with_order(rest);
        } else {
            let side = tree.links(above).below.iter().position(|below| *below == thread);
            tree.hang(rest, above, side.expect("a thread was not where it said"));
            tree.settle(above, false);
        }
    }

    /// All of them, in any order.
    #[cfg(test)]
    pub fn check<T>(&self, threads: &Threads<T>, key: &mut Key) -> Vec<(u64, u32)> {
        let mut tree = Tree { threads, key };
        let mut found: Vec<_> = self.0.into_iter().collect();
        let mut next = 0;
        while let Some(&(order, thread)) = found.get(next) {
            let Links { below, depth, .. } = *tree.links(thread);
            let depths = below.map(|below| tree.depth(below));
            assert!(depths[0] >= depths[1] && depth == depths[1] + 1, "{depth} over {depths:?}");
            assert_eq!(tree.links(thread).order, order);
            for below in below.into_iter().filter(|below| *below != NONE) {
                let links = tree.links(below);
                assert!(links.above == thread && links.order >= order);
                found.push((links.order, below));
            }
            next += 1;
        }
        found
    }
}

/// Threads that wait for a CPU: a queue for each part of a share, and one for those that are in none.
#[derive(Default)]
pub struct Ready(Vec<(Part, Queue)>);

impl Ready {
    /// Makes room for this many parts in total.
    pub fn reserve(&mut self, total: usize) -> Result<(), TryReserveError> {
        self.0.try_reserve(total.saturating_sub(self.0.len()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Only the first one of each part can be the first of all.
    pub fn firsts(&self) -> impl Iterator<Item = u32> {
        self.0.iter().filter_map(|(_, queue)| Some(queue.first()?.1))
    }

    /// There must be room, so that this does not need memory.
    pub fn add<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32, claim: Claim) {
        let Self(parts) = self;
        let index = parts.iter().position(|(part, _)| *part == claim.part).unwrap_or_else(|| {
            debug_assert!(parts.len() < parts.capacity());
            parts.push((claim.part, Queue::default()));
            parts.len() - 1
        });
        parts[index].1.add(threads, key, thread, claim.own);
    }

    pub fn remove<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32, part: Part) {
        let index = self.0.iter().position(|(other, _)| *other == part).expect("it was here");
        let queue = &mut self.0[index].1;
        queue.remove(threads, key, thread);
        if queue.first().is_none() {
            self.0.swap_remove(index);
        }
    }

    #[cfg(test)]
    pub fn check<T>(&self, threads: &Threads<T>, key: &mut Key) -> Vec<(Part, u64, u32)> {
        let mut found = Vec::new();
        for (part, queue) in &self.0 {
            let threads = queue.check(threads, key);
            assert!(!threads.is_empty());
            found.extend(threads.into_iter().map(|(order, thread)| (*part, order, thread)));
        }
        found
    }
}

struct Tree<'a, T> {
    threads: &'a Threads<T>,
    key: &'a mut Key,
}

impl<T> Tree<'_, T> {
    fn links(&mut self, thread: u32) -> &mut Links {
        &mut self.threads.thread(self.key, thread).links
    }

    fn with_order(&mut self, thread: u32) -> Option<(u64, u32)> {
        (thread != NONE).then(|| (self.links(thread).order, thread))
    }

    fn depth(&mut self, thread: u32) -> u32 {
        if thread == NONE { 0 } else { self.links(thread).depth }
    }

    /// Any of them can be nobody.
    fn hang(&mut self, thread: u32, above: u32, side: usize) {
        if thread != NONE {
            self.links(thread).above = above;
        }
        if above != NONE {
            self.links(above).below[side] = thread;
        }
    }

    /// Makes one of two, which can be empty. Gives the first thread.
    fn join(&mut self, mut both: [u32; 2]) -> u32 {
        let (mut first, mut above) = (NONE, NONE);
        while !both.contains(&NONE) {
            if self.links(both[1]).order < self.links(both[0]).order {
                both.swap(0, 1);
            }
            self.hang(both[0], above, 1);
            first = if above == NONE { both[0] } else { first };
            above = both[0];
            both[0] = self.links(above).below[1];
        }
        let rest = if both[0] == NONE { both[1] } else { both[0] };
        self.hang(rest, above, 1);
        self.settle(above, true);
        if above == NONE { rest } else { first }
    }

    /// Something has changed below `thread`: corrects it and those above. If only that one has changed, it
    /// stops as soon as somebody is right.
    fn settle(&mut self, mut thread: u32, have_all_changed: bool) {
        while thread != NONE {
            let below = self.links(thread).below;
            let depths = below.map(|below| self.depth(below));
            let links = self.links(thread);
            if depths[0] < depths[1] {
                links.below.swap(0, 1);
            }
            let depth = 1 + depths[0].min(depths[1]);
            if links.depth == depth && !have_all_changed {
                return;
            }
            links.depth = depth;
            thread = links.above;
        }
    }
}
