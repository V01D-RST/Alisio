//! Model-specific registers: settings and state of the CPU that are not in its usual registers.

use core::arch::asm;

/// Intel SDM vol. 2B, "RDMSR".
///
/// # Safety
/// The CPU must have this register, and reading it must have no effects.
pub(crate) unsafe fn read(register: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: ring 0, and the rest is promised by the caller.
    unsafe {
        asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// Intel SDM vol. 2D, "WRMSR".
///
/// # Safety
/// The CPU must have this register and accept `value`, and the kernel must be ready for the
/// consequences.
pub(crate) unsafe fn write(register: u32, value: u64) {
    // SAFETY: ring 0, and the rest is promised by the caller.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nostack, preserves_flags));
    }
}
