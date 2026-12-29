//! What is found out while starting and never changes afterwards.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU8, Ordering};

const EMPTY: u8 = 0;
const WRITING: u8 = 1;
const READY: u8 = 2;

pub struct Once<T> {
    state: AtomicU8,
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: the value is written only once, before anybody can read it.
unsafe impl<T: Send + Sync> Sync for Once<T> {}

impl<T> Once<T> {
    pub const fn new() -> Self {
        Self { state: AtomicU8::new(EMPTY), value: UnsafeCell::new(MaybeUninit::uninit()) }
    }

    pub fn set(&self, value: T) -> &T {
        let first = self.state.compare_exchange(EMPTY, WRITING, Ordering::Relaxed, Ordering::Relaxed);
        first.expect("this can only be set once");
        // SAFETY: only one caller gets this far, and there are no readers until it is ready.
        let value = unsafe { (*self.value.get()).write(value) };
        self.state.store(READY, Ordering::Release);
        value
    }

    /// `None` until it is set. Also usable from interrupts: it never waits.
    pub fn get(&self) -> Option<&T> {
        let ready = self.state.load(Ordering::Acquire) == READY;
        // SAFETY: it is completely written, and never changes again.
        ready.then(|| unsafe { (*self.value.get()).assume_init_ref() })
    }
}
