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
