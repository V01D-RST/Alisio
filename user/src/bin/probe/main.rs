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

//! What the tests of the kernel run as a program: see `alisio_abi::probe`. It never is in the
//! images for real computers.
#![no_std]
#![no_main]

use core::arch::{asm, naked_asm};
use core::mem::offset_of;

use alisio_abi::boot::{DIRECT_MAP_BASE, KERNEL_BASE};
use alisio_abi::probe::*;
use alisio_abi::program::{
    ADDRESSES, ALL_MEMORY, EXIT, Error, FREE_MEMORY, Handle, LAST_CALL, LOG, LOG_LIMIT, LOG_PIECE,
    LOOK_AT_MACHINE, READ_LOG, Rights, STACK_END,
};
use system::birth::{First, Own, receive_first};
use system::log::Destination;
use system::names::Name;
use system::objects::{close, copy, create_memory, to_handle};
use system::waits::create_event;
use system::{call, exit, log};

mod built_in;
mod clones;
mod console;
mod devices;
mod disks;
mod drivers;
mod edu;
mod failures;
mod family;
mod finders;
mod groups;
mod guests;
mod load;
mod messages;
mod objects;
mod random;
mod requests;
mod services;
mod team;
mod usb;
mod waits;

use objects::code;

#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "sysv64" fn _start() -> ! {
    naked_asm!("xor ebp, ebp", "call {}", "ud2", sym start)
}

extern "sysv64" fn start(number: u64, given: u64) -> ! {
    let given = to_handle(given);
    let (what, detail) = (number % (1 << DETAIL_SHIFT), number >> DETAIL_SHIFT);
    if what >= CHILDREN {
        // Some are copies of their parent, with all that it remembers.
        log::write_to(Destination::Nobody);
        objects::be_a_child(what, detail, given);
        exit(0);
    }
    static NAME: Name = Name::new("probe");
    let first = receive_first(given, &NAME).expect("the kernel left them there");
    let First { own: Own { process, space, .. }, machine, .. } = first;
    close(given).expect("it is open");
    match what {
        HELLO => {
            let text = "a line that needs permission";
            // SAFETY: the kernel only reads the text.
            let result = unsafe { call(LOG, [0, text.as_ptr() as u64, text.len() as u64]) };
            log!("hello from the test program, which without permission gets {result:?}");
            exit(detail as u32);
        }
        CALLS => make_calls(machine),
        REGISTERS => keep_registers(detail),
        STACKS => lose_the_stack(),
        HARDWARE => {
            log!("self-test: waiting for the hardware");
            loop {
                core::hint::spin_loop();
            }
        }
        OBJECTS => objects::use_them(process, space),
        RANDOM => random::call_anything(detail, first),
        HOARD => objects::hoard(space, detail),
        FULL => objects::fill_the_table(space),
        STORM => random::call_at_once(detail, process, space, None),
        REMOVE if detail != 0 => guests::remove_while_in_use(process, space),
        REMOVE => objects::remove_while_in_use(process, space),
        WAITS => waits::use_them(process, space),
        MESSAGES => messages::use_them(process, space),
        LOAD => load::share(detail, process, space),
        LOANS => load::lend(detail, process, space),
        FAILURES => failures::start_them(detail, first),
        GUESTS => guests::run_them(process, space),
        CLONES => clones::make_them(process, space),
        GROUPS => groups::use_them(process, space),
        SERVICES => services::manage_them(detail, first),
        DEVICES if detail == 9 => built_in::drive_them(first),
        DEVICES if detail == 10 => built_in::draw_until_the_kernel_fails(first),
        DEVICES if detail == 2 || detail == 5 => drivers::manage_them(detail == 5, first),
        DEVICES => devices::drive_them(detail, first),
        WAIT_FOR_EVER if detail == 0 => objects::be_a_child(objects::WAITS_FOR_NOTHING, 0, given),
        WAIT_FOR_EVER => messages::wait_for_answer(to_handle(0)),
        _ => panic!("nobody knows how to do {what}"),
    }
    exit(0)
}

fn make_calls(machine: Handle) {
    // SAFETY: at most, they read memory.
    let call = |number, arguments| unsafe { call(number, arguments) };
    for number in [0, LAST_CALL + 1, 255, 256, LOG | 1 << 32, 1 << 63, u64::MAX] {
        assert_eq!(call(number, [0; 3]), Err(Error::UNKNOWN_CALL), "call {number:#x}");
    }
    assert_eq!(call(EXIT, [1 << 32, 0, 0]), Err(Error::BAD_ARGUMENT));
    let text = "a line\nKERNEL PANIC: that looks\r\x1b[like two";
    let address = text.as_ptr() as u64;
    let write_with = |handle: Handle| call(LOG, [handle.0.into(), address, text.len() as u64]);
    assert_eq!(write_with(machine), Ok(0));
    let weak = copy(machine, Rights::SEND).expect("it can be copied");
    let event = create_event(0).expect("there is memory");
    assert_eq!(write_with(weak), Err(Error::NO_PERMISSION));
    assert_eq!(write_with(event), Err(Error::WRONG_OBJECT));
    [weak, event].into_iter().for_each(|handle| close(handle).expect("it is open"));
    assert_eq!(write_with(weak), Err(Error::BAD_HANDLE));
    let machine = machine.0.into();
    for (address, len, answer) in [
        (address, LOG_LIMIT + 1, Error::BAD_ARGUMENT),
        (address, u64::MAX, Error::BAD_ARGUMENT),
        (0, 1, Error::BAD_ADDRESS),
        (0, 0, Error::BAD_ADDRESS),
        (ADDRESSES.start, 1, Error::BAD_ADDRESS),
        (KERNEL_BASE, 1, Error::BAD_ADDRESS),
        (DIRECT_MAP_BASE, 1, Error::BAD_ADDRESS),
        (1 << 47, 1, Error::BAD_ADDRESS),
        (1 << 63, 1, Error::BAD_ADDRESS),
        (u64::MAX, 1, Error::BAD_ADDRESS),
        (u64::MAX, 2, Error::BAD_ADDRESS),
        (STACK_END - 1, 2, Error::BAD_ADDRESS),
        (STACK_END, 0, Error::NONE),
    ] {
        let expected = if answer == Error::NONE { Ok(0) } else { Err(answer) };
        assert_eq!(call(LOG, [machine, address, len]), expected, "{len} bytes at {address:#x}");
    }
    let not_text = [b'a', 0xff];
    assert_eq!(call(LOG, [machine, not_text.as_ptr() as u64, 2]), Err(Error::BAD_ARGUMENT));

    // The first five bytes of this text are in one page, and the rest in another.
    let text = "both halves";
    let mut pages = [b'.'; 8192];
    let start = pages.as_ptr() as usize;
    let first = (start + 5).next_multiple_of(4096) - 5 - start;
    pages[first..][..text.len()].copy_from_slice(text.as_bytes());
    assert_eq!(call(LOG, [machine, pages[first..].as_ptr() as u64, text.len() as u64]), Ok(0));
    read_the_log(Handle(machine as u32));
    look_at_the_machine(Handle(machine as u32));
}

fn look_at_the_machine(machine: Handle) {
    // SAFETY: nothing changes.
    let look = |machine: Handle, what| unsafe { call(LOOK_AT_MACHINE, [machine.0.into(), what]) };
    let weak = copy(machine, Rights::WRITE.and(Rights::CONTROL)).expect("it can be copied");
    assert_eq!(look(weak, ALL_MEMORY), Err(Error::NO_PERMISSION));
    close(weak).expect("it is open");
    assert_eq!(look(Handle(0), ALL_MEMORY), Err(Error::BAD_HANDLE));
    assert_eq!(look(machine, FREE_MEMORY + 1), Err(Error::BAD_ARGUMENT));
    let all = look(machine, ALL_MEMORY).expect("it is right");
    let free = || look(machine, FREE_MEMORY).expect("it is right");
    assert!(all.is_multiple_of(4096) && (400 << 20..=512 << 20).contains(&all), "{all:#x}");
    // Nobody else uses that much here at the same time.
    const MUCH: u64 = 64 << 20;
    let before = free();
    assert!(before < all && before > all / 2, "{before:#x} of {all:#x}");
    let memory = create_memory(MUCH).expect("there is memory");
    let after = free();
    assert!((MUCH..MUCH + (8 << 20)).contains(&(before - after)), "{before:#x} and then {after:#x}");
    close(memory).expect("it is open");
    assert!(before - free() < 8 << 20);
}

fn read_the_log(machine: Handle) {
    let mut place = [b'-'; LOG_PIECE as usize + 1];
    let address = place.as_mut_ptr() as u64;
    // SAFETY: at most, they write there.
    let read = |machine: Handle, from, address, size| unsafe {
        call(READ_LOG, [machine.0.into(), from, address, size])
    };
    let weak = copy(machine, Rights::WRITE.and(Rights::CONTROL)).expect("it can be copied");
    assert_eq!(read(weak, 0, address, 1), Err(Error::NO_PERMISSION));
    close(weak).expect("it is open");
    assert_eq!(read(Handle(0), 0, address, 1), Err(Error::BAD_HANDLE), "not even in the tests");
    assert_eq!(read(machine, 0, address, LOG_PIECE + 1), Err(Error::BAD_ARGUMENT));
    for wrong in [0, KERNEL_BASE, DIRECT_MAP_BASE, STACK_END - 3, 1 << 47, u64::MAX] {
        assert_eq!(read(machine, 0, wrong, 4), Err(Error::BAD_ADDRESS), "at {wrong:#x}");
    }
    assert_eq!(place, [b'-'; _]);
    // Whatever others are writing now, nobody changes the first line.
    assert_eq!(read(machine, 0, address, 13), Ok(13 << 48));
    assert!(place.starts_with(b"Alisio kernel-"));
    assert_eq!(read(machine, 7, address, LOG_PIECE), Ok(LOG_PIECE << 48 | 7));
    assert!(place.starts_with(b"kernel ") && place[LOG_PIECE as usize - 1] != b'-' && place.ends_with(b"-"));
    // There is nothing after the end.
    let end = read(machine, u64::MAX, address, LOG_PIECE).expect("it is right");
    assert!(end > LOG_PIECE && end >> 48 == 0, "{end:#x}");
}

/// Registers of a program. Everything but RSP and RIP.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
struct State {
    /// rax, rcx, rdx, rbx, rbp, rsi, rdi, r8... r15.
    general: [u64; 15],
    flags: u64,
    vectors: [[u64; 4]; 16],
    floating_point: u64,
    fs: u64,
    gs: u64,
    vector_control: u32,
    floating_point_control: u32,
}

/// Carry, direction, alignment check and identification: those that counting does not change.
const FLAGS: u64 = 1 << 0 | 1 << 10 | 1 << 18 | 1 << 21;

impl State {
    /// Different for each number.
    fn new(seed: u64) -> Self {
        let mut number = seed;
        let mut next = || {
            number = number.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            number ^ number >> 32
        };
        Self {
            general: core::array::from_fn(|_| next()),
            flags: next() & FLAGS,
            vectors: core::array::from_fn(|_| core::array::from_fn(|_| next())),
            // Any number that is not special.
            floating_point: next() >> 12 | 1023 << 52,
            fs: next() >> 17,
            gs: next() >> 17,
            // Rounding, with all the exceptions masked.
            vector_control: 0x1f80 | (next() as u32 & 3) << 13,
            floating_point_control: 0x37f | (next() as u32 & 3) << 10,
        }
    }
}

/// Loads `before`, does something, and leaves in `after` what there is then.
macro_rules! hold {
    ($name:ident: $($middle:literal),*) => {
        #[unsafe(naked)]
        unsafe extern "sysv64" fn $name(before: *const State, after: *mut State) {
            naked_asm!(
                ".irp register, rbp, rbx, r12, r13, r14, r15",
                "pushq %\\register",
                ".endr",
                "pushq %rsi",
                "movq {fs}(%rdi), %rax",
                "wrfsbase %rax",
                "movq {gs}(%rdi), %rax",
                "wrgsbase %rax",
                "ldmxcsr {vector_control}(%rdi)",
                "fninit",
                "fldcw {floating_point_control}(%rdi)",
                "fldl {floating_point}(%rdi)",
                ".irp number, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15",
                "vmovdqu {vectors} + 32 * \\number(%rdi), %ymm\\number",
                ".endr",
                "pushq {flags}(%rdi)",
                "popfq",
                ".set number, 0",
                ".irp register, rax, rcx, rdx, rbx, rbp, rsi",
                "movq number * 8(%rdi), %\\register",
                ".set number, number + 1",
                ".endr",
                ".set number, 7",
                ".irp register, r8, r9, r10, r11, r12, r13, r14, r15",
                "movq number * 8(%rdi), %\\register",
                ".set number, number + 1",
                ".endr",
                "movq 6 * 8(%rdi), %rdi",
                $($middle,)*
                "pushq %rdi",
                "movq 8(%rsp), %rdi",
                "movq %rax, (%rdi)",
                "popq 6 * 8(%rdi)",
                "pushfq",
                "popq {flags}(%rdi)",
                "pushq $2",
                "popfq",
                ".set number, 1",
                ".irp register, rcx, rdx, rbx, rbp, rsi",
                "movq %\\register, number * 8(%rdi)",
                ".set number, number + 1",
                ".endr",
                ".set number, 7",
                ".irp register, r8, r9, r10, r11, r12, r13, r14, r15",
                "movq %\\register, number * 8(%rdi)",
                ".set number, number + 1",
                ".endr",
                ".irp number, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15",
                "vmovdqu %ymm\\number, {vectors} + 32 * \\number(%rdi)",
                ".endr",
                "vzeroupper",
                "fstpl {floating_point}(%rdi)",
                "fnstcw {floating_point_control}(%rdi)",
                "stmxcsr {vector_control}(%rdi)",
                "rdfsbase %rax",
                "movq %rax, {fs}(%rdi)",
                "rdgsbase %rax",
                "movq %rax, {gs}(%rdi)",
                "popq %rsi",
                ".irp register, r15, r14, r13, r12, rbx, rbp",
                "popq %\\register",
                ".endr",
                "ret",
                flags = const offset_of!(State, flags),
                vectors = const offset_of!(State, vectors),
                floating_point = const offset_of!(State, floating_point),
                fs = const offset_of!(State, fs),
                gs = const offset_of!(State, gs),
                vector_control = const offset_of!(State, vector_control),
                floating_point_control = const offset_of!(State, floating_point_control),
                options(att_syntax),
            )
        }
    };
}

// The number of the call is that of the state, which does not exist.
hold!(hold_through_call: "syscall");
// The carry flag stays as it was.
hold!(hold_through_interrupts: "movl $300000, %eax", "2:", "decl %eax", "jnz 2b");

fn keep_registers(seed: u64) {
    for round in 0..200 {
        let before = State::new(seed << 32 | round);
        let mut after = State::default();
        // SAFETY: there is nothing at FS or GS, and only `hold` uses the vectors.
        unsafe { hold_through_interrupts(&before, &mut after) };
        after.flags &= FLAGS;
        after.general[0] = before.general[0];
        check(&before, &after, round);

        let mut after = State::default();
        // SAFETY: as above, and the kernel does nothing.
        unsafe { hold_through_call(&before, &mut after) };
        after.flags &= FLAGS;
        let [rax, rcx, rdx, ..] = after.general;
        assert_eq!((rax, rdx), (Error::UNKNOWN_CALL.0, 0));
        assert!((code()..code() + 0x10_0000).contains(&rcx), "RCX is where the program was");
        after.general[..3].copy_from_slice(&before.general[..3]);
        after.general[10] = before.general[10]; // R11
        check(&before, &after, round);
    }
}

fn check(before: &State, after: &State, round: u64) {
    // The whole of it does not fit in a line.
    for (i, (b, a)) in before.general.iter().zip(&after.general).enumerate() {
        assert_eq!(a, b, "general register {i}, round {round}");
    }
    for (i, (b, a)) in before.vectors.iter().zip(&after.vectors).enumerate() {
        assert_eq!(a, b, "vector register {i}, round {round}");
    }
    assert_eq!((after.fs, after.gs), (before.fs, before.gs), "FS and GS, round {round}");
    assert!(before == after, "flags or floating point, round {round}");
}

fn lose_the_stack() {
    for stack in [0, 1, 8, 0x1000, KERNEL_BASE, DIRECT_MAP_BASE, 1 << 47, 0x1234_5678_9abc_def0, u64::MAX] {
        for _ in 0..20 {
            let (error, kept): (u64, u64);
            // SAFETY: nothing uses the stack meanwhile, and it comes back.
            unsafe {
                asm!(
                    "mov {saved}, rsp",
                    "mov rsp, {stack}",
                    "2:",
                    "dec {count:e}",
                    "jnz 2b",
                    "syscall",
                    "xchg rsp, {saved}",
                    saved = out(reg) kept,
                    stack = in(reg) stack,
                    count = inout(reg) 300_000 => _,
                    inout("rax") u64::MAX => error,
                    out("rdx") _,
                    out("rcx") _,
                    out("r11") _,
                );
            }
            assert_eq!((error, kept), (Error::UNKNOWN_CALL.0, stack));
        }
    }
}
