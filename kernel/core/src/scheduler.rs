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

//! Shares the CPUs among the threads. This only decides: the kernel changes the stacks and
//! interrupts the other CPUs. The reasons are in docs/adr/0006 and 0010.
//!
//! Each CPU has a lock, and its own queue of threads that wait. The lock protects the CPU and the
//! threads that are there: running, waiting or blocked. If two are needed, the one of the CPU with
//! the lowest number comes first.
//!
//! The kernel keeps the lock of a CPU while it changes from one thread to another. So a thread that
//! this CPU has just left cannot go anywhere until nobody uses its stack. For the same reason, a
//! CPU never gives the thread that it is running to another one: it leaves it in its queue, and the
//! other one comes for it.
//!
//! All times are in ticks of the same clock.

mod board;
mod queue;
mod share;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::growing::Growing;
use crate::locks::{Exclusive, Guard, Key, Locks, Shared};
use board::{Apart, Board};
use queue::{Links, Queue, Ready};
pub use share::ShareId;
use share::{Claim, Part, Shares};

/// Each one has a bit in several numbers.
pub const MAX_CPUS: usize = 64;

/// What the scheduler needs from the kernel.
pub trait World: Locks + 'static {
    /// What it keeps about each thread.
    type Thread: Send + Sync;
    /// What it keeps about each CPU.
    type Cpu: Send;
}

/// What a thread is worth when there are not enough CPUs for all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Importance {
    Normal,
    /// Work that nobody is waiting for. It gets a small share, and the cores that use less
    /// energy.
    Background,
}

/// Which CPU this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Two CPUs with the same number are the same core, and slow each other down.
    pub core: u32,
    /// Whether it is one of the slow cores of a CPU that mixes two kinds.
    pub efficient: bool,
}

/// It is never reused, so a thread cannot be mistaken for another one that came later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId {
    slot: u32,
    generation: u32,
}

/// A thread runs this long before another one that deserves it more takes its place.
const TURN_MS: u64 = 3;
/// A thread that has just woken up only interrupts another one if it deserves the CPU this
/// much more, and a CPU has to be free this long before it takes a thread from a worse one.
const PATIENCE_MS: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Without a thread, or without a reason to run.
    Blocked,
    /// Blocked, but only until this time. The CPU where it is will wake it up.
    Sleeping(u64),
    /// In the queue.
    Ready,
    Running,
}

struct Thread<T> {
    generation: u32,
    /// `None` if there is no thread here.
    data: Option<T>,
    importance: Importance,
    state: State,
    /// It was woken up before it was blocked, so it must not block.
    keep_going: bool,
    /// CPU time that it has to answer for: see [`Scheduler::unpaid`].
    used: u64,
    share: ShareId,
    /// The same time, only to compare it with the others of its share. They can use less than anybody
    /// else, and then none of them would be better than another.
    own: u64,
    /// Part of that time, which its share does not know about yet.
    owed: u64,
    links: Links,
}

impl<T> Thread<T> {
    /// Nobody, but there can be one here.
    const fn new() -> Self {
        Self {
            generation: 0,
            data: None,
            importance: Importance::Normal,
            state: State::Blocked,
            keep_going: false,
            used: 0,
            share: ShareId::NONE,
            own: 0,
            owed: 0,
            links: Links::new(0),
        }
    }

    /// It must be completed with what its share has used. `cost` is what it has not paid yet.
    fn claim(&self, cost: u64) -> Claim {
        let (used, part) = (self.used + cost, self.share.part(self.importance));
        Claim { used, part, own: if part == Part::NONE { used } else { self.own + cost } }
    }
}

/// In [`Slot::cpu`], if there is no thread there.
const NOWHERE: u32 = u32::MAX;

/// Two threads that are next to each other can be in different CPUs.
#[repr(align(64))]
struct Slot<T> {
    /// The CPU where the thread is, or was last: it may still remember some of its data. It only
    /// changes with the lock of that CPU.
    cpu: AtomicU32,
    thread: Shared<Thread<T>>,
}

struct Threads<T>(Growing<Slot<T>>);

impl<T> Threads<T> {
    fn slot(&self, slot: u32) -> &Slot<T> {
        self.0.get(slot as usize).expect("it has been used")
    }

    fn thread<'a>(&'a self, key: &'a mut Key, slot: u32) -> &'a mut Thread<T> {
        self.slot(slot).thread.get_mut(key)
    }
}

/// How long something has been so, in total.
#[derive(Default)]
struct Stopwatch {
    before: u64,
    since: Option<u64>,
}

impl Stopwatch {
    fn read(&self, now: u64) -> u64 {
        // The clocks of two CPUs are not exactly the same, so time could seem to go back.
        self.before + self.since.map_or(0, |since| now.saturating_sub(since))
    }

    fn stop(&mut self, now: u64) {
        (self.before, self.since) = (self.read(now), None);
    }
}

pub struct Cpu<W: World> {
    /// Of the threads that are here.
    key: Key,
    number: usize,
    /// `None` until it joins.
    own: Option<W::Cpu>,
    running: Option<u32>,
    /// Readings of `waiting` and [`Board::scarcity`] until which `running` has already paid.
    paid_until: [u64; 2],
    turn_ends: u64,
    /// While this CPU is free there are none, except those that another one is coming for.
    ready: Ready,
    /// By when to wake them up.
    sleeping: Queue,
    /// While there is somebody in `ready`.
    waiting: Stopwatch,
    /// When to compare this queue with the others, and what `waiting` said the last time.
    compare_at: u64,
    compared: u64,
    /// Whether threads have waited here for so long lately that all the others must pay too.
    is_scarce: bool,
    /// When it can raise [`Board::level`] again.
    raise_at: u64,
    /// How long it has been free, except for as long as it has been busy, until `changed`.
    /// Something that wakes up all the time only for a moment does not make a CPU busy.
    spare: u64,
    /// When it last started to be free or busy.
    changed: u64,
    /// When to look for a thread that would be better here than where it is.
    look_around_at: Option<u64>,
    /// It is free for a thread of another CPU, that will take the one in this queue. If it does not
    /// come before this, the one in the queue can go on.
    aside_until: Option<u64>,
}

/// How many CPUs there are where threads have waited for long.
struct Scarce(u32);

pub struct Scheduler<W: World> {
    millisecond: u64,
    threads: Threads<W::Thread>,
    /// Places in `threads` to use again.
    free: W::Lock<Vec<u32>>,
    shares: Shares<W>,
    /// Held to make room for more threads or shares, or for another CPU. Before any other.
    growing: W::Lock<()>,
    cpus: Vec<Apart<W::Lock<Cpu<W>>>>,
    /// Two CPUs that work on different things do not touch this more than about once in a millisecond.
    board: Board<W>,
    scarce: W::Lock<Scarce>,
}

type Locked<'a, W> = Guard<'a, W, Cpu<W>>;

/// Why a thread that was not running could run now.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// A thread of this CPU has done it.
    WokenBy(usize),
    /// It had to sleep until now.
    Time,
    /// It waits for a CPU, and now it deserves it more.
    Importance,
}

/// A CPU that nobody else can change until this is dropped.
pub struct Held<'a, W: World> {
    threads: &'a Threads<W::Thread>,
    cpu: Locked<'a, W>,
}

impl<'a, W: World> Held<'a, W> {
    /// What the CPU must be doing, `None` if it is free. It changes when that CPU calls anything here
    /// and, if it was free, also when others do. Then they call it.
    pub fn running(&mut self) -> Option<ThreadId> {
        let slot = self.cpu.running?;
        Some(ThreadId { slot, generation: self.threads.thread(&mut self.cpu.key, slot).generation })
    }

    /// When it has to call [`Scheduler::update`], if nothing else happens before.
    pub fn alarm(&self) -> Option<u64> {
        let Cpu { running, turn_ends, look_around_at, aside_until, sleeping, .. } = &*self.cpu;
        let own = if running.is_some() { [Some(*turn_ends), None] } else { [*look_around_at, *aside_until] };
        // Without a list to go through, because each change of thread needs this.
        let time = |time: Option<u64>| time.unwrap_or(u64::MAX);
        let first = time(own[0]).min(time(own[1])).min(time(sleeping.first().map(|(until, _)| until)));
        (first != u64::MAX).then_some(first)
    }

    /// What the kernel keeps about this CPU, `None` if it has not joined.
    pub fn own(&mut self) -> Option<&mut W::Cpu> {
        self.cpu.own.as_mut()
    }

    /// Only of the threads that are in this CPU, like those that it is running or has just left.
    pub fn thread(&mut self, id: ThreadId) -> Option<&mut W::Thread> {
        let Self { threads, cpu } = self;
        let slot = threads.0.get(id.slot as usize)?;
        if !slot.thread.is_of(&cpu.key) {
            return None;
        }
        let thread = slot.thread.get_mut(&mut cpu.key);
        if thread.generation == id.generation { thread.data.as_mut() } else { None }
    }

    /// All those that are in this CPU, with what each one is doing. Nothing else needs to go through them.
    pub fn for_each_thread(&self, mut job: impl FnMut(fmt::Arguments, &W::Thread)) {
        for (number, slot) in (0..).map_while(|number| Some((number, self.threads.0.get(number)?))) {
            if !slot.thread.is_of(&self.cpu.key) {
                continue;
            }
            let Thread { state, importance, keep_going, data, .. } = slot.thread.get(&self.cpu.key);
            let hurry = if *keep_going { ", told to go on" } else { "" };
            if let Some(data) = data {
                job(format_args!("thread {number}: {state:?}, {importance:?}{hurry}"), data);
            }
        }
    }

    /// To release it later: see [`Scheduler::lock_of`].
    pub fn into_guard(self) -> Locked<'a, W> {
        self.cpu
    }
}

impl<W: World> Scheduler<W> {
    /// For this many CPUs. None of them is used until it joins.
    pub fn new(millisecond: u64, cpus: usize) -> Result<Self, TryReserveError> {
        assert!((1..=MAX_CPUS).contains(&cpus), "{cpus} CPUs");
        let level = TURN_MS * millisecond;
        let mut all = Vec::new();
        all.try_reserve_exact(cpus)?;
        for number in 0..cpus {
            let mut cpu = Cpu {
                key: Key::new(),
                number,
                own: None,
                running: None,
                paid_until: [0; 2],
                turn_ends: 0,
                ready: Ready::default(),
                sleeping: Queue::default(),
                waiting: Stopwatch::default(),
                compare_at: 0,
                compared: 0,
                is_scarce: false,
                raise_at: 0,
                spare: 0,
                changed: 0,
                look_around_at: None,
                aside_until: None,
            };
            // For the threads without a share.
            cpu.ready.reserve(1)?;
            all.push(Apart(Exclusive::new(cpu)));
        }
        Ok(Self {
            millisecond,
            threads: Threads(Growing::new()),
            free: Exclusive::new(Vec::new()),
            shares: Shares::new(level),
            growing: Exclusive::new(()),
            cpus: all,
            board: Board::new(level),
            scarce: Exclusive::new(Scarce(0)),
        })
    }

    /// From here on, `cpu` runs what [`Held::running`] says.
    pub fn join(
        &self,
        cpu: usize,
        place: Place,
        own: W::Cpu,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) -> Held<'_, W> {
        let growing = self.growing.lock();
        self.board.join(cpu, place);
        drop(growing);
        let mut this = self.lock(cpu);
        (this.own, this.changed) = (Some(own), now);
        self.leave_free(&mut this, now, &mut |_| ());
        let this = self.look_for_work(this, now, call);
        self.held(this)
    }

    /// For the threads of a group, until [`Self::remove_share`].
    pub fn add_share(&self) -> Result<ShareId, TryReserveError> {
        if let Some(share) = self.shares.open() {
            return Ok(share);
        }
        let _growing = self.growing.lock();
        // Somebody else could have done it meanwhile.
        if let Some(share) = self.shares.open() {
            return Ok(share);
        }
        // All of them, and the threads without a share, could wait in the same CPU.
        for cpu in 0..self.cpus.len() {
            self.lock(cpu).ready.reserve(1 + self.shares.parts_after_growing())?;
        }
        self.shares.grow()?;
        Ok(self.shares.open().expect("there are more now"))
    }

    /// The memory of its tables. See [`Growing::size`].
    pub fn size(&self) -> usize {
        self.threads.0.size() + self.shares.size()
    }

    /// There will not be more threads in it, but those that there are can go on.
    pub fn remove_share(&self, share: ShareId) {
        self.shares.leave(share);
    }

    /// The new thread is blocked in `cpu`. All the memory that it may ever need here is reserved now,
    /// so nothing else can fail. If it has a share, somebody must have it open.
    pub fn add(
        &self,
        importance: Importance,
        share: ShareId,
        data: W::Thread,
        cpu: usize,
    ) -> Result<ThreadId, TryReserveError> {
        let number = self.take_slot()?;
        self.shares.enter(share);
        let mut this = self.lock(cpu);
        let slot = self.threads.slot(number);
        let thread = slot.thread.give(&mut this.key);
        (thread.data, thread.importance, thread.share) = (Some(data), importance, share);
        (thread.state, thread.keep_going) = (State::Blocked, false);
        // It pays for its first turn in advance. Otherwise, many short threads in a row would
        // not let the others run: each one would leave without paying. But if it has a share, those that
        // come next pay for what this one uses, so it only owes that turn to the rest of its share.
        let level = self.board.level();
        (thread.used, thread.own) = match self.shares.level(share.part(importance)) {
            Some(own) => (level, own + self.turn()),
            None => (level + self.turn(), 0),
        };
        thread.owed = 0;
        slot.cpu.store(cpu as u32, Ordering::Relaxed);
        Ok(ThreadId { slot: number, generation: thread.generation })
    }

    fn take_slot(&self) -> Result<u32, TryReserveError> {
        if let Some(slot) = self.free.lock().pop() {
            return Ok(slot);
        }
        let _growing = self.growing.lock();
        // Somebody else could have done it meanwhile, or a thread could have ended.
        if let Some(slot) = self.free.lock().pop() {
            return Ok(slot);
        }
        let new = self.threads.0.next();
        let mut free = self.free.lock();
        let room = new.end - free.len();
        free.try_reserve(room)?;
        self.threads.0.grow(|| Slot { cpu: AtomicU32::new(NOWHERE), thread: Shared::new(Thread::new()) })?;
        free.extend(new.rev().map(|slot| slot as u32));
        Ok(free.pop().expect("there are more now"))
    }

    /// Changes what the kernel keeps about a thread. `None` if it has ended.
    pub fn with<R>(&self, id: ThreadId, job: impl FnOnce(&mut W::Thread) -> R) -> Option<R> {
        let mut cpu = self.find(id)?;
        self.threads.thread(&mut cpu.key, id.slot).data.as_mut().map(job)
    }

    /// Whether it waits for a CPU.
    pub fn is_ready(&self, id: ThreadId) -> bool {
        self.find(id).is_some_and(|mut cpu| self.threads.thread(&mut cpu.key, id.slot).state == State::Ready)
    }

    /// To see what `cpu` must be doing.
    pub fn look(&self, cpu: usize) -> Held<'_, W> {
        self.held(self.lock(cpu))
    }

    /// The lock that a [`Held`] has.
    pub fn lock_of(&self, cpu: usize) -> &W::Lock<Cpu<W>> {
        &self.cpus[cpu].0
    }

    /// Lets a blocked thread run. If it is not blocked yet, it will not be the next time. `waker` is the
    /// CPU that is doing this. Those given to `call` must be interrupted, to call [`Self::update`].
    pub fn wake(&self, id: ThreadId, waker: usize, now: u64, call: &mut dyn FnMut(usize)) {
        self.rouse(id, Why::WokenBy(waker), now, call);
    }

    /// Blocks the thread that `cpu` is running until somebody wakes it up or, if there is
    /// one, until that time. It does not if it was woken up before, or if it is already time.
    pub fn block(
        &self,
        cpu: usize,
        until: Option<u64>,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) -> Held<'_, W> {
        let mut this = self.lock(cpu);
        let number = this.running.expect("only a thread can block");
        let must_go_on = |this: &mut Cpu<W>| {
            let thread = self.threads.thread(&mut this.key, number);
            core::mem::take(&mut thread.keep_going) || until.is_some_and(|until| until <= now)
        };
        if must_go_on(&mut this) {
            return self.held(this);
        }
        // Now, because this can release the lock, and once the thread is blocked others can take it.
        this = self.compare(this, None, now, call);
        if must_go_on(&mut this) {
            return self.held(this);
        }
        self.pay(&mut this, now);
        let Cpu { key, sleeping, .. } = &mut *this;
        self.threads.thread(key, number).state = until.map_or(State::Blocked, State::Sleeping);
        if let Some(until) = until {
            sleeping.add(&self.threads, key, number, until);
        }
        self.start_next(&mut this, now, call);
        self.held(this)
    }

    /// Changes what a thread is worth. Whoever makes it important needs it now, so it does not
    /// answer any more for what it used before.
    pub fn set_importance(
        &self,
        id: ThreadId,
        importance: Importance,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) {
        let Some(mut cpu) = self.find(id) else { return };
        let thread = self.threads.thread(&mut cpu.key, id.slot);
        let state = thread.state;
        if thread.importance == importance {
            return;
        }
        match state {
            State::Running => self.pay(&mut cpu, now),
            State::Ready => self.leave_ready(&mut cpu, id.slot, now),
            State::Blocked | State::Sleeping(_) => (),
        }
        let level = self.board.level();
        let thread = self.threads.thread(&mut cpu.key, id.slot);
        self.pay_share(thread);
        thread.importance = importance;
        thread.own = self.shares.level(thread.share.part(importance)).unwrap_or(0);
        if importance == Importance::Normal {
            thread.used = thread.used.min(level);
        }
        if state == State::Ready {
            self.enqueue(&mut cpu, id.slot, now, call);
            drop(cpu);
            self.rouse(id, Why::Importance, now, call);
        } else if state == State::Running {
            self.board.set_importance(cpu.number, importance);
            self.publish_claim(&mut cpu);
            if self.board.better_than(cpu.number, importance).is_some() && self.board.call(cpu.number) {
                call(cpu.number);
            }
        }
    }

    /// Forgets the thread that `cpu` is running.
    pub fn exit(&self, cpu: usize, now: u64, call: &mut dyn FnMut(usize)) -> (W::Thread, Held<'_, W>) {
        let mut this = self.compare(self.lock(cpu), None, now, call);
        let number = this.running.expect("only a thread can end");
        self.pay(&mut this, now);
        let thread = self.threads.thread(&mut this.key, number);
        self.pay_share(thread);
        self.shares.leave(thread.share);
        thread.generation = thread.generation.wrapping_add(1);
        let data = thread.data.take().expect("it was running");
        let slot = self.threads.slot(number);
        slot.cpu.store(NOWHERE, Ordering::Relaxed);
        slot.thread.free(&mut this.key);
        self.free.lock().push(number);
        self.start_next(&mut this, now, call);
        (data, self.held(this))
    }

    /// Decides again what `cpu` must be doing, because it was called or its alarm went off.
    pub fn update(&self, cpu: usize, now: u64, call: &mut dyn FnMut(usize)) -> Held<'_, W> {
        let this = self.decide(cpu, now, call);
        // Several threads could have called this one at once, and it can only take one. Or somebody could
        // have given it another before it came for any of them.
        if this.running.is_some()
            && self.waiting(cpu).next().is_some()
            && let Some(free) = self.board.best_free(Importance::Normal, cpu)
        {
            call(free);
        }
        self.held(this)
    }

    fn decide(&self, cpu: usize, now: u64, call: &mut dyn FnMut(usize)) -> Locked<'_, W> {
        let mut this = loop {
            let mut this = self.lock(cpu);
            let Some((until, slot)) = this.sleeping.first() else { break this };
            if until > now {
                break this;
            }
            let generation = self.threads.thread(&mut this.key, slot).generation;
            drop(this);
            // This one is already looking.
            let mut others = |other: usize| {
                if other != cpu {
                    call(other)
                }
            };
            self.rouse(ThreadId { slot, generation }, Why::Time, now, &mut others);
        };
        let was_called = self.board.answer(cpu);
        if this.own.is_none() {
            return this;
        }
        self.pay(&mut this, now);
        let Some(mut number) = this.running else {
            return self.look_for_work(this, now, call);
        };
        let importance = self.threads.thread(&mut this.key, number).importance;
        if was_called && self.board.better_than(cpu, importance).is_some() {
            self.step_aside(&mut this, None, now, call);
            return this;
        }
        let turn_is_over = now >= this.turn_ends;
        if turn_is_over {
            let claim = self.claim(&this, now);
            this = self.compare(this, claim, now, call);
            number = this.running.expect("only this CPU can take it away");
        }
        let margin = if turn_is_over { 0 } else { self.patience() };
        let claim = self.claim(&this, now);
        if (turn_is_over || was_called) && self.first_ready(&this, claim, margin).is_some() {
            self.enqueue(&mut this, number, now, call);
            self.start_next(&mut this, now, call);
        } else if turn_is_over && let Some(other) = self.board.who_would_exchange(cpu, importance) {
            self.step_aside(&mut this, Some(other), now, call);
        } else if turn_is_over {
            this.turn_ends = now + self.turn();
            // Another one could be the first by now, because of what its share has used.
            self.announce(&this);
        }
        this
    }

    fn held<'a>(&'a self, cpu: Locked<'a, W>) -> Held<'a, W> {
        Held { threads: &self.threads, cpu }
    }

    fn lock(&self, cpu: usize) -> Locked<'_, W> {
        self.cpus[cpu].0.lock()
    }

    /// Locks the CPU where a thread is. `None` if it has ended.
    fn find(&self, id: ThreadId) -> Option<Locked<'_, W>> {
        let slot = self.threads.0.get(id.slot as usize)?;
        loop {
            let home = self.home(slot)?;
            let mut cpu = self.lock(home);
            // Now that it is locked, it cannot go anywhere else.
            if self.home(slot) == Some(home) {
                let is_the_same = slot.thread.get_mut(&mut cpu.key).generation == id.generation;
                return is_the_same.then_some(cpu);
            }
        }
    }

    fn home(&self, slot: &Slot<W::Thread>) -> Option<usize> {
        W::pause();
        let cpu = slot.cpu.load(Ordering::Relaxed);
        (cpu != NOWHERE).then_some(cpu as usize)
    }

    /// Finds a CPU for a thread that was not running, or at least tells one whose thread deserves it
    /// less.
    fn rouse(&self, id: ThreadId, why: Why, now: u64, call: &mut dyn FnMut(usize)) {
        let Some(slot) = self.threads.0.get(id.slot as usize) else { return };
        // The CPU where it should go, if it has to be locked before the one where it is.
        let mut before = None;
        let mut tries = 0;
        loop {
            let Some(home) = self.home(slot) else { return };
            let mut other = before.filter(|cpu| *cpu < home).map(|cpu| self.lock(cpu));
            let mut cpu = self.lock(home);
            if self.home(slot) != Some(home) {
                continue;
            }
            let thread = slot.thread.get_mut(&mut cpu.key);
            if thread.generation != id.generation {
                return;
            }
            match (thread.state, why) {
                (State::Blocked | State::Sleeping(_), Why::WokenBy(_)) => (),
                (State::Ready, Why::Importance) => (),
                (State::Sleeping(until), Why::Time) if until <= now => (),
                (_, Why::WokenBy(_)) => return thread.keep_going = true,
                _ => return,
            }
            let (claim, importance) = (self.shares.complete(thread.claim(0)), thread.importance);
            // The others can be faster every time, but this cannot go on forever.
            tries += 1;
            let place = if tries < 5 { self.choose(&cpu, &claim, importance, why, now) } else { home };
            if place != home && other.as_ref().is_none_or(|other| other.number != place) {
                if place < home {
                    before = Some(place);
                    continue;
                }
                other = Some(self.lock(place));
            }
            match slot.thread.get_mut(&mut cpu.key).state {
                State::Ready => self.leave_ready(&mut cpu, id.slot, now),
                State::Sleeping(_) => {
                    let Cpu { key, sleeping, .. } = &mut *cpu;
                    sleeping.remove(&self.threads, key, id.slot);
                }
                State::Blocked | State::Running => (),
            }
            if place != home {
                let other = other.as_mut().expect("it has just been locked");
                self.hand_over(id.slot, &mut cpu, other);
                core::mem::swap(&mut cpu, other);
            }
            if cpu.is_free() {
                self.start(&mut cpu, id.slot, now);
                return call(place);
            }
            // It may have been woken up by a thread that is there, and is going to block at once.
            self.enqueue(&mut cpu, id.slot, now, call);
            let gives_way = |running: Claim| claim.is_before(&running, self.patience());
            if self.claim(&cpu, now).is_some_and(gives_way) && self.board.call(place) {
                call(place);
            }
            return;
        }
    }

    /// Where to put a thread that is in `home`: a free CPU, if there is one.
    fn choose(&self, home: &Cpu<W>, claim: &Claim, importance: Importance, why: Why, now: u64) -> usize {
        if let Some(free) = self.board.best_free(importance, home.number) {
            return free;
        }
        // Whoever wakes up another thread often blocks next. If they use two CPUs, these have to interrupt
        // each other all the time, and nothing would ever bring those threads together.
        if let Why::WokenBy(waker) = why {
            return waker;
        }
        let gives_way = |running: &Claim| claim.is_before(running, self.patience());
        let is_owed = |used: u64, level: u64| used + 2 * self.patience() <= level;
        // If it is owed a lot, it is worth going further. The rest wait where their data is.
        let is_owed = is_owed(claim.used, self.board.level())
            || self.shares.level(claim.part).is_some_and(|level| is_owed(claim.own, level));
        if !is_owed
            || self.claim(home, now).is_some_and(|c| gives_way(&c)) && !self.board.is_called(home.number)
        {
            return home.number;
        }
        let others = self.board.claims(now).map(|(claim, cpu)| (self.shares.complete(claim), cpu));
        let last = others.filter(|(claim, _)| gives_way(claim)).max_by_key(|(claim, _)| claim.rank());
        last.map_or(home.number, |(_, cpu)| cpu)
    }

    /// Moves a thread that is in no queue. Whoever has locked only one of them cannot tell.
    fn hand_over(&self, number: u32, from: &mut Cpu<W>, to: &mut Cpu<W>) {
        let slot = self.threads.slot(number);
        slot.thread.free(&mut from.key);
        slot.cpu.store(to.number as u32, Ordering::Relaxed);
        slot.thread.give(&mut to.key);
    }

    /// Before `cpu` changes from a thread to another, brings the one that waits in another CPU and
    /// has used the least, if there is nobody here or it is time to be fair with the others. `claim` is
    /// that of the thread that is running, if its turn is over but it wants to go on.
    ///
    /// It is also time if the one that would come next has used too much. When it was time before, there
    /// could have been another one that only needed the CPU for a moment.
    ///
    /// The lock can be released meanwhile.
    fn compare<'a>(
        &'a self,
        mut cpu: Locked<'a, W>,
        claim: Option<Claim>,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) -> Locked<'a, W> {
        let is_time = now >= cpu.compare_at;
        if is_time {
            cpu.compare_at = now + self.turn();
            let waiting = cpu.waiting.read(now);
            // For the clock of another CPU, it could have been a little longer.
            let has_waited = waiting.saturating_sub(cpu.compared) >= self.patience();
            // Those that waited here may now be waiting elsewhere, where nobody has noticed yet.
            let is_scarce = has_waited || cpu.is_scarce && self.waiting(cpu.number).next().is_some();
            cpu.compared = waiting;
            self.set_scarce(&mut cpu, is_scarce, now);
        }
        let first = self.first_ready(&cpu, None, 0).map(|(claim, _)| claim);
        let own = first.into_iter().chain(claim).min_by_key(Claim::rank);
        if !is_time && claim.is_none() && own.is_some_and(|own| !self.is_ahead(&own)) {
            return cpu;
        }
        let (mut cpu, found) = self.fetch(cpu, own, now);
        if let Some(slot) = found {
            self.enqueue(&mut cpu, slot, now, call);
        }
        cpu
    }

    /// Takes the thread that deserves it the most from the queues of the other CPUs, if it deserves it more
    /// than `own`. Whoever calls this must put it somewhere. The lock can be released meanwhile.
    fn fetch<'a>(
        &'a self,
        mut cpu: Locked<'a, W>,
        own: Option<Claim>,
        now: u64,
    ) -> (Locked<'a, W>, Option<u32>) {
        let this = cpu.number;
        // Its data is in another CPU, so moving it has to be worth it.
        let is_worth_it =
            |(claim, _): &(Claim, usize)| own.is_none_or(|own| claim.is_before(&own, self.patience()));
        // Any thread is good for a CPU that has none, and it only stops when there is nobody. The rest
        // cannot look forever: what a share has used can change every time.
        for _ in 0..if own.is_none() { usize::MAX } else { self.cpus.len() } {
            let others = self.waiting(this).filter(is_worth_it);
            let Some((_, from)) = others.min_by_key(|(claim, _)| claim.rank()) else { break };
            let mut other = if from > this {
                self.lock(from)
            } else {
                drop(cpu);
                let other = self.lock(from);
                cpu = self.lock(this);
                other
            };
            if let Some((_, slot)) = self.first_ready(&other, own, self.patience()) {
                self.leave_ready(&mut other, slot, now);
                self.hand_over(slot, &mut other, &mut cpu);
                return (cpu, Some(slot));
            }
            self.announce(&other);
        }
        (cpu, None)
    }

    /// `cpu` is free: finds something for it to do.
    fn look_for_work<'a>(
        &'a self,
        mut cpu: Locked<'a, W>,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) -> Locked<'a, W> {
        if cpu.aside_until.is_some_and(|until| until <= now) {
            cpu.aside_until = None;
        }
        if cpu.aside_until.is_none() && !cpu.ready.is_empty() {
            self.start_next(&mut cpu, now, call);
            return cpu;
        }
        let (mut cpu, found) = self.fetch(cpu, None, now);
        match found {
            Some(slot) if cpu.running.is_none() => self.start_after_waiting(&mut cpu, slot, now),
            Some(slot) => {
                self.enqueue(&mut cpu, slot, now, call);
            }
            None if cpu.running.is_none() && cpu.look_around_at.is_some_and(|time| time <= now) => {
                cpu.look_around_at = None;
                if let Some(worse) = self.board.who_would_be_better_in(cpu.number)
                    && self.board.call(worse)
                {
                    call(worse);
                }
            }
            None => (),
        }
        cpu
    }

    /// How long the thread that `cpu` is running has run since it last paid, but only while there was
    /// somebody waiting for a CPU. The rest is of no use to anybody else.
    ///
    /// The time that threads wait here is exact. What happens in the other CPUs only counts if threads
    /// wait there for long: otherwise, they would have to tell each other all the time.
    fn unpaid(&self, cpu: &Cpu<W>, now: u64) -> (u64, [u64; 2]) {
        let readings = [cpu.waiting.read(now), self.board.scarcity(now)];
        let [here, anywhere] = [0, 1].map(|i| readings[i].saturating_sub(cpu.paid_until[i]));
        (here.max(anywhere), readings)
    }

    /// Charges the thread that `cpu` is running for its time until now.
    fn pay(&self, cpu: &mut Cpu<W>, now: u64) {
        let Some(number) = cpu.running else { return };
        let (time, readings) = self.unpaid(cpu, now);
        cpu.paid_until = readings;
        let thread = self.threads.thread(&mut cpu.key, number);
        let cost = time * price(thread.importance);
        // One that always has a CPU for itself could use less than its share for years,
        // and nobody else would get any later on.
        thread.used = (thread.used + cost).max(self.least_used());
        if let Some(level) = self.shares.level(thread.share.part(thread.importance)) {
            thread.own = (thread.own + cost).max(level - self.turn());
            thread.owed += cost;
            // Not every time, because all the CPUs with threads of the same share write there.
            if thread.owed >= self.turn() / 16 {
                self.pay_share(thread);
            }
        }
        self.publish_claim(cpu);
    }

    /// Charges the share of a thread for all that it owes.
    fn pay_share(&self, thread: &mut Thread<W::Thread>) {
        let used = core::mem::take(&mut thread.owed) / u64::from(self.board.count().max(1));
        if used > 0 {
            self.shares.charge(thread.share.part(thread.importance), used, self.least_used());
        }
    }

    /// A thread starts after waiting for it. If nobody waits who has used less, that is the new level.
    fn raise_level(&self, cpu: &mut Cpu<W>, claim: Claim, now: u64) {
        let step = self.patience() / 4;
        // Among its own, it is enough to know that nobody has used less here.
        self.shares.raise_level(claim.part, claim.own, step);
        // Asking the others is slow, so this does not try all the time.
        if claim.used < self.board.level() + step || now < cpu.raise_at {
            return;
        }
        cpu.raise_at = now + step;
        let waiting = (0..self.cpus.len()).filter_map(|cpu| self.board.announced(cpu));
        let waiting = waiting.map(|claim| self.shares.complete(claim).used);
        self.board.raise_level(waiting.fold(claim.used, u64::min));
    }

    fn turn(&self) -> u64 {
        TURN_MS * self.millisecond
    }

    fn patience(&self) -> u64 {
        PATIENCE_MS * self.millisecond
    }

    /// Whether a thread has used more than those that are given a CPU now, or than those of its share.
    fn is_ahead(&self, claim: &Claim) -> bool {
        let is_ahead = |used: u64, level: u64| used > level + self.turn() + self.patience();
        is_ahead(claim.used, self.board.level())
            || self.shares.level(claim.part).is_some_and(|level| is_ahead(claim.own, level))
    }

    /// Nobody is owed more than one turn, however long it has been sleeping.
    fn least_used(&self) -> u64 {
        self.board.level() - self.turn()
    }

    /// What the thread that `cpu` is running has used until now.
    fn claim(&self, cpu: &Cpu<W>, now: u64) -> Option<Claim> {
        let thread = self.threads.slot(cpu.running?).thread.get(&cpu.key);
        let cost = self.unpaid(cpu, now).0 * price(thread.importance);
        Some(self.shares.complete(thread.claim(cost)))
    }

    /// Of those that wait in `cpu`, the one that deserves it the most. If there is a `limit`, only among
    /// those that deserve it at least that much more than it.
    fn first_ready(&self, cpu: &Cpu<W>, limit: Option<Claim>, margin: u64) -> Option<(Claim, u32)> {
        let mut first: Option<(Claim, u32)> = None;
        for slot in cpu.ready.firsts() {
            let claim = self.shares.complete(self.threads.slot(slot).thread.get(&cpu.key).claim(0));
            if limit.is_none_or(|limit| claim.is_before(&limit, margin))
                && first.is_none_or(|(first, _)| claim.rank() < first.rank())
            {
                first = Some((claim, slot));
            }
        }
        first
    }

    /// Tells the others which one that is.
    fn announce(&self, cpu: &Cpu<W>) {
        let first = self.first_ready(cpu, None, 0);
        // What its share has used changes all the time, so each one adds it when it reads this.
        let first = first.map(|(_, slot)| self.threads.slot(slot).thread.get(&cpu.key).claim(0));
        self.board.announce(cpu.number, first);
    }

    /// For the others. Only just after paying.
    fn publish_claim(&self, cpu: &mut Cpu<W>) {
        let Some(number) = cpu.running else { return };
        let thread = self.threads.thread(&mut cpu.key, number);
        let (claim, importance) = (thread.claim(0), thread.importance);
        self.board.set_claim(cpu.number, claim, importance, cpu.paid_until[1], self.patience());
    }

    /// Whether threads wait in `cpu`, so the time of all the others is worth something.
    fn set_scarce(&self, cpu: &mut Cpu<W>, is_scarce: bool, now: u64) {
        if core::mem::replace(&mut cpu.is_scarce, is_scarce) == is_scarce {
            return;
        }
        let mut scarce = self.scarce.lock();
        let before = scarce.0;
        scarce.0 = if is_scarce { before + 1 } else { before - 1 };
        if before == 0 || scarce.0 == 0 {
            self.board.set_scarce(is_scarce, now);
        }
    }

    /// The thread waits for this CPU, or for another one to come for it. Returns whether a free one has
    /// been called.
    fn enqueue(&self, cpu: &mut Cpu<W>, number: u32, now: u64, call: &mut dyn FnMut(usize)) -> bool {
        let Cpu { key, ready, waiting, .. } = cpu;
        let thread = self.threads.thread(key, number);
        thread.state = State::Ready;
        let (claim, importance) = (thread.claim(0), thread.importance);
        ready.add(&self.threads, key, number, claim);
        waiting.since = waiting.since.or(Some(now));
        self.announce(cpu);
        // If one has become free meanwhile, it may have looked before there was anybody here.
        let free = self.board.best_free(importance, cpu.number);
        free.inspect(|free| call(*free)).is_some()
    }

    fn leave_ready(&self, cpu: &mut Cpu<W>, number: u32, now: u64) {
        let Cpu { key, ready, waiting, .. } = cpu;
        let part = self.threads.thread(key, number).claim(0).part;
        ready.remove(&self.threads, key, number, part);
        if ready.is_empty() {
            waiting.stop(now);
        }
        self.announce(cpu);
    }

    /// Gives `cpu` the first thread of those that wait there, or nothing.
    fn start_next(&self, cpu: &mut Cpu<W>, now: u64, call: &mut dyn FnMut(usize)) {
        if let Some((_, number)) = self.first_ready(cpu, None, 0) {
            self.leave_ready(cpu, number, now);
            self.start_after_waiting(cpu, number, now);
        } else {
            self.leave_free(cpu, now, call);
        }
    }

    fn start_after_waiting(&self, cpu: &mut Cpu<W>, number: u32, now: u64) {
        let claim = self.shares.complete(self.threads.thread(&mut cpu.key, number).claim(0));
        self.raise_level(cpu, claim, now);
        self.start(cpu, number, now);
    }

    fn start(&self, cpu: &mut Cpu<W>, number: u32, now: u64) {
        let thread = self.threads.thread(&mut cpu.key, number);
        thread.state = State::Running;
        self.board.set_importance(cpu.number, thread.importance);
        if cpu.running.is_none() {
            let free = cpu.spare + now.saturating_sub(cpu.changed);
            cpu.spare = free.min(self.patience());
            cpu.changed = now;
            self.board.set_free(cpu.number, false);
        }
        cpu.paid_until = [cpu.waiting.read(now), self.board.scarcity(now)];
        cpu.running = Some(number);
        cpu.turn_ends = now + self.turn();
        (cpu.look_around_at, cpu.aside_until) = (None, None);
        self.publish_claim(cpu);
    }

    fn leave_free(&self, cpu: &mut Cpu<W>, now: u64, call: &mut dyn FnMut(usize)) {
        cpu.running = None;
        cpu.spare = cpu.spare.saturating_sub(now.saturating_sub(cpu.changed));
        cpu.changed = now;
        self.set_scarce(cpu, false, now);
        self.board.set_free(cpu.number, true);
        let is_worth_it = self.board.who_would_be_better_in(cpu.number).is_some();
        let enough = now + self.patience() - cpu.spare;
        cpu.look_around_at = is_worth_it.then_some(enough);
        // Somebody may have started to wait elsewhere before that one could see that this is free. It
        // is not worth releasing the lock now, so it will look again.
        if self.waiting(cpu.number).next().is_some() {
            call(cpu.number);
        }
    }

    /// The CPUs where threads wait, except `this`, with the first one of each.
    fn waiting(&self, this: usize) -> impl Iterator<Item = (Claim, usize)> {
        let others = (0..self.cpus.len()).filter(move |cpu| *cpu != this);
        others.filter_map(|cpu| Some((self.shares.complete(self.board.announced(cpu)?), cpu)))
    }

    /// Leaves `cpu` free, for its thread to go to a free one that is better. Or for two threads to
    /// exchange their CPUs: `other` leaves its own when it finds that this one is free.
    fn step_aside(&self, cpu: &mut Cpu<W>, other: Option<usize>, now: u64, call: &mut dyn FnMut(usize)) {
        let number = cpu.running.expect("it is running something");
        let somebody_comes = self.enqueue(cpu, number, now, call);
        if !somebody_comes && other.is_none() {
            return self.start_next(cpu, now, call); // it is not free any more
        }
        self.leave_free(cpu, now, call);
        cpu.aside_until = Some(now + self.patience());
        if let Some(other) = other
            && self.board.call(other)
        {
            call(other);
        }
    }
}

impl<W: World> Cpu<W> {
    fn is_free(&self) -> bool {
        self.own.is_some() && self.running.is_none()
    }
}

/// How much a thread pays for its time, so how small its share is.
const fn price(importance: Importance) -> u64 {
    match importance {
        Importance::Normal => 1,
        Importance::Background => 16,
    }
}

#[cfg(test)]
mod tests;
