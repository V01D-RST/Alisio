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

//! Model-specific registers: settings and state of the CPU that are not in its usual registers.

use core::arch::asm;

// Intel SDM vol. 4, table 2-2.
pub(crate) const SPEC_CTRL: u32 = 0x48;
pub(crate) const PRED_CMD: u32 = 0x49;
pub(crate) const SYSENTER_CS: u32 = 0x174;
pub(crate) const EFER: u32 = 0xc000_0080;
/// `SYSCALL` exists.
pub(crate) const EFER_SYSCALL: u64 = 1 << 0;
pub(crate) const STAR: u32 = 0xc000_0081;
pub(crate) const LSTAR: u32 = 0xc000_0082;
pub(crate) const FMASK: u32 = 0xc000_0084;
pub(crate) const GS_BASE: u32 = 0xc000_0101;
/// What `SWAPGS` exchanges with the one before.
pub(crate) const KERNEL_GS_BASE: u32 = 0xc000_0102;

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
