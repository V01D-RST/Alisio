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

//! Threads of the kernel. `alisio_kcore::scheduler` decides which one runs on each CPU, and
//! this obeys: it changes stacks, sets the timers and interrupts the other CPUs.
//!
//! The lock of a CPU is held while it changes from one thread to another, and the new one releases
//! it. Until then, no other CPU can touch the thread that is leaving, nor its stack.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_arch::{context, cpu};
use alisio_kcore::locks::Locks;
use alisio_kcore::scheduler::{Held, Importance, Place, Scheduler, World};
pub use alisio_kcore::scheduler::{ShareId, ThreadId};
use alisio_paging::MapError;

use crate::accounts::{self, AccountId, Resource};
use crate::lock::{self, Counted, Counts, Lock};
use crate::once::Once;
use crate::program::Presence;
use crate::{cpus, interrupts, memory, stack, time};

/// Its locks can be dropped in any order, so it is only used with interrupts off.
static SCHEDULER: Once<Scheduler<Kernel>> = Once::new();
static STACKS: Lock<Stacks> = Lock::new(Stacks { free: Vec::new(), empty: Vec::new(), count: 0 });

/// Where stacks start. There is always room in both lists for all of them.
struct Stacks {
    /// Of threads that ended.
    free: Vec<u64>,
    /// Places without memory.
    empty: Vec<u64>,
    /// How many places there are, with stacks that are in use or not.
    count: usize,
}

/// Stacks that go back at once: all the CPUs have to forget them.
const BATCH: usize = 16;

/// There is no reason to keep more than these for other threads.
pub const MOST_FREE_STACKS: usize = 3 * BATCH;

struct Kernel;

impl Counts for Kernel {
    fn waited() -> &'static AtomicU64 {
        static WAITED: AtomicU64 = AtomicU64::new(0);
        &WAITED
    }
}

impl Locks for Kernel {
    type Lock<T: Send> = Counted<T, Self>;
}

impl World for Kernel {
    type Thread = Thread;
    type Cpu = Activity;
}

struct Thread {
    /// Where [`context::switch`] left it, if it is not running.
    stack_pointer: u64,
    stack: Range<u64>,
    /// It only has to stop using its stack.
    has_ended: bool,
    /// Who waits until it ends.
    joiner: Option<ThreadId>,
    program: Option<ProgramThread>,
    /// The current one, if it is not running: see `accounts`.
    account: AccountId,
    /// Who pays for the thread and its stack.
    owner: AccountId,
}

/// The one that a thread is running.
#[derive(Clone, Copy)]
struct ProgramThread(*mut Presence);

// SAFETY: only the CPU where the thread is uses it, with the lock held.
unsafe impl Send for ProgramThread {}
// SAFETY: the same.
unsafe impl Sync for ProgramThread {}

/// What a CPU is really doing: for a moment, it can be different from what was decided.
#[derive(Default)]
struct Activity {
    running: Option<ThreadId>,
    /// Stack pointer of the CPU's own stack, where it sleeps if there are no threads for it.
    idle_stack_pointer: u64,
    /// What its timer is set to.
    alarm: Option<u64>,
}

/// Why there is not another thread.
#[derive(Debug)]
pub enum SpawnError {
    OutOfMemory,
    /// The group, or one that contains it, has as many as it can.
    TooMany,
}

impl From<TryReserveError> for SpawnError {
    fn from(_: TryReserveError) -> Self {
        Self::OutOfMemory
    }
}

impl From<MapError> for SpawnError {
    fn from(_: MapError) -> Self {
        Self::OutOfMemory
    }
}

/// To wait for a thread. Without it, the thread goes on by itself.
#[derive(Debug)]
pub struct Handle(ThreadId);

impl Handle {
    pub fn id(&self) -> ThreadId {
        self.0
    }

    /// Waits until the thread ends.
    pub fn join(self) {
        let this = current();
        let is_running = |thread: &mut Thread| {
            thread.joiner = Some(this);
            !thread.has_ended
        };
        while with(self.0, is_running) == Some(true) {
            park(None);
        }
    }
}

/// Ticks of the clock that the CPUs have waited to change something here.
pub fn waited() -> u64 {
    Kernel::waited().load(Ordering::Relaxed)
}

/// Before any CPU runs threads, but after `time::start`. There will be up to this many CPUs.
pub fn start(cpus: usize) {
    let scheduler = Scheduler::new(time::ticks_in(1000), cpus);
    SCHEDULER.set(scheduler.unwrap_or_else(|_| panic!("there must be memory to start")));
}

/// From here on, this CPU runs threads. The stack that it is using is for when it has none.
///
/// # Safety
/// Only once in each CPU, after `interrupts::receive` and `time::start_here`, and its timer
/// must have no other use.
pub unsafe fn run(place: Place) -> ! {
    lock::without_interrupts(|| {
        let (this, now) = (cpus::current().number, cpu::timestamp());
        reschedule(scheduler().join(this, place, Activity::default(), now, &mut call));
    });
    loop {
        // Interrupts do all the work: they change to a thread, and come back here when there
        // are none.
        // SAFETY: promised by the caller, and nothing is locked.
        unsafe { cpu::sleep() };
    }
}

/// Starts a thread of the kernel.
pub fn spawn(importance: Importance, job: impl FnOnce() + Send + 'static) -> Result<Handle, SpawnError> {
    spawn_for(AccountId::KERNEL, ShareId::NONE, importance, job)
}

/// Starts a thread for which somebody else pays. The caller must have a `Room` there, and the share must
/// be open.
pub fn spawn_for(
    owner: AccountId,
    share: ShareId,
    importance: Importance,
    job: impl FnOnce() + Send + 'static,
) -> Result<Handle, SpawnError> {
    accounts::try_charge(owner, Resource::Threads, 1).map_err(|_| SpawnError::TooMany)?;
    accounts::charge(owner, Resource::Pages, stack::THREAD_PAGES);
    // The kernel keeps its lists, and stacks for others.
    accounts::under(AccountId::KERNEL, || add(owner, share, importance, job))
        .inspect_err(|_| give_back(owner))
}

/// What [`spawn_for`] charged for a thread that is not there any more.
fn give_back(owner: AccountId) {
    accounts::give_back(owner, Resource::Threads, 1);
    accounts::give_back(owner, Resource::Pages, stack::THREAD_PAGES);
}

/// For threads that must not get more CPU for being many, until [`remove_share`].
pub fn add_share() -> Result<ShareId, TryReserveError> {
    accounts::under(AccountId::KERNEL, || lock::without_interrupts(|| scheduler().add_share()))
}

/// There will be no more threads in it.
pub fn remove_share(share: ShareId) {
    lock::without_interrupts(|| scheduler().remove_share(share));
}

fn add<F: FnOnce() + Send + 'static>(
    owner: AccountId,
    share: ShareId,
    importance: Importance,
    job: F,
) -> Result<Handle, SpawnError> {
    const { assert!(size_of::<F>() <= 1024, "it would take too much of the stack") };
    let stack = new_stack()?;
    // The job goes at the end of the stack, because boxes stop the kernel if there is no
    // memory for them.
    let place = (stack.end - size_of::<F>() as u64) & !(align_of::<F>().max(16) as u64 - 1);
    let place = place as *mut F;
    // SAFETY: nobody else uses the stack, and there is plenty of room.
    let stack_pointer = unsafe {
        place.write(job);
        context::prepare(place.cast(), begin::<F>, place)
    };
    let thread = Thread {
        stack_pointer,
        stack: stack.clone(),
        has_ended: false,
        joiner: None,
        program: None,
        account: owner,
        owner,
    };
    let added =
        lock::without_interrupts(|| scheduler().add(importance, share, thread, cpus::current().number));
    match added {
        Ok(id) => {
            wake(id);
            Ok(Handle(id))
        }
        Err(e) => {
            // SAFETY: it has just been written there, and no thread will take it.
            drop(unsafe { place.read() });
            STACKS.lock().free.push(stack.start);
            Err(e.into())
        }
    }
}

/// How many stacks are in use or being given back, how many there are with those that are free, and how
/// many there have been at once.
#[cfg(feature = "qemu")]
pub fn stacks() -> [usize; 3] {
    let stacks = STACKS.lock();
    let all = stacks.count - stacks.empty.len();
    [all - stacks.free.len(), all, stacks.count]
}

/// The memory of the tables of the scheduler, which never get smaller.
#[cfg(feature = "qemu")]
pub fn size_of_tables() -> usize {
    scheduler().size()
}

fn new_stack() -> Result<Range<u64>, SpawnError> {
    let mut stacks = STACKS.lock();
    if let Some(start) = stacks.free.pop() {
        return Ok(stack::starting_at(start));
    }
    let start = match stacks.empty.pop() {
        Some(start) => start,
        None => {
            let number = stacks.count;
            stacks.free.try_reserve(number + 1)?;
            stacks.empty.try_reserve(number + 1)?;
            stacks.count += 1;
            stack::of_thread(number).start
        }
    };
    drop(stacks);
    let stack = stack::starting_at(start);
    memory::map_stack(&stack).inspect_err(|_| STACKS.lock().empty.push(start))?;
    Ok(stack)
}

/// If there are too many free stacks, gives back their memory. It waits for other CPUs, so nothing can
/// be locked.
fn give_back_stacks() {
    loop {
        let mut stacks = STACKS.lock();
        let Some(rest) =
            stacks.free.len().checked_sub(BATCH).filter(|rest| *rest >= MOST_FREE_STACKS - BATCH)
        else {
            return;
        };
        let mut batch = [0; BATCH];
        batch.copy_from_slice(&stacks.free[rest..]);
        stacks.free.truncate(rest);
        drop(stacks);
        memory::unmap_stacks(batch.map(stack::starting_at));
        STACKS.lock().empty.extend(batch);
    }
}

/// The first code of each thread.
extern "sysv64" fn begin<F: FnOnce()>(job: *mut F) -> ! {
    // SAFETY: this comes from `context::switch`, and interrupts have handlers. The job is where
    // `spawn` left it, only for this thread.
    let job = unsafe {
        arrive();
        cpu::enable_interrupts();
        job.read()
    };
    job();
    let end = |thread: &mut Thread| {
        thread.has_ended = true;
        thread.joiner.take()
    };
    if let Some(joiner) = with(current(), end).expect("it is running") {
        wake(joiner);
    }
    give_back_stacks();
    lock::without_interrupts(|| {
        let this = cpus::current();
        let (thread, held) = scheduler().exit(this.number, cpu::timestamp(), &mut call);
        // This is still using it, so whoever comes next will give it back.
        this.ended_stack.store(thread.stack.start, Ordering::Relaxed);
        this.ended_owner.store(thread.owner.number(), Ordering::Relaxed);
        reschedule(held);
    });
    unreachable!("a thread that had ended is running");
}

/// What a CPU and its threads are doing, each one with where it stopped. `tell_alarm` comes first.
///
/// # Safety
/// The CPUs must have stopped, and this one must not go on afterwards: the locks are not respected.
#[cfg(feature = "qemu")]
pub unsafe fn tell(cpu: usize, tell_alarm: impl FnOnce(Option<u64>)) {
    use crate::selftest::stuck::{Trace, read};
    let Some(scheduler) = SCHEDULER.get() else { return };
    // SAFETY: promised by the caller.
    unsafe { scheduler.lock_of(cpu).break_open() };
    let held = scheduler.look(cpu);
    tell_alarm(held.alarm());
    held.for_each_thread(|what, thread| {
        // What `context::switch` left there: see `Saved`.
        let [frame, place] = [5, 6].map(|index| read(thread.stack_pointer + index * 8).unwrap_or(0));
        let ended = if thread.has_ended { ", ended" } else { "" };
        crate::console::println!(
            "  {what}, account {}{ended}:{}",
            thread.owner.number(),
            Trace { place, frame }
        );
    });
}

/// The thread that is running this.
pub fn current() -> ThreadId {
    let running = lock::without_interrupts(|| scheduler().look(cpus::current().number).running());
    running.expect("this is not a thread")
}

/// Blocks this thread until [`wake`], or until that time if there is one. It can also return
/// for no reason, so what it waits for must be checked again. If the wake-up came before
/// this, it returns at once.
pub fn park(until: Option<u64>) {
    lock::without_interrupts(|| {
        reschedule(scheduler().block(cpus::current().number, until, cpu::timestamp(), &mut call));
    });
}

/// Ends the current [`park`] of a thread or, if it is not in one, the next.
pub fn wake(id: ThreadId) {
    if wake_soon(id) {
        look_again();
    }
}

/// Like [`wake`], for when something else is locked. Returns whether this CPU has to
/// [`look_again`] once nothing is.
pub fn wake_soon(id: ThreadId) -> bool {
    change(|scheduler, this, now, call| scheduler.wake(id, this, now, call))
}

/// The same, to change what a thread is worth.
pub fn set_importance(id: ThreadId, importance: Importance) -> bool {
    change(|scheduler, _, now, call| scheduler.set_importance(id, importance, now, call))
}

/// Something may have changed for this CPU.
pub fn look_again() {
    lock::without_interrupts(|| {
        reschedule(scheduler().update(cpus::current().number, cpu::timestamp(), &mut call));
    });
}

pub fn sleep(microseconds: u64) {
    let until = cpu::timestamp() + time::ticks_in(microseconds);
    while cpu::timestamp() < until {
        park(Some(until));
    }
}

/// From here on, this thread runs a program: before another one uses the CPU, it keeps what the
/// program had there.
///
/// # Safety
/// `presence` must be valid, and not used in any other way while interrupts are on, until
/// [`leave_program`]. Its tables must have all of the kernel.
pub unsafe fn enter_program(presence: *mut Presence) {
    // SAFETY: promised by the caller.
    unsafe { change_program(Some(ProgramThread(presence))) };
}

/// This thread does not run a program any more, and does not use its tables.
pub fn leave_program() {
    // SAFETY: the tables will be those of the kernel.
    unsafe { change_program(None) };
}

/// # Safety
/// As in [`enter_program`].
unsafe fn change_program(program: Option<ProgramThread>) {
    lock::without_interrupts(|| {
        let mut held = scheduler().look(cpus::current().number);
        let this = held.running().expect("this is not a thread");
        held.thread(this).expect("it is running").program = program;
        // SAFETY: promised by the caller.
        unsafe { use_tables_of(program) };
    });
}

/// Changes to the page tables of the thread that is about to run, if they are different.
///
/// # Safety
/// Those of `program` must have all of the kernel.
unsafe fn use_tables_of(program: Option<ProgramThread>) {
    let mut root = memory::kernel_root();
    if let Some(program) = program {
        // SAFETY: a thread keeps it while it runs a program.
        unsafe {
            (*program.0).arrive();
            root = (*program.0).root;
        }
    }
    if root != cpu::page_tables() {
        // SAFETY: promised by the caller. The kernel does not use the lower half.
        unsafe { cpu::use_page_tables(root) };
    }
}

/// Something may have changed for this CPU: its timer went off, or another CPU says so.
/// Only from the handler of that interrupt.
pub fn on_interrupt(is_timer: bool) {
    // They can arrive before this CPU, or any of them, runs threads.
    let Some(scheduler) = SCHEDULER.get() else { return };
    let mut held = scheduler.update(cpus::current().number, cpu::timestamp(), &mut call);
    let Some(activity) = held.own() else { return };
    #[cfg(feature = "qemu")]
    crate::selftest::INTERRUPTS.fetch_add(1, Ordering::Relaxed);
    if is_timer {
        activity.alarm = None;
    }
    reschedule(held);
}

fn scheduler() -> &'static Scheduler<Kernel> {
    SCHEDULER.get().expect("threads have not started")
}

/// Changes something of a thread. `None` if it does not exist any more.
fn with<R>(id: ThreadId, job: impl FnOnce(&mut Thread) -> R) -> Option<R> {
    lock::without_interrupts(|| scheduler().with(id, job))
}

/// Makes a CPU look at what was decided for it. If it is this one, once it receives interrupts.
fn call(cpu: usize) {
    interrupts::wake(cpus::get(cpu).apic_id());
}

/// Changes something that can matter to several CPUs, and tells the others. Returns whether
/// this one has to look again too. What it runs does not change until then.
fn change(job: impl FnOnce(&Scheduler<Kernel>, usize, u64, &mut dyn FnMut(usize))) -> bool {
    lock::without_interrupts(|| {
        let this = cpus::current().number;
        let mut this_too = false;
        let mut call_others = |cpu| if cpu == this { this_too = true } else { call(cpu) };
        job(scheduler(), this, cpu::timestamp(), &mut call_others);
        this_too
    })
}

/// Makes this CPU, whose lock is `held`, do what was decided for it. Only with interrupts off. It
/// returns when this thread runs again, perhaps on another CPU.
fn reschedule(mut held: Held<'static, Kernel>) {
    let this = cpus::current();
    let (alarm, next) = (held.alarm(), held.running());
    // The first CPU starts threads before it runs them.
    let Some(activity) = held.own() else { return };
    if activity.alarm != alarm {
        activity.alarm = alarm;
        time::set_alarm(alarm);
    }
    let previous = core::mem::replace(&mut activity.running, next);
    if next == previous {
        return;
    }
    let (idle, idle_stack_pointer) = (&raw mut activity.idle_stack_pointer, activity.idle_stack_pointer);
    let mut nowhere = 0; // for a thread that has ended
    let from = match previous.map(|id| held.thread(id)) {
        None => idle,
        Some(Some(thread)) => {
            if let Some(program) = thread.program {
                // SAFETY: the thread is still on this CPU, and interrupts are off.
                unsafe { (*program.0).leave() };
            }
            thread.account = AccountId::from_number(this.account.load(Ordering::Relaxed));
            &raw mut thread.stack_pointer
        }
        Some(None) => &raw mut nowhere,
    };
    let (to, stack_start, program, account) = match next {
        None => (idle_stack_pointer, this.stacks.main.start, None, AccountId::KERNEL),
        Some(id) => {
            let thread = held.thread(id).expect("a CPU only runs the threads that it has");
            (thread.stack_pointer, thread.stack.start, thread.program, thread.account)
        }
    };
    this.stack_start.store(stack_start, Ordering::Relaxed);
    this.account.store(account.number(), Ordering::Relaxed);
    // SAFETY: `enter_program` was told so.
    unsafe { use_tables_of(program) };
    held.into_guard().leave_locked();
    // SAFETY: both pointers are protected by the lock, which is held until this has finished with
    // them. Each stack pointer is used once: before the next time, the thread leaves another.
    unsafe {
        context::switch(from, to);
        arrive();
    }
}

/// Whoever comes to a CPU does what the thread that left it could not do.
///
/// # Safety
/// Only right after [`context::switch`].
unsafe fn arrive() {
    // It may not be the one where this was before.
    let this = cpus::current();
    // SAFETY: whoever changed to this left it locked, in this CPU.
    unsafe { scheduler().lock_of(this.number).unlock(false) };
    let ended = this.ended_stack.load(Ordering::Relaxed);
    if ended != 0 {
        this.ended_stack.store(0, Ordering::Relaxed);
        STACKS.lock().free.push(ended);
        give_back(AccountId::from_number(this.ended_owner.load(Ordering::Relaxed)));
    }
}
