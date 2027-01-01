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

//! What the threads of a test share.

use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::program::*;
use system::objects::close;
use system::waits::{after, not_same, now, requeue, wait_any, wake};

pub const SECOND: u64 = 1_000_000_000;
pub const MS: u64 = SECOND / 1000;

/// Nothing here takes this long. If something does, somebody was not told about it.
pub fn soon() -> u64 {
    after(40 * SECOND)
}

pub fn sleep(nanoseconds: u64) {
    assert_eq!(wait_any(&[], after(nanoseconds)), Err(Error::TIMED_OUT));
}

/// Until there is a thread that waits for `word`, which is 0. It goes to the end of the line of
/// `to`, so several can be there in a known order.
pub fn move_to_line(word: &AtomicU32, to: &AtomicU32) {
    let limit = soon();
    while requeue(word, 0, to, [0, 1], 0).expect("nobody writes it") == [0, 0] {
        assert!(now() < limit, "nobody waits");
        sleep(MS);
    }
}

pub fn close_all(handles: impl IntoIterator<Item = Handle>) {
    handles.into_iter().for_each(|handle| close(handle).expect("it is open"));
}

/// Lets only one thread go on at a time. The word has the thread, and its lowest bit, which is 1
/// in all handles, is 0 if there may be others waiting.
pub struct Mutex(AtomicU32);

impl Mutex {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub fn lock(&self, me: Handle) {
        if self.0.compare_exchange(0, me.0, Ordering::Acquire, Ordering::Relaxed).is_err() {
            self.lock_after_waiting(me);
        }
    }

    fn lock_after_waiting(&self, me: Handle) {
        loop {
            let owner = self.0.load(Ordering::Relaxed);
            // There may be others besides this one.
            let new = if owner == 0 { me.0 & !1 } else { owner & !1 };
            if owner != new
                && self.0.compare_exchange(owner, new, Ordering::Acquire, Ordering::Relaxed).is_err()
            {
                continue;
            }
            if owner == 0 {
                return;
            }
            let list = [not_same(&self.0, new, Handle(owner | 1))];
            wait_any(&list, soon()).expect("somebody has not been told that it can go on");
        }
    }

    pub fn unlock(&self) {
        if self.0.swap(0, Ordering::Release) & 1 == 0 {
            wake(&self.0, 1, FIRST_WOKEN).expect("it is a word");
        }
    }
}

/// Lets others know that something has changed. The word only is different each time.
pub struct Signal(AtomicU32);

impl Signal {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// With the mutex locked, which it is again at the end.
    pub fn wait(&self, mutex: &Mutex, me: Handle) {
        let before = self.0.load(Ordering::Relaxed);
        mutex.unlock();
        let list = [not_same(&self.0, before, Handle(0))];
        wait_any(&list, soon()).expect("somebody has not been told that something changed");
        mutex.lock_after_waiting(me);
    }

    pub fn tell_one(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
        wake(&self.0, 1, 0).expect("it is a word");
    }

    /// With the mutex locked. They cannot go on yet, so nobody wakes up until it is their turn.
    pub fn tell_all(&self, mutex: &Mutex, me: Handle) {
        let now = self.0.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        mutex.0.fetch_and(!1, Ordering::Relaxed);
        let result = requeue(&self.0, now, &mutex.0, [0, u32::MAX], me.0.into());
        result.expect("only who has the mutex changes it");
    }
}
