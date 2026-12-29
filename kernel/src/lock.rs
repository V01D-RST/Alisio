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
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use alisio_arch::cpu;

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
                assert!(cpu::timestamp() - start < TOO_LONG, "a lock has been busy for too long");
                spin_loop();
            }
        }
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
        self.lock.turn.fetch_add(1, Ordering::Release);
        restore_interrupts(self.interrupts_were_on);
    }
}

fn restore_interrupts(were_on: bool) {
    if were_on {
        // SAFETY: they were on, so they have handlers.
        unsafe { cpu::enable_interrupts() };
    }
}
