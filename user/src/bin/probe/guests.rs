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

//! Programs of another system, and this one as their translator. Their code only knows how to do one
//! thing at a time, and then it makes a call, so that this one sees what happened.

use core::arch::{asm, global_asm};
use core::hint::spin_loop;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::boot::{DIRECT_MAP_BASE, KERNEL_BASE};
use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::guests::enter;
use system::objects::*;
use system::threads::{Own, Team};
use system::waits::*;
use system::{call, exit, log};

use crate::objects::{HERE, PAGE, RW, RX, code};
use crate::team::{MS, sleep, soon};

/// Where Linux puts what its programs have, more or less.
pub const CODE: u64 = 0x40_0000;
pub const DATA: u64 = 0x60_0000;
/// Another entry in the root of the page tables.
const FAR: u64 = 0x5555_0000_0000;
/// Nothing of this program.
const NOTHING: u64 = 0x3333_0000_0000;

/// For what this program needs of its own.
pub const WINDOW: u64 = UPPER_PART.start + 0x5000_0000;
const DATA_WINDOW: u64 = UPPER_PART.start + 0x6000_0000;

pub const PAGE_FAULT: u64 = 14;

// What a program can do. All of it works wherever it is copied to.
global_asm!(
    ".pushsection .text.guest, \"ax\", @progbits",
    ".globl guest_code, guest_load, guest_store, guest_jump, guest_count, guest_add, guest_flags",
    ".globl guest_segments, guest_set_segments, guest_set_vectors, guest_vectors, guest_undefined",
    ".globl guest_code_end",
    "guest_code:",
    "2: syscall; jmp 2b",
    "guest_load: mov rax, [rdi]; jmp 2b",
    "guest_store: mov [rdi], rax; jmp 2b",
    "guest_jump: jmp rdi",
    "guest_count: lock inc qword ptr [rdi]; jmp guest_count",
    "guest_add: lock inc qword ptr [rdi]; dec rax; jnz guest_add; jmp 2b",
    "guest_flags: pushfq; pop rax; jmp 2b",
    "guest_segments: rdfsbase rax; rdgsbase rdx; mov rsi, fs:[0]; mov rdi, gs:[0]; jmp 2b",
    "guest_set_segments: wrfsbase rax; wrgsbase rdx; jmp 2b",
    "guest_set_vectors: movq xmm0, rax; movq xmm15, rdx; jmp 2b",
    "guest_vectors: movq rax, xmm0; movq rdx, xmm15; jmp 2b",
    "guest_undefined: ud2",
    "guest_code_end:",
    ".popsection",
);

unsafe extern "C" {
    static guest_code: u8;
    static guest_load: u8;
    static guest_store: u8;
    static guest_jump: u8;
    static guest_count: u8;
    static guest_add: u8;
    static guest_flags: u8;
    static guest_segments: u8;
    static guest_set_segments: u8;
    static guest_set_vectors: u8;
    static guest_vectors: u8;
    static guest_undefined: u8;
    static guest_code_end: u8;
}

/// Where the program sees a part of its code.
macro_rules! at {
    ($part:ident) => {
        CODE + (&raw const $part as u64 - &raw const guest_code as u64)
    };
}

/// After its only call.
fn after_call() -> u64 {
    CODE + 2
}

pub fn read(address: u64) -> u64 {
    // SAFETY: whoever calls this knows what is there, or wants to end.
    unsafe { (address as *const u64).read_volatile() }
}

pub fn write(address: u64, value: u64) {
    // SAFETY: as above.
    unsafe { (address as *mut u64).write_volatile(value) }
}

/// A space for a program, with its code and a page of `data`.
pub fn create_program(own_space: Handle, data: Handle) -> Handle {
    let [start, end] = [&raw const guest_code, &raw const guest_code_end];
    let memory = create_memory(PAGE).expect("there is memory");
    map(own_space, WINDOW, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    // SAFETY: it is less than a page, and only this uses the memory, until it removes it.
    unsafe {
        (WINDOW as *mut u8).copy_from_nonoverlapping(start, end as usize - start as usize);
        unmap(own_space, WINDOW, PAGE).expect("it is there");
    }
    let space = create_space().expect("there is memory");
    map(space, CODE, memory, 0, PAGE, RX).expect("the space was empty");
    map(space, DATA, data, 0, PAGE, RW).expect("the space was empty");
    close(memory).expect("it is open");
    space
}

/// One of the threads of a program.
pub struct Machine {
    pub space: Handle,
    pub guest: Guest,
}

impl Machine {
    pub fn new(space: Handle) -> Self {
        Self { space, guest: Guest::default() }
    }

    pub fn enter(&mut self) -> Reason {
        // SAFETY: the threads here only have code, stacks and statics, which are above.
        unsafe { enter(self.space, &mut self.guest) }.expect("it is right")
    }

    /// Goes on at `place`, with these in RAX, RDX and RDI.
    fn go(&mut self, place: u64, rax: u64, rdx: u64, rdi: u64) -> Reason {
        let registers = &mut self.guest.registers;
        (registers.rip, registers.rax, registers.rdx, registers.rdi) = (place, rax, rdx, rdi);
        self.enter()
    }

    /// The same, for what ends in a call. Gives RAX.
    fn ask(&mut self, place: u64, rax: u64, rdi: u64) -> u64 {
        assert_eq!(self.go(place, rax, 0, rdi), Reason::CALL, "{:x?}", self.guest);
        assert_eq!(self.guest.registers.rip, after_call());
        self.guest.registers.rax
    }

    pub fn load(&mut self, address: u64) -> u64 {
        self.ask(at!(guest_load), 0, address)
    }

    pub fn store(&mut self, address: u64, value: u64) {
        self.ask(at!(guest_store), value, address);
    }

    /// The same, when it may not end in a call.
    pub fn try_to_store(&mut self, address: u64, value: u64) -> Reason {
        self.go(at!(guest_store), value, 0, address)
    }

    /// Adds 1 in `address`, that many times.
    pub fn add(&mut self, address: u64, times: u64) {
        self.ask(at!(guest_add), times, address);
    }

    /// Its vector, its error code and its address, for what ends in a mistake.
    pub fn fail_to_load(&mut self, address: u64) -> (u64, u64, u64) {
        self.fail(at!(guest_load), address)
    }

    pub fn fail_to_store(&mut self, address: u64) -> (u64, u64, u64) {
        self.fail(at!(guest_store), address)
    }

    fn fail(&mut self, place: u64, rdi: u64) -> (u64, u64, u64) {
        assert_eq!(self.go(place, 0, 0, rdi), Reason::FAULT, "{:x?}", self.guest);
        (self.guest.vector, self.guest.error_code, self.guest.fault_address)
    }
}

pub fn run_them(process: Handle, own_space: Handle) {
    let data = create_memory(PAGE).expect("there is memory");
    map(own_space, DATA_WINDOW, data, 0, PAGE, RW).expect("nothing uses these addresses");
    let space = create_program(own_space, data);

    check_mistakes(space, own_space, data);
    let mut machine = Machine::new(space);
    calls_come_here(&mut machine);
    it_only_sees_its_own(&mut machine);
    both_see_the_same(&mut machine);
    registers_that_the_kernel_does_not_use(&mut machine);
    flags(&mut machine);
    take_turns(own_space);
    let mut team = Team::new(process, own_space, 8);
    segments_at_once(&mut team, &machine);
    interruptions(&mut team, &mut machine);
    words(&mut team, &mut machine);
    share(&mut team, &mut machine);
    log!("self-test: programs of another system only saw what is theirs, and only this one heard them");
    // The kernel has to take this one out of there, because nobody else can.
    write(DATA_WINDOW, 0);
    team.start(count, space.0.into());
    while read(DATA_WINDOW) == 0 {
        spin_loop();
    }
    close(space).expect("it is open");
    exit(0);
}

fn check_mistakes(space: Handle, own_space: Handle, data: Handle) {
    let mut guest = Guest::default();
    let guest = &raw mut guest;
    let address = guest as u64;
    // SAFETY: it does not go as far as running anything.
    let enter = |space: Handle, address| unsafe { call(ENTER, [space.0.into(), address]) }.map(drop);
    let size = size_of::<Guest>() as u64;
    assert_eq!(enter(Handle(1 << 20 | 1), address), Err(Error::BAD_HANDLE));
    assert_eq!(enter(data, address), Err(Error::WRONG_OBJECT));
    let weak = copy(space, Rights::SEND.and(Rights::COPY)).expect("it has them");
    assert_eq!(enter(weak, address), Err(Error::NO_PERMISSION));
    close(weak).expect("it is open");
    // In this program, but not where translators have their things.
    let low = create_memory(PAGE).expect("there is memory");
    map(own_space, HERE, low, 0, PAGE, RW).expect("nothing uses these addresses");
    for address in [
        HERE,
        0,
        UPPER_PART.start,
        UPPER_PART.start - 8,
        code(),
        STACK_END - size + 1,
        STACK_END,
        1 << 47,
        u64::MAX - 8,
        KERNEL_BASE,
    ] {
        assert_eq!(enter(space, address), Err(Error::BAD_ADDRESS), "{address:#x}");
    }
    for bases in [[1 << 47, 0], [0, 1 << 47], [u64::MAX >> 1, 0], [0, 0xffff_7fff_ffff_ffff]] {
        // SAFETY: it is there, and nothing else uses it.
        unsafe { [(*guest).fs_base, (*guest).gs_base] = bases };
        assert_eq!(enter(space, address), Err(Error::BAD_ARGUMENT), "{bases:x?}");
    }
    // Nothing has changed: this still sees what it has there.
    write(HERE, 7);
    assert_eq!(read(HERE), 7);
    // SAFETY: nothing uses it any more.
    unsafe { unmap(own_space, HERE, PAGE) }.expect("it is there");
    close(low).expect("it is open");
}

/// Whatever number it calls with, the kernel only tells this program.
fn calls_come_here(machine: &mut Machine) {
    for number in (0..=LAST_CALL + 1).chain([u64::MAX]) {
        let mut before = number.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = || {
            before = before.rotate_left(7).wrapping_mul(31);
            before
        };
        let registers = Registers {
            rax: number,
            rbx: next(),
            rcx: next(),
            rdx: next(),
            rsi: next(),
            rdi: next(),
            rbp: next(),
            r8: next(),
            r9: next(),
            r10: next(),
            r11: next(),
            r12: next(),
            r13: next(),
            r14: next(),
            r15: next(),
            rip: CODE,
            // Carry, sign and overflow, or none of them.
            rflags: 0x202 | if number % 2 == 0 { 0x881 } else { 0 },
            rsp: next(),
        };
        machine.guest.registers = registers.clone();
        assert_eq!(machine.enter(), Reason::CALL);
        // As the CPU does it, also in Linux.
        let (rip, rcx, r11) = (after_call(), after_call(), registers.rflags);
        assert_eq!(machine.guest.registers, Registers { rip, rcx, r11, ..registers }, "call {number}");
    }
    // It goes on where it was.
    for _ in 0..100 {
        assert_eq!(machine.enter(), Reason::CALL);
        assert_eq!(machine.guest.registers.rip, after_call());
    }
}

fn it_only_sees_its_own(machine: &mut Machine) {
    let own = 0;
    let bits = |kind: u64| 4 | kind;
    const WRITES: u64 = 2;
    const RUNS: u64 = 16;
    for address in [
        0,
        NOTHING,
        DATA + PAGE,
        // Of this program: its variables, its code, its stack and more.
        &raw const own as u64,
        &raw const machine.guest as u64,
        code(),
        STACK_END - 8,
        DATA_WINDOW,
        UPPER_PART.start,
    ] {
        assert_eq!(machine.fail(at!(guest_load), address), (PAGE_FAULT, bits(0), address));
        assert_eq!(machine.guest.registers.rip, at!(guest_load), "it can try again");
        assert_eq!(machine.fail(at!(guest_store), address), (PAGE_FAULT, bits(WRITES), address));
        assert_eq!(machine.fail(at!(guest_jump), address), (PAGE_FAULT, bits(RUNS), address));
    }
    // The CPU can say that there is something, but not what.
    for address in [KERNEL_BASE, DIRECT_MAP_BASE, 0xffff_ffff_ffff_f000] {
        let (vector, error_code, fault_address) = machine.fail(at!(guest_load), address);
        assert_eq!((vector, error_code & !1, fault_address), (PAGE_FAULT, bits(0), address));
    }
    // What it has, it can only use as it was said.
    assert_eq!(machine.fail(at!(guest_store), CODE), (PAGE_FAULT, bits(WRITES) | 1, CODE));
    assert_eq!(machine.fail(at!(guest_jump), DATA), (PAGE_FAULT, bits(RUNS) | 1, DATA));
    const UNDEFINED: u64 = 6;
    assert_eq!(machine.fail(at!(guest_undefined), 0).0, UNDEFINED);
    // This address does not exist. The CPU does not even get there.
    const PROTECTION: u64 = 13;
    let before = machine.guest.registers.clone();
    assert_eq!(machine.fail(1 << 47, 0), (PROTECTION, 0, 0), "nothing of what others did");
    assert_eq!(machine.guest.registers, Registers { rip: 1 << 47, rax: 0, rdx: 0, rdi: 0, ..before });
}

fn both_see_the_same(machine: &mut Machine) {
    for value in 1..50 {
        machine.store(DATA + 8, value);
        assert_eq!([read(DATA + 8), read(DATA_WINDOW + 8)], [value; 2]);
        write(DATA + 16, value + 1000);
        assert_eq!(machine.load(DATA + 16), value + 1000);
    }
    // Something that comes later, where there was nothing at all.
    let memory = create_memory(PAGE).expect("there is memory");
    map(machine.space, FAR, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    write(FAR, 5);
    assert_eq!(machine.load(FAR), 5);
    // The kernel also looks there, for this thread.
    let text = "self-test: this was written by another program";
    // SAFETY: that is as long as it is, and it is less than a page.
    unsafe { (FAR as *mut u8).copy_from_nonoverlapping(text.as_ptr(), text.len()) };
    // SAFETY: the kernel only reads the text.
    let log = |address| unsafe { call(LOG, [0, address, text.len() as u64]) }.map(drop);
    assert_eq!(log(FAR), Ok(()));
    // SAFETY: nothing uses it any more.
    unsafe { unmap(machine.space, FAR, PAGE) }.expect("it is there");
    assert_eq!(log(FAR), Err(Error::BAD_ADDRESS));
    assert_eq!(machine.fail(at!(guest_load), FAR), (PAGE_FAULT, 4, FAR));
    // The other one could also have something in the upper part, but this does not see it there.
    let both_parts = UPPER_PART.start - PAGE;
    map(machine.space, both_parts, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    map(machine.space, UPPER_PART.start, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    assert_eq!(machine.load(UPPER_PART.start), read(both_parts));
    assert_eq!(log(UPPER_PART.start - text.len() as u64 + 1), Err(Error::BAD_ADDRESS));
    assert_eq!(log(UPPER_PART.start), Err(Error::BAD_ADDRESS));
    // SAFETY: nothing uses it any more.
    unsafe { unmap(machine.space, both_parts, 2 * PAGE) }.expect("it is there");
    close(memory).expect("it is open");
}

fn segments() -> [u64; 2] {
    let (fs, gs): (u64, u64);
    // SAFETY: they only read.
    unsafe { asm!("rdfsbase {}", "rdgsbase {}", out(reg) fs, out(reg) gs) };
    [fs, gs]
}

fn set_segments([fs, gs]: [u64; 2]) {
    // SAFETY: nothing here uses these segments.
    unsafe { asm!("wrfsbase {}", "wrgsbase {}", in(reg) fs, in(reg) gs) };
}

/// More threads than CPUs: at any moment, others can use the registers of this one.
fn segments_at_once(team: &mut Team, machine: &Machine) {
    fn enter_often(own: Own) {
        let mut machine = Machine::new(Handle((own.number >> 8) as u32));
        let place = DATA + 64 + (own.number & 0xff) * 16;
        let bases = [place, place + 8];
        let own_bases = [place << 4, place << 5];
        machine.store(place, place);
        machine.store(place + 8, place + 8);
        machine.guest.fs_base = bases[0];
        machine.guest.gs_base = bases[1];
        set_segments(own_bases);
        for _ in 0..2000 {
            machine.ask(at!(guest_segments), 0, 0);
            let Registers { rax, rdx, rsi, rdi, .. } = machine.guest.registers;
            assert_eq!([[rax, rdx], [rsi, rdi]], [bases; 2]);
            assert_eq!([machine.guest.fs_base, machine.guest.gs_base], bases);
            assert_eq!(segments(), own_bases);
        }
    }
    (0..8).for_each(|number| _ = team.start(enter_often, u64::from(machine.space.0) << 8 | number));
    team.join();
}

fn registers_that_the_kernel_does_not_use(machine: &mut Machine) {
    set_segments([0x1111, 0x2222]);
    write(DATA + 24, 24);
    write(DATA + 32, 32);
    [machine.guest.fs_base, machine.guest.gs_base] = [DATA + 24, DATA + 32];
    assert_eq!(machine.ask(at!(guest_segments), 0, 0), DATA + 24);
    let Registers { rdx, rsi, rdi, .. } = machine.guest.registers;
    assert_eq!([rdx, rsi, rdi], [DATA + 32, 24, 32]);
    assert_eq!(segments(), [0x1111, 0x2222]);
    // It can also change them by itself.
    assert_eq!(machine.go(at!(guest_set_segments), 0x3333, 0x4444, 0), Reason::CALL);
    assert_eq!([machine.guest.fs_base, machine.guest.gs_base], [0x3333, 0x4444]);
    assert_eq!(segments(), [0x1111, 0x2222]);

    assert_eq!(machine.go(at!(guest_set_vectors), 0x5555, 0x6666, 0), Reason::CALL);
    // Others use them meanwhile, if there is time for that.
    sleep(MS);
    assert_eq!(machine.go(at!(guest_vectors), 0, 0, 0), Reason::CALL);
    assert_eq!([machine.guest.registers.rax, machine.guest.registers.rdx], [0x5555, 0x6666]);
}

fn flags(machine: &mut Machine) {
    const TRAP: u64 = 1 << 8;
    const INTERRUPTS: u64 = 1 << 9;
    const PRIVILEGE: u64 = 0b11 << 12;
    machine.guest.registers.rsp = DATA + PAGE;
    for all in [0, !TRAP] {
        machine.guest.registers.rflags = all;
        let flags = machine.ask(at!(guest_flags), 0, 0);
        assert_eq!(flags & (INTERRUPTS | PRIVILEGE | TRAP), INTERRUPTS, "{flags:#x}");
        assert_eq!(flags >> 22, 0);
    }
    // A translator can go step by step.
    write(DATA, 0);
    machine.guest.registers.rflags = TRAP;
    const DEBUG: u64 = 1;
    assert_eq!(machine.fail(at!(guest_count), DATA).0, DEBUG);
    assert_eq!(read(DATA), 1);
    machine.guest.registers.rflags = 0;
}

/// A translator can have several programs, and see a different one each time.
fn take_turns(own_space: Handle) {
    let mut machines = [1, 2, 3].map(|number| {
        let data = create_memory(PAGE).expect("there is memory");
        let mut machine = Machine::new(create_program(own_space, data));
        close(data).expect("it is open");
        machine.store(DATA, number);
        machine
    });
    for round in 1..500 {
        for (number, machine) in (1..).zip(&mut machines) {
            assert_eq!(machine.load(DATA), number * round);
            assert_eq!(read(DATA), number * round, "this sees another one");
            machine.store(DATA, number * (round + 1));
        }
    }
    // What this thread sees goes on, even if nobody has a handle to it.
    for machine in machines {
        close(machine.space).expect("it is open");
    }
    assert_eq!(read(DATA), 3 * 500);
}

/// What the threads of these tests share.
static SHARED: AtomicU32 = AtomicU32::new(0);

/// Until somebody interrupts it. The number is the space.
fn count(own: Own) {
    let mut machine = Machine::new(Handle(own.number as u32));
    machine.guest.registers.rbx = 0x7777;
    assert_eq!(machine.go(at!(guest_count), 0, 0, DATA), Reason::INTERRUPT);
    let Registers { rip, rbx, rdi, .. } = machine.guest.registers;
    // Between its two instructions, or before the first.
    assert!([0, 4].contains(&(rip - at!(guest_count))), "{rip:#x}");
    assert_eq!((rbx, rdi), (0x7777, DATA));
    // As a signal: something else, and then back to what it was doing.
    let before = machine.guest.clone();
    machine.store(DATA + 40, 40);
    machine.guest = before;
    let count = read(DATA);
    interrupt(own.me).expect("it can");
    assert_eq!(machine.enter(), Reason::INTERRUPT);
    machine.guest.registers.rflags |= 1 << 8;
    // One step at a time, so that it always gets somewhere: the sum and the jump.
    (0..4).for_each(|_| assert_eq!(machine.enter(), Reason::FAULT));
    assert_eq!(read(DATA), count + 2);
}

fn interruptions(team: &mut Team, machine: &mut Machine) {
    for _ in 0..20 {
        write(DATA_WINDOW, 0);
        let thread = team.start(count, u64::from(machine.space.0));
        while read(DATA_WINDOW) == 0 {
            spin_loop();
        }
        interrupt(thread).expect("it can");
        team.join();
        assert_eq!(read(DATA_WINDOW + 40), 40);
        write(DATA_WINDOW + 40, 0);
    }
    // If it comes before, it is not lost, and it only counts once.
    let me = team.start(
        |own| {
            let mut machine = Machine::new(Handle(own.number as u32));
            interrupt(own.me).expect("it can");
            interrupt(own.me).expect("it can");
            machine.guest.registers = Registers { rip: 1, rax: 2, rflags: !0, ..Registers::default() };
            let before = machine.guest.clone();
            assert_eq!(machine.enter(), Reason::INTERRUPT);
            assert_eq!(machine.guest, before, "it has not moved");
            machine.guest.registers.rflags = 0;
            assert_eq!(machine.ask(CODE, 3, 0), 3);
        },
        u64::from(machine.space.0),
    );
    wait_for(ConditionKind::ENDED, me, soon()).expect("it does not wait for anything");
    team.join();
}

/// The words of a program are the same for all its threads, and for this one.
fn words(team: &mut Team, machine: &mut Machine) {
    fn wait_there(own: Own) {
        let mut machine = Machine::new(Handle(own.number as u32));
        assert_eq!(machine.load(DATA + 48), 1);
        SHARED.fetch_add(1, Ordering::Release);
        // SAFETY: from here on, this thread sees it there.
        let word = unsafe { AtomicU32::from_ptr((DATA + 48) as *mut u32) };
        while word.load(Ordering::Acquire) == 1 {
            wait_any(&[not_same(word, 1, Handle(0))], soon()).expect("it is told");
        }
        assert_eq!(machine.load(DATA + 48), 2);
    }
    for address in [DATA, DATA_WINDOW] {
        SHARED.store(0, Ordering::Relaxed);
        write(DATA_WINDOW + 48, 1);
        (0..3).for_each(|_| _ = team.start(wait_there, u64::from(machine.space.0)));
        while SHARED.load(Ordering::Acquire) < 3 {
            spin_loop();
        }
        sleep(5 * MS);
        machine.store(DATA + 48, 2);
        // SAFETY: this thread also sees it there.
        let word = unsafe { AtomicU32::from_ptr((address + 48) as *mut u32) };
        wake(word, u64::MAX, 0).expect("it is there");
        team.join();
    }
}

/// Several threads of the same program at once.
fn share(team: &mut Team, machine: &mut Machine) {
    static TOTAL: AtomicU64 = AtomicU64::new(0);
    fn add(own: Own) {
        let mut machine = Machine::new(Handle((own.number >> 8) as u32));
        let place = DATA + 256 + 8 * (own.number & 0xff);
        for round in 0..300 {
            assert_eq!(machine.go(at!(guest_set_vectors), round, own.number, 0), Reason::CALL);
            machine.store(place, own.number + round);
            assert_eq!(machine.load(place), own.number + round);
            assert_eq!(machine.go(at!(guest_vectors), 0, 0, 0), Reason::CALL);
            assert_eq!([machine.guest.registers.rax, machine.guest.registers.rdx], [round, own.number]);
        }
        TOTAL.fetch_add(1, Ordering::Relaxed);
    }
    TOTAL.store(0, Ordering::Relaxed);
    let numbers = (0..8).map(|index| u64::from(machine.space.0) << 8 | index);
    numbers.for_each(|number| _ = team.start(add, number));
    team.join();
    assert_eq!(TOTAL.load(Ordering::Relaxed), 8);
}

/// Another thread, as a translator, uses what this one removes from the program.
pub fn remove_while_in_use(process: Handle, own_space: Handle) {
    fn use_removed(own: Own) {
        let mut machine = Machine::new(Handle(own.number as u32));
        machine.store(DATA, 1);
        loop {
            // If it was removed before this, it cannot be there after it.
            let is_removed = SHARED.load(Ordering::Acquire) == 2;
            write(REMOVED, 1);
            if is_removed {
                log!("self-test: it still is there");
                exit(9);
            }
            SHARED.compare_exchange(0, 1, Ordering::Release, Ordering::Relaxed).ok();
        }
    }
    let data = create_memory(PAGE).expect("there is memory");
    let space = create_program(own_space, data);
    map(space, REMOVED, data, 0, PAGE, RW).expect("nothing uses these addresses");
    let mut team = Team::new(process, own_space, 1);
    team.start(use_removed, space.0.into());
    while SHARED.load(Ordering::Acquire) == 0 {
        spin_loop();
    }
    // SAFETY: not safe by design, the other thread must notice.
    unsafe { unmap(space, REMOVED, PAGE) }.expect("it is there");
    SHARED.store(2, Ordering::Release);
    loop {
        spin_loop();
    }
}
