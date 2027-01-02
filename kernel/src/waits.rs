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

//! What programs wait for. `alisio_kcore::waits` decides, and this obeys (docs/adr/0009).
//!
//! Its locks come before those of the threads and the memory. Nothing that a program could have a
//! handle to is dropped while one is held, because dropping a channel or a reply takes others.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use alisio_kcore::locks::{Key, Locks};
use alisio_kcore::scheduler::{Importance, ThreadId};
use alisio_kcore::waits::{self, BUCKETS, Bucket, Table, Waits, Word, WordSize, World};

use crate::accounts::{self, AccountId};
use crate::lock::{self, Counted, Counts};
use crate::process::{Object, Process};
use crate::space::word_in_kernel;
use crate::{threads, time};

pub type Event = waits::Notice<Threads>;
pub type Waiter = waits::Waiter<Threads>;
pub type Outcome = waits::Outcome<Threads>;
pub type Element = waits::Element<Threads>;
pub type Entry = waits::Entry<Threads>;
pub type Message = waits::Message<Threads>;
pub type Parcel = waits::Parcel<Threads>;
pub type Owner = waits::Owner<Threads>;
pub type End = waits::End<Threads>;

static TABLE: Table<Threads> = Table {
    buckets: [const { Counted::new(Bucket::new()) }; BUCKETS],
    loans: Counted::new(Key::new()),
    nesting: Counted::new(()),
};

/// What the logic needs from the rest of the kernel.
pub struct Threads {
    /// This CPU may have something better to do, once nothing is locked.
    look_again: bool,
}

impl Counts for Threads {
    fn waited() -> &'static AtomicU64 {
        static WAITED: AtomicU64 = AtomicU64::new(0);
        &WAITED
    }
}

impl Locks for Threads {
    type Lock<T: Send> = Counted<T, Self>;
}

impl World for Threads {
    type Object = Object;
    type Thread = ThreadId;

    fn as_reply(object: &Object) -> Option<&Arc<waits::Reply<Self>>> {
        if let Object::Reply(reply) = object { Some(&reply.0) } else { None }
    }

    fn as_end(object: &Object) -> Option<&End> {
        if let Object::Channel(channel) = object { Some(&channel.0) } else { None }
    }

    fn read(&self, word: Word, place: u64, size: WordSize) -> u64 {
        // SAFETY: it is memory of the program that is calling, which it keeps meanwhile, and it is
        // aligned. Interrupts are off, because of the lock. Any CPU can be writing there.
        unsafe {
            let place = word_in_kernel(word, place);
            match size {
                WordSize::One => AtomicU8::from_ptr(place.cast()).load(Ordering::Acquire).into(),
                WordSize::Two => AtomicU16::from_ptr(place.cast()).load(Ordering::Acquire).into(),
                WordSize::Four => AtomicU32::from_ptr(place.cast()).load(Ordering::Acquire).into(),
                WordSize::Eight => AtomicU64::from_ptr(place).load(Ordering::Acquire),
            }
        }
    }

    fn wake(&mut self, thread: ThreadId) {
        self.look_again |= threads::wake_soon(thread);
    }

    fn set_importance(&mut self, thread: ThreadId, importance: Importance) {
        self.look_again |= threads::set_importance(thread, importance);
    }

    fn reserve_for_all<R>(&self, job: impl FnOnce() -> R) -> R {
        accounts::under(AccountId::KERNEL, job)
    }
}

/// Ticks of the clock that the CPUs have waited to change something here.
pub fn waited() -> u64 {
    Threads::waited().load(Ordering::Relaxed)
}

/// Runs something that can start or end waits.
pub fn with<R>(job: impl FnOnce(&mut Waits<Threads>) -> R) -> R {
    let (result, must_look) = with_locks(job);
    if must_look {
        threads::look_again();
    }
    result
}

/// Makes an event active, for when something else is locked. Returns whether this CPU has to
/// [`threads::look_again`] once nothing is.
pub fn signal_soon(event: &Arc<Event>) -> bool {
    with_locks(|waits| waits.signal(event)).1
}

fn with_locks<R>(job: impl FnOnce(&mut Waits<Threads>) -> R) -> (R, bool) {
    let mut waits = Waits::new(&TABLE, Threads { look_again: false });
    // The logic does not drop its locks in any particular order. And whoever waits for one of them
    // must not find that another thread has the CPU of whoever has it.
    let result = lock::without_interrupts(|| job(&mut waits));
    (result, waits.world.look_again)
}

/// Blocks this thread, which has started to wait, until that ends, until that time, or until the
/// process has to end. In that case it does not matter how.
pub fn block(waiter: &Arc<Waiter>, process: &Process, mut until: Option<u64>) -> Outcome {
    loop {
        threads::park(until);
        let otherwise = if process.is_ending() {
            Some(Outcome::Interrupted)
        } else if time::has_come(until) {
            Some(Outcome::TimedOut)
        } else {
            None
        };
        if otherwise.is_some() {
            // If it goes on, somebody is ending it, and will wake this up at once.
            until = None;
        }
        if let Some(outcome) = with(|waits| waits.finish(waiter, otherwise)) {
            return outcome;
        }
    }
}

/// One of the sides of a channel. It is open while this exists.
pub struct Channel(pub End);

impl Drop for Channel {
    fn drop(&mut self) {
        let mut lost = with(|waits| waits.close(&self.0));
        // Messages can have other channels, with messages that have other channels. If each one
        // dropped the next, the stack could end before they do.
        while let Some(message) = lost.pop_front() {
            for (object, _) in message.objects {
                if let Object::Channel(channel) = object
                    && let Some(channel) = Arc::into_inner(channel)
                {
                    lost.append(&mut with(|waits| waits.close(&channel.0)));
                }
            }
        }
    }
}

/// Whoever has this has to answer. If it is dropped, there will be no answer.
pub struct Reply(pub Arc<waits::Reply<Threads>>);

impl Drop for Reply {
    fn drop(&mut self) {
        with(|waits| waits.close_reply(&self.0));
    }
}
