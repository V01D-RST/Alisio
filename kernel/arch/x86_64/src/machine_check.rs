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

//! Errors that the computer detects in itself: in the RAM, the caches, the buses.
//!
//! Section and table numbers are from the Intel SDM, order number 325462-093 (all volumes).

use core::arch::asm;
use core::fmt;

use crate::cpu::cpuid;
use crate::msr;

// Vol. 4, table 2-2.
const IA32_MCG_CAP: u32 = 0x179;
const IA32_MCG_CTL: u32 = 0x17b;
/// First of four registers for each bank (vol. 3B, 18.3.2).
const IA32_MC0_CTL: u32 = 0x400;
const STATUS: u32 = 1;
const ADDRESS: u32 = 2;

/// A part of the computer that found an error, and what it says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareError {
    pub bank: u32,
    /// Vol. 3B, figure 18-6. Chapter 19 explains the codes in it.
    pub status: u64,
    pub address: Option<u64>,
}

impl HardwareError {
    /// Whether the hardware could not repair it.
    pub fn is_uncorrected(&self) -> bool {
        self.status >> 61 & 1 != 0
    }
}

impl fmt::Display for HardwareError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "bank {}, status {:#018x}", self.bank, self.status)?;
        self.address.map_or(Ok(()), |address| write!(f, ", address {address:#x}"))
    }
}

/// How many banks this CPU has. Without any, the other registers do not exist.
fn banks() -> u32 {
    const EDX_MACHINE_CHECK_ARCHITECTURE: u32 = 1 << 14; // vol. 1, table 21-10
    if cpuid(1, 0)[3] & EDX_MACHINE_CHECK_ARCHITECTURE == 0 {
        return 0;
    }
    // SAFETY: the CPU has just said that this register exists, and it is only for reading.
    let capabilities = unsafe { msr::read(IA32_MCG_CAP) };
    capabilities as u32 & 0xff
}

/// The errors that nobody has cleared.
pub fn errors() -> impl Iterator<Item = HardwareError> {
    const VALID: u64 = 1 << 63;
    const HAS_ADDRESS: u64 = 1 << 58;
    (0..banks()).filter_map(|bank| {
        let register = IA32_MC0_CTL + 4 * bank;
        // SAFETY: the CPU has this bank, and the address if the bank says so (18.3.2.3).
        // Reading them has no effects.
        unsafe {
            let status = msr::read(register + STATUS);
            let address = (status & HAS_ADDRESS != 0).then(|| msr::read(register + ADDRESS));
            (status & VALID != 0).then_some(HardwareError { bank, status, address })
        }
    })
}

/// From here on, a serious error is exception 18 in this CPU instead of a silent reset.
/// `earlier` gets the errors from before, which are forgotten then. Returns the number of
/// banks, or `None` if the CPU has nothing like this. Follows example 18-1 of vol. 3B, except
/// that every error still reaches all CPUs: any of them ends in a report anyway.
///
/// # Safety
/// Exception 18 must have a handler already.
pub unsafe fn enable(earlier: impl FnMut(HardwareError)) -> Option<u32> {
    const EDX_MACHINE_CHECK_EXCEPTION: u32 = 1 << 7; // vol. 1, table 21-10
    const HAS_GLOBAL_CONTROL: u64 = 1 << 8;
    const CR4_MACHINE_CHECK_ENABLE: u64 = 1 << 6; // vol. 3A, 2.5
    const EVERYTHING: u64 = !0;

    let [signature, _, _, features] = cpuid(1, 0);
    if features & EDX_MACHINE_CHECK_EXCEPTION == 0 {
        return None;
    }
    let banks = banks();
    errors().for_each(earlier);
    // In old CPUs the first control register is for the firmware only.
    let model = signature >> 12 & 0xf0 | signature >> 4 & 0xf;
    let first = if signature >> 8 & 0xf == 6 && model < 0x1a { 1 } else { 0 };
    // SAFETY: the CPU says that these registers exist. All ones and zero are the values that
    // the manual defines for them (18.3.1.3, 18.3.2.1 and 18.3.2.2), and the caller promises
    // that the exception has a handler.
    unsafe {
        if banks > 0 && msr::read(IA32_MCG_CAP) & HAS_GLOBAL_CONTROL != 0 {
            msr::write(IA32_MCG_CTL, EVERYTHING);
        }
        for bank in 0..banks {
            if bank >= first {
                msr::write(IA32_MC0_CTL + 4 * bank, EVERYTHING);
            }
            msr::write(IA32_MC0_CTL + 4 * bank + STATUS, 0);
        }
        asm!(
            "mov {cr4}, cr4",
            "or {cr4}, {enable}",
            "mov cr4, {cr4}",
            cr4 = out(reg) _,
            enable = const CR4_MACHINE_CHECK_ENABLE,
            options(nostack),
        );
    }
    Some(banks)
}

/// Leaves everything as if the firmware had never enabled it.
///
/// # Safety
/// A hardware error resets the computer until [`enable`] is called again.
#[cfg(feature = "qemu")]
pub unsafe fn disable() {
    // SAFETY: as in `enable`; zero is the other value that the manual defines (18.3.1.3).
    unsafe {
        asm!("mov {0}, cr4", "and {0}, {1}", "mov cr4, {0}", out(reg) _, const !(1 << 6), options(nostack));
        for bank in 0..banks() {
            msr::write(IA32_MC0_CTL + 4 * bank, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    #[test]
    fn errors_are_shown_with_their_address_if_they_have_one() {
        let error = HardwareError { bank: 4, status: 0xb6 << 56, address: Some(0x1234) };
        assert_eq!(error.to_string(), "bank 4, status 0xb600000000000000, address 0x1234");
        let error = HardwareError { bank: 0, status: 1 << 63 | 5, address: None };
        assert_eq!(error.to_string(), "bank 0, status 0x8000000000000005");
    }
}
