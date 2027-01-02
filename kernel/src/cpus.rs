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

//! What each CPU has for itself, and how they talk to each other. A CPU here is what Intel
//! calls a logical processor: some cores are two.

use alloc::vec::Vec;
use core::hint::spin_loop;
use core::ops::Range;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::cpu;
use alisio_arch::machine_check::{self, HardwareError};
use alisio_kcore::cpu::Cpu;
use alisio_kcore::protection::Protection;

use crate::accounts::AccountId;
use crate::lock::Lock;
use crate::once::Once;
use crate::stack::Stacks;
use crate::time::Ticks;
use crate::{interrupts, processor};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// It has not started, or not enough to receive messages.
    Absent,
    /// It waits until the first CPU decides whether to use it.
    Started,
    /// It will be used, but it has not finished starting.
    Accepted,
    Working,
    /// It sleeps for good.
    Refused,
    /// It has stopped because of a crash.
    Stopped,
}

pub struct PerCpu {
    /// 0 for the CPU that starts the system. They have no gaps, unlike the numbers of the
    /// firmware, but some may be of CPUs that are not used.
    pub number: usize,
    /// How the interrupt controllers call it.
    apic_id: AtomicU32,
    state: AtomicU8,
    pub stacks: Stacks,
    /// What it is: in some computers not all of them are the same.
    pub processor: Once<Cpu>,
    pub protection: Once<Protection>,
    /// Address of its `Gateway`.
    pub gateway: AtomicU64,
    /// The space of the last program that was here, and that of the program that it was running, or 0.
    /// What the CPU remembers of its page tables may be of those, but not of any other.
    pub last_spaces: [AtomicU64; 2],
    /// How many times others have asked it to forget its page tables, and how many of those it has
    /// already done.
    pub forget_asked: AtomicU64,
    pub forget_done: AtomicU64,
    pub ticks: Ticks,
    /// Where the stack that it is using starts.
    pub stack_start: AtomicU64,
    /// The account of the thread that is here: see `accounts`.
    pub account: AtomicU16,
    /// Where the stack of a thread that has just ended here starts, until nobody uses it, and who pays
    /// for it. Or 0.
    pub ended_stack: AtomicU64,
    pub ended_owner: AtomicU16,
    /// Where something that it could not go on after interrupted it: what it was running, its frame, and what
    /// its timer was waiting for.
    #[cfg(feature = "qemu")]
    pub interrupted: [AtomicU64; 3],
    /// What it had to say when it stopped.
    hardware_error: Lock<Option<HardwareError>>,
}

/// All of them, in the order of their numbers. Empty until the others are about to start.
static CPUS: Once<Vec<&'static PerCpu>> = Once::new();

impl PerCpu {
    pub fn new(number: usize, apic_id: u32, stacks: Stacks) -> Self {
        Self {
            number,
            apic_id: AtomicU32::new(apic_id),
            state: AtomicU8::new(State::Absent as u8),
            stack_start: AtomicU64::new(stacks.main.start),
            stacks,
            processor: Once::new(),
            protection: Once::new(),
            gateway: AtomicU64::new(0),
            last_spaces: [const { AtomicU64::new(0) }; 2],
            forget_asked: AtomicU64::new(0),
            forget_done: AtomicU64::new(0),
            ticks: Ticks::new(),
            account: AtomicU16::new(AccountId::KERNEL.number()),
            ended_stack: AtomicU64::new(0),
            ended_owner: AtomicU16::new(AccountId::KERNEL.number()),
            #[cfg(feature = "qemu")]
            interrupted: [const { AtomicU64::new(0) }; 3],
            hardware_error: Lock::new(None),
        }
    }

    /// Finds out what the CPU that calls it is. Only once.
    pub fn identify(&self) -> &Cpu {
        let processor = self.processor.set(processor::identify());
        let protection = Protection::of(processor);
        #[cfg(feature = "qemu")]
        let protection = crate::selftest::pretended_protection(protection, processor);
        self.protection.set(protection);
        processor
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

    /// The page below the stack that it is using: writing there means that it is full.
    pub fn stack_guard(&self) -> Range<u64> {
        let start = self.stack_start.load(Ordering::Relaxed);
        start - PAGE_SIZE..start
    }
}

/// The CPU that is running this. A thread can move to another one at any moment, unless
/// interrupts are off.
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

pub fn get(number: usize) -> &'static PerCpu {
    CPUS.get().expect("they have been found")[number]
}

/// Those that run threads.
pub fn working() -> impl Iterator<Item = &'static PerCpu> {
    all().filter(|cpu| cpu.is(State::Working))
}

fn others() -> impl Iterator<Item = &'static PerCpu> {
    let this = current().number;
    all().filter(move |cpu| cpu.number != this)
}

/// Stops the other CPUs for good, wherever they are.
pub fn stop_others() {
    /// Less than a second in any CPU. If one does not answer, waiting would not help.
    const PATIENCE: u64 = 1 << 29;
    let running = || {
        let running = [State::Started, State::Accepted, State::Working];
        others().filter(move |cpu| running.iter().any(|state| cpu.is(*state)))
    };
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
