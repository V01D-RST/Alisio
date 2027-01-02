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

//! Several tasks that take turns in one thread, so that each one can be written as something that waits
//! (docs/adr/0018).
//!
//! Nobody wakes anybody up. Each time that something may have changed, all of them look at what they wait for,
//! until none can go on. They are few, and a look costs nothing.

use core::cell::Cell;
use core::future::poll_fn;
use core::mem::MaybeUninit;
use core::pin::Pin;
use core::slice;
use core::task::{Context, Poll, Waker};

/// Puts that many tasks there, because they are too big for the stack of a program. There must be room for
/// them. They stay until the program ends, and nobody else can ever have that memory.
pub fn place_all<'a, T: 'a>(
    room: &'static mut [MaybeUninit<u64>],
    count: usize,
    task: impl Fn() -> T,
) -> Pin<&'a mut [T]> {
    assert!(align_of::<T>() <= align_of::<u64>());
    assert!(count * size_of::<T>() <= size_of_val(room), "they need {} bytes each", size_of::<T>());
    let first = room.as_mut_ptr().cast::<T>();
    for index in 0..count {
        // SAFETY: there is room, as this has just seen, and nobody else uses it.
        unsafe { first.add(index).write(task()) };
    }
    // SAFETY: they are there now, and `room` is never used again: neither to move them, nor for anything else.
    unsafe { Pin::new_unchecked(slice::from_raw_parts_mut(first, count)) }
}

/// What the tasks need to wait.
#[derive(Debug, Default)]
pub struct Turns {
    now: Cell<u64>,
    /// When somebody has to look again, even if nothing changes.
    limit: Cell<u64>,
    /// Somebody has got what it waited for, so others could too.
    has_moved: Cell<bool>,
}

impl Turns {
    /// The instant of this turn.
    pub fn now(&self) -> u64 {
        self.now.get()
    }

    /// That long from now, as a limit.
    pub fn after(&self, time: u64) -> u64 {
        self.now().saturating_add(time)
    }

    /// When to come back, even if nothing changes.
    pub fn limit(&self) -> u64 {
        self.limit.get()
    }

    /// Lets all of them go on until they wait for something that is not there. `now` gives the instant.
    pub fn run<T: Future>(&self, tasks: Pin<&mut [T]>, now: impl Fn() -> u64) {
        // SAFETY: none of them is moved.
        let tasks = unsafe { tasks.get_unchecked_mut() };
        let mut context = Context::from_waker(Waker::noop());
        loop {
            self.now.set(now());
            self.limit.set(u64::MAX);
            self.has_moved.set(false);
            for task in &mut *tasks {
                // SAFETY: they are where they were, because all of them are pinned.
                let task = unsafe { Pin::new_unchecked(task) };
                let poll = task.poll(&mut context);
                assert!(poll.is_pending(), "they never end");
            }
            if !self.has_moved.get() {
                return;
            }
        }
    }

    /// Until `look` gives something.
    pub async fn until<T>(&self, look: impl FnMut() -> Option<T>) -> T {
        self.until_or(u64::MAX, look).await.expect("that instant never comes")
    }

    /// The same, or until that instant, and then there is nothing.
    pub async fn until_or<T>(&self, limit: u64, mut look: impl FnMut() -> Option<T>) -> Option<T> {
        poll_fn(|_| {
            let found = look();
            if found.is_none() && self.now() < limit {
                self.limit.set(self.limit.get().min(limit));
                return Poll::Pending;
            }
            self.has_moved.set(true);
            Poll::Ready(found)
        })
        .await
    }

    pub async fn rest(&self, time: u64) {
        self.until_or(self.after(time), || None::<()>).await;
    }
}

/// Something that only one task can use at a time. The others wait.
#[derive(Debug, Default)]
pub struct Lock(Cell<bool>);

impl Lock {
    /// It is free again when what this gives is dropped.
    pub async fn take(&self, turns: &Turns) -> Taken<'_> {
        turns.until(|| (!self.0.replace(true)).then_some(())).await;
        Taken(&self.0)
    }
}

#[derive(Debug)]
pub struct Taken<'a>(&'a Cell<bool>);

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use core::pin::pin;

    use super::*;

    #[test]
    fn a_task_goes_on_when_there_is_what_it_waits_for() {
        let turns = Turns::default();
        let (value, log) = (Cell::new(0), RefCell::new(Vec::new()));
        // The first one waits for something that only the last one gives.
        let task = async |index: u32| {
            loop {
                turns.until(|| (value.get() == index).then_some(())).await;
                log.borrow_mut().push(index);
                value.set(index.wrapping_sub(1));
            }
        };
        let mut tasks = pin!([0, 1, 2].map(task));
        turns.run(tasks.as_mut(), || 0);
        assert_eq!((log.take(), turns.limit()), (vec![0], u64::MAX));
        value.set(2);
        turns.run(tasks.as_mut(), || 0);
        assert_eq!(log.take(), [2, 1, 0], "all in the same turn");
    }

    #[test]
    fn they_can_be_anywhere_if_they_fit() {
        let (turns, count) = (Turns::default(), Cell::new(0));
        let task = || async {
            let big = [turns.now(); 100];
            turns.until(|| (count.get() > 0).then_some(())).await;
            count.set(count.get() + big[count.get() as usize]);
            turns.until(|| None::<()>).await;
        };
        let size = size_of_val(&task()).div_ceil(8);
        let room = |len| vec![MaybeUninit::uninit(); len].leak();
        let mut tasks = place_all(room(3 * size), 3, task);
        turns.run(tasks.as_mut(), || 7);
        assert_eq!(count.get(), 0);
        count.set(1);
        turns.run(tasks.as_mut(), || 7);
        assert_eq!(count.get(), 1 + 3 * 7);
        let too_many = || _ = place_all(room(3 * size - 1), 3, task);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(too_many)).expect_err("they do not fit");
    }

    #[test]
    fn time_passes_for_all() {
        let turns = Turns::default();
        let log = RefCell::new(Vec::new());
        let task = async |time: u64| {
            loop {
                turns.rest(time).await;
                log.borrow_mut().push((turns.now(), time));
            }
        };
        let mut tasks = pin!([30, 20].map(task));
        let mut now = 0;
        while now < 60 {
            turns.run(tasks.as_mut(), || now);
            assert!(turns.limit() > now);
            now = turns.limit();
        }
        assert_eq!(log.take(), [(20, 20), (30, 30), (40, 20)]);
    }

    #[test]
    fn whoever_waits_with_a_limit_knows_which_one_it_was() {
        let turns = Turns::default();
        let (value, result) = (Cell::new(None), Cell::new(None));
        let task = async || {
            let found = turns.until_or(10, || value.get()).await;
            result.set(Some(found));
            turns.until(|| None::<()>).await;
        };
        for (at, given, expected) in [(9, None, None), (10, None, Some(None)), (9, Some(3), Some(Some(3)))] {
            let mut tasks = pin!([task()]);
            result.set(None);
            value.set(None);
            turns.run(tasks.as_mut(), || 0);
            assert_eq!(result.get(), None);
            value.set(given);
            turns.run(tasks.as_mut(), || at);
            assert_eq!(result.get(), expected, "at {at}");
        }
        // What is there goes before the limit.
        value.set(Some(3));
        let mut tasks = pin!([task()]);
        turns.run(tasks.as_mut(), || 20);
        assert_eq!(result.get(), Some(Some(3)));
    }

    #[test]
    fn only_one_has_a_lock() {
        let turns = Turns::default();
        let (lock, inside, count) = (Lock::default(), Cell::new(0), Cell::new(0));
        let task = async |time: u64| {
            loop {
                let _taken = lock.take(&turns).await;
                inside.set(inside.get() + 1);
                assert_eq!(inside.get(), 1);
                turns.rest(time).await;
                inside.set(inside.get() - 1);
                count.set(count.get() + 1);
            }
        };
        let mut tasks = pin!([5, 7, 9].map(task));
        let mut now = 0;
        while now < 1000 {
            turns.run(tasks.as_mut(), || now);
            now = turns.limit();
        }
        assert!(count.get() > 1000 / 9, "nobody had it for a while");
    }
}
