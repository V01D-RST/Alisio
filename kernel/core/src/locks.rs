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

//! The locks that the kernel gives to the logic, and what they protect.
//!
//! A lock usually has what it protects inside. A [`Shared`] value is somewhere else, where many can
//! reach it, but only whoever has a certain [`Key`] can use it. The key is inside a lock, so that lock
//! protects it. It can go from one key to another. Each use checks the key: a mistake stops the
//! system, instead of letting two CPUs change the same.
#![allow(unsafe_code)]

use core::cell::UnsafeCell;
use core::ops::DerefMut;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The kernel has some, and the tests have others.
pub trait Locks: Sized {
    type Lock<T: Send>: Exclusive<T> + Send + Sync;

    /// Before using something that others can change, and that has no lock. Only for tests.
    fn pause() {}
}

/// A lock with what it protects inside.
pub trait Exclusive<T> {
    type Guard<'a>: DerefMut<Target = T>
    where
        Self: 'a;

    fn new(value: T) -> Self;
    /// Waits until nobody else has it.
    fn lock(&self) -> Self::Guard<'_>;
}

pub type Guard<'a, W, T> = <<W as Locks>::Lock<T> as Exclusive<T>>::Guard<'a>;

/// It is different from the others because of where it is, so it must take up some room. If it
/// moves, it loses what it had.
pub struct Key(#[allow(dead_code)] u8);

impl Key {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self(0)
    }

    fn address(&self) -> usize {
        (&raw const *self).addr()
    }
}

pub struct Shared<T> {
    /// Address of the key. 0 if nobody can use it.
    key: AtomicUsize,
    value: UnsafeCell<T>,
}

// SAFETY: two different keys are never in the same place at once. So those that use it at the same
// time have the same key, and they only read.
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub const fn new(value: T) -> Self {
        Self { key: AtomicUsize::new(0), value: UnsafeCell::new(value) }
    }

    /// Whether nobody can use it. If it is, whoever had the key has finished with it.
    pub fn is_free(&self) -> bool {
        self.key.load(Ordering::Acquire) == 0
    }

    pub fn is_of(&self, key: &Key) -> bool {
        self.key.load(Ordering::Relaxed) == key.address()
    }

    /// From here on, only whoever has this key can use it.
    pub fn give<'a>(&'a self, key: &'a mut Key) -> &'a mut T {
        let result = self.key.compare_exchange(0, key.address(), Ordering::Acquire, Ordering::Relaxed);
        assert!(result.is_ok(), "somebody else can use it");
        self.get_mut(key)
    }

    /// The opposite of [`Self::give`].
    pub fn free(&self, key: &mut Key) {
        assert!(self.is_of(key), "this is not its key");
        self.key.store(0, Ordering::Release);
    }

    pub fn get<'a>(&'a self, key: &'a Key) -> &'a T {
        assert!(self.is_of(key), "this is not its key");
        // SAFETY: only this key can use it, and it cannot change anything while it is borrowed.
        unsafe { &*self.value.get() }
    }

    pub fn get_mut<'a>(&'a self, key: &'a mut Key) -> &'a mut T {
        assert!(self.is_of(key), "this is not its key");
        // SAFETY: only this key can use it, and it cannot be used for anything else meanwhile.
        unsafe { &mut *self.value.get() }
    }
}
