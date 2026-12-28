//! CPU state changes on the way to the kernel. References are to the Intel SDM.

use core::arch::x86_64::__cpuid;
use core::arch::{asm, naked_asm};

const EXTENDED_FEATURES: u32 = 0x8000_0001;
const EDX_NO_EXECUTE: u32 = 1 << 20;
/// `IA32_EFER`, vol. 4, table 2-2.
const EFER: u32 = 0xc000_0080;
const EFER_NO_EXECUTE_ENABLE: u32 = 1 << 11;
/// Vol. 3A, 2.5 "Control Registers".
const CR0_WRITE_PROTECT: u64 = 1 << 16;
const CR4_LA57: u64 = 1 << 12;

/// Checks what our page tables rely on.
pub fn check() -> Result<(), &'static str> {
    if __cpuid(0x8000_0000).eax < EXTENDED_FEATURES || __cpuid(EXTENDED_FEATURES).edx & EDX_NO_EXECUTE == 0 {
        return Err("the CPU cannot mark memory as not executable");
    }
    let cr4: u64;
    // SAFETY: UEFI applications run in ring 0; reading CR4 has no side effects.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    if cr4 & CR4_LA57 != 0 {
        return Err("the firmware uses 5-level paging");
    }
    Ok(())
}

/// Makes the CPU honour the no-execute bit, and read-only pages also in ring 0.
///
/// # Safety
/// Boot services must have ended: firmware may write to pages it marked read-only.
pub unsafe fn enable_page_protection() {
    // SAFETY: ring 0. `check` confirmed no-execute support; both bits only add restrictions,
    // and only our own code runs from here on.
    unsafe {
        asm!("rdmsr", "or eax, {nxe}", "wrmsr", nxe = const EFER_NO_EXECUTE_ENABLE,
            in("ecx") EFER, out("eax") _, out("edx") _, options(nomem, nostack));
        asm!("mov {t}, cr0", "or {t}, {wp}", "mov cr0, {t}", wp = const CR0_WRITE_PROTECT,
            t = out(reg) _, options(nomem, nostack));
    }
}

/// Switches to the kernel's page tables and jumps to it with `boot_info` in `rdi`.
///
/// # Safety
/// `root` must map this function at its current address, `boot_info`, and executable code
/// at `entry`. The stack and everything else belonging to the loader disappears.
#[unsafe(naked)]
pub unsafe extern "sysv64" fn enter_kernel(root: u64, boot_info: u64, entry: u64) -> ! {
    naked_asm!("cli", "cld", "mov cr3, rdi", "mov rdi, rsi", "jmp rdx")
}

pub fn halt_forever() -> ! {
    loop {
        // SAFETY: stops this CPU; touches no memory.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
