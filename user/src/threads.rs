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

//! Several threads in one program.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;

use crate::objects::*;
use crate::waits::{after, not_same, on, wait_all, wait_any, wake};

/// Nothing takes this long. If something does, it is better to fail and say so.
fn soon() -> u64 {
    after(40_000_000_000)
}

/// The most that there can be in a team.
pub const MOST: usize = 64;
const STACKS: u64 = UPPER_PART.start + 0x7000_0000;
/// Each one, with something that is not there before it.
const STEP: u64 = STACK_SIZE + PAGE_SIZE;

/// What each thread has to do, and its own handle.
struct Job {
    code: AtomicU64,
    number: AtomicU64,
    handle: AtomicU32,
}

static JOBS: [Job; MOST] =
    [const { Job { code: AtomicU64::new(0), number: AtomicU64::new(0), handle: AtomicU32::new(0) } }; MOST];

/// What a thread knows when it starts.
#[derive(Clone, Copy)]
pub struct Own {
    pub number: u64,
    /// Its own thread.
    pub me: Handle,
    pub given: Handle,
}

/// Threads that end before this does. Only one team can exist at a time.
pub struct Team {
    process: Handle,
    space: Handle,
    stacks: Handle,
    room: usize,
    threads: [Handle; MOST],
    count: usize,
}

impl Team {
    /// `process` and `space` are those of this program. There is `room` for that many threads.
    pub fn new(process: Handle, space: Handle, room: usize) -> Self {
        assert!(room <= MOST, "too many threads");
        let stacks = create_memory(room as u64 * STACK_SIZE).expect("there is memory");
        let access = Rights::READ.and(Rights::WRITE);
        for index in 0..room as u64 {
            let (address, offset) = (STACKS + index * STEP, index * STACK_SIZE);
            map(space, address, stacks, offset, STACK_SIZE, access).expect("nothing is there");
        }
        Self { process, space, stacks, room, threads: [Handle(0); MOST], count: 0 }
    }

    pub fn start(&mut self, code: fn(Own), number: u64) -> Handle {
        self.start_with(code, number, None, false)
    }

    pub fn start_in_background(&mut self, code: fn(Own), number: u64) -> Handle {
        self.start_with(code, number, None, true)
    }

    pub fn start_with(
        &mut self,
        code: fn(Own),
        number: u64,
        given: Option<Handle>,
        is_background: bool,
    ) -> Handle {
        assert!(self.count < self.room, "there are no more stacks");
        let job = &JOBS[self.count];
        job.code.store(code as *const () as u64, Ordering::Relaxed);
        job.number.store(number, Ordering::Relaxed);
        job.handle.store(0, Ordering::Relaxed);
        // As after a call, which is how a function finds it.
        let stack = STACKS + self.count as u64 * STEP + STACK_SIZE - 8;
        let code = run as *const () as u64;
        let start = Start { code, stack, number: self.count as u64, given, is_background };
        // SAFETY: the function never returns, and nobody else uses that stack.
        let thread = unsafe { start_thread(self.process, start) }.expect("there is memory");
        job.handle.store(thread.0, Ordering::Release);
        wake(&job.handle, 1, 0).expect("it is a word");
        self.threads[self.count] = thread;
        self.count += 1;
        thread
    }

    /// Waits until all have ended.
    pub fn join(&mut self) {
        let mut list = [on(ConditionKind::ENDED, Handle(0)); MOST];
        for (condition, thread) in list.iter_mut().zip(self.threads) {
            condition.handle = thread;
        }
        if self.count > 0 {
            assert_eq!(
                wait_all(&list[..self.count], soon()),
                Ok(()),
                "some thread still waits for something"
            );
        }
        for thread in &self.threads[..self.count] {
            assert_eq!(status(*thread), Ok(Status::ENDED));
            close(*thread).expect("it is open");
        }
        self.count = 0;
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        self.join();
        // SAFETY: the threads that used them have ended.
        unsafe { unmap(self.space, STACKS, self.room as u64 * STEP) }.expect("they are there");
        close(self.stacks).expect("it is open");
    }
}

extern "sysv64" fn run(index: u64, given: u64) -> ! {
    let job = &JOBS[index as usize];
    while job.handle.load(Ordering::Acquire) == 0 {
        wait_any(&[not_same(&job.handle, 0, Handle(0))], soon()).expect("somebody writes it");
    }
    // SAFETY: `start_with` has just written a function there.
    let code: fn(Own) = unsafe { core::mem::transmute(job.code.load(Ordering::Relaxed) as *const ()) };
    let me = Handle(job.handle.load(Ordering::Relaxed));
    code(Own { number: job.number.load(Ordering::Relaxed), me, given: to_handle(given) });
    exit_thread()
}
