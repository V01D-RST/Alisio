//! What programs wait for. `alisio_kcore::waits` decides, under a single lock, and this obeys.
//!
//! That lock comes before those of the threads and the memory. Nothing that a program could have a
//! handle to is dropped while it is held, because dropping a channel or a reply takes it.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use alisio_kcore::scheduler::{Importance, ThreadId};
use alisio_kcore::waits::{self, Carried, End, Waits, Word, WordSize, World};

use crate::lock::Lock;
use crate::process::{Object, Process};
use crate::space::word_in_kernel;
use crate::{threads, time};

pub type Event = waits::Notice<Object>;
pub type Waiter = waits::Waiter<Object>;
pub type Outcome = waits::Outcome<Object>;
pub type Element = waits::Element<Object>;
pub type Message = waits::Message<Object>;
pub type Parcel = waits::Parcel<Object>;

// SAFETY: there is no other one.
static WAITS: Lock<Waits<Object, Threads>> = Lock::new(unsafe { Waits::new(Threads { look_again: false }) });

/// What the logic needs from the rest of the kernel.
pub struct Threads {
    /// This CPU may have something better to do, once the lock is released.
    look_again: bool,
}

impl World for Threads {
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
}

/// Ticks of the clock that the CPUs have waited to change something here.
pub fn waited() -> u64 {
    WAITS.waited()
}

/// Runs something that can start or end waits.
pub fn with<R>(job: impl FnOnce(&mut Waits<Object, Threads>) -> R) -> R {
    let mut waits = WAITS.lock();
    let result = job(&mut waits);
    let look_again = core::mem::take(&mut waits.world.look_again);
    drop(waits);
    if look_again {
        threads::look_again();
    }
    result
}

/// Blocks this thread, which has started to wait, until that ends, until that time, or until the
/// process has to end. In that case it does not matter how.
pub fn block(waiter: &Arc<Waiter>, process: &Process, until: Option<u64>) -> Outcome {
    loop {
        threads::park(until);
        let otherwise = if process.is_ending() {
            Some(Outcome::Interrupted)
        } else if time::has_come(until) {
            Some(Outcome::TimedOut)
        } else {
            None
        };
        if let Some(outcome) = with(|waits| waits.finish(waiter, otherwise)) {
            return outcome;
        }
    }
}

/// One of the sides of a channel. It is open while this exists.
pub struct Channel(pub End<Object>);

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
pub struct Reply(pub Arc<waits::Reply<Object>>);

impl Drop for Reply {
    fn drop(&mut self) {
        with(|waits| waits.close_reply(&self.0));
    }
}

impl Carried for Object {
    fn as_reply(&self) -> Option<&Arc<waits::Reply<Self>>> {
        if let Self::Reply(reply) = self { Some(&reply.0) } else { None }
    }
}
