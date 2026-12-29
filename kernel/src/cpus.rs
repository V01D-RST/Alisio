//! What each CPU has for itself, and how they talk to each other. A CPU here is what Intel
//! calls a logical processor: some cores are two.

use alloc::vec::Vec;
use core::hint::spin_loop;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, Ordering};

use alisio_arch::cpu;
use alisio_arch::machine_check::{self, HardwareError};
use alisio_kcore::cpu::Cpu;

use crate::lock::Lock;
use crate::once::Once;
use crate::stack::Stacks;
use crate::time::{self, Ticks};
use crate::{interrupts, processor};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// It has not started, or not enough to receive messages.
    Absent,
    /// It waits until the first CPU decides whether to use it.
    Started,
    Working,
    /// It sleeps for good.
    Refused,
    /// It has stopped because of a crash.
    Stopped,
}

#[repr(C)]
pub struct PerCpu {
    /// Its own address, and the first field, as `cpu::set_local` requires.
    address: AtomicPtr<Self>,
    /// 0 for the CPU that starts the system. They have no gaps, unlike the numbers of the
    /// firmware.
    pub number: usize,
    /// How the interrupt controllers call it.
    apic_id: AtomicU32,
    state: AtomicU8,
    pub stacks: Stacks,
    /// What it is: in some computers not all of them are the same.
    pub processor: Once<Cpu>,
    pub ticks: Ticks,
    job: Lock<Option<fn()>>,
    /// From the moment a job is given until it ends.
    busy: AtomicBool,
    /// What it had to say when it stopped.
    hardware_error: Lock<Option<HardwareError>>,
}

/// All of them, in the order of their numbers. Empty until the others are about to start.
static CPUS: Once<Vec<&'static PerCpu>> = Once::new();

impl PerCpu {
    pub fn new(number: usize, apic_id: u32, stacks: Stacks) -> Self {
        Self {
            address: AtomicPtr::new(null_mut()),
            number,
            apic_id: AtomicU32::new(apic_id),
            state: AtomicU8::new(State::Absent as u8),
            stacks,
            processor: Once::new(),
            ticks: Ticks::new(),
            job: Lock::new(None),
            busy: AtomicBool::new(false),
            hardware_error: Lock::new(None),
        }
    }

    /// Makes this the data of the CPU that calls it.
    ///
    /// # Safety
    /// Only once in each CPU, and with different data in each one.
    pub unsafe fn adopt(&'static self) {
        let address = &raw const *self;
        self.address.store(address.cast_mut(), Ordering::Relaxed);
        // SAFETY: the data is there for good, and starts with its own address.
        unsafe { cpu::set_local(address as u64) };
    }

    /// Finds out what the CPU that calls it is. Only once.
    pub fn identify(&self) -> &Cpu {
        self.processor.set(processor::identify())
    }

    pub fn apic_id(&self) -> u32 {
        self.apic_id.load(Ordering::Relaxed)
    }

    pub fn is(&self, state: State) -> bool {
        self.state.load(Ordering::SeqCst) == state as u8
    }

    /// Whoever sees it also sees everything that this CPU did before.
    pub fn enter(&self, state: State) {
        self.state.store(state as u8, Ordering::SeqCst);
    }

    fn start(&self, job: fn()) {
        assert!(!self.busy.swap(true, Ordering::Relaxed), "CPU {} is busy", self.number);
        *self.job.lock() = Some(job);
        interrupts::wake(self.apic_id());
    }
}

/// The CPU that is running this.
pub fn current() -> &'static PerCpu {
    // SAFETY: the first thing that every CPU does is `crash::catch_exceptions_here`.
    unsafe { &*(cpu::local() as *const PerCpu) }
}

/// Tells the kernel which CPUs there are. The first one, which calls this, is already working.
pub fn set_all(cpus: Vec<&'static PerCpu>, apic_id: u32) {
    current().apic_id.store(apic_id, Ordering::Relaxed);
    current().enter(State::Working);
    CPUS.set(cpus);
}

pub fn all() -> impl Iterator<Item = &'static PerCpu> {
    CPUS.get().into_iter().flatten().copied()
}

/// Those that can run jobs.
pub fn working() -> impl Iterator<Item = &'static PerCpu> {
    all().filter(|cpu| cpu.is(State::Working))
}

fn others() -> impl Iterator<Item = &'static PerCpu> {
    let this = current().number;
    all().filter(move |cpu| cpu.number != this)
}

/// Runs `job` on all the CPUs at once, and waits until all of them have finished. Only the
/// first CPU gives jobs, one at a time.
pub fn run_on_all(job: fn()) {
    const TOO_LONG: u64 = 20_000_000;
    let helpers = || others().filter(|cpu| cpu.is(State::Working));
    helpers().for_each(|cpu| cpu.start(job));
    job();
    let busy = || helpers().find(|cpu| cpu.busy.load(Ordering::Acquire));
    if !time::wait_until(TOO_LONG, || busy().is_none()) {
        panic!("CPU {} does not finish its work", busy().map_or(0, |cpu| cpu.number));
    }
}

/// What a CPU does when it has nothing to do.
pub fn idle() -> ! {
    let this = current();
    loop {
        // If a job came between looking for it and sleeping, the CPU would not wake up.
        cpu::disable_interrupts();
        let job = this.job.lock().take();
        // SAFETY: `interrupts::receive` has been called before, and nothing is locked.
        unsafe {
            match job {
                Some(job) => {
                    cpu::enable_interrupts();
                    job();
                    this.busy.store(false, Ordering::Release);
                }
                None => cpu::sleep(),
            }
        }
    }
}

/// Stops the other CPUs for good, wherever they are.
pub fn stop_others() {
    /// Less than a second in any CPU. If one does not answer, waiting would not help.
    const PATIENCE: u64 = 1 << 29;
    let running = || others().filter(|cpu| cpu.is(State::Started) || cpu.is(State::Working));
    let start = cpu::timestamp();
    running().for_each(|cpu| interrupts::stop(cpu.apic_id()));
    while running().next().is_some() && cpu::timestamp() - start < PATIENCE {
        spin_loop();
    }
}

/// Stops this CPU because another one is reporting a crash. This one may know why, if the
/// hardware has failed: some errors are only visible from the core where they happened.
pub fn stand_aside() -> ! {
    let this = current();
    // SAFETY: only this CPU writes there. If it was already doing it, because it had noticed
    // the same problem by itself, the order to stop has interrupted it for good.
    unsafe { this.hardware_error.break_open() };
    *this.hardware_error.lock() = machine_check::errors().max_by_key(HardwareError::is_uncorrected);
    // They may have the last lines of the log.
    cpu::write_back_caches();
    this.enter(State::Stopped);
    cpu::halt_forever()
}

/// What the CPUs that have stopped found wrong in the hardware, and which one it was.
pub fn hardware_errors() -> impl Iterator<Item = (usize, HardwareError)> {
    others().filter_map(|cpu| Some((cpu.number, (*cpu.hardware_error.try_lock()?)?)))
}
