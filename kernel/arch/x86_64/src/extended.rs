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

//! The registers that the kernel never uses. They stay in the CPU while it runs, and only have
//! to be saved when a different program is going to run there.
//!
//! Section, table and figure numbers are from the Intel SDM, order number 325462-093 (all
//! volumes).

use core::arch::asm;

/// Floating point, SSE and AVX (vol. 1, 13.1), and where the FS and GS segments of the program
/// start.
#[repr(C, align(64))]
pub struct ExtendedState {
    area: [u8; AREA],
    fs_base: u64,
    gs_base: u64,
}

/// In the standard format: 512 bytes of old registers, a header of 64, and the upper half of the
/// AVX registers (vol. 1, 13.4). The CPU says where that goes, but it is always the same.
const AREA: usize = AVX_OFFSET + AVX_SIZE;
const AVX_OFFSET: usize = 576;
const AVX_SIZE: usize = 256;

/// Bits of XCR0 (vol. 1, 13.3).
const FLOATING_POINT_AND_SSE: u32 = 0b11;
const AVX: u32 = 1 << 2;

impl ExtendedState {
    /// That of a program that starts. An empty header gives most registers their first value
    /// (vol. 1, 13.8.1), but not MXCSR, which must be like this (vol. 1, 13.6).
    pub const INITIAL: Self = {
        const MXCSR: usize = 24; // vol. 1, table 13-1
        let mut area = [0; AREA];
        [area[MXCSR], area[MXCSR + 1]] = 0x1f80_u16.to_le_bytes();
        Self { area, fs_base: 0, gs_base: 0 }
    };

    /// # Safety
    /// Interrupts must be off, and this CPU must have gone through `gateway::open`.
    pub unsafe fn save(&mut self) {
        // SAFETY: promised by the caller. The area is large enough for what `enable` chose, and
        // GS is that of the kernel again at the end. NMIs do not trust it.
        unsafe {
            asm!("xsave64 [{}]", in(reg) self.area.as_mut_ptr(), in("eax") !0, in("edx") !0,
                options(nostack, preserves_flags));
            asm!("rdfsbase {}", "swapgs", "rdgsbase {}", "swapgs", out(reg) self.fs_base,
                out(reg) self.gs_base, options(nostack, preserves_flags));
        }
    }

    /// Nothing of the previous program stays.
    ///
    /// # Safety
    /// As [`Self::save`].
    pub unsafe fn restore(&self) {
        // SAFETY: as in `save`. The contents come from there or from `INITIAL`, and programs
        // cannot put anything invalid in these registers.
        unsafe {
            asm!("xrstor64 [{}]", in(reg) self.area.as_ptr(), in("eax") !0, in("edx") !0,
                options(nostack, preserves_flags));
            asm!("wrfsbase {}", "swapgs", "wrgsbase {}", "swapgs", in(reg) self.fs_base,
                in(reg) self.gs_base, options(nostack, preserves_flags));
        }
    }
}

/// Changes where the FS and GS segments of the program start, which must be addresses that
/// [can exist](crate::cpu::can_exist), and gives what there was.
///
/// # Safety
/// As [`ExtendedState::save`].
pub unsafe fn swap_segments([fs, gs]: [u64; 2]) -> [u64; 2] {
    let (old_fs, old_gs): (u64, u64);
    // SAFETY: promised by the caller, and as in `save`.
    unsafe {
        asm!("rdfsbase {}", "wrfsbase {}", "swapgs", "rdgsbase {}", "wrgsbase {}", "swapgs", out(reg) old_fs,
            in(reg) fs, out(reg) old_gs, in(reg) gs, options(nostack, preserves_flags));
    }
    [old_fs, old_gs]
}

/// Chooses which registers programs can use.
///
/// # Safety
/// Ring 0, with CR4.OSXSAVE. The CPU must have AVX if `avx`.
pub(crate) unsafe fn enable(avx: bool) {
    let state = FLOATING_POINT_AND_SSE | if avx { AVX } else { 0 };
    if avx {
        // Vol. 1, table 21-36.
        let [size, offset, ..] = crate::cpu::cpuid(0xd, 2);
        assert_eq!((size as usize, offset as usize), (AVX_SIZE, AVX_OFFSET), "unknown AVX registers");
    }
    // SAFETY: promised by the caller, and the kernel does not use any of these registers.
    unsafe { asm!("xsetbv", in("ecx") 0, in("eax") state, in("edx") 0, options(nostack, preserves_flags)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_state_masks_every_floating_point_exception() {
        let state = ExtendedState::INITIAL;
        // SAFETY: the area is aligned and has a valid header. The test has no values in SSE
        // registers, and the operating system allows this instruction.
        let mxcsr = unsafe {
            let mut mxcsr = 0u32;
            asm!("xrstor64 [{}]", "stmxcsr [{}]", in(reg) state.area.as_ptr(), in(reg) &raw mut mxcsr,
                in("eax") 0b11, in("edx") 0, clobber_abi("sysv64"));
            mxcsr
        };
        assert_eq!(mxcsr, 0x1f80);
    }
}
