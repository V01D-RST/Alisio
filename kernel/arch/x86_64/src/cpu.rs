//! CPU control.

use core::arch::asm;
use core::arch::x86_64::__cpuid;

/// Stops this CPU for good.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: with interrupts masked `hlt` sleeps until an NMI or SMI, after which we
        // sleep again. Neither instruction touches memory (Intel SDM vol. 2A, "CLI", "HLT").
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Writes everything the caches hold to RAM, where it survives a restart: caches do not
/// (Intel SDM vol. 3A, 12.1 and 14.5.5).
pub fn write_back_caches() {
    // SAFETY: the kernel runs in ring 0, and this changes no memory contents. Not `nomem`:
    // whatever was written before must really have been written.
    unsafe { asm!("wbinvd", options(nostack, preserves_flags)) };
}

/// Whether one entry of a page table can map 1 GiB (Intel SDM vol. 3A, 5.1.4).
pub fn has_huge_pages() -> bool {
    const EXTENDED_FEATURES: u32 = 0x8000_0001;
    const EDX_HUGE_PAGES: u32 = 1 << 26;
    __cpuid(0x8000_0000).eax >= EXTENDED_FEATURES && __cpuid(EXTENDED_FEATURES).edx & EDX_HUGE_PAGES != 0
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
