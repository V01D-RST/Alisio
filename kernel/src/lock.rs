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

//! Mutual exclusion between CPUs, and between a CPU and the interrupts that it receives.
//!
//! Interrupts are off while a lock is held, so their handlers never wait for something that
//! they have interrupted. For the same reason, whoever holds one must never wait for another
//! CPU: that one may be waiting for the lock, and it does not receive interrupts either if
//! it holds another.
//!
//! Locks that are held at the same time must always be taken in the same order.

use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_arch::cpu;
use alisio_kcore::locks::Exclusive;

pub struct Lock<T> {
    /// Odd while it is held. It never goes back, so that those that wait see progress.
    turn: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: `turn` lets only one `Guard` exist at a time.
unsafe impl<T: Send> Sync for Lock<T> {}

/// If there are several, they must be dropped in the opposite order to which they were
/// taken: dropping the first one lets interrupts through.
pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
    interrupts_were_on: bool,
}

const fn is_held(turn: u32) -> bool {
    !turn.is_multiple_of(2)
}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Self { turn: AtomicU32::new(0), value: UnsafeCell::new(value) }
    }

    /// Waits until nobody else holds it. If the same one holds it for seconds, something is
    /// wrong, and it is better to say where than to stop without a word.
    #[track_caller]
    pub fn lock(&self) -> Guard<'_, T> {
        /// Between 1 and 4 seconds, in any CPU.
        const TOO_LONG: u64 = 1 << 32;
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            let turn = self.turn.load(Ordering::Relaxed);
            let start = cpu::timestamp();
            while is_held(turn) && self.turn.load(Ordering::Relaxed) == turn {
                // This may have changed to a CPU with a clock that is a little behind.
                let waited = cpu::timestamp().saturating_sub(start);
                assert!(waited < TOO_LONG, "a lock has been busy for too long");
                spin_loop();
            }
        }
    }

    /// The same. If it has to wait, it adds to `waited` the ticks of the clock that it took.
    #[track_caller]
    pub fn lock_and_count(&self, waited: &AtomicU64) -> Guard<'_, T> {
        if let Some(guard) = self.try_lock() {
            return guard;
        }
        let start = cpu::timestamp();
        let guard = self.lock();
        waited.fetch_add(cpu::timestamp().saturating_sub(start), Ordering::Relaxed);
        guard
    }

    /// `None` if it is busy.
    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        let interrupts_were_on = cpu::disable_interrupts();
        let turn = self.turn.load(Ordering::Relaxed);
        let next = turn.wrapping_add(1);
        let (success, failure) = (Ordering::Acquire, Ordering::Relaxed);
        if is_held(turn) || self.turn.compare_exchange(turn, next, success, failure).is_err() {
            restore_interrupts(interrupts_were_on);
            return None;
        }
        Some(Guard { lock: self, interrupts_were_on })
    }

    /// Releases it for a guard that was left locked, and then lets interrupts through if they
    /// were.
    ///
    /// # Safety
    /// That guard must come from [`Guard::leave_locked`], and nobody may use it any more.
    pub unsafe fn unlock(&self, interrupts_were_on: bool) {
        // Nobody else changes it while it is odd, so this does not need a slower instruction.
        self.turn.store(self.turn.load(Ordering::Relaxed).wrapping_add(1), Ordering::Release);
        restore_interrupts(interrupts_were_on);
    }

    /// Takes the lock away from whoever holds it. Returns whether anybody did.
    ///
    /// # Safety
    /// The holder must never run again, and `T` must be usable in the middle of a change.
    pub unsafe fn break_open(&self) -> bool {
        let held = is_held(self.turn.load(Ordering::Relaxed));
        if held {
            self.turn.fetch_add(1, Ordering::Acquire);
        }
        held
    }
}

impl<T> Guard<'_, T> {
    /// Keeps it locked, with interrupts off, until [`Lock::unlock`]. Returns whether they
    /// were on before.
    pub fn leave_locked(self) -> bool {
        core::mem::ManuallyDrop::new(self).interrupts_were_on
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard is the only one.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard is the only one.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: this is the guard, and it ends here.
        unsafe { self.lock.unlock(self.interrupts_were_on) };
    }
}

/// Where some locks add how long the CPUs have waited for them.
pub trait Counts {
    /// In ticks of the clock.
    fn waited() -> &'static AtomicU64;
}

/// A lock for the logic of `alisio_kcore`.
pub struct Counted<T, C>(Lock<T>, PhantomData<fn() -> C>);

impl<T, C> Counted<T, C> {
    pub const fn new(value: T) -> Self {
        Self(Lock::new(value), PhantomData)
    }

    /// # Safety
    /// As in [`Lock::unlock`].
    pub unsafe fn unlock(&self, interrupts_were_on: bool) {
        // SAFETY: promised by the caller.
        unsafe { self.0.unlock(interrupts_were_on) };
    }

    /// # Safety
    /// As in [`Lock::break_open`].
    #[cfg(feature = "qemu")]
    pub unsafe fn break_open(&self) {
        // SAFETY: promised by the caller.
        unsafe { self.0.break_open() };
    }
}

impl<T, C: Counts> Exclusive<T> for Counted<T, C> {
    type Guard<'a>
        = Guard<'a, T>
    where
        Self: 'a;

    fn new(value: T) -> Self {
        Self::new(value)
    }

    #[track_caller]
    fn lock(&self) -> Guard<'_, T> {
        self.0.lock_and_count(C::waited())
    }
}

/// Runs something that the interrupts of this CPU must not stop, even while nothing is locked.
pub fn without_interrupts<R>(job: impl FnOnce() -> R) -> R {
    let were_on = cpu::disable_interrupts();
    let result = job();
    restore_interrupts(were_on);
    result
}

fn restore_interrupts(were_on: bool) {
    if were_on {
        // SAFETY: they were on, so they have handlers.
        unsafe { cpu::enable_interrupts() };
    }
}
