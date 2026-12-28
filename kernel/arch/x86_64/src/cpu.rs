//! CPU control.

use core::arch::asm;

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
