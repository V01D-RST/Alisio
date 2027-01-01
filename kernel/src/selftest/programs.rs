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

//! Tests of what programs can do, and above all of what they cannot. The program is
//! `user/src/bin/probe`, but some tests write their own code over it.

use alloc::boxed::Box;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::arch::asm;
use core::cell::Cell;
use core::hint::black_box;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_abi::boot::{DIRECT_MAP_BASE, KERNEL_BASE, PAGE_SIZE};
use alisio_abi::probe::*;
use alisio_abi::program::{ADDRESSES, EXIT, Error, RESTART, Rights, STACK_END, STACK_SIZE, Status};
use alisio_arch::cpu;
use alisio_kcore::cpu::Feature;
use alisio_kcore::exception::Exception;
use alisio_kcore::scheduler::Importance::Normal;
use alisio_paging::{LARGE_PAGE_SIZE, Page, find, for_each_page};

use super::threads::pages_left;
use super::{FAULTS, FROM_DEVICES};
use crate::accounts;
use crate::console::println;
use crate::devices::Device;
use crate::groups::OpenGroup;
use crate::memory::{self, ONLY_FOR_KERNEL, PAGES, Room, direct_map};
use crate::process::Ending;
use crate::program::{LoadError, Program};
use crate::space::{self, Memory, Space, WhenCloned};
use crate::threads::{self, Handle};
use crate::{cpus, crash, time};

pub fn run(test: &str, file: &'static [u8], others: &'static [u8]) {
    let test = match test {
        "failures" => return failures(file, others),
        "services" => return services(file, others, 0),
        "deaf-service" => return services(file, others, 1),
        "absent-services" => return services(file, others, 2),
        "console" => return services(file, others, 3),
        "console-that-fails" => return services(file, others, 4),
        "family" => return services(file, others, 5),
        "requests" => return services(file, others, 6),
        "finders" => return services(file, others, 7),
        "usb" => return services(file, others, 8),
        "disks" => return services(file, others, 9),
        "quiet-services" => return services(file, others, 10),
        "restarts" => return restarts(file, others),
        "devices" => return devices(file, others),
        "device-services" => return drivers(file, others, 2),
        "device-mistakes" => return drivers(file, others, 4),
        "device-services-with-mistakes" => return drivers(file, others, 5),
        // Nobody can drive it a second time.
        "device-that-is-contained" => return drive(file, others, 6),
        "device-with-needs" => {
            // It goes on after its driver has ended.
            drive(file, others, 7);
            threads::sleep(500_000);
            assert_eq!(FAULTS.load(Ordering::Relaxed), 0);
            return println!("self-test: nothing that a device needed was blocked");
        }
        "devices-built-in" => {
            drivers(file, others, 9);
            return super::show_the_screen();
        }
        "device-screen-in-a-crash" => return drive(file, others, 10),
        "device-behind-an-old-bridge" => return drivers(file, others, 8),
        "device-that-does-not-stop" => return drive(file, others, 1),
        "calls" => calls,
        "registers" => registers,
        "faults" => faults,
        "reach" => reach,
        "memory" => memory,
        "smap" => |file| touch(file, false),
        "smep" => |file| touch(file, true),
        "interrupted" => wait_for_the_hardware,
        "objects" => objects,
        "random" => random,
        "remove" => remove,
        "hoard" => hoard,
        "storm" => storm,
        "waits" => waits,
        "messages" => messages,
        "guests" => guests,
        "clones" => clones,
        "groups" => groups,
        "load" => load_waits,
        "loans" => |file| expect_success(load(file, LOANS, cpus::working().count() as u64).run()),
        "space" => space_at_once,
        _ => panic!("unknown self-test of programs {test:?}"),
    };
    test(file);
}

/// What comes from the hardware finds the CPU in the program, because the kernel does not run
/// again: there are no other threads, nor other CPUs, and its timer is off.
fn wait_for_the_hardware(file: &'static [u8]) {
    let program = load(file, HARDWARE, 0);
    threads::sleep(1000); // so that the timer has just been set
    time::set_alarm(None);
    expect_success(program.run());
}

/// The whole system starts and ends again and again, as somebody asks for it each time. What only goes wrong
/// once in a while, goes wrong here.
fn restarts(init: &'static [u8], others: &'static [u8]) {
    const TIMES: usize = 10;
    without_leaks(TIMES - 1, || {
        let init = Program::load("init", init, 0).and_then(|init| init.with_others(others));
        let ending = init.expect("there is memory, and the file is right").run();
        assert!(matches!(ending, Ending::Exit(RESTART)), "the system {ending}");
    });
    println!("self-test: the system has started and ended {TIMES} times, and left nothing behind");
}

fn load(file: &[u8], what: u64, detail: u64) -> Program {
    let number = what | detail << DETAIL_SHIFT;
    Program::load("probe", file, number).expect("there is memory, and the file is right")
}

fn expect_success(ending: Ending) {
    assert!(matches!(ending, Ending::Exit(0)), "the program {ending}");
}

fn free_pages() -> u64 {
    PAGES.lock().as_ref().unwrap().free_pages()
}

/// Runs several programs at once in each CPU.
fn at_once(file: &'static [u8], per_cpu: u64, what: u64) {
    all_at_once(per_cpu, move |detail| expect_success(load(file, what, detail).run()));
}

/// The same for anything that takes a number, from 1.
fn all_at_once(per_cpu: u64, job: impl Fn(u64) + Copy + Send + 'static) {
    let count = cpus::working().count() as u64 * per_cpu;
    let start = |number| threads::spawn(Normal, move || job(number)).expect("there is memory");
    let threads: Vec<_> = (1..=count).map(start).collect();
    threads.into_iter().for_each(Handle::join);
}

fn calls(file: &'static [u8]) {
    expect_success(load(file, CALLS, 0).run());
    println!("self-test: every wrong call got its answer");
}

fn registers(file: &'static [u8]) {
    at_once(file, 3, REGISTERS);
    println!("self-test: no program noticed the others nor the kernel");
    at_once(file, 2, STACKS);
    println!("self-test: the kernel never uses the stack of a program");
}

/// Runs machine code instead of the program, with a number in RBX. If it reaches the end, the
/// program ends with [`SURVIVED`].
fn run_code(file: &[u8], code: &[u8], detail: u64) -> Ending {
    const END: [u8; 12] = [0xbf, SURVIVED as u8, 0, 0, 0, 0xb8, EXIT as u8, 0, 0, 0, 0x0f, 0x05]; // mov edi; mov eax; syscall
    let mut program = load(file, HELLO, 0);
    program.registers.rbx = detail;
    let start = program.registers.rip;
    program.space.fill(start, code).expect("the program has code there");
    program.space.fill(start + code.len() as u64, &END).expect("it is larger than this");
    program.run()
}

const SURVIVED: u32 = 77;

const READ: &[u8] = &[0x8a, 0x03]; // mov al, [rbx]
const WRITE: &[u8] = &[0x88, 0x03]; // mov [rbx], al
const JUMP: &[u8] = &[0xff, 0xe3]; // jmp rbx

const INVALID: u64 = 6;
const PROTECTION: u64 = 13;
const PAGE_FAULT: u64 = 14;

/// What a program cannot do: name, code, vector and error code.
const FORBIDDEN: &[(&str, &[u8], u64, u64)] = &[
    ("hlt", &[0xf4], PROTECTION, 0),
    ("cli", &[0xfa], PROTECTION, 0),
    ("sti", &[0xfb], PROTECTION, 0),
    ("in al, dx", &[0xec], PROTECTION, 0),
    ("out dx, al", &[0xee], PROTECTION, 0),
    ("mov rax, cr0", &[0x0f, 0x20, 0xc0], PROTECTION, 0),
    ("mov rax, cr3", &[0x0f, 0x20, 0xd8], PROTECTION, 0),
    ("mov cr3, rax", &[0x0f, 0x22, 0xd8], PROTECTION, 0),
    ("mov cr4, rax", &[0x0f, 0x22, 0xe0], PROTECTION, 0),
    ("mov dr0, rax", &[0x0f, 0x23, 0xc0], PROTECTION, 0),
    ("rdmsr", &[0x0f, 0x32], PROTECTION, 0),
    ("wrmsr", &[0x0f, 0x30], PROTECTION, 0),
    ("rdpmc", &[0x0f, 0x33], PROTECTION, 0),
    ("xsetbv", &[0x0f, 0x01, 0xd1], PROTECTION, 0),
    ("swapgs", &[0x0f, 0x01, 0xf8], PROTECTION, 0),
    ("lgdt [rsp]", &[0x0f, 0x01, 0x14, 0x24], PROTECTION, 0),
    ("lidt [rsp]", &[0x0f, 0x01, 0x1c, 0x24], PROTECTION, 0),
    ("lldt ax", &[0x0f, 0x00, 0xd0], PROTECTION, 0),
    ("ltr ax", &[0x0f, 0x00, 0xd8], PROTECTION, 0),
    ("invlpg [rsp]", &[0x0f, 0x01, 0x3c, 0x24], PROTECTION, 0),
    ("wbinvd", &[0x0f, 0x09], PROTECTION, 0),
    ("clts", &[0x0f, 0x06], PROTECTION, 0),
    ("sysretq", &[0x48, 0x0f, 0x07], PROTECTION, 0),
    // The error code has the number of the interrupt, and which table it is in (7.13).
    ("int 2", &[0xcd, 2], PROTECTION, 2 << 3 | 2),
    ("int 8", &[0xcd, 8], PROTECTION, 8 << 3 | 2),
    ("int 0x80", &[0xcd, 0x80], PROTECTION, 0x80 << 3 | 2),
    ("int 0xf0", &[0xcd, 0xf0], PROTECTION, 0xf0 << 3 | 2),
    ("int3", &[0xcc], PROTECTION, 3 << 3 | 2),
    ("ud2", &[0x0f, 0x0b], INVALID, 0),
    ("xor ecx, ecx; div ecx", &[0x31, 0xc9, 0xf7, 0xf1], 0, 0),
    // One instruction at a time.
    (
        "pushfq; or dword ptr [rsp], 0x100; popfq; nop",
        &[0x9c, 0x81, 0x0c, 0x24, 0, 1, 0, 0, 0x9d, 0x90],
        1,
        0,
    ),
    // The kernel must not notice it either.
    (
        "pushfq; or dword ptr [rsp], 0x100; popfq; syscall",
        &[0x9c, 0x81, 0x0c, 0x24, 0, 1, 0, 0, 0x9d, 0x0f, 0x05],
        1,
        0,
    ),
    // There is no local table.
    ("mov eax, 0x0f; mov ds, eax", &[0xb8, 0x0f, 0, 0, 0, 0x8e, 0xd8], PROTECTION, 0x0c),
    ("xor eax, eax; mov ss, eax", &[0x31, 0xc0, 0x8e, 0xd0], PROTECTION, 0),
    (
        "fninit; push 0x37b; fldcw [rsp]; fld1; fldz; fdivp; fwait",
        &[0xdb, 0xe3, 0x68, 0x7b, 3, 0, 0, 0xd9, 0x2c, 0x24, 0xd9, 0xe8, 0xd9, 0xee, 0xde, 0xf9, 0x9b],
        16,
        0,
    ),
];

/// The same, when the vector depends on the CPU: the right one, and the other.
const DOUBTFUL: &[(&str, &[u8], [u64; 2])] = &[
    ("sysenter", &[0x0f, 0x34], [PROTECTION, INVALID]), // AMD does not have it
    // QEMU does not know the first, and reads the stack for the others as if it were the
    // kernel, which SMAP forbids. They go to the segment for code of 32 bits, which is empty,
    // and to that of the kernel.
    ("icebp", &[0xf1], [1, INVALID]),
    ("push 0x1b; push 0; retfq", &[0x6a, 0x1b, 0x6a, 0, 0x48, 0xcb], [PROTECTION, PAGE_FAULT]),
    ("push 8; push 0; retfq", &[0x6a, 8, 0x6a, 0, 0x48, 0xcb], [PROTECTION, PAGE_FAULT]),
];

fn faults(file: &'static [u8]) {
    let run = |code, detail| run_code(file, code, detail);
    // The kernel keeps the list of the groups.
    run(&[], 0);
    let before = free_pages();
    let fails = |name: &str, code, detail| match run(code, detail) {
        Ending::Fault { cause, .. } => cause,
        ending => panic!("{name} {ending}"),
    };
    assert!(matches!(run(&[], 0), Ending::Exit(SURVIVED)));
    for &(name, code, vector, error_code) in FORBIDDEN {
        let cause = fails(name, code, 0);
        assert_eq!((cause.vector, cause.error_code), (vector, error_code), "{name}: {cause}");
    }
    for &(name, code, expected) in DOUBTFUL {
        let cause = fails(name, code, 0);
        assert!(expected.contains(&cause.vector), "{name}: {cause}");
    }
    let sgdt = run(&[0x48, 0x83, 0xec, 0x10, 0x0f, 0x01, 0x04, 0x24], 0); // sub rsp, 16; sgdt [rsp]
    let hides_tables = cpus::current().processor.get().unwrap().has(Feature::Umip);
    let is_right = match &sgdt {
        Ending::Fault { cause, .. } => hides_tables && cause.vector == PROTECTION,
        Ending::Exit(code) => !hides_tables && *code == SURVIVED,
        Ending::Killed | Ending::OutOfMemory | Ending::BadDevice => false,
    };
    assert!(is_right, "sgdt {sgdt}");

    // The bits of the error code are: 1 for something that is there, 2 to write, 4 because it
    // is a program and 16 to run code (5.7).
    let page_fault = |name, code, address, error_code| {
        let cause = fails(name, code, address);
        let Exception { vector, error_code: actual, fault_address, .. } = cause;
        let expected = (PAGE_FAULT, error_code, address);
        assert_eq!((vector, actual, fault_address), expected, "{name} at {address:#x}: {cause}");
    };
    for address in [0, 0xfff, ADDRESSES.start, STACK_END - STACK_SIZE - 1, STACK_END] {
        page_fault("reading", READ, address, 4);
        page_fault("writing", WRITE, address, 4 | 2);
        page_fault("jumping", JUMP, address, 4 | 16);
    }
    let code = load(file, HELLO, 0).registers.rip;
    page_fault("writing code", WRITE, code, 4 | 2 | 1);
    page_fault("running the stack", JUMP, STACK_END - 16, 4 | 16 | 1);
    page_fault("overflow", &[0x50, 0xeb, 0xfd], STACK_END - STACK_SIZE - 8, 4 | 2); // push rax; jmp
    for address in [1 << 47, 0x1234_5678_9abc_def0, 1 << 63] {
        for code in [READ, WRITE, JUMP] {
            // For QEMU, these addresses only are empty.
            let cause = fails("nowhere", code, address);
            assert!([PROTECTION, PAGE_FAULT].contains(&cause.vector), "{address:#x}: {cause}");
        }
    }

    for (rip, vector) in [(1 << 47, PROTECTION), (1 << 63, PROTECTION), (KERNEL_BASE, PAGE_FAULT)] {
        let mut program = load(file, HELLO, 0);
        program.registers.rip = rip;
        let ending = program.run();
        assert!(matches!(&ending, Ending::Fault { cause, .. } if cause.vector == vector), "{ending}");
    }

    let kernel = [faults as *const () as u64, direct_map(0) as u64, (&raw const before) as u64];
    for address in space::necessary_pages().chain(kernel) {
        let is_there = !space::is_kernel_hidden() || space::necessary_pages().any(|p| p == address);
        let is_there = u64::from(is_there);
        page_fault("reading", READ, address, 4 | is_there);
        page_fault("writing", WRITE, address, 4 | 2 | is_there);
        page_fault("jumping", JUMP, address, 4 | 16 | is_there);
    }
    assert_eq!(free_pages(), before);
    println!("self-test: every fault ended the program, and nothing else");
}

/// The mistake that would let a program choose what the kernel does.
fn touch(file: &[u8], run_it: bool) {
    let program = load(file, HELLO, 0);
    let code = program.registers.rip;
    program.space.fill(code, &[0xc3]).expect("the program has code there"); // ret
    cpu::disable_interrupts();
    // SAFETY: the space has all of the kernel, unless it is hidden. Not safe by design, what
    // follows must fault.
    unsafe {
        cpu::use_page_tables(program.space.root());
        match run_it {
            true => asm!("call {}", in(reg) code, clobber_abi("sysv64")),
            false => asm!("mov al, [{}]", in(reg) code, out("al") _),
        }
    }
    panic!("the kernel used the memory of a program");
}

/// Everything that a program could reach, even if the CPU did not check who it is for.
fn reach(file: &'static [u8]) {
    let program = load(file, HELLO, 0);
    let mut own = 0;
    let mut kernel = Vec::new();
    let mut visit = |page: Page| match page.virt < 1 << 47 {
        true => {
            assert!(ADDRESSES.contains(&page.virt) && page.access.user, "{page:x?}");
            assert!(!(page.access.writable && page.access.executable), "{page:x?}");
            own += page.size / PAGE_SIZE;
        }
        false => {
            assert!(!page.access.user, "{page:x?}");
            kernel.push(page);
        }
    };
    // SAFETY: nobody else has these tables, and nobody is changing those of the kernel.
    unsafe { for_each_page(program.space.root(), direct_map, &mut visit) };
    // SAFETY: as above.
    let in_kernel = |virt| unsafe { find(memory::kernel_root(), direct_map, virt) };
    if space::is_kernel_hidden() {
        let mut expected: Vec<_> = space::necessary_pages().collect();
        expected.sort_unstable();
        assert!(kernel.iter().map(|page| page.virt).eq(expected.iter().copied()), "{kernel:x?}");
        for page in &kernel {
            let original = in_kernel(page.virt).unwrap();
            let phys = original.phys + (page.virt - original.virt);
            assert_eq!((page.size, page.phys, page.access), (PAGE_SIZE, phys, original.access));
        }
        // The descriptors, and one for each CPU.
        let others = 1 + cpus::working().count();
        assert!(kernel.contains_address(crash::interrupt_descriptors()));
        assert_eq!(memory::entry_points().count() as u64 / PAGE_SIZE, (kernel.len() - others) as u64);
    } else {
        assert!(kernel.iter().all(|page| in_kernel(page.virt) == Some(*page)));
        assert!(kernel.contains_address(DIRECT_MAP_BASE));
    }
    println!("self-test: a program with {own} pages, and {} of the kernel", kernel.len());
}

trait Pages {
    fn contains_address(&self, address: u64) -> bool;
}

impl Pages for Vec<Page> {
    fn contains_address(&self, address: u64) -> bool {
        self.iter().any(|page| (page.virt..page.virt + page.size).contains(&address))
    }
}

/// Programs give back all their memory, and it is not the end if there is not enough.
fn memory(file: &'static [u8]) {
    let before = pages_left();
    static SUM: AtomicU64 = AtomicU64::new(0);
    let start = |detail| {
        let job = move || match load(file, HELLO, detail).run() {
            Ending::Exit(code) => _ = SUM.fetch_add(code.into(), Ordering::Relaxed),
            ending => panic!("the program {ending}"),
        };
        threads::spawn(Normal, job).expect("there is memory")
    };
    let threads: Vec<_> = (1..=100).map(start).collect();
    threads.into_iter().for_each(Handle::join);
    assert_eq!(SUM.load(Ordering::Relaxed), 5050);
    // The kernel keeps a few blocks of the heap.
    let after = pages_left();
    assert!(before < after + 64, "{before} pages before, {after} after");

    // If many threads ended at once, there are too many stacks until another one ends. That must not be
    // the program below.
    threads::spawn(Normal, || ()).expect("there is memory").join();
    pages_left();

    // All the pages, each one with the address of the next.
    let before = free_pages();
    let mut taken = 0;
    while let Some(page) = PAGES.lock().as_mut().unwrap().allocate(0) {
        // SAFETY: it is RAM, in the direct map, and it has just been given to us.
        unsafe { direct_map(page).write(taken) };
        taken = page;
    }
    let mut give_one_back = || {
        // SAFETY: as above. Nobody else has written there.
        let next = unsafe { direct_map(taken).read() };
        PAGES.lock().as_mut().unwrap().free(taken, 0).unwrap();
        taken = next;
        taken != 0
    };
    let mut left = 0;
    let program = loop {
        assert_eq!(free_pages(), left);
        match Program::load("probe", file, HELLO) {
            Ok(program) => break program,
            Err(LoadError::OutOfMemory) => (),
            Err(e) => panic!("{e}"),
        }
        give_one_back();
        left += 1;
    };
    let needed = left - free_pages();
    assert!((ONLY_FOR_KERNEL..ONLY_FOR_KERNEL + 3 * Room::SMALL).contains(&free_pages()), "{left}, {needed}");
    expect_success(program.run());
    assert_eq!(free_pages(), left);
    while give_one_back() {}
    assert_eq!(free_pages(), before);

    // The memory of others is never seen: what is given is empty.
    let memory = Arc::new(Memory::new(64 * PAGE_SIZE).unwrap());
    let program = load(file, HELLO, 0);
    let range = ADDRESSES.start..ADDRESSES.start + memory.size();
    program.space.map(range.clone(), &memory, 0, Rights::READ, WhenCloned::Shared).unwrap();
    let mut contents = black_box([1u8; 1000]);
    for address in range.step_by(contents.len()).take(262) {
        program.space.read(address, &mut contents).unwrap();
        assert!(contents.iter().all(|byte| *byte == 0));
    }
    println!("self-test: a program needs {needed} pages, and gives them all back");
}

/// Runs something and checks that it gives back all the memory that it used. The first time does
/// not count, because the kernel keeps some blocks of the heap.
fn without_leaks(times: usize, job: impl Fn()) {
    job();
    let before = pages_left();
    (0..times).for_each(|_| job());
    // Some programs may still be ending.
    let limit = cpu::timestamp() + time::ticks_in(10_000_000);
    while before > pages_left() + 32 || accounts::count() > 0 {
        let (after, groups) = (pages_left(), accounts::count());
        assert!(cpu::timestamp() < limit, "{before} pages before, and {after} and {groups} groups after");
        threads::sleep(10_000);
    }
}

fn objects(file: &'static [u8]) {
    without_leaks(1, || expect_success(load(file, FULL, 0).run()));
    only_the_first_ending_counts(file);
    without_leaks(10, || expect_success(load(file, OBJECTS, 0).run()));
    without_leaks(1, || at_once(file, 2, OBJECTS));
    println!("self-test: the memory of all the objects came back");
}

/// Even if the threads take a while to notice.
fn only_the_first_ending_counts(file: &[u8]) {
    // Its group ends with this.
    let Program { process, group: _group, .. } = load(file, HELLO, 0);
    let space = process.join().unwrap();
    process.end(Ending::Exit(5));
    process.end(Ending::Killed);
    assert_eq!(process.join().map(drop), Err(Error::ENDED));
    assert_eq!(process.status(), Status::NOT_ENDED, "there is a thread");
    drop(space);
    process.leave(true);
    assert_eq!(process.status(), Status::exited(5));
    assert!(matches!(process.wait(), Ending::Exit(5)));
}

fn random(file: &'static [u8]) {
    without_leaks(1, || at_once(file, 2, RANDOM));
    println!("self-test: calls without any sense did nothing wrong");
}

/// A thread uses memory that another one is removing, on another CPU.
fn remove(file: &'static [u8]) {
    for round in 0..400 {
        // Half of them, seen by a translator.
        let ending = load(file, REMOVE, round % 2).run();
        let Ending::Fault { cause, .. } = &ending else { panic!("round {round}: the program {ending}") };
        let Exception { vector, error_code, fault_address, .. } = *cause;
        assert_eq!(
            (vector, error_code, fault_address),
            (PAGE_FAULT, 4 | 2, REMOVED),
            "round {round}: {ending}"
        );
    }
    println!("self-test: nobody could use the memory that was removed");
}

/// Some programs take all the memory that they can, and the kernel goes on.
fn hoard(file: &'static [u8]) {
    let before = pages_left();
    const COUNT: u64 = 5;
    // They share this page, and the kernel sees it through a space without a program.
    let shared = Arc::new(Memory::new(PAGE_SIZE).expect("there is memory"));
    let share = |space: &Space| {
        let place = HOARDERS..HOARDERS + PAGE_SIZE;
        space.map(place, &shared, 0, WRITABLE, WhenCloned::Shared).expect("nothing is there");
    };
    let window = Space::new().expect("there is memory");
    share(&window);
    let start = |_| {
        let program = load(file, HOARD, COUNT);
        share(&program.space);
        let process = program.process.clone();
        let thread = threads::spawn(Normal, move || {
            let ending = program.run();
            assert!(matches!(ending, Ending::Killed), "the program {ending}");
        });
        (process, thread.expect("there is memory"))
    };
    let hoarders: Vec<_> = (0..COUNT).map(start).collect();
    // Each one counts twice, and the second time is when it cannot have more.
    let count = || {
        let mut number = [0; 8];
        window.read(HOARDERS, &mut number).expect("it is there");
        u64::from_le_bytes(number)
    };
    while count() < 2 * COUNT {
        threads::sleep(1000);
    }
    let last = free_pages();
    let kept = ONLY_FOR_KERNEL..ONLY_FOR_KERNEL + 3 * Room::SMALL;
    assert!(kept.contains(&last), "{last} pages left of {before}");
    assert!(matches!(Program::load("probe", file, HELLO), Err(LoadError::OutOfMemory)));
    // Neither can the lists that grow with what programs do, unlike what the kernel cannot do without.
    assert!(Vec::<u8>::new().try_reserve_exact(512 * 1024).is_err());
    let others: Vec<_> =
        (0..20).map(|_| threads::spawn(Normal, || ()).expect("this is for the kernel")).collect();
    others.into_iter().for_each(Handle::join);
    for (process, thread) in hoarders {
        process.end(Ending::Killed);
        thread.join();
        assert_eq!(process.join().map(drop), Err(Error::ENDED));
    }
    let after = pages_left();
    assert!(before < after + 64, "{before} pages before, {after} after");
    expect_success(load(file, HELLO, 0).run());
    println!("self-test: {last} pages were left for the kernel, and the rest came back");
}

/// Programs with several threads end at any moment, in the middle of whatever they were doing.
fn storm(file: &'static [u8]) {
    let round = |seed: u64| {
        let start = |number| {
            let seed = seed * 4 + number;
            let program = load(file, STORM, seed);
            let process = program.process.clone();
            let thread = threads::spawn(Normal, move || {
                let ending = program.run();
                // Those with an even number can do anything to themselves.
                assert!(seed.is_multiple_of(2) || matches!(ending, Ending::Killed), "{seed} {ending}");
            });
            (process, thread.expect("there is memory"))
        };
        let programs = [0, 1, 2].map(start);
        for (process, thread) in programs {
            threads::sleep(2000 + seed * 7919 % 40_000);
            process.end(Ending::Killed);
            thread.join();
        }
    };
    without_leaks(1, || (0..30).for_each(round));
    println!("self-test: programs could be ended at any moment");
}

fn waits(file: &'static [u8]) {
    without_leaks(3, || expect_success(load(file, WAITS, 0).run()));
    [0, 1].into_iter().for_each(|what| wait_with_nothing(file, what));
    println!("self-test: waiting left nothing behind");
}

/// If programs kept what they were promised while they wait, a few could leave nothing for the
/// others.
fn wait_with_nothing(file: &'static [u8], what: u64) {
    let program = load(file, WAIT_FOR_EVER, what);
    let process = program.process.clone();
    let thread = threads::spawn(Normal, move || assert!(matches!(program.run(), Ending::Killed)));
    threads::sleep(50_000);
    // It may take longer to start to wait.
    let limit = cpu::timestamp() + time::ticks_in(10_000_000);
    while memory::promised() > 0 {
        assert!(cpu::timestamp() < limit, "somebody who waits keeps {} pages", memory::promised());
        threads::sleep(1000);
    }
    process.end(Ending::Killed);
    thread.expect("there is memory").join();
}

fn messages(file: &'static [u8]) {
    without_leaks(3, || expect_success(load(file, MESSAGES, 0).run()));
    println!("self-test: messages left nothing behind");
}

fn guests(file: &'static [u8]) {
    without_leaks(3, || expect_success(load(file, GUESTS, 0).run()));
    println!("self-test: programs of another system left nothing behind");
}

fn clones(file: &'static [u8]) {
    without_leaks(5, copies_cost_what_is_written);
    without_leaks(5, copies_without_memory);
    println!("self-test: only the pages where somebody writes are copied");
    without_leaks(1, || expect_success(load(file, CLONES, 0).run()));
    space::FORGET_LATE.store(true, Ordering::Relaxed);
    without_leaks(1, || expect_success(load(file, CLONES, 0).run()));
    println!("self-test: copies left nothing behind");
}

fn groups(file: &'static [u8]) {
    // The kernel's tables stay as big as they have ever been, and that is not a leak.
    let before = pages_left();
    let groups: Vec<_> = (0..1500).map(|_| OpenGroup::new(None).expect("there is memory")).collect();
    drop(groups);
    let after = pages_left();
    assert!(before <= after + 32 && accounts::count() == 0, "{before} pages before, {after} after");
    without_leaks(2, || expect_success(load(file, GROUPS, 0).run()));
    println!("self-test: groups left nothing behind");
}

const WRITABLE: Rights = Rights::READ.and(Rights::WRITE);

/// A space with memory that each of its copies will have for itself.
fn space_to_copy(addresses: Range<u64>) -> Space {
    let space = Space::new().unwrap();
    let memory = Arc::new(Memory::new(addresses.end - addresses.start).unwrap());
    space.map(addresses, &memory, 0, WRITABLE, WhenCloned::Copied).unwrap();
    space
}

fn copies_cost_what_is_written() {
    const PAGES: u64 = 700; // two tables
    const WRITTEN: u64 = 100;
    /// Those of the tables, and those of the lists of pages.
    const SMALL: Range<u64> = 1..20;
    let addresses = HOARDERS..HOARDERS + PAGES * PAGE_SIZE;
    let space = space_to_copy(addresses.clone());
    let write = |space: &Space, page: u64, value: u8| {
        space.write(addresses.start + page * PAGE_SIZE + 5, &[value]).unwrap();
    };
    let has = |space: &Space, page: u64, value: u8| {
        let mut found = [0];
        space.read(addresses.start + page * PAGE_SIZE + 5, &mut found).unwrap();
        found == [value]
    };
    let first = free_pages();
    (0..PAGES).for_each(|page| write(&space, page, 1));
    assert_eq!(free_pages(), first, "nobody else has them");
    let copy = space.copy().unwrap();
    let cost = first - free_pages();
    assert!(SMALL.contains(&cost), "a copy costs {cost} pages");
    assert_eq!([space.check_tables(), copy.check_tables()], [PAGES as usize; 2]);

    (0..WRITTEN).for_each(|page| write(&copy, page, 2));
    (0..WRITTEN).for_each(|page| write(&copy, page, 3));
    assert_eq!(first - free_pages(), cost + WRITTEN);
    // Now only one has each of these, so it does not need another one.
    (0..WRITTEN).for_each(|page| write(&space, page, 4));
    assert_eq!(first - free_pages(), cost + WRITTEN);
    assert_eq!([space.check_tables(), copy.check_tables()], [PAGES as usize; 2]);
    for page in 0..PAGES {
        let expected = if page < WRITTEN { [4, 3] } else { [1, 1] };
        assert!(has(&space, page, expected[0]) && has(&copy, page, expected[1]), "page {page}");
    }
    drop(space);
    let left = free_pages();
    (0..PAGES).for_each(|page| write(&copy, page, 5));
    assert_eq!(free_pages(), left, "they are all of the copy");
    assert_eq!(copy.check_tables(), PAGES as usize);
}

fn copies_without_memory() {
    let addresses = HOARDERS..HOARDERS + 2 * PAGE_SIZE;
    let space = space_to_copy(addresses.clone());
    let copy = space.copy().unwrap();
    let mut kept = Vec::new();
    while let Some(room) = (0..20).rev().find_map(|order| Room::new(1 << order)) {
        kept.push(room);
    }
    assert!(matches!(space.copy(), Err(Error::OUT_OF_MEMORY)));
    assert_eq!(copy.write(addresses.start, &[1]), Err(Error::OUT_OF_MEMORY));
    assert_eq!(copy.check_writable(addresses.start, 1), Err(Error::OUT_OF_MEMORY));
    let mut found = [1];
    copy.read(addresses.start, &mut found).unwrap();
    assert_eq!(found, [0]);
    drop(kept);
    copy.write(addresses.start, &[1]).unwrap();
    // It fails in the middle of what others have already seen, and nothing stays.
    let addresses = HOARDERS..HOARDERS + 32 * (2 << 20);
    let large = space_to_copy(addresses.clone());
    let memory = Arc::new(Memory::new(addresses.end - addresses.start).unwrap());
    let after = addresses.end..addresses.end + memory.size();
    large.map(after.clone(), &memory, 0, WRITABLE, WhenCloned::Copied).unwrap();
    let free = free_pages() - ONLY_FOR_KERNEL;
    // Enough for one of them, but not for the other one.
    let kept = Room::new(free - 150).unwrap();
    assert!(matches!(large.copy(), Err(Error::OUT_OF_MEMORY)));
    drop(kept);
    [addresses.start, after.start].into_iter().for_each(|place| large.write(place, &[1]).unwrap());
    large.check_tables();
}

/// More threads than CPUs wait for each other, in several programs at once.
fn load_waits(file: &'static [u8]) {
    without_leaks(1, || at_once(file, 1, LOAD));
    println!("self-test: nothing was left waiting");
}

/// Programs start others, which fail in every way. Nothing is left of them.
fn failures(file: &'static [u8], others: &'static [u8]) {
    let run = move |seed| {
        let program = load(file, FAILURES, seed).with_others(others).expect("there is memory");
        expect_success(program.run());
    };
    without_leaks(5, || run(0));
    without_leaks(1, || all_at_once(1, run));
    println!("self-test: nothing was left of those that failed");
}

fn services(file: &'static [u8], others: &'static [u8], detail: u64) {
    let is_first = Cell::new(true);
    without_leaks(1, || {
        // It takes a while, and any program leaves the same behind the first time.
        let (what, detail) = if is_first.take() { (HELLO, 0) } else { (SERVICES, detail) };
        expect_success(load(file, what, detail).with_others(others).expect("there is memory").run());
    });
    println!("self-test: services left nothing behind");
}

fn drive(file: &'static [u8], others: &'static [u8], detail: u64) {
    expect_success(load(file, DEVICES, detail).with_others(others).expect("there is memory").run());
}

fn drivers(file: &'static [u8], others: &'static [u8], detail: u64) {
    without_leaks(1, || drive(file, others, detail));
    println!("self-test: drivers left nothing behind");
}

/// Nobody can see the memory of the others because a device says that its registers are there.
fn believe_no_device() {
    let registers_at = |address: u64| {
        let mut configuration = Box::new([0u32; PAGE_SIZE as usize / 4]);
        // Its identity, and where its first zone is. As that memory keeps anything, it says that it has 16
        // bytes.
        (configuration[0], configuration[4]) = (0x11e8_1234, address as u32);
        // SAFETY: only the device uses it, and it goes before.
        let device = unsafe { Device::pretend(configuration.as_mut_ptr()) };
        device.start(1, Weak::new()).expect("nobody else has it");
        device.registers(1, 0).map(|memory| memory.size())
    };
    let own = Memory::new(PAGE_SIZE).unwrap();
    let page = own.addresses(0, PAGE_SIZE).next().unwrap();
    assert_eq!(registers_at(page), Err(Error::NO_PERMISSION));
    assert_eq!(registers_at(0xd000_0000), Ok(PAGE_SIZE), "there is nothing there");
}

fn devices(file: &'static [u8], others: &'static [u8]) {
    believe_no_device();
    let before = FROM_DEVICES.load(Ordering::Relaxed);
    without_leaks(1, || drive(file, others, 0));
    let count = FROM_DEVICES.load(Ordering::Relaxed) - before;
    assert!((20..1000).contains(&count), "there were {count} interrupts");
    without_leaks(1, || drive(file, others, 3));
    println!("self-test: drivers left nothing behind, after {count} interrupts");
}

/// Several threads change and copy a space at once. What the CPU would see must be what the kernel
/// believes.
fn space_at_once(_: &'static [u8]) {
    use WhenCloned::*;
    const PAGES: u64 = 1200; // three tables
    let start = ADDRESSES.start.next_multiple_of(LARGE_PAGE_SIZE) - 100 * PAGE_SIZE;
    let round = || {
        let space = Arc::new(Space::new().unwrap());
        let memories = [1, 40, 700].map(|pages| Arc::new(Memory::new(pages * PAGE_SIZE).unwrap()));
        let change = |seed: u64| {
            let (space, memories) = (space.clone(), memories.clone());
            let job = move || {
                let mut number = seed;
                let mut below = |limit: u64| {
                    number = number.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
                    (number >> 33) % limit
                };
                for _ in 0..600 {
                    let memory = &memories[below(3) as usize];
                    let size = 1 + below(memory.size() / PAGE_SIZE);
                    let offset = below(memory.size() / PAGE_SIZE - size + 1);
                    let first = start + below(PAGES) * PAGE_SIZE;
                    let addresses = first..first + size * PAGE_SIZE;
                    match below(16) {
                        0..5 => space.unmap(addresses).unwrap(),
                        // Writing there can copy a page, and maybe nobody else has it.
                        5..8 => _ = space.write(addresses.start, &[1]),
                        8 => drop(space.copy().unwrap()),
                        9 => _ = space.copy().unwrap().check_tables(),
                        _ => {
                            let rights = [Rights::READ, WRITABLE][below(2) as usize];
                            let kind = [Shared, Copied, Copied, Omitted, Zeroed][below(5) as usize];
                            // Often there is something there.
                            _ = space.map(addresses, memory, offset * PAGE_SIZE, rights, kind);
                        }
                    }
                }
            };
            threads::spawn(Normal, job).expect("there is memory")
        };
        [1, 2, 3, 4, 5, 6].map(change).into_iter().for_each(Handle::join);
        assert!(space.check_tables() > 0);
        space.unmap(ADDRESSES).unwrap();
        assert_eq!(space.check_tables(), 0);
        assert!(memories.iter().all(|memory| Arc::strong_count(memory) == 1));
    };
    without_leaks(5, round);
    println!("self-test: the tables are always what the kernel believes");
}
