//! Values that many can reach, and that only whoever has the [`Key`] can use. The key is inside
//! the lock of the kernel, so a single lock protects them all, wherever they are.
#![allow(unsafe_code)]

use core::cell::UnsafeCell;

pub struct Key(());

impl Key {
    /// # Safety
    /// A [`Shared`] must always be used with the same key.
    pub const unsafe fn new() -> Self {
        Self(())
    }
}

pub struct Shared<T>(UnsafeCell<T>);

// SAFETY: those that use it at the same time have the same key, so they only read.
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    pub fn get<'a>(&'a self, _: &'a Key) -> &'a T {
        // SAFETY: there is only one key for this, and nobody can change it meanwhile.
        unsafe { &*self.0.get() }
    }

    pub fn get_mut<'a>(&'a self, _: &'a mut Key) -> &'a mut T {
        // SAFETY: there is only one key for this, and nobody else has it.
        unsafe { &mut *self.0.get() }
    }
}
