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

//! Runs some threads again and again, each time in another order, to see everything that can happen
//! when several CPUs work at once.
//!
//! Only one of them runs at a time. It can give way only just before it uses something that the
//! others can change: a [`Lock`], or whatever comes after [`pause`]. Most mistakes need very few
//! changes at a bad moment, so all the orders with a few of them say more than many at random.
//!
//! Here, everybody sees all the changes in the same order. That is not so in a real CPU, so
//! whatever does not have a lock must explain why it works.
//!
//! They are not threads of the system that runs the tests, which would take a hundred times as long:
//! each one has its own stack, and this changes from one to another.
#![allow(unsafe_code)]

extern crate std;

use std::any::Any;
use std::arch::naked_asm;
use std::boxed::Box;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use std::string::String;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::vec::Vec;

use crate::locks::Exclusive;

/// Where the threads can give way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grain {
    /// Only at [`operation`], as if a single lock protected everything.
    Operations,
    Everything,
}

/// Why [`park`] returned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reason {
    Woken,
    TimedOut,
    /// Everybody else has ended, or waits too. Nobody would ever wake it up.
    Forgotten,
}

/// One decision: which of the threads that could go on did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    taken: usize,
    options: usize,
}

pub type Job<'a, S> = Box<dyn Fn(&S) -> String + 'a>;

/// All that can happen, with the decisions that lead to it, if threads give way up to `changes` times
/// when they could go on. `setup` makes what they share, and `finally` tells how it was left, from
/// what each one said.
pub fn outcomes<S>(
    grain: Grain,
    changes: u32,
    setup: impl Fn() -> S,
    jobs: &[Job<S>],
    finally: impl Fn(&S, &[String]) -> String,
) -> BTreeMap<String, Vec<Choice>> {
    let mut found = BTreeMap::new();
    let mut order = Vec::new();
    let mut stacks: Vec<_> = jobs.iter().map(|_| Stack::new()).collect();
    for _ in 0..2_000_000 {
        let shared = setup();
        let (said, mut made) = run(grain, changes, order, &shared, jobs, &mut stacks);
        found.entry(finally(&shared, &said)).or_insert_with(|| made.clone());
        // The next one: the last decision that can still be another.
        while made.last().is_some_and(|choice| choice.taken + 1 == choice.options) {
            made.pop();
        }
        let Some(last) = made.last_mut() else { return found };
        last.taken += 1;
        order = made;
    }
    panic!("there are too many orders");
}

/// Repeats those decisions, and then goes on with as few changes as it can.
fn run<S>(
    grain: Grain,
    changes_left: u32,
    order: Vec<Choice>,
    shared: &S,
    jobs: &[Job<S>],
    stacks: &mut [Stack],
) -> (Vec<String>, Vec<Choice>) {
    let said: Vec<_> = jobs.iter().map(|_| Cell::new(String::new())).collect();
    let threads = jobs.iter().zip(&said).zip(stacks).map(|((job, said), stack)| {
        let job: Box<dyn FnOnce() + '_> = Box::new(move || said.set(job(shared)));
        // SAFETY: it only changes how long it seems to live. All the threads end before this returns,
        // so nobody uses it later.
        let job = unsafe { core::mem::transmute::<Box<dyn FnOnce() + '_>, Box<dyn FnOnce()>>(job) };
        let stack_pointer = Cell::new(stack.prepare());
        Thread {
            state: Cell::new(State::Ready),
            is_woken: Cell::new(false),
            stack_pointer,
            job: Cell::new(Some(job)),
        }
    });
    let run = Rc::new(Run {
        is_fine: grain == Grain::Everything,
        threads: threads.collect(),
        turn: Cell::new(0),
        choices: RefCell::new(order),
        made: Cell::new(0),
        changes_left: Cell::new(changes_left),
        steps: Cell::new(0),
        failure: Cell::new(None),
        is_stopping: Cell::new(false),
        outside: Cell::new(0),
        used: RefCell::new(jobs.iter().map(|_| BTreeSet::new()).collect()),
    });
    assert!(HERE.replace(Some(run.clone())).is_none(), "one inside another");
    if let Some(first) = run.choose(None) {
        // SAFETY: nothing has run there yet.
        unsafe { run.go_to(first, &run.outside) };
    }
    HERE.take();
    assert!(run.threads.iter().all(|thread| thread.state.get() == State::Ended));
    let choices = run.choices.take();
    if let Some(failure) = run.failure.take() {
        std::eprintln!("it happens with these decisions: {:?}", &choices[..run.made.get()]);
        resume_unwind(failure);
    }
    drop(run);
    (said.into_iter().map(Cell::into_inner).collect(), choices)
}

struct Run {
    is_fine: bool,
    threads: Vec<Thread>,
    /// Who is running.
    turn: Cell<usize>,
    choices: RefCell<Vec<Choice>>,
    /// How many of them have been made in this run.
    made: Cell<usize>,
    changes_left: Cell<u32>,
    /// How many times somebody could have given way.
    steps: Cell<u32>,
    /// What the first one that failed panicked with.
    failure: Cell<Option<Box<dyn Any + Send>>>,
    is_stopping: Cell<bool>,
    /// Stack pointer of whoever started this.
    outside: Cell<usize>,
    /// Which locks each thread has used, by their number.
    used: RefCell<Vec<BTreeSet<usize>>>,
}

struct Thread {
    state: Cell<State>,
    /// Somebody woke it up after the last time that it waited.
    is_woken: Cell<bool>,
    /// Where [`switch`] left it.
    stack_pointer: Cell<usize>,
    /// Until it starts.
    job: Cell<Option<Box<dyn FnOnce()>>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Ready,
    /// Until somebody releases the lock with this address.
    Locked(usize),
    Parked {
        can_time_out: bool,
    },
    TimedOut,
    Forgotten,
    Ended,
}

/// What a thread panics with when another one has failed.
struct Stopped;

std::thread_local! {
    static HERE: RefCell<Option<Rc<Run>>> = const { RefCell::new(None) };
}

fn here() -> Option<Rc<Run>> {
    HERE.with_borrow(Clone::clone)
}

struct Stack(Vec<UnsafeCell<u128>>);

impl Stack {
    fn new() -> Self {
        Self((0..256 * 1024 / 16).map(|_| UnsafeCell::new(0)).collect())
    }

    /// Returns the stack pointer that will make [`switch`] go to [`begin`].
    fn prepare(&mut self) -> usize {
        let end = self.0.as_ptr_range().end.cast::<usize>();
        // SAFETY: it is inside, and nobody uses it now. Those are the registers that `switch` takes
        // from there, where it returns to, and where `begin` would, if it did.
        unsafe {
            let start = end.cast_mut().sub(8);
            [0, 0, 0, 0, 0, 0, begin as *const () as usize, 0]
                .into_iter()
                .enumerate()
                .for_each(|(i, value)| start.add(i).write(value));
            start.addr()
        }
    }
}

/// Leaves the stack pointer in `from`, and goes on where `to` was left.
///
/// # Safety
/// `to` must come from here or from [`Stack::prepare`], and be used only once.
#[unsafe(naked)]
unsafe extern "sysv64" fn switch(from: *mut usize, to: usize) {
    // These are the registers that a function must keep (System V ABI, AMD64 supplement, 3.2.1).
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// The first code of each thread.
extern "sysv64" fn begin() -> ! {
    let run = here().expect("somebody started this");
    let number = run.turn.get();
    let this = &run.threads[number];
    let job = this.job.take().expect("it starts once");
    if let Err(failure) = catch_unwind(AssertUnwindSafe(job))
        && !failure.is::<Stopped>()
    {
        run.failure.set(Some(failure));
        run.is_stopping.set(true);
    }
    this.state.set(State::Ended);
    let next = run.choose(None);
    // Nobody will come back here, so it has to go now.
    let run = Rc::as_ptr(&run);
    // SAFETY: whoever started this has another one until all the threads have ended.
    unsafe {
        Rc::decrement_strong_count(run);
        let from = &(&(*run).threads)[number].stack_pointer;
        match next {
            Some(next) => (*run).go_to(next, from),
            None => switch(from.as_ptr(), (*run).outside.get()),
        }
    }
    unreachable!("a thread that had ended is running")
}

impl Run {
    /// # Safety
    /// `from` must be where the stack pointer of whoever calls this goes.
    unsafe fn go_to(&self, next: usize, from: &Cell<usize>) {
        self.turn.set(next);
        // SAFETY: nobody else is running, and it has not run since that was written.
        unsafe { switch(from.as_ptr(), self.threads[next].stack_pointer.get()) };
    }

    /// Decides who goes on. `current` is who has the turn, if it could.
    fn choose(&self, current: Option<usize>) -> Option<usize> {
        let numbers = 0..self.threads.len();
        if self.is_stopping.get() {
            // Those that have started must end, and the rest do not have to start.
            let not_started = |thread: &&Thread| has_job(thread);
            self.threads.iter().filter(not_started).for_each(|thread| thread.state.set(State::Ended));
            return numbers.into_iter().find(|thread| self.threads[*thread].state.get() != State::Ended);
        }
        let is_option = |thread: &usize| match self.threads[*thread].state.get() {
            State::Ready | State::TimedOut | State::Forgotten => true,
            State::Parked { can_time_out } => can_time_out,
            State::Locked(_) | State::Ended => false,
        };
        let can_change = current.is_none() || self.changes_left.get() > 0;
        let others =
            numbers.clone().filter(|thread| can_change && Some(*thread) != current).filter(is_option);
        let options: Vec<_> = current.into_iter().chain(others).collect();
        let next = match options[..] {
            [] => {
                let state = |thread: &usize| self.threads[*thread].state.get();
                if numbers.clone().any(|thread| matches!(state(&thread), State::Locked(_))) {
                    self.failure.set(Some(Box::new("they wait for each other's locks")));
                    self.is_stopping.set(true);
                    return self.choose(None);
                }
                let next = numbers.into_iter().find(|thread| state(thread) != State::Ended)?;
                self.threads[next].state.set(State::Forgotten);
                next
            }
            [only] => only,
            _ => {
                let mut choices = self.choices.borrow_mut();
                let made = self.made.replace(self.made.get() + 1);
                if made == choices.len() {
                    choices.push(Choice { taken: 0, options: options.len() });
                }
                assert_eq!(choices[made].options, options.len(), "the threads must always do the same");
                options[choices[made].taken]
            }
        };
        if current.is_some_and(|current| current != next) {
            self.changes_left.set(self.changes_left.get() - 1);
        }
        if let State::Parked { .. } = self.threads[next].state.get() {
            self.threads[next].state.set(State::TimedOut);
        }
        Some(next)
    }

    /// Whoever has the turn may lose it here, or does if it says why it cannot go on.
    fn give_way(&self, state: State) -> State {
        // This only happens when something has already failed.
        if std::thread::panicking() {
            return state;
        }
        self.steps.set(self.steps.get() + 1);
        assert!(self.steps.get() < 10_000 || self.is_stopping.get(), "this never ends");
        let current = self.turn.get();
        let this = &self.threads[current];
        this.state.set(state);
        let next = self.choose((state == State::Ready).then_some(current)).expect("this has not ended");
        if next != current {
            // SAFETY: it is that of this thread.
            unsafe { self.go_to(next, &this.stack_pointer) };
        }
        if self.is_stopping.get() {
            panic_quietly();
        }
        this.state.replace(State::Ready)
    }
}

fn has_job(thread: &Thread) -> bool {
    let job = thread.job.take();
    let is_there = job.is_some();
    thread.job.set(job);
    is_there
}

/// Without a message, because it is not what failed.
fn panic_quietly() -> ! {
    resume_unwind(Box::new(Stopped))
}

/// Between two things that a thread does.
pub fn operation() {
    if let Some(run) = here() {
        run.give_way(State::Ready);
    }
}

/// Before using something that others can change, and that has no lock.
pub fn pause() {
    if let Some(run) = here().filter(|run| run.is_fine) {
        run.give_way(State::Ready);
    }
}

/// Waits until [`wake`]. If that came before this, it returns at once.
pub fn park(can_time_out: bool) -> Reason {
    let run = here().expect("this is not one of the threads");
    let this = &run.threads[run.turn.get()];
    if this.is_woken.take() {
        return Reason::Woken;
    }
    match run.give_way(State::Parked { can_time_out }) {
        State::TimedOut => Reason::TimedOut,
        State::Forgotten => Reason::Forgotten,
        _ => Reason::Woken,
    }
}

/// How many of the locks that this thread has used, others have used too, until now.
pub fn shared_locks() -> usize {
    let run = here().expect("this is not one of the threads");
    let mut used = run.used.borrow_mut();
    let mine = core::mem::take(&mut used[run.turn.get()]);
    let count = mine.iter().filter(|lock| used.iter().any(|used| used.contains(lock))).count();
    used[run.turn.get()] = mine;
    count
}

/// Ends the current [`park`] of a thread or, if it is not in one, the next.
pub fn wake(thread: usize) {
    let Some(run) = here() else { return };
    let Some(thread) = run.threads.get(thread) else { return };
    match thread.state.get() {
        State::Parked { .. } => thread.state.set(State::Ready),
        _ => thread.is_woken.set(true),
    }
}

/// Outside of [`outcomes`], nobody can wait for one of these.
pub struct Lock<T> {
    /// Different for each one, even if they are in the same place at different times.
    number: usize,
    is_held: Cell<bool>,
    value: UnsafeCell<T>,
}

// SAFETY: those that share it are in the same thread of the system, and only one runs at a time.
// Tests do not share it in any other way.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub fn new(value: T) -> Self {
        static LAST: AtomicUsize = AtomicUsize::new(0);
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        Self { number, is_held: Cell::new(false), value: UnsafeCell::new(value) }
    }

    fn address(&self) -> usize {
        self.is_held.as_ptr().addr()
    }

    pub fn lock(&self) -> Guard<'_, T> {
        pause();
        if let Some(run) = here() {
            run.used.borrow_mut()[run.turn.get()].insert(self.number);
        }
        while self.is_held.replace(true) {
            here().expect("it was already locked").give_way(State::Locked(self.address()));
        }
        Guard(self, PhantomData)
    }
}

impl<T> Exclusive<T> for Lock<T> {
    type Guard<'a>
        = Guard<'a, T>
    where
        T: 'a;

    fn new(value: T) -> Self {
        Self::new(value)
    }

    fn lock(&self) -> Guard<'_, T> {
        self.lock()
    }
}

pub struct Guard<'a, T>(&'a Lock<T>, PhantomData<*mut T>);

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard is the only one.
        unsafe { &*self.0.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard is the only one.
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.0.is_held.set(false);
        let Some(run) = here() else { return };
        let waiting = State::Locked(self.0.address());
        run.threads
            .iter()
            .filter(|thread| thread.state.get() == waiting)
            .for_each(|t| t.state.set(State::Ready));
    }
}

mod tests {
    use super::*;
    use std::format;

    fn everything(jobs: &[Job<Lock<u32>>], changes: u32) -> Vec<String> {
        let last = |lock: &Lock<u32>, said: &[String]| format!("{} {}", said.join(" "), *lock.lock());
        outcomes(Grain::Everything, changes, || Lock::new(0), jobs, last).into_keys().collect()
    }

    #[test]
    fn it_finds_what_depends_on_the_order() {
        let add = || -> Job<Lock<u32>> {
            Box::new(|lock| {
                let before = *lock.lock();
                *lock.lock() = before + 1;
                format!("{before}")
            })
        };
        assert_eq!(everything(&[add(), add()], 0), ["0 1 2", "1 0 2"]);
        assert_eq!(everything(&[add(), add()], 1), ["0 0 1", "0 1 2", "1 0 2"]);
        let whole =
            outcomes(Grain::Operations, 9, || Lock::new(0), &[add(), add()], |_, said| said.join(" "));
        assert_eq!(whole.into_keys().collect::<Vec<_>>(), ["0 1", "1 0"]);
    }

    #[test]
    fn it_finds_who_is_never_woken_up() {
        // It looks first and then waits, so it can miss what happens in between.
        let wait: Job<Lock<u32>> = Box::new(|lock| {
            let is_there = *lock.lock() == 1;
            pause();
            if is_there { "there".into() } else { format!("{:?}", park(false)) }
        });
        let wake_once: Job<Lock<u32>> = Box::new(|lock| {
            *lock.lock() = 1;
            String::new()
        });
        let found = everything(&[wait, wake_once], 2);
        assert_eq!(found, ["Forgotten  1", "there  1"]);

        let wait: Job<Lock<u32>> = Box::new(|_| format!("{:?}", park(true)));
        let awake: Job<Lock<u32>> = Box::new(|_| {
            wake(0);
            String::new()
        });
        assert_eq!(everything(&[wait, awake], 0), ["TimedOut  0", "Woken  0"]);
    }

    #[test]
    #[should_panic(expected = "they wait for each other's locks")]
    fn it_finds_locks_taken_in_different_orders() {
        let setup = || [Lock::new(0), Lock::new(0)];
        let job = |first: usize| -> Job<[Lock<u32>; 2]> {
            Box::new(move |locks| {
                let _first = locks[first].lock();
                *locks[1 - first].lock() += 1;
                String::new()
            })
        };
        outcomes(Grain::Everything, 1, setup, &[job(0), job(1)], |_, _| String::new());
    }

    #[test]
    #[should_panic(expected = "this never ends")]
    fn it_finds_who_goes_round_for_ever() {
        let wait: Job<Lock<u32>> = Box::new(|lock| {
            while *lock.lock() == 0 {}
            String::new()
        });
        everything(&[wait], 0);
    }

    #[test]
    fn it_counts_the_locks_that_are_shared() {
        let found = |other: usize| {
            let job = |number: usize| -> Job<[Lock<u32>; 2]> {
                Box::new(move |locks| {
                    *locks[number].lock() += 1;
                    format!("{}", shared_locks())
                })
            };
            let setup = || [Lock::new(0), Lock::new(0)];
            let found =
                outcomes(Grain::Everything, 0, setup, &[job(0), job(other)], |_, said| said.join(" "));
            found.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(found(1), ["0 0"]);
        assert_eq!(found(0), ["0 1", "1 0"], "the first one does not know yet");
    }

    #[test]
    fn a_failure_ends_the_rest() {
        let ends = Rc::new(Cell::new(0));
        struct OnEnd(Rc<Cell<u32>>);
        impl Drop for OnEnd {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let job = |fails: bool| -> Job<Lock<u32>> {
            let ends = ends.clone();
            Box::new(move |lock| {
                let _end = OnEnd(ends.clone());
                pause();
                *lock.lock() += 1;
                assert!(!fails, "this one fails");
                String::new()
            })
        };
        let result = catch_unwind(AssertUnwindSafe(|| everything(&[job(false), job(true), job(false)], 1)));
        let failure = result.unwrap_err();
        assert_eq!(failure.downcast_ref::<&str>(), Some(&"this one fails"));
        assert_eq!(ends.get(), 2, "the last one did not start");
    }
}
