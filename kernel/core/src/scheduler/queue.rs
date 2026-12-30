use alloc::collections::TryReserveError;
use alloc::vec::Vec;

use super::Threads;
use crate::locks::Key;

/// Binary heap of threads, the lowest order first. Each thread knows its position, to be able to
/// leave from the middle, so it can only be in one of these at a time.
#[derive(Debug, Default)]
pub struct Queue(Vec<(u64, u32)>);

impl Queue {
    /// Makes room for this many in total.
    pub fn reserve(&mut self, total: usize) -> Result<(), TryReserveError> {
        self.0.try_reserve(total.saturating_sub(self.0.len()))
    }

    /// Its order, and which one it is.
    pub fn first(&self) -> Option<(u64, u32)> {
        self.0.first().copied()
    }

    /// There must be room, so that this does not need memory.
    pub fn add<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32, order: u64) {
        debug_assert!(self.0.len() < self.0.capacity());
        self.0.push((order, thread));
        self.settle(threads, key, self.0.len() - 1);
    }

    pub fn remove<T>(&mut self, threads: &Threads<T>, key: &mut Key, thread: u32) {
        let position = threads.thread(key, thread).position;
        assert_eq!(self.0.swap_remove(position).1, thread, "a thread was not where it said");
        if position < self.0.len() {
            self.settle(threads, key, position);
        }
    }

    /// Moves the thread at `position` up or down to where it belongs.
    fn settle<T>(&mut self, threads: &Threads<T>, key: &mut Key, mut position: usize) {
        let queue = &mut self.0;
        let moved @ (own, thread) = queue[position];
        while position > 0 && queue[(position - 1) / 2].0 > own {
            let parent = (position - 1) / 2;
            queue[position] = queue[parent];
            threads.thread(key, queue[position].1).position = position;
            position = parent;
        }
        loop {
            let children = [2 * position + 1, 2 * position + 2];
            let lowest = children.into_iter().filter_map(|child| Some((queue.get(child)?.0, child))).min();
            let Some((_, child)) = lowest.filter(|(lowest, _)| *lowest < own) else { break };
            queue[position] = queue[child];
            threads.thread(key, queue[position].1).position = position;
            position = child;
        }
        queue[position] = moved;
        threads.thread(key, thread).position = position;
    }

    #[cfg(test)]
    pub fn entries(&self) -> impl Iterator<Item = (u64, u32)> {
        self.0.iter().copied()
    }
}
