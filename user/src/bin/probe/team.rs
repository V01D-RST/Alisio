//! Threads of this program, for tests that need several.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::program::*;
use system::objects::*;
use system::waits::{after, not_same, now, on, requeue, wait_all, wait_any, wake};

use crate::objects::{PAGE, RW};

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

const MOST: usize = 32;
const STACKS: u64 = 0x7000_0000;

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

pub fn close_all<const N: usize>(handles: [Handle; N]) {
    handles.into_iter().for_each(|handle| close(handle).expect("it is open"));
}

pub struct Team {
    process: Handle,
    space: Handle,
    stack: Handle,
    threads: [Handle; MOST],
    count: usize,
}

impl Team {
    pub fn new(process: Handle, space: Handle) -> Self {
        let size = MOST as u64 * STACK_SIZE;
        let stack = create_memory(size).expect("there is memory");
        for index in 0..MOST as u64 {
            // With something that is not there before each one.
            let address = STACKS + index * (STACK_SIZE + PAGE);
            map(space, address, stack, index * STACK_SIZE, STACK_SIZE, RW).expect("nothing is there");
        }
        Self { process, space, stack, threads: [Handle(0); MOST], count: 0 }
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
        let job = &JOBS[self.count];
        job.code.store(code as *const () as u64, Ordering::Relaxed);
        job.number.store(number, Ordering::Relaxed);
        job.handle.store(0, Ordering::Relaxed);
        // As after a call, which is how a function finds it.
        let stack = STACKS + self.count as u64 * (STACK_SIZE + PAGE) + STACK_SIZE - 8;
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
        unsafe { unmap(self.space, STACKS, MOST as u64 * (STACK_SIZE + PAGE)) }.expect("they are there");
        close(self.stack).expect("it is open");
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
