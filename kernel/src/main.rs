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

//! Alisio kernel.
//!
//! For now: checks what the loader handed over, starts all the CPUs, and runs the first program.
#![no_std]
#![no_main]

extern crate alloc;

mod accounts;
mod calls;
mod console;
mod cpus;
mod crash;
mod devices;
mod groups;
mod heap;
mod interrupts;
mod iommu;
mod lock;
mod memory;
mod once;
mod process;
mod processor;
mod program;
mod restart;
#[cfg(feature = "qemu")]
mod selftest;
mod space;
mod stack;
mod startup;
#[cfg_attr(not(feature = "qemu"), expect(dead_code, reason = "only the tests use all of it for now"))]
mod threads;
mod time;
mod view;
mod waits;

use core::fmt;

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, MemoryRegion, PhysSlice};
use alisio_abi::crash_log::Reason;
use alisio_abi::program::RESTART;
use alisio_abi::qemu::{EXIT_FAILURE, EXIT_SUCCESS};
use alisio_arch::{cpu, machine_check, qemu};
use alisio_kcore::acpi::ResetRegister;
use alisio_kcore::memory::{is_ram, usable_bytes};
use alisio_kcore::scheduler::Importance;
use alisio_kcore::{acpi, cmdline};

use console::println;
use devices::BuiltIn;
use process::Ending;
use program::Program;
use restart::Restart;
use time::AcpiClock;

/// Time to scan the codes with the log, or to take a photo, in case it cannot be saved.
/// `crash-delay=` on the command line changes it.
const CRASH_DELAY_S: u32 = 180;

/// Called by [`stack::_start`] on the kernel's own stack.
extern "sysv64" fn kernel_main(boot_info: *const BootInfo) -> ! {
    let kernel_start = cpu::timestamp();
    // SAFETY: this is the first CPU, and it comes through here once.
    unsafe { crash::catch_exceptions() };
    console::init();
    // SAFETY: the loader passes a direct-map pointer to memory it never reuses. Every bit
    // pattern is a valid `BootInfo`, and `validate` runs before any field is trusted.
    let info = unsafe { &*boot_info };
    if let Err(e) = info.validate() {
        panic!("the loader does not match this kernel: {e:?}");
    }
    let screen = info.framebuffer;
    // SAFETY: this only happens once, and `info` comes from the loader and is valid.
    unsafe {
        console::keep_log(info.crash_logs);
        console::attach_screen(screen);
    }
    println!("{NAME} {VERSION} ({COMMIT})");
    println!("screen: {}x{}", screen.width, screen.height);
    // SAFETY: `info` is valid, so it describes arrays the loader placed in RAM.
    let (regions, [cmdline, notes]) = unsafe {
        let texts = [info.cmdline, info.loader_notes];
        (from_loader::<MemoryRegion>(info.memory_map), texts.map(|text| from_loader::<u8>(text)))
    };
    let notes = core::str::from_utf8(notes).unwrap_or_default().trim_end();
    println!("{notes}");
    let usable = usable_bytes(regions).expect("the loader must provide a sane memory map");
    println!("memory: {} MiB usable in {} regions", usable >> 20, regions.len());
    println!("kernel: {} KiB at physical {:#x}", info.kernel_image.len >> 10, info.kernel_image.addr);
    let cmdline = core::str::from_utf8(cmdline).expect("the command line must be UTF-8");
    #[cfg(feature = "qemu")]
    selftest::prepare(cmdline);
    let processor = cpus::current().identify();
    println!("{processor}");
    // SAFETY: `catch_exceptions` has installed the handler.
    match unsafe { machine_check::enable(|error| println!("hardware error before starting: {error}")) } {
        Some(banks) => println!("hardware errors: reported, from {banks} banks"),
        None => println!("hardware errors: this CPU does not report them"),
    }

    println!("command line: {:?}", cmdline.trim());
    let delay = cmdline::value(cmdline, "crash-delay").and_then(|v| v.parse().ok()).unwrap_or(CRASH_DELAY_S);
    let tables = |address: u64, len: usize| {
        // SAFETY: RAM is in the direct map, and nobody writes to the firmware's tables.
        // `usable_bytes` has checked the map.
        is_ram(regions, address, len as u64)
            .then(|| unsafe { core::slice::from_raw_parts((DIRECT_MAP_BASE + address) as *const u8, len) })
    };
    let names = fmt::from_fn(|f| {
        acpi::signatures(info.acpi_root, tables).try_for_each(|name| write!(f, " {}", name.escape_ascii()))
    });
    println!("ACPI tables:{names}");
    let computer = acpi::fixed_description(info.acpi_root, tables);
    let acpi_clock = computer.and_then(|c| c.timer).and_then(AcpiClock::new);
    let restart =
        computer.and_then(|c| Some(Restart { reset: c.reset?, clock: acpi_clock?, delay_s: delay }));
    let can_restart = restart.map(restart::prepare).is_some();
    if let Some(ResetRegister { port, value }) = computer.and_then(|c| c.reset) {
        println!("restart, as the firmware says: write {value:#04x} to port {port:#06x}");
    }
    let has_places = info.crash_logs.iter().any(|place| place.len > 0);
    println!(
        "crash reports: {}",
        match (can_restart, has_places) {
            (true, true) => "saved on the USB drive",
            (false, true) => "only on screen, this computer cannot restart itself",
            _ => "only on screen, there is nowhere to save them",
        }
    );
    let wants_log = cmdline::value(cmdline, "report") == Some("always");
    if wants_log && !(can_restart && has_places) {
        println!("report=always: the log cannot be saved either, it will be on screen");
    }
    // SAFETY: this only happens once, and `usable_bytes` has checked the map. From here on,
    // the kernel uses free memory only through this allocator.
    unsafe { memory::take_over(info, regions, processor) };
    let controllers = acpi::interrupt_controllers(info.acpi_root, tables)
        .expect("the firmware must describe the interrupt controllers");
    // SAFETY: this only happens once, exceptions have a handler and the kernel has its memory,
    // without the first megabyte: the allocator leaves it alone.
    unsafe {
        let remapping = acpi::remapping(info.acpi_root, tables);
        iommu::find(remapping.as_ref(), regions, cmdline::value(cmdline, "iommu") != Some("off"));
        let remapping = iommu::in_use(remapping.as_ref());
        let has_keyboard = computer.is_some_and(|c| c.has_keyboard_controller);
        let built_in = BuiltIn::find(screen, has_keyboard, &controllers, remapping);
        devices::find(acpi::configuration_spaces(info.acpi_root, tables), remapping, built_in);
        let mode = iommu::start(remapping, processor);
        let apic = interrupts::start(&controllers, mode.is_x2apic);
        time::start(processor, acpi_clock, apic);
        startup::start_all(&controllers, regions, apic);
        program::prepare_this_cpu();
    }
    program::start();
    program::BOOT_PARTITION.set(info.boot_partition);
    #[cfg(feature = "qemu")]
    selftest::run(info, acpi_clock);

    iommu::watch(cpus::current().apic_id());
    // SAFETY: as above.
    let programs = unsafe { [info.first_program, info.other_programs].map(|file| from_loader::<u8>(file)) };
    let times = [info.loader_start, kernel_start];
    let first = threads::spawn(Importance::Normal, move || {
        let next = first_thread(programs, times, notes);
        let has_failed = next == Next::Failed;
        qemu::exit(if has_failed { EXIT_FAILURE } else { EXIT_SUCCESS });
        if wants_log {
            crash::end_with_log(if has_failed { Reason::Crash } else { Reason::Requested });
        }
        if next == Next::Restart {
            restart::now();
        }
        println!("Hold the power button for 10 seconds to turn the computer off.");
    });
    first.expect("there must be memory for a thread");
    // SAFETY: this only happens once, everything has started, and the timer is free.
    unsafe { threads::run(startup::place_of(cpus::current())) }
}

const NAME: &str = "Alisio kernel";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: &str = match option_env!("ALISIO_COMMIT") {
    Some(id) => id,
    None => "dev",
};

/// What there is to do when nothing runs any more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Nothing,
    /// Somebody has asked for it.
    Restart,
    /// The first program could not even start.
    Failed,
}

/// `first` is the file with the first program, and `others` the archive that it gets. After them
/// are what the clock said when the loader and the kernel started, and what the loader had to tell.
fn first_thread(
    [first, others]: [&'static [u8]; 2],
    [loader_start, kernel_start]: [u64; 2],
    loader_notes: &str,
) -> Next {
    #[cfg(feature = "qemu")]
    selftest::run_with_threads(first, others);

    // Whatever the firmware did to the clock, this is not a reason to stop.
    let since = |start| cpu::timestamp().saturating_sub(start);
    let kernel = since(kernel_start);
    let parts = [loader_start, since(loader_start).saturating_sub(kernel), kernel];
    let [firmware, loader, kernel] = parts.map(time::microseconds);
    println!("measured: firmware {firmware} us, loader {loader} us, kernel {kernel} us");
    let ending = match Program::load("init", first, 0).and_then(|init| init.with_others(others)) {
        Ok(init) => init.run(),
        // Restarting would not help, so this is not a crash.
        Err(e) => {
            println!("ALISIO CANNOT START: \\ALISIO\\INIT.ELF cannot run: {e}");
            println!("Copy the system to the USB drive again.");
            return Next::Failed;
        }
    };
    let (next, plan) = match ending {
        Ending::Exit(0) => (Next::Nothing, "there is nothing else to do"),
        Ending::Exit(RESTART) => (Next::Restart, "the computer restarts"),
        _ => crash::first_program_ended(&ending),
    };
    let [threads, waits] = [threads::waited(), waits::waited()].map(time::microseconds);
    println!("measured: thread lock {threads} us, wait lock {waits} us");
    // Again: a photo of the screen only has the end.
    println!("{loader_notes}");
    println!("{NAME} {VERSION} ({COMMIT}): all went well, and {plan}");
    next
}

/// # Safety
/// `slice` must describe an array of `T` in RAM that nobody writes to any more.
unsafe fn from_loader<T>(slice: PhysSlice) -> &'static [T] {
    if slice.len == 0 {
        return &[];
    }
    // SAFETY: promised by the caller; the loader maps all RAM at `DIRECT_MAP_BASE`.
    unsafe { core::slice::from_raw_parts((DIRECT_MAP_BASE + slice.addr) as *const T, slice.len as usize) }
}
