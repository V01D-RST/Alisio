//! Exception and interrupt entry: from the CPU to a [`Handler`], and back.
//!
//! Section, table and figure numbers are from the Intel SDM vol. 3A, order number 253668-093.

use core::arch::{asm, naked_asm};
use core::fmt;

use crate::segments::{KERNEL_CODE, TablePointer};

const VECTORS: usize = 256;
/// The first ones are the CPU's own (7.2), and the rest are interrupts.
const EXCEPTIONS: usize = 32;

const NMI: usize = 2;
const DOUBLE_FAULT: usize = 8;
const MACHINE_CHECK: usize = 18;

/// What was running when the exception happened. `rip` is the instruction to blame for
/// faults, and the one after it for traps and interrupts (7.5).
#[derive(Debug)]
#[repr(C)]
pub struct Frame {
    // Pushed by `save_registers`, last one first.
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    // Pushed by `stub`.
    pub vector: u64,
    /// Zero for exceptions that have none.
    pub error_code: u64,
    // Pushed by the CPU (figure 7-9).
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl fmt::Display for Frame {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { rax, rbx, rcx, rdx, rsi, rdi, rbp, r8, r9, r10, r11, r12, r13, r14, r15, .. } = self;
        let Self { vector, error_code, rip, rflags, rsp, .. } = self;
        writeln!(
            f,
            "rip {rip:016x}  rsp {rsp:016x}  rflags {rflags:08x}  vector {vector}  code {error_code:#x}"
        )?;
        writeln!(f, "rax {rax:016x}  rbx {rbx:016x}  rcx {rcx:016x}")?;
        writeln!(f, "rdx {rdx:016x}  rsi {rsi:016x}  rdi {rdi:016x}")?;
        writeln!(f, "rbp {rbp:016x}  r8  {r8:016x}  r9  {r9:016x}")?;
        writeln!(f, "r10 {r10:016x}  r11 {r11:016x}  r12 {r12:016x}")?;
        write!(f, "r13 {r13:016x}  r14 {r14:016x}  r15 {r15:016x}")
    }
}

/// The kernel's reaction. Both functions run with interrupts off.
pub trait Handler {
    /// Every exception is fatal for now, so it does not return. `fault_address` is CR2, read
    /// before anything could overwrite it.
    fn exception(frame: &Frame, fault_address: u64) -> !;

    /// On the stack of whatever was running, which continues afterwards.
    fn interrupt(vector: u8);
}

/// Interrupt descriptor table (7.10).
#[derive(Debug)]
#[repr(C, align(16))]
pub struct Idt([[u64; 2]; VECTORS]);

impl Idt {
    /// Sends all exceptions and interrupts to `H`.
    pub fn new<H: Handler>() -> Self {
        let mut table = [[0; 2]; VECTORS];
        let interrupts = (0..).map(interrupt_stub::<H>);
        for (vector, (entry, stub)) in
            table.iter_mut().zip(stubs::<H>().into_iter().chain(interrupts)).enumerate()
        {
            // These can strike when the current stack is unusable (7.14.5).
            let emergency_stack = match vector {
                NMI => 1,
                DOUBLE_FAULT => 2,
                MACHINE_CHECK => 3,
                _ => 0,
            };
            *entry = gate(stub, emergency_stack);
        }
        Self(table)
    }

    /// Makes this CPU use the table. All of them can share it.
    ///
    /// # Safety
    /// Ring 0, after [`crate::segments::CpuTables::load`].
    pub unsafe fn load(&'static self) {
        let pointer = TablePointer { limit: size_of_val(&self.0) as u16 - 1, base: self.0.as_ptr() as u64 };
        // SAFETY: being borrowed for good, the table never moves or changes.
        unsafe { asm!("lidt [{}]", in(reg) &raw const pointer, options(readonly, nostack, preserves_flags)) };
    }
}

/// Interrupt gate: further interrupts stay off (figure 7-8, table 3-2).
/// `stack` is 0 to stay on the current one, or the number of an emergency stack.
const fn gate(handler: u64, stack: u8) -> [u64; 2] {
    const PRESENT: u64 = 1 << 47;
    const TYPE_INTERRUPT_GATE: u64 = 0xe << 40;
    let low = (handler & 0xffff) | (KERNEL_CODE as u64) << 16 | (stack as u64) << 32;
    [low | TYPE_INTERRUPT_GATE | PRESENT | (handler >> 16 & 0xffff) << 48, handler >> 32]
}

/// Whether the CPU pushes an error code (table 7-1).
const fn has_error_code(vector: u32) -> bool {
    matches!(vector, 8 | 10..=14 | 17 | 21)
}

fn stubs<H: Handler>() -> [u64; EXCEPTIONS] {
    macro_rules! table {
        ($($vector:literal)*) => { [$(stub::<H, $vector> as *const () as u64),*] };
    }
    table!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31)
}

/// Where the CPU lands. Makes the stack look the same for every vector.
#[unsafe(naked)]
extern "sysv64" fn stub<H: Handler, const VECTOR: u32>() -> ! {
    naked_asm!(
        ".if {missing_error_code}",
        "push 0",
        ".endif",
        "push {vector}",
        "jmp {save_registers}",
        missing_error_code = const !has_error_code(VECTOR) as u32,
        vector = const VECTOR,
        save_registers = sym save_registers::<H>,
    )
}

const _: () = assert!(size_of::<Frame>().is_multiple_of(16));

/// Completes the [`Frame`]. The CPU aligned the stack to 16 bytes before pushing its part
/// (7.14.2) and a frame is a multiple of that, so the stack is aligned for the call.
#[unsafe(naked)]
extern "sysv64" fn save_registers<H: Handler>() -> ! {
    naked_asm!(
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rbp",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push rbx",
        "push rax",
        "cld",
        "mov rdi, rsp",
        "mov rsi, cr2",
        "xor ebp, ebp", // ends the frame-pointer chain
        "call {enter}",
        "ud2",
        enter = sym enter::<H>,
    )
}

extern "sysv64" fn enter<H: Handler>(frame: &Frame, fault_address: u64) -> ! {
    H::exception(frame, fault_address)
}

/// Bytes of code for each vector in [`interrupt_stubs`].
const STUB_SIZE: usize = 16;

/// Where the CPU lands for the interrupt that comes `index` after the exceptions.
fn interrupt_stub<H: Handler>(index: u64) -> u64 {
    interrupt_stubs::<H> as *const () as u64 + index * STUB_SIZE as u64
}

/// One entry point for each interrupt, all of the same size.
#[unsafe(naked)]
extern "sysv64" fn interrupt_stubs<H: Handler>() -> ! {
    naked_asm!(
        ".set vector, {first}",
        ".rept {count}",
        "2:",
        "pushq $vector",
        "jmp {common}",
        ".org 2b + {size}, 0xcc", // `int3` up to the next one
        ".set vector, vector + 1",
        ".endr",
        first = const EXCEPTIONS,
        count = const VECTORS - EXCEPTIONS,
        size = const STUB_SIZE,
        common = sym interrupt::<H>,
        options(att_syntax),
    )
}

/// Saves what a function is free to change, and restores it. The CPU aligned the stack to 16
/// bytes (7.14.2) and pushed 5 words; the vector and these make 16, so it is aligned again.
#[unsafe(naked)]
extern "sysv64" fn interrupt<H: Handler>() -> ! {
    naked_asm!(
        "push rbp",
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "cld",
        "mov edi, [rsp + 10 * 8]",
        "xor ebp, ebp", // ends the frame-pointer chain
        "call {enter}",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "pop rbp",
        "add rsp, 8", // the vector
        "iretq",
        enter = sym enter_interrupt::<H>,
    )
}

extern "sysv64" fn enter_interrupt<H: Handler>(vector: u64) {
    H::interrupt(vector as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;
    impl Handler for Nothing {
        fn exception(_: &Frame, _: u64) -> ! {
            unreachable!()
        }
        fn interrupt(_: u8) {}
    }

    /// `push` and `jmp` (Intel SDM vol. 2).
    #[test]
    fn every_interrupt_has_an_entry_point_with_its_own_number() {
        for vector in EXCEPTIONS..VECTORS {
            let stub = interrupt_stub::<Nothing>((vector - EXCEPTIONS) as u64) as *const [u8; STUB_SIZE];
            // SAFETY: that is code of this program.
            let code = unsafe { *stub };
            let (pushed, next) = match code[0] {
                0x6a => (u32::from(code[1]), 2),
                0x68 => (u32::from_le_bytes(code[1..5].try_into().unwrap()), 5),
                other => panic!("vector {vector} starts with {other:#x}"),
            };
            assert_eq!((pushed as usize, code[next]), (vector, 0xe9));
            let distance = i32::from_le_bytes(code[next + 1..next + 5].try_into().unwrap());
            let target = (stub as i64 + next as i64 + 5 + i64::from(distance)) as u64;
            assert_eq!(target, interrupt::<Nothing> as *const () as u64);
        }
    }

    #[test]
    fn a_gate_scatters_the_handler_address_as_the_cpu_expects() {
        // Selector 8, type 0xe, present.
        assert_eq!(gate(0, 0), [0x0000_8e00_0008_0000, 0]);
        assert_eq!(gate(0x1122_3344_5566_7788, 3), [0x5566_8e03_0008_7788, 0x1122_3344]);
    }
}
