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

//! Brings the other CPUs into the kernel, one by one.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::hint::spin_loop;

use alisio_abi::boot::MemoryRegion;
use alisio_arch::apic::LocalApic;
use alisio_arch::gateway::Gateway;
use alisio_arch::startup::StartupPage;
use alisio_arch::{cpu, machine_check};
use alisio_kcore::acpi::{InterruptControllers, NmiInput, Processor};
use alisio_kcore::cpu::{CoreType, Cpu, Feature};
use alisio_kcore::memory::low_pages;
use alisio_kcore::scheduler::{MAX_CPUS, Place};

use crate::console::println;
use crate::cpus::{self, PerCpu, State};
use crate::stack::Stacks;
use crate::{crash, interrupts, memory, program, threads, time};

/// What the kernel uses in all the CPUs if the first one has it.
const NEEDED: [(Feature, &str); 6] = [
    (Feature::HugePages, "1gb-pages"),
    (Feature::X2apic, "x2apic"),
    (Feature::TscDeadline, "tsc-deadline"),
    // For programs, which can move from one to another.
    (Feature::Xsave, "xsave"),
    (Feature::Avx, "avx"),
    (Feature::Fsgsbase, "fsgsbase"),
];

/// What a CPU receives when it arrives.
struct Arrival {
    first: &'static Cpu,
    cpu: &'static PerCpu,
    gateway: *mut Gateway,
    nmi: Option<NmiInput>,
}

/// Why a CPU is not used.
enum Refusal {
    Lacks(&'static str),
    /// Ticks that its clock is ahead, or behind if negative.
    Clock(i64),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Lacks(feature) => write!(f, "it lacks {feature}, which the first one has"),
            Self::Clock(lead) => {
                let direction = if *lead > 0 { "ahead" } else { "behind" };
                write!(f, "its clock is {} ticks {direction}", lead.unsigned_abs())
            }
        }
    }
}

/// Starts all the CPUs that the firmware says that are ready. Those that do not start, or are
/// not good enough, are left out.
///
/// # Safety
/// Only once, on the first CPU, after `time::start`. `controllers` and `regions` must be what
/// the firmware says, and nothing may be using the memory below 1 MiB that they call usable.
pub unsafe fn start_all(
    controllers: &InterruptControllers,
    regions: &[MemoryRegion],
    apic: &'static LocalApic,
) {
    let processors = controllers.processors();
    #[cfg(feature = "qemu")]
    let processors = processors.chain(crate::selftest::wrong_processors());

    let first = cpus::current().processor.get().expect("it was the first thing to find out");
    let mut all = vec![cpus::current()];
    let mut arrivals = vec![];
    for Processor { apic_id, .. } in processors {
        // Some tables repeat them.
        if apic_id == apic.id() || all.iter().skip(1).any(|cpu| cpu.apic_id() == apic_id) {
            continue;
        }
        if !apic.reaches(apic_id) || all.len() == MAX_CPUS {
            println!("the CPU with identifier {apic_id} is not used: there are too many");
            continue;
        }
        let stacks = Stacks::of_other_cpu(all.len());
        if let Err(e) = stacks.all().iter().try_for_each(memory::map_stack) {
            println!("the CPU with identifier {apic_id} is not used: {e:?}");
            continue;
        }
        let cpu: &'static PerCpu = Box::leak(Box::new(PerCpu::new(all.len(), apic_id, stacks)));
        // In a page of its own, because programs could read it.
        let gateway = Box::into_raw(Box::new(Gateway::EMPTY));
        all.push(cpu);
        arrivals.push(Arrival { first, cpu, gateway, nmi: controllers.nmi_input(apic_id) });
    }
    threads::start(all.len());
    cpus::set_all(all, apic.id());

    if !arrivals.is_empty() {
        match low_pages(regions) {
            // SAFETY: promised by the caller, and these pages are among the usable ones.
            Some(pages) => unsafe { start_on(pages, &arrivals, apic) },
            None => println!("the other CPUs are not used: there is no free memory below 1 MiB"),
        }
    }
    let unfinished = || cpus::all().find(|cpu| cpu.is(State::Accepted));
    if !time::wait_until(5_000_000, || unfinished().is_none()) {
        panic!("CPU {} does not finish starting", unfinished().map_or(0, |cpu| cpu.number));
    }
    let of_type = |wanted| cpus::working().filter(|cpu| core_type_of(cpu) == Some(wanted)).count();
    let (performance, efficient) = (of_type(CoreType::Performance), of_type(CoreType::Efficient));
    let mut cores: Vec<_> = cpus::working().map(|cpu| place_of(cpu).core).collect();
    cores.sort_unstable();
    cores.dedup();
    println!("CPUs: {} working, in {} cores", cpus::working().count(), cores.len());
    if performance + efficient > 0 {
        println!("CPUs: {performance} are of performance cores, and {efficient} of efficient ones");
    }
}

/// # Safety
/// The two pages must be below 1 MiB and have no other use. The rest is as in [`start_all`].
unsafe fn start_on([code, root]: [u64; 2], arrivals: &[Arrival], apic: &LocalApic) {
    // From the manual: a reset, 10 ms, and up to two messages to start (Intel SDM vol. 3A,
    // 11.4.4.1). All the resets go together, to wait only once.
    // SAFETY: they are doing nothing: the firmware has already finished.
    arrivals.iter().for_each(|arrival| unsafe { apic.send_init(arrival.cpu.apic_id()) });
    // SAFETY: promised by the caller, and `map_startup` prepares the page tables that
    // `StartupPage` needs.
    let mut page = unsafe {
        memory::map_startup(root, code).expect("there must be memory for a few page tables");
        StartupPage::new(memory::direct_map(code).cast(), code as u32, root as u32)
    };
    time::wait(10_000);
    for arrival in arrivals {
        let &Arrival { first, cpu, .. } = arrival;
        let has_started = || cpu.is(State::Started);
        // SAFETY: the previous CPU has left the page, or it has been reset. The kernel keeps
        // what is in `arrival` for good, but this one only while it starts.
        let started = unsafe {
            page.lead_to(cpu.stacks.main.end, arrive, arrival);
            apic.send_startup(cpu.apic_id(), code as u32);
            time::wait_until(200, has_started) || {
                apic.send_startup(cpu.apic_id(), code as u32);
                time::wait_until(1_000_000, has_started)
            }
        };
        if !started {
            println!("the CPU with identifier {} did not start", cpu.apic_id());
            // SAFETY: it does nothing useful. Without this, it could start late, on the stack
            // of the next one.
            unsafe { apic.send_init(cpu.apic_id()) };
            time::wait(10_000);
            continue;
        }
        match judge(first, cpu.processor.get().expect("it has just found out")) {
            Ok(()) => cpu.enter(State::Accepted),
            Err(reason) => {
                cpu.enter(State::Refused);
                println!("CPU {} is not used: {reason}", cpu.number);
            }
        }
    }
    // SAFETY: no other CPU uses these tables: those that started have gone to the kernel's.
    unsafe { memory::unmap_startup(root) };
}

/// Whether the kernel can use a CPU that has just started.
fn judge(first: &Cpu, other: &Cpu) -> Result<(), Refusal> {
    if let Some(name) = missing_feature(first, other) {
        return Err(Refusal::Lacks(name));
    }
    match time::compare_clocks() {
        0 => Ok(()),
        lead => Err(Refusal::Clock(lead)),
    }
}

/// Something that the kernel uses and only the first of these has.
fn missing_feature(first: &Cpu, other: &Cpu) -> Option<&'static str> {
    NEEDED.iter().find(|(f, _)| first.has(*f) && !other.has(*f)).map(|(_, name)| *name)
}

/// The first code of the kernel on each of the other CPUs.
extern "sysv64" fn arrive(arrival: *const Arrival) -> ! {
    // SAFETY: the first CPU has prepared it for this one, and waits until it says that it has
    // started. Nothing here may use a lock before that: this CPU could be reset.
    let (first, cpu, nmi) = unsafe {
        let &Arrival { first, cpu, gateway, nmi } = &*arrival;
        crash::catch_exceptions_here(cpu, &mut *gateway);
        (first, cpu, nmi)
    };
    let processor = cpu.identify();
    cpu.enter(State::Started);
    if missing_feature(first, processor).is_some() {
        cpu::halt_forever(); // the first CPU sees it too
    }
    // SAFETY: exceptions have a handler, and the CPU has the features. If something fails from
    // here on, this CPU can tell the others.
    unsafe {
        interrupts::prepare();
        machine_check::enable(|error| println!("hardware error before starting: {error}"));
    }
    time::follow_first_cpu();
    while cpu.is(State::Started) {
        spin_loop();
    }
    if cpu.is(State::Refused) {
        cpu::halt_forever();
    }
    // SAFETY: all vectors have a handler, and the first CPU has already started its timer.
    unsafe {
        interrupts::receive(nmi);
        time::start_here();
        time::check();
        program::prepare_this_cpu();
        cpu.enter(State::Working);
        threads::run(place_of(cpu))
    }
}

/// Which CPU this is for the scheduler.
pub fn place_of(cpu: &PerCpu) -> Place {
    let processor = cpu.processor.get().expect("it was the first thing to find out");
    let efficient = core_type_of(cpu) == Some(CoreType::Efficient);
    Place { core: processor.core_of(cpu.apic_id()), efficient }
}

fn core_type_of(cpu: &PerCpu) -> Option<CoreType> {
    #[cfg(feature = "qemu")]
    if let Some(core_type) = crate::selftest::pretended_core_type(cpu.number) {
        return Some(core_type);
    }
    cpu.processor.get()?.core_type()
}
