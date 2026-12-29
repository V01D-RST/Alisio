//! Mutual exclusion that never waits. Interrupts are off while a lock is held, so their
//! handlers never find one busy. A crash can: it interrupts the holder on the same CPU, and
//! waiting for it would hang the machine.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_arch::cpu;

pub struct Lock<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `held` lets only one `Guard` exist at a time.
unsafe impl<T: Send> Sync for Lock<T> {}

/// If there are several, they must be dropped in the opposite order to which they were
/// taken: dropping the first one lets interrupts through.
pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
    interrupts_were_on: bool,
}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Self { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        let interrupts_were_on = cpu::disable_interrupts();
        if self.held.swap(true, Ordering::Acquire) {
            restore_interrupts(interrupts_were_on);
            return None;
        }
        Some(Guard { lock: self, interrupts_were_on })
    }

    /// Takes the lock away from whoever holds it.
    ///
    /// # Safety
    /// The holder must never run again, and `T` must be usable in the middle of a change.
    pub unsafe fn break_open(&self) {
        self.held.store(false, Ordering::Release);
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
        self.lock.held.store(false, Ordering::Release);
        restore_interrupts(self.interrupts_were_on);
    }
}

fn restore_interrupts(were_on: bool) {
    if were_on {
        // SAFETY: they were on, so they have handlers.
        unsafe { cpu::enable_interrupts() };
    }
}
