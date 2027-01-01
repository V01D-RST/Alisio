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

//! The way from the kernel to a program, and back. A program is like a function that the
//! kernel calls: [`run`] returns when it asks for something, fails or is interrupted.
//!
//! In CPUs with Meltdown, the kernel is not in the page tables that programs run with. The
//! exceptions are the code of this module and of `exceptions`, in the section `.entry`, the
//! interrupt descriptors, and one page for each CPU, the [`Gateway`]. Programs could read those,
//! so they must never have anything of another program, or of value. The only exception is what
//! the CPU itself leaves in the gateway when it goes from one to the other: where a program
//! was, and for a few instructions its RAX.
//!
//! Section, table and figure numbers are from the Intel SDM, order number 325462-093 (all
//! volumes).

use core::arch::{asm, naked_asm};
use core::mem::offset_of;

/// Those of a program that the kernel uses. The others stay in the CPU.
pub use alisio_abi::program::Registers;

use crate::exceptions::Frame;
use crate::segments::{
    CpuTables, EMERGENCY_STACKS, KERNEL_CODE, KERNEL_DATA, PROGRAM_BASE, PROGRAM_CODE, PROGRAM_DATA,
};
use crate::{cpu, extended, msr};

/// Everything that a CPU needs before it can reach the rest of the kernel's memory. While the
/// kernel runs, the GS segment starts here.
#[repr(C, align(4096))]
pub struct Gateway {
    /// Whatever the kernel wants, for `cpu::local`. This must be the first field.
    local: u64,
    /// RAX of the program, for a moment.
    scratch: u64,
    /// Page tables of the kernel, or 0 if those of programs have it all.
    kernel_root: u64,
    /// Where the registers of the program go, and where [`run`] left its stack.
    registers: u64,
    stack: u64,
    /// `IA32_SPEC_CTRL` for the kernel, or 0 if it is always the same.
    speculation_in_kernel: u32,
    speculation_in_programs: u32,
    /// 1 if the CPU must clear its buffers before a program runs.
    clear_buffers: u16,
    /// Any segment that can be written, because `VERW` needs one.
    data_segment: u16,
    /// The large stacks for emergencies: this page only has room for the registers.
    emergency_stacks: [u64; EMERGENCY_STACKS],
    /// Address of `returning`.
    returning_address: u64,
    tables: CpuTables,
    first_stacks: [EmergencyFrame; EMERGENCY_STACKS],
    /// The stack for whatever interrupts a program: what the CPU pushes, and what the entry
    /// points of `exceptions` add. The end is also what `iretq` takes to go to the program.
    above_returning: [u64; 3],
    returning: Returning,
}

/// Room for a [`Frame`]. The CPU aligns the stack to 16 bytes.
#[repr(C, align(16))]
struct EmergencyFrame([u8; size_of::<Frame>()]);

/// What the CPU takes from the stack to return to a program, and leaves there when something
/// interrupts it (vol. 3A, figure 7-9).
#[derive(Default)]
#[repr(C)]
struct Returning {
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

const _: () = assert!(size_of::<Gateway>() == 4096);
const _: () = assert!((offset_of!(Gateway, returning) + size_of::<Returning>()).is_multiple_of(16));

/// RFLAGS (vol. 1, 3.4.3): the bit that is always 1, and the one that lets interrupts through.
const FLAGS_FIXED: u64 = 1 << 1;
const FLAGS_INTERRUPTS: u64 = 1 << 9;
/// Those that a program can change: CF, PF, AF, ZF, SF, TF, DF, OF, AC and ID.
const FLAGS_OF_PROGRAMS: u64 =
    1 << 0 | 1 << 2 | 1 << 4 | 1 << 6 | 1 << 7 | 1 << 8 | 1 << 10 | 1 << 11 | 1 << 18 | 1 << 21;

/// Leaves in RFLAGS only what a program can decide.
fn clean_flags(rflags: u64) -> u64 {
    rflags & FLAGS_OF_PROGRAMS | FLAGS_FIXED | FLAGS_INTERRUPTS
}

impl Stop {
    /// The same as if an exception had interrupted the kernel, for a report.
    pub fn frame(self, registers: &Registers) -> Frame {
        let &Registers { rax, rbx, rcx, rdx, rsi, rdi, rbp, r8, r9, r10, .. } = registers;
        let &Registers { r11, r12, r13, r14, r15, rip, rflags, rsp, .. } = registers;
        let Self { vector, error_code } = self;
        let (cs, ss) = (PROGRAM_CODE.into(), PROGRAM_DATA.into());
        Frame {
            rax,
            rbx,
            rcx,
            rdx,
            rsi,
            rdi,
            rbp,
            r8,
            r9,
            r10,
            r11,
            r12,
            r13,
            r14,
            r15,
            vector,
            error_code,
            rip,
            cs,
            rflags,
            rsp,
            ss,
        }
    }
}

/// Why a program is not running any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Stop {
    /// That of the exception or interrupt, or [`CALL`].
    pub vector: u64,
    /// Zero for those that have none.
    pub error_code: u64,
}

/// What the CPU says of an address that cannot exist (vol. 3A, table 7-1).
const GENERAL_PROTECTION: u64 = 13;

/// The program used `SYSCALL`.
pub const CALL: u64 = 256;

/// What a CPU gives to programs, and how it protects itself from them.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Values for `IA32_SPEC_CTRL`. Both are 0 if the CPU does not have it.
    pub speculation_in_kernel: u64,
    pub speculation_in_programs: u64,
    pub clear_buffers: bool,
    /// The kernel cannot run code of programs, nor touch their memory by mistake.
    pub smep: bool,
    pub smap: bool,
    /// Programs cannot see where the tables of the CPU are.
    pub umip: bool,
    pub avx: bool,
}

/// Control registers (vol. 3A, 2.5).
mod control {
    pub const CR0_MONITOR_COPROCESSOR: u64 = 1 << 1;
    pub const CR0_EMULATION: u64 = 1 << 2;
    pub const CR0_TASK_SWITCHED: u64 = 1 << 3;
    pub const CR0_NUMERIC_ERROR: u64 = 1 << 5;
    pub const CR0_ALIGNMENT: u64 = 1 << 18;
    /// Physical address extension, machine checks, global pages, VMX and SMX: what the kernel
    /// or the firmware may be using.
    pub const CR4_KEPT: u64 = 1 << 5 | 1 << 6 | 1 << 7 | 1 << 13 | 1 << 14;
    pub const CR4_SSE: u64 = 1 << 9;
    pub const CR4_SSE_EXCEPTIONS: u64 = 1 << 10;
    pub const CR4_UMIP: u64 = 1 << 11;
    pub const CR4_FSGSBASE: u64 = 1 << 16;
    pub const CR4_XSAVE: u64 = 1 << 18;
    pub const CR4_SMEP: u64 = 1 << 20;
    pub const CR4_SMAP: u64 = 1 << 21;
}
use control::*;

impl Gateway {
    /// To be completed by [`Self::load`].
    pub const EMPTY: Self = Self {
        local: 0,
        scratch: 0,
        kernel_root: 0,
        registers: 0,
        stack: 0,
        speculation_in_kernel: 0,
        speculation_in_programs: 0,
        clear_buffers: 0,
        data_segment: KERNEL_DATA,
        emergency_stacks: [0; EMERGENCY_STACKS],
        returning_address: 0,
        tables: CpuTables::EMPTY,
        first_stacks: [const { EmergencyFrame([0; size_of::<Frame>()]) }; EMERGENCY_STACKS],
        above_returning: [0; 3],
        returning: Returning { rip: 0, cs: 0, rflags: 0, rsp: 0, ss: 0 },
    };

    /// Makes this CPU use it, and remember `local`. `emergency_stacks` are the addresses just
    /// past the end of each one.
    ///
    /// # Safety
    /// Ring 0 with interrupts off, and the stacks must be mapped, writable, at least large
    /// enough for the exception handler, and used by nothing else, ever.
    pub unsafe fn load(&'static mut self, local: u64, emergency_stacks: [u64; EMERGENCY_STACKS]) {
        self.local = local;
        self.emergency_stacks = emergency_stacks;
        self.returning_address = (&raw const self.returning) as u64;
        let first_stacks =
            self.first_stacks.each_ref().map(|s| (&raw const *s) as u64 + size_of_val(s) as u64);
        let program_stack = self.returning_address + size_of::<Returning>() as u64;
        let address = (&raw const *self) as u64;
        // SAFETY: the small stacks have room for what the entry points put there, and are part
        // of this, which is there for good. Loading the segments forgets where GS starts, so
        // that goes after. Programs start with theirs at 0.
        unsafe {
            self.tables.load(first_stacks, program_stack);
            msr::write(msr::GS_BASE, address);
            msr::write(msr::KERNEL_GS_BASE, 0);
        }
    }
}

/// Lets this CPU run programs.
///
/// # Safety
/// After [`Gateway::load`]. The CPU must have XSAVE, FSGSBASE and what `settings` uses.
pub unsafe fn open(settings: Settings) {
    let Settings { speculation_in_kernel: kernel, speculation_in_programs: programs, .. } = settings;
    let (mut cr0, mut cr4): (u64, u64);
    // SAFETY: ring 0, and reading these has no effects.
    unsafe {
        asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4, options(nomem, nostack, preserves_flags));
    }
    // Every instruction of the floating-point unit works, and its errors are exceptions.
    cr0 &= !(CR0_EMULATION | CR0_TASK_SWITCHED | CR0_ALIGNMENT);
    cr0 |= CR0_MONITOR_COPROCESSOR | CR0_NUMERIC_ERROR;
    // Whatever the firmware allowed, programs can read the clock, but not the performance
    // counters, and they have no registers that the kernel does not save.
    cr4 = cr4 & CR4_KEPT | CR4_SSE | CR4_SSE_EXCEPTIONS | CR4_FSGSBASE | CR4_XSAVE;
    for (is_present, bit) in [(settings.smep, CR4_SMEP), (settings.smap, CR4_SMAP), (settings.umip, CR4_UMIP)]
    {
        cr4 |= if is_present { bit } else { 0 };
    }
    // The upper half of the register is reserved.
    let to_switch = if kernel == programs { 0 } else { kernel as u32 };
    let segments = u64::from(PROGRAM_BASE) << 48 | u64::from(KERNEL_CODE) << 32;
    // SAFETY: the CPU has all of these, as promised by the caller. None of the bits changes
    // what the kernel does. The entry point is ready for any program. The GS segment is the
    // gateway, where only this CPU writes.
    unsafe {
        asm!("mov cr0, {}", "mov cr4, {}", in(reg) cr0, in(reg) cr4, options(nostack, preserves_flags));
        extended::enable(settings.avx);
        asm!("mov gs:[{at}], {value:e}", at = const offset_of!(Gateway, speculation_in_kernel),
            value = in(reg) to_switch, options(nostack, preserves_flags));
        asm!("mov gs:[{at}], {value:e}", at = const offset_of!(Gateway, speculation_in_programs),
            value = in(reg) programs as u32, options(nostack, preserves_flags));
        asm!("mov gs:[{at}], {value:x}", at = const offset_of!(Gateway, clear_buffers),
            value = in(reg) u16::from(settings.clear_buffers), options(nostack, preserves_flags));
        if kernel != 0 {
            msr::write(msr::SPEC_CTRL, kernel);
        }
        // Without a segment, `SYSENTER` is an error (vol. 2B). An INIT does not clear it.
        msr::write(msr::SYSENTER_CS, 0);
        msr::write(msr::STAR, segments);
        msr::write(msr::LSTAR, call as *const () as u64);
        // Everything off, as after `push 2; popfq`: interrupts, single steps, backwards copies,
        // access to memory of programs...
        msr::write(msr::FMASK, 0xffff_ffff & !FLAGS_FIXED);
        msr::write(msr::EFER, msr::read(msr::EFER) | msr::EFER_SYSCALL);
    }
}

/// Runs a program until something stops it, with interrupts off again.
///
/// If the kernel is hidden, `roots` are the page tables of the program and those of the
/// kernel, which must be in use. If not, they are `None`, and those of the program are the
/// ones in use.
///
/// # Safety
/// Interrupts must be off, and no lock held. This CPU must have gone through [`open`]. The page
/// tables of the program must only give it what is for it, and they must also have the section
/// `.entry`, the interrupt descriptors and the gateways of all CPUs, at the same addresses as
/// those of the kernel.
pub unsafe fn run(registers: &mut Registers, roots: Option<(u64, u64)>) -> Stop {
    // `iretq` would fail in the kernel, not in the program.
    if !cpu::can_exist(registers.rip) {
        return Stop { vector: GENERAL_PROTECTION, error_code: 0 };
    }
    registers.rflags = clean_flags(registers.rflags);
    let (program, kernel) = roots.unwrap_or((0, 0));
    // SAFETY: promised by the caller, and the registers are fit for a program.
    unsafe { enter(registers, program, kernel) }
}

/// Moves all registers but RAX, RIP, RFLAGS and RSP, to or from the [`Registers`] at RAX or
/// RDI. The numbers are their places there.
macro_rules! registers {
    (save) => {
        "mov [rax + 0x08], rbx; mov [rax + 0x10], rcx; mov [rax + 0x18], rdx; mov [rax + 0x20], rsi
         mov [rax + 0x28], rdi; mov [rax + 0x30], rbp; mov [rax + 0x38], r8; mov [rax + 0x40], r9
         mov [rax + 0x48], r10; mov [rax + 0x50], r11; mov [rax + 0x58], r12; mov [rax + 0x60], r13
         mov [rax + 0x68], r14; mov [rax + 0x70], r15"
    };
    (load) => {
        "mov rbx, [rdi + 0x08]; mov rcx, [rdi + 0x10]; mov rdx, [rdi + 0x18]; mov rsi, [rdi + 0x20]
         mov rbp, [rdi + 0x30]; mov r8, [rdi + 0x38]; mov r9, [rdi + 0x40]
         mov r10, [rdi + 0x48]; mov r11, [rdi + 0x50]; mov r12, [rdi + 0x58]; mov r13, [rdi + 0x60]
         mov r14, [rdi + 0x68]; mov r15, [rdi + 0x70]
         mov rdi, [rdi + 0x28]"
    };
}

/// Leaves for [`back`] what a function must preserve.
#[unsafe(naked)]
unsafe extern "sysv64" fn enter(registers: *mut Registers, program_root: u64, kernel_root: u64) -> Stop {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov gs:[{stack}], rsp",
        "mov gs:[{registers}], rdi",
        "mov gs:[{kernel_root}], rdx",
        "jmp {leave}",
        stack = const offset_of!(Gateway, stack),
        registers = const offset_of!(Gateway, registers),
        kernel_root = const offset_of!(Gateway, kernel_root),
        leave = sym leave,
    )
}

/// Goes to the program whose [`Registers`] are at RDI, with the page tables in RSI. After the
/// buffers are cleared, this only touches what is of the program itself.
#[unsafe(naked)]
#[unsafe(link_section = ".entry")]
unsafe extern "sysv64" fn leave() -> ! {
    naked_asm!(
        "mov rax, [rdi + {rip}]",
        "mov gs:[{returning} + {to_rip}], rax",
        "mov qword ptr gs:[{returning} + {to_cs}], {code}",
        "mov rax, [rdi + {rflags}]",
        "mov gs:[{returning} + {to_rflags}], rax",
        "mov rax, [rdi + {rsp}]",
        "mov gs:[{returning} + {to_rsp}], rax",
        "mov qword ptr gs:[{returning} + {to_ss}], {data}",
        "mov rax, [rdi + {rax}]",
        "mov gs:[{scratch}], rax",
        // From here on, there are no returns, nor any other indirect jumps.
        "cmp dword ptr gs:[{speculation_in_kernel}], 0",
        "je 2f",
        "mov ecx, {SPEC_CTRL}",
        "mov eax, gs:[{speculation_in_programs}]",
        "xor edx, edx",
        "wrmsr",
        "2:",
        "mov rax, rsi",
        registers!(load),
        "mov rsp, gs:[{returning_address}]",
        "test rax, rax",
        "jz 2f",
        "mov cr3, rax",
        "2:",
        // Only with a segment in memory does it clear the buffers (docs.kernel.org, "x86/mds").
        "cmp word ptr gs:[{clear_buffers}], 0",
        "je 2f",
        "verw word ptr gs:[{data_segment}]",
        "2:",
        "mov rax, gs:[{scratch}]",
        "mov qword ptr gs:[{scratch}], 0",
        "swapgs",
        "iretq",
        rip = const offset_of!(Registers, rip),
        rflags = const offset_of!(Registers, rflags),
        rsp = const offset_of!(Registers, rsp),
        rax = const offset_of!(Registers, rax),
        to_rip = const offset_of!(Returning, rip),
        to_cs = const offset_of!(Returning, cs),
        to_rflags = const offset_of!(Returning, rflags),
        to_rsp = const offset_of!(Returning, rsp),
        to_ss = const offset_of!(Returning, ss),
        returning = const offset_of!(Gateway, returning),
        returning_address = const offset_of!(Gateway, returning_address),
        scratch = const offset_of!(Gateway, scratch),
        speculation_in_kernel = const offset_of!(Gateway, speculation_in_kernel),
        speculation_in_programs = const offset_of!(Gateway, speculation_in_programs),
        clear_buffers = const offset_of!(Gateway, clear_buffers),
        data_segment = const offset_of!(Gateway, data_segment),
        code = const PROGRAM_CODE,
        data = const PROGRAM_DATA,
        SPEC_CTRL = const msr::SPEC_CTRL,
    )
}

/// Where the CPU lands after `SYSCALL`, still with the stack and page tables of the program. The
/// CPU leaves RIP in RCX, and RFLAGS in R11 (vol. 2B, "SYSCALL").
#[unsafe(naked)]
#[unsafe(link_section = ".entry")]
unsafe extern "sysv64" fn call() -> ! {
    naked_asm!(
        "swapgs",
        "mov gs:[{scratch}], rax",
        "mov rax, gs:[{kernel_root}]",
        "test rax, rax",
        "jz 2f",
        "mov cr3, rax",
        "2:",
        "mov rax, gs:[{registers}]",
        registers!(save),
        "mov [rax + {rip}], rcx",
        "mov [rax + {rflags}], r11",
        "mov [rax + {rsp}], rsp",
        "mov rcx, gs:[{scratch}]",
        "mov [rax + {rax}], rcx",
        "mov eax, {CALL}",
        "xor edx, edx",
        "jmp {back}",
        scratch = const offset_of!(Gateway, scratch),
        kernel_root = const offset_of!(Gateway, kernel_root),
        registers = const offset_of!(Gateway, registers),
        rip = const offset_of!(Registers, rip),
        rflags = const offset_of!(Registers, rflags),
        rsp = const offset_of!(Registers, rsp),
        rax = const offset_of!(Registers, rax),
        CALL = const CALL,
        back = sym back,
    )
}

/// Where the entry points of `exceptions` jump to if what was running was a program. The stack
/// is that of the gateway, and has the vector, the error code and a [`Returning`].
#[unsafe(naked)]
#[unsafe(link_section = ".entry")]
pub(crate) unsafe extern "sysv64" fn stop() -> ! {
    naked_asm!(
        "swapgs",
        // Until it is certain that it was a program, GS could be anything (docs.kernel.org,
        // "Spectre variant 1 (swapgs)").
        "lfence",
        "mov gs:[{scratch}], rax",
        "mov rax, gs:[{kernel_root}]",
        "test rax, rax",
        "jz 2f",
        "mov cr3, rax",
        "2:",
        "mov rax, gs:[{registers}]",
        registers!(save),
        "mov rcx, gs:[{scratch}]",
        "mov qword ptr gs:[{scratch}], 0",
        "mov [rax + {rax}], rcx",
        "pop rbx", // the vector
        "pop rdx", // the error code
        "pop qword ptr [rax + {rip}]",
        "pop rcx", // the segment, always the same
        "pop qword ptr [rax + {rflags}]",
        "pop qword ptr [rax + {rsp}]",
        "mov eax, ebx",
        "jmp {back}",
        scratch = const offset_of!(Gateway, scratch),
        kernel_root = const offset_of!(Gateway, kernel_root),
        registers = const offset_of!(Gateway, registers),
        rax = const offset_of!(Registers, rax),
        rip = const offset_of!(Registers, rip),
        rflags = const offset_of!(Registers, rflags),
        rsp = const offset_of!(Registers, rsp),
        back = sym back,
    )
}

/// Returns from [`enter`] with the [`Stop`] in RAX and RDX. Nothing of the program stays in the
/// other registers.
#[unsafe(naked)]
unsafe extern "sysv64" fn back() -> ! {
    naked_asm!(
        "mov rsp, gs:[{stack}]",
        // The program chose some of the flags. One of them would let the kernel touch its
        // memory by mistake (vol. 3A, 5.6.1).
        "push 2",
        "popfq",
        "mov ecx, gs:[{speculation_in_kernel}]",
        "test ecx, ecx",
        "jz 2f",
        "mov rsi, rax",
        "mov rdi, rdx",
        "mov eax, ecx",
        "xor edx, edx",
        "mov ecx, {SPEC_CTRL}",
        "wrmsr",
        "mov rax, rsi",
        "mov rdx, rdi",
        "2:",
        // The first return cannot be guessed before that.
        "lfence",
        "xor ecx, ecx",
        "xor esi, esi",
        "xor edi, edi",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r11d, r11d",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        stack = const offset_of!(Gateway, stack),
        speculation_in_kernel = const offset_of!(Gateway, speculation_in_kernel),
        SPEC_CTRL = const msr::SPEC_CTRL,
    )
}

/// From the small stack of an emergency, with a [`Frame`] on it, calls `enter(frame, CR2)` on
/// the large one. An emergency can interrupt the kernel anywhere, also while it goes to a
/// program or comes back, so the page tables and GS can be of either.
macro_rules! leave_small_stack {
    () => {
        "mov rdi, rsp
         mov rsi, cr2
         mov rbx, rsp
         and rbx, -4096
         mov rax, [rbx + {kernel_root}]
         test rax, rax
         jz 2f
         mov cr3, rax
         2:
         mov ecx, {GS_BASE}
         mov eax, ebx
         mov rdx, rbx
         shr rdx, 32
         wrmsr
         mov rsp, [rbx + {emergency_stack}]
         push 2
         popfq
         xor ebp, ebp
         call {enter}
         ud2"
    };
}
pub(crate) use leave_small_stack;

pub(crate) const KERNEL_ROOT: usize = offset_of!(Gateway, kernel_root);

/// Where the gateway has the address of a large stack.
pub(crate) const fn emergency_stack(number: usize) -> usize {
    offset_of!(Gateway, emergency_stacks) + number * size_of::<u64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registers_are_where_the_code_moves_them() {
        macro_rules! check {
            ($($register:ident)*) => {
                let mut place = 0;
                $(assert_eq!(offset_of!(Registers, $register), place, stringify!($register)); place += 8;)*
                assert_eq!(size_of::<Registers>(), place);
            };
        }
        check!(rax rbx rcx rdx rsi rdi rbp r8 r9 r10 r11 r12 r13 r14 r15 rip rflags rsp);
    }

    /// Bits 12 and 13 would let it use devices, 14 makes `iretq` fail, and 17 is for 16 bits.
    #[test]
    fn a_program_only_decides_its_own_flags() {
        assert_eq!(clean_flags(0), 0x202);
        assert_eq!(clean_flags(!0), 0x24_0fd7);
    }

    /// The CPU takes these stacks from their end.
    #[test]
    fn the_small_stacks_have_room_for_what_goes_there() {
        assert_eq!(offset_of!(Gateway, first_stacks) % 16, 0);
        assert_eq!(size_of::<EmergencyFrame>(), size_of::<Frame>());
        // The vector and the error code go on top of what the CPU pushes.
        assert!(size_of_val(&Gateway::EMPTY.above_returning) >= 16);
        assert_eq!(offset_of!(Gateway, returning) - offset_of!(Gateway, above_returning), 24);
        assert_eq!(offset_of!(Gateway, local), 0);
    }
}
