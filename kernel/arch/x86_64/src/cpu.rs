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

//! CPU control.

use core::arch::asm;
use core::arch::x86_64::{__cpuid_count, CpuidResult};

use crate::msr;

/// Stops this CPU for good.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: with interrupts masked `hlt` sleeps until an NMI or SMI, after which we
        // sleep again. Neither instruction touches memory (Intel SDM vol. 2A, "CLI", "HLT").
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Bit of RFLAGS that lets interrupts through (Intel SDM vol. 1, 3.4.3.3).
const INTERRUPT_FLAG: u64 = 1 << 9;

/// Keeps interrupts waiting, except NMIs. Returns whether they were getting through.
pub fn disable_interrupts() -> bool {
    let flags: u64;
    // SAFETY: ring 0. Not `nomem`: what follows must not move before this.
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    flags & INTERRUPT_FLAG != 0
}

/// Lets interrupts through.
///
/// # Safety
/// They must have handlers, which must be able to run at this point.
pub unsafe fn enable_interrupts() {
    // SAFETY: ring 0, and the rest is promised by the caller. Not `nomem`: what came before
    // must not move after this.
    unsafe { asm!("sti", options(nostack)) };
}

/// Lets interrupts through and sleeps until one comes. If one was already waiting, it does
/// not sleep: `sti` has no effect until after the next instruction (Intel SDM vol. 2B, "STI").
///
/// # Safety
/// As [`enable_interrupts`].
pub unsafe fn sleep() {
    // SAFETY: promised by the caller.
    unsafe { asm!("sti", "hlt", options(nostack)) };
}

/// What this CPU was told to remember with `Gateway::load`.
///
/// # Safety
/// It must have been called before.
pub unsafe fn local() -> u64 {
    let address: u64;
    // SAFETY: promised by the caller. Not `pure`: it depends on which CPU this is.
    unsafe { asm!("mov {}, gs:[0]", out(reg) address, options(readonly, nostack, preserves_flags)) };
    address
}

/// Whether the CPU accepts an address, even if there is nothing there: bits 47 to 63 must be the same
/// (Intel SDM vol. 1, 3.3.7.1).
pub const fn can_exist(address: u64) -> bool {
    (address as i64) << 16 >> 16 == address as i64
}

/// The address that caused the last page fault (Intel SDM vol. 3A, 2.5).
pub fn fault_address() -> u64 {
    let address: u64;
    // SAFETY: the kernel runs in ring 0, and reading CR2 has no effects.
    unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
    address
}

/// Waits until everything before it is certain. After checking an address or a number that
/// comes from a program, so that the CPU does not use it while it guesses that it was right
/// (Intel SDM vol. 2A, "LFENCE", and "Spectre variant 1" in docs.kernel.org).
pub fn wait_for_checks() {
    // SAFETY: it has no other effects. Not `nomem`: what follows must not move before this.
    unsafe { asm!("lfence", options(nostack, preserves_flags)) };
}

/// Forgets what other programs taught the CPU about indirect jumps (`IA32_PRED_CMD`, Intel SDM
/// vol. 4, table 2-2).
///
/// # Safety
/// Bit 26 of EDX in leaf 7 must be 1.
pub unsafe fn forget_jumps() {
    // SAFETY: promised by the caller.
    unsafe { msr::write(msr::PRED_CMD, 1) };
}

/// `IA32_TSC_ADJUST`: how much the time-stamp counter of this CPU has been changed (Intel SDM
/// vol. 3B, 20.17.3).
const IA32_TSC_ADJUST: u32 = 0x3b;

/// # Safety
/// Bit 1 of EBX in leaf 7 must be 1.
pub unsafe fn clock_adjustment() -> u64 {
    // SAFETY: promised by the caller, and reading it has no effects.
    unsafe { msr::read(IA32_TSC_ADJUST) }
}

/// Moves the time-stamp counter as much as this value differs from the previous one. With the
/// same value in all CPUs, they all have the same time.
///
/// # Safety
/// Bit 1 of EBX in leaf 7 must be 1, and nothing may be measuring time on this CPU.
pub unsafe fn set_clock_adjustment(value: u64) {
    // SAFETY: promised by the caller.
    unsafe { msr::write(IA32_TSC_ADJUST, value) };
}

/// The time-stamp counter, after everything that comes before in the program (Intel SDM
/// vol. 2B, "RDTSC").
pub fn timestamp() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: neither instruction has other effects, and every 64-bit CPU has them.
    unsafe {
        asm!("lfence", "rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// How many bytes the caches keep together (Intel SDM vol. 2A, "CLFLUSH").
pub fn cache_line_size() -> usize {
    (cpuid(1, 0)[1] >> 8 & 0xff) as usize * 8
}

/// Takes part of the memory from the caches of all the CPUs to the RAM, for a device that does not look at
/// them. When it tells the device anything after this, it is already there (Intel SDM vol. 3A, 11.2.2).
///
/// # Safety
/// It must be mapped. `line` is what [`cache_line_size`] says.
pub unsafe fn flush(start: *const u8, len: usize, line: usize) {
    let before = start.addr() % line;
    for offset in (0..before + len).step_by(line) {
        // SAFETY: promised by the caller, and this changes no memory contents. Not `nomem`, as below.
        unsafe {
            let address = start.wrapping_byte_sub(before).wrapping_byte_add(offset);
            asm!("clflush [{}]", in(reg) address, options(nostack, preserves_flags));
        }
    }
    // SAFETY: this only waits.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}

/// Writes everything the caches hold to RAM, where it survives a restart: caches do not
/// (Intel SDM vol. 3A, 12.1 and 14.5.5).
pub fn write_back_caches() {
    // SAFETY: the kernel runs in ring 0, and this changes no memory contents. Not `nomem`:
    // whatever was written before must really have been written.
    unsafe { asm!("wbinvd", options(nostack, preserves_flags)) };
}

/// EAX, EBX, ECX and EDX, with what this CPU says about itself (Intel SDM vol. 1, chapter 21).
pub fn cpuid(leaf: u32, subleaf: u32) -> [u32; 4] {
    let CpuidResult { eax, ebx, ecx, edx } = __cpuid_count(leaf, subleaf);
    [eax, ebx, ecx, edx]
}

/// `IA32_ARCH_CAPABILITIES` (Intel SDM vol. 4, table 2-2).
///
/// # Safety
/// Bit 29 of EDX in leaf 7 must be 1.
pub unsafe fn capabilities() -> u64 {
    // SAFETY: promised by the caller; the register is only for reading.
    unsafe { msr::read(0x10a) }
}

/// `IA32_FEATURE_CONTROL` (Intel SDM vol. 4, table 2-2).
///
/// # Safety
/// Bit 5 of ECX in leaf 1 must be 1.
pub unsafe fn feature_control() -> u64 {
    // SAFETY: promised by the caller, and reading it has no effects.
    unsafe { msr::read(0x3a) }
}

/// Revision of the microcode, 0 if it was never updated. This is how the manual says to ask
/// for it; it does not update anything (Intel SDM vol. 3A, example 12-9).
///
/// # Safety
/// The CPU must be Intel's.
pub unsafe fn microcode() -> u32 {
    const IA32_BIOS_SIGN_ID: u32 = 0x8b;
    // SAFETY: every Intel CPU with 64 bits has this register, which only holds the answer.
    unsafe {
        msr::write(IA32_BIOS_SIGN_ID, 0);
        cpuid(1, 0);
        (msr::read(IA32_BIOS_SIGN_ID) >> 32) as u32
    }
}

/// Switches to other page tables, and forgets what the CPU remembered of the previous ones
/// (Intel SDM vol. 3A, 5.10.4.1).
///
/// # Safety
/// `root` must be the physical address of valid tables that map everything in use: at least
/// this code and the stack. CR4.PCIDE and CR4.PGE must be 0.
pub unsafe fn use_page_tables(root: u64) {
    // SAFETY: ring 0, and the rest is promised by the caller. Not `nomem`: the tables must
    // really have been written.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
}

/// Physical address of the page tables in use. The low bits of CR3 are cache settings
/// (Intel SDM vol. 3A, table 5-12), always 0 here.
pub fn page_tables() -> u64 {
    let root: u64;
    // SAFETY: the kernel runs in ring 0, and reading CR3 has no effects.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) };
    root & 0x000f_ffff_ffff_f000
}
