//! Checks requested with `test=<name>` on the command line of test builds.
//!
//! Most are deliberate failures. They prove that the test runner notices failures, that
//! memory protection really works, and that the kernel can report each kind of crash.
//! Reaching the end of [`run`] means that something forbidden went through.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::{asm, naked_asm};
use core::fmt;
use core::hint::{black_box, spin_loop};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, PAGE_SIZE};
use alisio_arch::apic::LocalApic;
use alisio_arch::port::{CpuPorts, PortIo};
use alisio_arch::{cpu, machine_check};
use alisio_kcore::acpi::{Processor, TIMER_HZ};
use alisio_kcore::cmdline;
use alisio_kcore::cpu::Feature;
use alisio_kcore::page_allocator::PageAllocator;

use crate::console::{CONSOLE, println};
use crate::lock::Lock;
use crate::memory::PAGES;
use crate::once::Once;
use crate::stack::Stacks;
use crate::time::{self, AcpiClock};
use crate::{cpus, interrupts};

/// Name of the test, if there is one.
static TEST: Once<Option<&'static str>> = Once::new();

/// Some tests start before [`run`].
pub fn prepare(line: &'static str) {
    TEST.set(cmdline::value(line, "test"));
}

fn is_running(test: &str) -> bool {
    TEST.get() == Some(&Some(test))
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
    assert!(!is_running("crash-while-starting") || this.number != 2, "requested while starting");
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

pub fn run(info: &BootInfo, acpi_clock: Option<AcpiClock>) {
    let Some(&Some(test)) = TEST.get() else { return };
    println!("self-test: {test}");
    let first = Stacks::of_first_cpu();
    match test {
        "all-memory" => {
            return use_all_memory(PAGES.lock().as_mut().unwrap());
        }
        "cpus" | "missing-cpu" | "slow-clock" | "wrong-clock" => return share_work(),
        "thermal-sensor" => {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            cpus::run_on_all(|| {
                if interrupts::local_apic().unwrap().firmware_has_thermal_sensor() {
                    COUNT.fetch_add(1, Ordering::Relaxed);
                }
            });
            let count = COUNT.load(Ordering::Relaxed);
            return println!("self-test: the firmware has the thermal sensors of {count} CPUs");
        }
        "crash-elsewhere" => run_on(2, || panic!("requested on another CPU")),
        "stack-overflow-elsewhere" => run_on(2, || {
            recurse(0);
        }),
        "nmi-elsewhere" => run_on(2, crash_without_a_stack),
        "crash-while-busy" => crash_while_the_others_are_busy(),
        "crash-everywhere" => cpus::run_on_all(|| {
            meet();
            panic!("all at once");
        }),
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
        "panic" => panic!("requested on the command line"),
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
        _ => panic!("unknown self-test {test:?}"),
    }
    panic!("memory protection is missing: {test}");
}

/// Neither returns, because the kernel stops. Without a valid stack this only works if the
/// CPU switches to an emergency one.
fn crash_without_a_stack() {
    // SAFETY: nothing continues after this.
    unsafe { asm!("xor esp, esp", "int 2", options(noreturn)) }
}

/// Runs `job` on one CPU.
fn run_on(number: usize, job: fn()) {
    static JOB: Lock<(usize, fn())> = Lock::new((0, || ()));
    *JOB.lock() = (number, job);
    cpus::run_on_all(|| {
        let (number, job) = *JOB.lock();
        if cpus::current().number == number {
            job();
        }
    });
}

/// Waits until all the CPUs are here, to do something at the same time.
fn meet() {
    static ARRIVED: AtomicUsize = AtomicUsize::new(0);
    let cpus = cpus::working().count();
    let round = ARRIVED.fetch_add(1, Ordering::SeqCst) / cpus;
    while ARRIVED.load(Ordering::SeqCst) < (round + 1) * cpus {
        spin_loop();
    }
}

/// All the CPUs use at once everything that they share. Mistakes would only show sometimes,
/// so each part is repeated many times.
fn share_work() {
    static VISITS: Lock<Vec<usize>> = Lock::new(Vec::new());
    let cpus = cpus::working().count();
    // Each job runs once on each CPU, which knows its own number.
    for _ in 0..100 {
        cpus::run_on_all(|| VISITS.lock().push(cpus::current().number));
        let mut visits = core::mem::take(&mut *VISITS.lock());
        visits.sort_unstable();
        assert!(visits.iter().copied().eq(cpus::working().map(|cpu| cpu.number)), "{visits:?}");
    }

    /// Reading and writing apart loses changes if two CPUs do it at once.
    static COUNT: Lock<u64> = Lock::new(0);
    const TIMES: u64 = 20_000;
    cpus::run_on_all(|| {
        meet();
        for _ in 0..TIMES {
            let mut count = COUNT.lock();
            *count = black_box(*count) + 1;
        }
    });
    assert_eq!(*COUNT.lock(), TIMES * cpus as u64);

    let free_pages = || PAGES.lock().as_ref().unwrap().free_pages();
    let before = free_pages();
    cpus::run_on_all(|| {
        meet();
        let number = cpus::current().number;
        let mut blocks: Vec<Vec<usize>> = Vec::new();
        for i in 0..5000 {
            // From 8 bytes to 32 KiB, so that the pages change hands too.
            let block = black_box(vec![number << 32 | i; 1 << (i % 13)]);
            if i % 3 == 0 {
                let old = i / 3 % 32;
                if old < blocks.len() {
                    blocks[old] = block;
                } else {
                    blocks.push(block);
                }
            }
            for block in &blocks {
                assert!(block[0] >> 32 == number && block[0] == block[block.len() - 1]);
            }
        }
    });
    // The heap keeps a few blocks to go faster.
    assert!(before.abs_diff(free_pages()) < 64 * cpus as u64, "{before} pages before, {}", free_pages());

    // Each CPU has its own timer, and its messages do not mix with the others'.
    cpus::run_on_all(|| {
        meet();
        let start = cpu::timestamp();
        time::start_ticks(500);
        while time::ticks() < 50 {
            spin_loop();
        }
        time::stop_ticks();
        let ticks = cpu::timestamp() - start;
        for line in 0..5 {
            println!("self-test: line {line} of CPU {}, after {ticks} clock ticks.", cpus::current().number);
        }
    });
    println!("self-test: {cpus} CPUs shared the work");
}

/// The report has to come out whole, and the others must really stop.
fn crash_while_the_others_are_busy() {
    static PROGRESS: AtomicU64 = AtomicU64::new(0);

    struct Others;
    impl fmt::Display for Others {
        /// This runs in the middle of the report.
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            let before = PROGRESS.load(Ordering::Relaxed);
            time::wait(20_000);
            let after = PROGRESS.load(Ordering::Relaxed);
            f.write_str(if before == after { "the other CPUs have stopped" } else { "they still run" })
        }
    }

    cpus::run_on_all(|| {
        meet();
        let number = cpus::current().number;
        if number == 0 {
            time::wait(50_000);
            assert!(PROGRESS.load(Ordering::Relaxed) > 0, "this test proves nothing");
            panic!("{Others}");
        }
        loop {
            PROGRESS.fetch_add(1, Ordering::Relaxed);
            match number {
                1 => println!("self-test: CPU 1 does not stop talking"),
                2 => drop(black_box(vec![0u8; 5000])),
                _ => drop(PAGES.lock()),
            }
        }
    });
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
    let start = clock.read();
    time::start_ticks(1000);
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
    unsafe { devices.io_apics[0].unmask(2, 0x40) };
    let noisy = interrupts_in_50_ms();
    assert!(noisy > 10, "only {noisy}: this test proves nothing");
    devices.silence();
    let _ = interrupts_in_50_ms(); // one could be on its way
    assert_eq!(interrupts_in_50_ms(), 0);
    assert_eq!((ports.read_u8(0x21), ports.read_u8(0xa1)), (0xff, 0xff));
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

/// Fills the registers, waits a little and returns 0 if each one still has its own value.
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
        "decl %eax", // leaves the carry flag alone
        "jnz 2b",
        "setnc %al", // from here on, RAX gathers the differences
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

/// Runs inside the interrupt of the timer.
pub fn on_tick() {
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
