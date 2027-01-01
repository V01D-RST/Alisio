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

//! Checks requested with `test=<name>` on the command line of test builds.
//!
//! Most are deliberate failures. They prove that the test runner notices failures, that
//! memory protection really works, and that the kernel can report each kind of crash.
//! Reaching the end of [`run`] means that something forbidden went through.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::{asm, naked_asm};
use core::hint::{black_box, spin_loop};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, PAGE_SIZE};
use alisio_abi::crash_log::{CrashLog, Reason, SIZE};
use alisio_abi::probe::NEEDED_BY_DEVICE;
use alisio_arch::apic::LocalApic;
use alisio_arch::port::{CpuPorts, PortIo};
use alisio_arch::{cpu, machine_check};
use alisio_kcore::acpi::{Processor, TIMER_HZ};
use alisio_kcore::cmdline;
use alisio_kcore::cpu::{Cpu, Feature};
use alisio_kcore::iommu::Care;
use alisio_kcore::page_allocator::PageAllocator;
use alisio_kcore::pci::Identity;
use alisio_kcore::protection::{Protection, speculation};

use crate::console::{CONSOLE, println};
use crate::lock::Lock;
use crate::memory::PAGES;
use crate::once::Once;
use crate::stack::Stacks;
use crate::time::{self, AcpiClock};
use crate::{cpus, interrupts, restart};

mod programs;
pub mod stuck;
mod threads;
pub use threads::{INTERRUPTS, pretended_core_type};

/// Name of the test, if there is one.
static TEST: Once<Option<&'static str>> = Once::new();
/// What to pretend about the flaws of the CPU, if anything.
static PROTECTION: Once<Option<&'static str>> = Once::new();

/// Some tests start before [`run`].
pub fn prepare(line: &'static str) {
    TEST.set(cmdline::value(line, "test"));
    PROTECTION.set(cmdline::value(line, "protection"));
}

/// Each computer that runs the tests only needs some of the protections. `protection=all` turns
/// on those that work on this CPU, and `protection=none` turns all of them off.
pub fn pretended_protection(mut protection: Protection, processor: &Cpu) -> Protection {
    let Some(&Some(wanted)) = PROTECTION.get() else { return protection };
    let all = match wanted {
        "all" => true,
        "none" => false,
        _ => panic!("unknown protection {wanted:?}"),
    };
    // `VERW` exists even if it does not clear anything. Without KVM, QEMU ignores registers
    // that it does not know, so this at least proves that nothing is lost on the way. It
    // signs in this leaf.
    let is_emulated = cpu::cpuid(0x4000_0000, 0)[1] == u32::from_le_bytes(*b"TCGT");
    let has_ibrs = all && (is_emulated || processor.has(Feature::Ibrs));
    (protection.hide_kernel, protection.clear_buffers, protection.barrier) = (all, all, has_ibrs);
    protection.in_kernel = if has_ibrs { speculation::IBRS } else { 0 };
    protection.in_programs = 0;
    protection
}

fn is_running(test: &str) -> bool {
    TEST.get() == Some(&Some(test))
}

/// How many times devices have interrupted.
pub static FROM_DEVICES: AtomicUsize = AtomicUsize::new(0);

/// How many times the IOMMU has told something.
pub static FAULTS: AtomicUsize = AtomicUsize::new(0);

/// What a device does with what is written in its configuration. One that is broken goes on using the RAM.
pub fn disobeyed(offset: u16, value: u32) -> u32 {
    const COMMAND: u16 = 4;
    let tests = ["that-does-not-stop", "that-is-contained", "with-needs"];
    let is_broken =
        |test: &str| test.strip_prefix("program-device-").is_some_and(|rest| tests.contains(&rest));
    let is_broken = offset == COMMAND && TEST.get().copied().flatten().is_some_and(is_broken);
    if is_broken { value | alisio_kcore::pci::COMMAND_MASTER } else { value }
}

/// What the firmware says that a device always needs. It is right once, and the other time that is the memory
/// of the kernel.
pub fn add_needs(mut care: Care, identity: Identity) -> Care {
    if identity.vendor == 0x1234 && is_running("program-device-with-needs") {
        care.reserved.extend([NEEDED_BY_DEVICE, 32 << 20..33 << 20]);
    }
    care
}

/// Mistakes of the firmware: a processor that does not exist, and another one repeated.
pub fn wrong_processors() -> impl Iterator<Item = Processor> {
    let wrong = [Processor { uid: 200, apic_id: 200 }, Processor { uid: 201, apic_id: 1 }];
    wrong.into_iter().filter(|_| is_running("missing-cpu"))
}

/// The virtual firmware does not use the sensor, unlike that of some laptops.
pub fn use_thermal_sensor(apic: &LocalApic) {
    if is_running("thermal-sensor") {
        // SAFETY: the sensor of a virtual machine never says anything.
        unsafe { apic.leave_thermal_sensor_to_firmware() };
    }
}

/// Changes the clock of a CPU that is starting, as some firmware does by mistake.
pub fn disturb_clock() {
    let this = cpus::current();
    if this.number == 2 {
        assert!(!is_running("crash-while-starting"), "requested while starting");
        if is_running("stack-overflow-while-starting") {
            recurse(0);
        }
    }
    let can_change = this.processor.get().is_some_and(|p| p.has(Feature::TscAdjust));
    if is_running("slow-clock") && this.number == 2 && can_change {
        // SAFETY: the CPU has the register, and it is not using its clock yet.
        unsafe { cpu::set_clock_adjustment(cpu::clock_adjustment().wrapping_sub(1 << 32)) };
        println!("self-test: the clock of CPU 2 was changed");
    }
}

/// What a CPU says that its clock is, right or wrong.
pub fn wrong_time(time: u64) -> u64 {
    if is_running("wrong-clock") && cpus::current().number == 2 { time + (1 << 32) } else { time }
}

/// A mistake while showing the codes with the log.
pub fn break_codes() {
    assert!(!is_running("broken-codes"), "requested while showing the codes");
}

/// Restarts leaving in the places for the log what firmware could leave, and two logs that are not
/// the same.
fn leave_damaged_logs(info: &BootInfo) {
    let mut places = info.crash_logs.map(|place| {
        assert_eq!(place.len, SIZE as u64);
        // SAFETY: RAM in the direct map that nobody uses until the log is sealed.
        unsafe { core::slice::from_raw_parts_mut((DIRECT_MAP_BASE + place.addr) as *mut u8, SIZE) }
    });
    for (i, place) in places.iter_mut().enumerate() {
        let mut log = CrashLog::new(place).unwrap();
        log.append(if i == 2 { b"Alisio kernel, second log\n" } else { b"Alisio kernel, first log\n" });
        log.seal(Reason::Crash);
    }
    places[0][100] ^= 1; // after the text: it does not matter
    places[1][30] ^= 1;
    places[3].fill(0);
    places[4].fill(0x5a);
    cpu::write_back_caches();
    restart::prepared().expect("QEMU can restart").after_delay();
}

/// Tests of the first CPU, before it runs threads.
pub fn run(info: &BootInfo, acpi_clock: Option<AcpiClock>) {
    let Some(&Some(test)) = TEST.get() else { return };
    println!("self-test: {test}");
    let first = Stacks::of_first_cpu();
    match test {
        "all-memory" => {
            return use_all_memory(PAGES.lock().as_mut().unwrap());
        }
        "deadlock" => {
            let lock = Lock::new(());
            let _first = lock.lock();
            let _second = lock.lock();
        }
        "heap" => return use_heap(),
        "out-of-memory" => loop {
            // Without `black_box`, the compiler may leave out memory that nobody uses.
            core::mem::forget(black_box(Vec::<u8>::with_capacity(1 << 20)));
        },
        "lower-half" => return check_lower_half(),
        "timer" => return count_ticks(&acpi_clock.expect("QEMU has one")),
        "late-timer" => {
            // All CPUs have already checked theirs.
            assert!(LATE.load(Ordering::Relaxed) >= 10 + 2 * (cpus::working().count() - 1));
            println!("self-test: a late timer is not a broken one");
            return;
        }
        "damaged-logs" => leave_damaged_logs(info),
        "interrupted-registers" => return keep_registers_through_interrupts(),
        "interrupted-heap" => return use_heap_from_interrupts(),
        "noisy-devices" => return silence_what_the_firmware_left(),
        "unexpected-interrupt" => {
            // SAFETY: every vector has a handler that returns.
            unsafe { asm!("int 0x40", "int 0xfe") };
            assert_eq!(interrupts::UNEXPECTED.load(Ordering::Relaxed), 2);
            return;
        }
        "external-nmi" => {
            println!("self-test: waiting for the hardware");
            cpu::halt_forever();
        }
        "panic" | "broken-codes" => panic!("requested on the command line"),
        "stack-guard" => write_to((first.main.start - 1) as *mut u8),
        "busy-screen" => {
            let _console = CONSOLE.lock();
            panic!("while the screen was in use");
        }
        "stack-overflow" => {
            recurse(0);
        }
        "registers" => crash_with_known_registers(),
        "nmi" => crash_without_a_stack(),
        // SAFETY: as in `crash_without_a_stack`.
        "machine-check" => unsafe { asm!("xor esp, esp", "int 18", options(noreturn)) },
        "corrected-error" => {
            println!("self-test: waiting for the hardware");
            while machine_check::errors().next().is_none() {
                core::hint::spin_loop();
            }
            // SAFETY: the exception has a handler.
            unsafe { machine_check::enable(|error| println!("self-test: {error}")) };
            assert_eq!(machine_check::errors().count(), 0);
            return;
        }
        "hardware-error" => {
            // SAFETY: the exception has a handler. Without the first call, this would only
            // prove that the firmware had enabled everything.
            unsafe {
                machine_check::disable();
                machine_check::enable(|_| ());
            }
            println!("self-test: waiting for the hardware");
            cpu::halt_forever();
        }
        "write-code" => write_to(crate::kernel_main as *const () as *mut u8),
        "code-alias" => write_to((DIRECT_MAP_BASE + info.kernel_image.addr) as *mut u8),
        "emergency-guard" => write_to((first.emergency[1].start - 1) as *mut u8),
        "write-constant" => write_to(test_constant()),
        "null" => write_to(core::ptr::null_mut()),
        "execute-data" => {
            // SAFETY: jumps to a `ret` on the unused end of the stack. If data could be
            // executed it would simply return here.
            unsafe {
                let code = first.main.start as *mut u8;
                code.write_volatile(0xc3);
                asm!("call {}", in(reg) code, clobber_abi("sysv64"));
            }
        }
        _ => return NEEDS_THREADS.store(true, Ordering::Relaxed),
    }
    panic!("memory protection is missing: {test}");
}

/// Whether [`run`] did not know the test.
static NEEDS_THREADS: AtomicBool = AtomicBool::new(false);

/// The rest of the tests, in the first thread. `program` is the file with the first program,
/// which is a special one for some of them, and `others` the archive that it gets.
pub fn run_with_threads(program: &'static [u8], others: &'static [u8]) {
    if let Some(Some(test)) = TEST.get()
        && NEEDS_THREADS.load(Ordering::Relaxed)
    {
        match test.strip_prefix("program-") {
            Some(test) => programs::run(test, program, others),
            None => threads::run(test),
        }
    }
}

/// Neither returns, because the kernel stops. Without a valid stack this only works if the
/// CPU switches to an emergency one.
fn crash_without_a_stack() {
    // SAFETY: nothing continues after this.
    unsafe { asm!("xor esp, esp", "int 2", options(noreturn)) }
}

/// Takes every free page and writes its own address on it, at both ends, and the address of
/// the page before. If any page were handed out twice, or were not really memory, the way
/// back would not lead through all of them.
fn use_all_memory(pages: &mut PageAllocator) {
    const LAST_WORD: usize = PAGE_SIZE as usize / 8 - 1;
    let page_at = |address: u64| (DIRECT_MAP_BASE + address) as *mut u64;
    let total = pages.free_pages();
    let mut previous = 0;
    while let Some(address) = pages.allocate(0) {
        let page = page_at(address);
        // SAFETY: the page is RAM, in the direct map, and has just been given to us.
        unsafe {
            page.write_volatile(address);
            page.add(1).write_volatile(previous);
            page.add(LAST_WORD).write_volatile(!address);
        }
        previous = address;
    }
    assert_eq!(pages.free_pages(), 0);
    let mut count = 0;
    while previous != 0 {
        let page = page_at(previous);
        // SAFETY: as above; it is not freed until it has been read.
        let (first, next, last) = unsafe {
            (page.read_volatile(), page.add(1).read_volatile(), page.add(LAST_WORD).read_volatile())
        };
        assert_eq!((first, last), (previous, !previous), "the page at {previous:#x} changed");
        pages.free(previous, 0).expect("it was allocated");
        previous = next;
        count += 1;
    }
    assert_eq!((count, pages.free_pages()), (total, total));
    println!("self-test: used and freed {count} pages");
}

fn use_heap() {
    let mut squares: BTreeMap<u32, Box<String>> = BTreeMap::new();
    for i in 0..10_000 {
        squares.insert(i, Box::new(format!("{i} squared is {}", i * i)));
    }
    squares.retain(|i, _| i % 3 == 0);
    assert_eq!((squares.len(), squares[&9_999].as_str()), (3334, "9999 squared is 99980001"));
    drop(squares);
    println!("self-test: collections work");

    let free_pages = || PAGES.lock().as_ref().unwrap().free_pages();
    let before = free_pages();
    let mut blocks: Vec<Vec<usize>> = Vec::with_capacity(1 << 15);
    // Large blocks first, and then smaller ones to use what is left.
    for size in [2 << 20, 64 << 10, 4 << 10, 512, 16] {
        loop {
            let mut block = Vec::new();
            if block.try_reserve_exact(size / 8).is_err() {
                break;
            }
            assert!(blocks.len() < blocks.capacity(), "growing the list needs memory too");
            block.resize(size / 8, blocks.len());
            blocks.push(block);
        }
    }
    let count = blocks.len();
    assert_eq!(free_pages(), 0, "some pages were never used");
    assert!(blocks.iter().enumerate().all(|(i, block)| block.iter().all(|word| *word == i)));
    drop(blocks);
    // The heap keeps a few blocks to go faster.
    assert!(before - free_pages() < 64, "{before} pages before, {} after", free_pages());
    println!("self-test: ran out of memory with {count} blocks, and got it all back");
}

/// Programs will live there. Nothing of the kernel's or the loader's may be left.
fn check_lower_half() {
    let root = (DIRECT_MAP_BASE + cpu::page_tables()) as *const [u64; 256];
    // SAFETY: the CPU is using this table, which is in the direct map. Its first half, 256
    // entries, is for the lower half of the addresses (Intel SDM vol. 3A, 5.5.4).
    let entries = unsafe { root.read_volatile() };
    assert_eq!(entries, [0; 256]);
    println!("self-test: the lower half is empty");
}

/// The chipset's clock says how long it really was.
fn count_ticks(clock: &AcpiClock) {
    const MS: u32 = TIMER_HZ / 1000;
    // If the host stops this CPU between both, the difference stays for ever.
    let start = loop {
        let start = clock.read();
        time::start_ticks(1000);
        if clock.ticks_since(start) < MS / 2 {
            break start;
        }
    };
    loop {
        let ticks = time::ticks();
        let elapsed = clock.ticks_since(start);
        let expected = u64::from(elapsed) * 1000 / u64::from(TIMER_HZ);
        // A busy virtual machine receives some ticks late, but none is lost. If the timer
        // were a little too fast or too slow, waiting longer would not help.
        if elapsed > 500 * MS && ticks.abs_diff(expected) <= 1 {
            println!("self-test: {ticks} ticks of 1 ms in {expected} ms");
            break;
        }
        assert!(elapsed < 4000 * MS, "{ticks} ticks of 1 ms in {expected} ms");
    }
    // The count is also right if ticks always come late, two by two. A busy computer can
    // delay any of them, but not all.
    let first_tick = |_| {
        let start = clock.read();
        time::start_ticks(1000);
        while time::ticks() == 0 {
            spin_loop();
        }
        clock.ticks_since(start)
    };
    let fastest = (0..100).map(first_tick).min().expect("there are several") * 1000 / MS;
    time::stop_ticks();
    assert!((999..1500).contains(&fastest), "the first tick takes {fastest} us at least");
    println!("self-test: the timer is right, the fastest tick took {fastest} us");
}

/// Sets up the timer of the original PC to interrupt, as some firmware does, and checks that
/// silencing the devices is enough.
fn silence_what_the_firmware_left() {
    let interrupts_in_50_ms = || {
        let before = interrupts::UNEXPECTED.load(Ordering::Relaxed);
        time::start_ticks(1000);
        while time::ticks() < 50 {
            spin_loop();
        }
        time::stop_ticks();
        interrupts::UNEXPECTED.load(Ordering::Relaxed) - before
    };
    // SAFETY: ring 0, and nothing else uses these devices.
    let ports = unsafe { CpuPorts::new() };
    // Taken out of the lock: while it is held, there are no interrupts.
    let mut devices = interrupts::DEVICES.lock().take().expect("interrupts have started");
    // Counter 0 as a rate generator, about 1000 times per second (Intel 334659, vol. 2,
    // 26.1). It is connected to input 2 of the I/O APIC, as the ACPI tables of QEMU say.
    ports.write_u8(0x43, 0b0011_0100);
    ports.write_u8(0x40, 1193u16.to_le_bytes()[0]);
    ports.write_u8(0x40, 1193u16.to_le_bytes()[1]);
    // The legacy controllers, through their masks (32.1.7 and 32.1.14).
    ports.write_u8(0x21, 0);
    ports.write_u8(0xa1, 0);
    // SAFETY: every vector has a handler.
    assert!(unsafe { devices.io_apics[0].1.start(2, 0x40) });
    let noisy = interrupts_in_50_ms();
    assert!(noisy > 10, "only {noisy}: this test proves nothing");
    devices.silence();
    let _ = interrupts_in_50_ms(); // one could be on its way
    assert_eq!(interrupts_in_50_ms(), 0);
    assert_eq!((ports.read_u8(0x21), ports.read_u8(0xa1)), (0xff, 0xff));
    // The keyboard needs them later.
    *interrupts::DEVICES.lock() = Some(devices);
    println!("self-test: {noisy} interrupts from a device, and none after silencing it");
}

/// Interrupts must be invisible to whatever they interrupt.
fn keep_registers_through_interrupts() {
    time::start_ticks(100);
    let before = time::ticks();
    let mut rounds = 0u64;
    while time::ticks() < before + 500 {
        // SAFETY: restores the registers that a function must not change.
        let changed: u64 = unsafe { hold_registers() };
        assert_eq!(changed, 0, "after {rounds} rounds");
        rounds += 1;
    }
    time::stop_ticks();
    println!("self-test: the registers survived more than 500 interrupts");
}

/// Fills the registers, waits a little and returns 0 if each one still has its own value. RAX
/// counts the time, and R15 checks that count.
#[unsafe(naked)]
unsafe extern "sysv64" fn hold_registers() -> u64 {
    naked_asm!(
        ".irp saved, rbp, rbx, r12, r13, r14, r15",
        "pushq %\\saved",
        ".endr",
        "movabsq $0x1111111111111111, %rbx",
        ".set number, 1",
        ".irp register, rcx, rdx, rsi, rdi, rbp, r8, r9, r10, r11, r12, r13, r14, r15",
        "leaq number(%rbx), %\\register",
        ".set number, number + 1",
        ".endr",
        "movl $20000, %eax",
        "stc",
        "2:",
        "leaq 1(%r15), %r15",
        "decl %eax", // both leave the carry flag alone
        "jnz 2b",
        "setnc %al", // from here on, RAX gathers the differences
        "leaq -20000(%r15), %r15",
        ".set number, 1",
        ".irp register, rcx, rdx, rsi, rdi, rbp, r8, r9, r10, r11, r12, r13, r14, r15",
        "subq %rbx, %\\register",
        "xorq $number, %\\register",
        "orq %\\register, %rax",
        ".set number, number + 1",
        ".endr",
        "movabsq $0x1111111111111111, %rcx",
        "xorq %rcx, %rbx",
        "orq %rbx, %rax",
        ".irp saved, r15, r14, r13, r12, rbx, rbp",
        "popq %\\saved",
        ".endr",
        "ret",
        options(att_syntax),
    )
}

/// Whether [`on_tick`] uses the heap.
static ALLOCATE: AtomicBool = AtomicBool::new(false);

/// How many times the timer has been late on purpose.
static LATE: AtomicUsize = AtomicUsize::new(0);

/// Runs inside the interrupt of the timer.
pub fn on_tick() {
    // Not for long: on a real CPU, the next one would always be waiting, and nothing else would run.
    if is_running("late-timer") && time::ticks() <= 10 {
        LATE.fetch_add(1, Ordering::Relaxed);
        time::wait(150_000);
    }
    if is_running("dead-timer") {
        time::stop_ticks();
    }
    if ALLOCATE.load(Ordering::Relaxed) {
        drop(black_box(Box::new([0u8; 100])));
    }
}

/// The interrupted code is in the middle of using the heap most of the time.
fn use_heap_from_interrupts() {
    ALLOCATE.store(true, Ordering::Relaxed);
    time::start_ticks(100);
    let mut text = String::new();
    while time::ticks() < 2000 {
        text = format!("{} and {}", time::ticks(), text.len());
        black_box(Vec::<u64>::with_capacity(text.len()));
    }
    time::stop_ticks();
    ALLOCATE.store(false, Ordering::Relaxed);
    println!("self-test: more than 2000 interrupts used the heap");
}

fn write_to(address: *mut u8) {
    // SAFETY: not safe by design, the access must fault. `mov` is used directly so that the
    // compiler cannot assume anything about the address. If it does not fault we panic next.
    unsafe { asm!("mov byte ptr [{}], 0", in(reg) address, options(nostack, preserves_flags)) };
}

#[expect(unconditional_recursion, reason = "running out of stack is the point")]
fn recurse(depth: u64) -> u64 {
    core::hint::black_box(recurse(core::hint::black_box(depth) + 1)) + 1
}

#[unsafe(naked)]
extern "sysv64" fn crash_with_known_registers() -> ! {
    naked_asm!(
        "movabs rax, 0x1010101010101010",
        "movabs rbx, 0x1111111111111111",
        "movabs rcx, 0x1212121212121212",
        "movabs rdx, 0x1313131313131313",
        "movabs rsi, 0x1414141414141414",
        "movabs rdi, 0x1515151515151515",
        "movabs rbp, 0x1616161616161616",
        "movabs r8,  0x1717171717171717",
        "movabs r9,  0x1818181818181818",
        "movabs r10, 0x1919191919191919",
        "movabs r11, 0x1a1a1a1a1a1a1a1a",
        "movabs r12, 0x1b1b1b1b1b1b1b1b",
        "movabs r13, 0x1c1c1c1c1c1c1c1c",
        "movabs r14, 0x1d1d1d1d1d1d1d1d",
        "movabs r15, 0x1e1e1e1e1e1e1e1e",
        "ud2",
    )
}

fn test_constant() -> *mut u8 {
    static CONSTANT: [u8; 16] = *b"read-only data..";
    CONSTANT.as_ptr().cast_mut()
}

/// Until somebody presses a key after looking. No program can be driving the keyboard, which the firmware or
/// the last of them left on.
fn show_the_screen() {
    use alisio_kcore::keyboard_controller::Port;
    println!("self-test: waiting for a picture of the screen");
    // SAFETY: ring 0, and nobody else uses these.
    let ports = unsafe { CpuPorts::new() };
    // The computer always restarts or ends if this waits for too long: the test has a limit.
    while ports.read_u8(Port::Command.number()) & 1 == 0 {
        crate::threads::sleep(1000);
    }
    ports.read_u8(Port::Data.number());
}
