//! Threads of the kernel. `alisio_kcore::scheduler` decides which one runs on each CPU, and
//! this obeys: it changes stacks, sets the timers and interrupts the other CPUs.
//!
//! The lock is held while a CPU changes from one thread to another, and the new one releases
//! it. Until then, no other CPU can touch the thread that is leaving, nor its stack.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_arch::{context, cpu};
pub use alisio_kcore::scheduler::ThreadId;
use alisio_kcore::scheduler::{Importance, Place, Scheduler};
use alisio_paging::MapError;

use crate::lock::{Guard, Lock};
use crate::program::Presence;
use crate::{cpus, interrupts, memory, stack, time};

static THREADS: Lock<Option<Threads>> = Lock::new(None);
/// Ticks of the clock that the CPUs have waited for it.
static WAITED: AtomicU64 = AtomicU64::new(0);

struct Threads {
    scheduler: Scheduler<Thread>,
    /// In the order of their numbers. `None` for those that do not run threads.
    cpus: Vec<Option<Activity>>,
    /// Stacks of threads that ended. There is always room here for all of them.
    free_stacks: Vec<Range<u64>>,
    stacks: usize,
}

struct Thread {
    /// Where [`context::switch`] left it, if it is not running.
    stack_pointer: u64,
    stack: Range<u64>,
    /// Who waits until it ends.
    joiner: Option<ThreadId>,
    program: Option<ProgramThread>,
}

/// The one that a thread is running.
#[derive(Clone, Copy)]
struct ProgramThread(*mut Presence);

// SAFETY: only the CPU that changes the thread uses it, with the lock held.
unsafe impl Send for ProgramThread {}

/// What a CPU is really doing: for a moment, it can be different from what was decided.
#[derive(Default)]
struct Activity {
    running: Option<ThreadId>,
    /// Stack pointer of the CPU's own stack, where it sleeps if there are no threads for it.
    idle_stack_pointer: u64,
    /// What its timer is set to.
    alarm: Option<u64>,
}

#[derive(Debug)]
pub struct OutOfMemory;

impl From<TryReserveError> for OutOfMemory {
    fn from(_: TryReserveError) -> Self {
        Self
    }
}

impl From<MapError> for OutOfMemory {
    fn from(_: MapError) -> Self {
        Self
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
        loop {
            let mut threads = lock();
            let this = threads.current();
            let Some(thread) = threads.scheduler.get_mut(self.0) else { return };
            thread.joiner = Some(this);
            block(threads, None);
        }
    }
}

/// Ticks of the clock that the CPUs have waited to change something here.
pub fn waited() -> u64 {
    WAITED.load(Ordering::Relaxed)
}

/// Before any CPU runs threads, but after `time::start`.
pub fn start() {
    let scheduler = Scheduler::new(time::ticks_in(1000));
    *THREADS.lock() = Some(Threads { scheduler, cpus: Vec::new(), free_stacks: Vec::new(), stacks: 0 });
}

/// From here on, this CPU runs threads. The stack that it is using is for when it has none.
///
/// # Safety
/// Only once in each CPU, after `interrupts::receive` and `time::start_here`, and its timer
/// must have no other use.
pub unsafe fn run(place: Place) -> ! {
    let number = cpus::current().number;
    let mut threads = lock();
    if threads.cpus.len() <= number {
        threads.cpus.resize_with(number + 1, || None);
    }
    threads.cpus[number] = Some(Activity::default());
    let joined = threads.scheduler.join(number, place, cpu::timestamp());
    joined.expect("there must be memory to start");
    reschedule(threads);
    loop {
        // Interrupts do all the work: they change to a thread, and come back here when there
        // are none.
        // SAFETY: promised by the caller, and nothing is locked.
        unsafe { cpu::sleep() };
    }
}

/// Starts a thread.
pub fn spawn<F: FnOnce() + Send + 'static>(importance: Importance, job: F) -> Result<Handle, OutOfMemory> {
    const { assert!(size_of::<F>() <= 1024, "it would take too much of the stack") };
    let stack = new_stack()?;
    let mut threads = lock();
    let thread = Thread { stack_pointer: 0, stack: stack.clone(), joiner: None, program: None };
    let id = match threads.scheduler.add(importance, thread) {
        Ok(id) => id,
        Err(e) => {
            threads.free_stacks.push(stack);
            return Err(e.into());
        }
    };
    // The job goes at the end of the stack, because boxes stop the kernel if there is no
    // memory for them.
    let place = (stack.end - size_of::<F>() as u64) & !(align_of::<F>().max(16) as u64 - 1);
    let place = place as *mut F;
    // SAFETY: nobody else uses the stack, and there is plenty of room.
    let stack_pointer = unsafe {
        place.write(job);
        context::prepare(place.cast(), begin::<F>, place)
    };
    threads.scheduler.get_mut(id).expect("it has just been added").stack_pointer = stack_pointer;
    threads.wake(id);
    reschedule(threads);
    Ok(Handle(id))
}

/// How many stacks there have been at once, at most: they are kept for other threads.
#[cfg(feature = "qemu")]
pub fn stacks() -> usize {
    lock().stacks
}

fn new_stack() -> Result<Range<u64>, OutOfMemory> {
    let mut threads = lock();
    if let Some(stack) = threads.free_stacks.pop() {
        return Ok(stack);
    }
    let number = threads.stacks;
    // They are never unmapped: other CPUs could still remember where they were.
    threads.free_stacks.try_reserve(number + 1)?;
    threads.stacks += 1;
    drop(threads);
    let stack = stack::of_thread(number);
    memory::map_stack(&stack)?;
    Ok(stack)
}

/// The first code of each thread.
extern "sysv64" fn begin<F: FnOnce()>(job: *mut F) -> ! {
    // SAFETY: whoever changed to this thread left it locked, with interrupts off. They have
    // handlers. The job is where `spawn` left it, only for this thread.
    let job = unsafe {
        THREADS.unlock(true);
        job.read()
    };
    job();
    let mut threads = lock();
    let thread = threads.scheduler.exit(cpus::current().number, cpu::timestamp());
    // This is still using the stack, but nobody can take it until the lock is released.
    threads.free_stacks.push(thread.stack);
    if let Some(joiner) = thread.joiner {
        threads.wake(joiner);
    }
    reschedule(threads);
    unreachable!("a thread that had ended is running");
}

/// The thread that is running this.
pub fn current() -> ThreadId {
    lock().current()
}

/// Blocks this thread until [`wake`], or until that time if there is one. It can also return
/// for no reason, so what it waits for must be checked again. If the wake-up came before
/// this, it returns at once.
pub fn park(until: Option<u64>) {
    block(lock(), until);
}

/// Ends the current [`park`] of a thread or, if it is not in one, the next.
pub fn wake(id: ThreadId) {
    let mut threads = lock();
    threads.wake(id);
    reschedule(threads);
}

/// Like [`wake`], for when something else is locked. Returns whether this CPU has to
/// [`look_again`] once nothing is.
pub fn wake_soon(id: ThreadId) -> bool {
    lock().change(|scheduler, now, call| scheduler.wake(id, now, call))
}

/// The same, to change what a thread is worth.
pub fn set_importance(id: ThreadId, importance: Importance) -> bool {
    lock().change(|scheduler, now, call| scheduler.set_importance(id, importance, now, call))
}

/// Something may have changed for this CPU.
pub fn look_again() {
    let mut threads = lock();
    threads.look_again();
    reschedule(threads);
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
    let mut threads = lock();
    threads.current_thread().program = Some(ProgramThread(presence));
    // SAFETY: promised by the caller.
    unsafe { use_tables_of(Some(ProgramThread(presence))) };
}

/// This thread does not run a program any more, and does not use its tables.
pub fn leave_program() {
    let mut threads = lock();
    threads.current_thread().program = None;
    // SAFETY: they are the kernel's.
    unsafe { use_tables_of(None) };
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
    let mut threads = THREADS.lock_and_count(&WAITED);
    let number = cpus::current().number;
    let Some(state) = &mut *threads else { return };
    let Some(Some(activity)) = state.cpus.get_mut(number) else { return };
    #[cfg(feature = "qemu")]
    crate::selftest::INTERRUPTS.fetch_add(1, Ordering::Relaxed);
    if is_timer {
        activity.alarm = None;
    }
    state.scheduler.update(number, cpu::timestamp(), &mut |cpu| call(cpu, number));
    reschedule(Started(threads));
}

/// [`THREADS`] after [`start`].
struct Started<'a>(Guard<'a, Option<Threads>>);

fn lock() -> Started<'static> {
    let threads = THREADS.lock_and_count(&WAITED);
    assert!(threads.is_some(), "threads have not started");
    Started(threads)
}

impl core::ops::Deref for Started<'_> {
    type Target = Threads;
    fn deref(&self) -> &Threads {
        self.0.as_ref().expect("it was checked before")
    }
}

impl core::ops::DerefMut for Started<'_> {
    fn deref_mut(&mut self) -> &mut Threads {
        self.0.as_mut().expect("it was checked before")
    }
}

/// Makes `cpu` look at what was decided for it, unless it is this one.
fn call(cpu: usize, this: usize) {
    if cpu != this {
        interrupts::wake(cpus::get(cpu).apic_id());
    }
}

impl Threads {
    fn current_thread(&mut self) -> &mut Thread {
        let id = self.current();
        self.scheduler.get_mut(id).expect("it is running")
    }

    fn current(&self) -> ThreadId {
        let activity = self.cpus[cpus::current().number].as_ref();
        activity.and_then(|activity| activity.running).expect("this is not a thread")
    }

    fn wake(&mut self, id: ThreadId) {
        if self.change(|scheduler, now, call| scheduler.wake(id, now, call)) {
            self.look_again();
        }
    }

    /// Changes something that can matter to several CPUs, and tells the others. Returns whether
    /// this one has to look again too. What it runs does not change until then.
    fn change(&mut self, job: impl FnOnce(&mut Scheduler<Thread>, u64, &mut dyn FnMut(usize))) -> bool {
        let this = cpus::current().number;
        let mut this_too = false;
        job(&mut self.scheduler, cpu::timestamp(), &mut |cpu| {
            this_too |= cpu == this;
            call(cpu, this);
        });
        this_too
    }

    /// What this CPU runs can be another thread, so [`reschedule`] must follow before anything is
    /// unlocked.
    fn look_again(&mut self) {
        let this = cpus::current().number;
        self.scheduler.update(this, cpu::timestamp(), &mut |cpu| call(cpu, this));
    }
}

fn block(mut threads: Started, until: Option<u64>) {
    threads.scheduler.block(cpus::current().number, until, cpu::timestamp());
    reschedule(threads);
}

/// Makes this CPU do what was decided for it. Returns when this thread runs again, perhaps on
/// another CPU.
fn reschedule(mut threads: Started) {
    let this = cpus::current();
    let Threads { scheduler, cpus, .. } = &mut *threads;
    // The first CPU starts threads before it runs them.
    let Some(Some(activity)) = cpus.get_mut(this.number) else { return };
    let alarm = scheduler.alarm(this.number);
    if activity.alarm != alarm {
        activity.alarm = alarm;
        time::set_alarm(alarm);
    }
    let next = scheduler.running(this.number);
    let previous = core::mem::replace(&mut activity.running, next);
    if next == previous {
        return;
    }
    let mut nowhere = 0; // for a thread that has ended
    let from = match previous.map(|id| scheduler.get_mut(id)) {
        None => &raw mut activity.idle_stack_pointer,
        Some(Some(thread)) => {
            if let Some(program) = thread.program {
                // SAFETY: the thread is still on this CPU, and interrupts are off.
                unsafe { (*program.0).leave() };
            }
            &raw mut thread.stack_pointer
        }
        Some(None) => &raw mut nowhere,
    };
    let (to, stack_start, program) = match next {
        None => (activity.idle_stack_pointer, this.stacks.main.start, None),
        Some(id) => {
            let thread = scheduler.get_mut(id).expect("only threads that exist are chosen");
            (thread.stack_pointer, thread.stack.start, thread.program)
        }
    };
    this.stack_start.store(stack_start, Ordering::Relaxed);
    // SAFETY: `enter_program` was told so.
    unsafe { use_tables_of(program) };
    let interrupts_were_on = threads.0.leave_locked();
    // SAFETY: both pointers are inside the lock, and it is held until this has finished with
    // them. Each stack pointer is used once: before the next time, the thread leaves another.
    // The lock is held by this CPU, which may not be the one that was running this before.
    unsafe {
        context::switch(from, to);
        THREADS.unlock(interrupts_were_on);
    }
}
