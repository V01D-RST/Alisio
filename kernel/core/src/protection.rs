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

//! What a CPU has to do so that its design flaws do not show programs data that is not theirs.
//!
//! Each CPU protects itself with what it has. Only hiding the kernel concerns them all at
//! once, because they share its page tables. The reasons are Intel's, as told by Linux:
//! <https://docs.kernel.org/admin-guide/hw-vuln/index.html>. Section and table numbers are
//! from the Intel SDM, order number 325462-093 (all volumes).

use core::fmt;

use crate::cpu::{Cpu, Feature, Vulnerability};

/// Bits of `IA32_SPEC_CTRL` (vol. 4, table 2-2).
pub mod speculation {
    /// The kernel does not follow what programs have taught the CPU about indirect jumps.
    pub const IBRS: u64 = 1 << 0;
    /// Nor what the other CPU of the same core has.
    pub const STIBP: u64 = 1 << 1;
    /// Nor the history of the jumps that led to it.
    pub const BHI_DIS_S: u64 = 1 << 10;
}
use speculation::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Protection {
    /// The kernel must not be in the page tables of programs, on any CPU.
    pub hide_kernel: bool,
    /// Before a program runs, `VERW` must overwrite what the kernel left in the buffers.
    pub clear_buffers: bool,
    /// `IA32_SPEC_CTRL` while the kernel runs. 0 if the CPU does not have it.
    pub in_kernel: u64,
    /// `IA32_SPEC_CTRL` while a program runs.
    pub in_programs: u64,
    /// When the program changes, the CPU must forget what the other one taught it.
    pub barrier: bool,
    /// Names of the flaws that remain, with gaps.
    unprotected: [&'static str; 8],
}

/// Bits of `IA32_ARCH_CAPABILITIES` (vol. 4, table 2-2) that announce protections.
const IBRS_ALL: u32 = 1;
const FB_CLEAR: u32 = 17;
const GDS_CTRL: u32 = 25;
const RFDS_CLEAR: u32 = 28;

impl Protection {
    pub fn of(cpu: &Cpu) -> Self {
        use Vulnerability::*;
        let has_ibrs = cpu.has(Feature::Ibrs);
        // From these CPUs on, it is enough to turn it on once, and it includes `STIBP`. In
        // the others, `IBRS` only forgets what programs did before it was turned on.
        let once = has_ibrs && cpu.declares(IBRS_ALL);
        // The others do not follow the history while they have `IBRS`.
        let uses_history = once && cpu.may_have(Bhi);

        let mut in_kernel = if has_ibrs { IBRS } else { 0 };
        let mut in_programs = if once { IBRS } else { 0 };
        if !once && cpu.has(Feature::Stibp) {
            in_kernel |= STIBP;
            in_programs |= STIBP;
        }
        if uses_history && cpu.has(Feature::BhiCtrl) {
            in_kernel |= BHI_DIS_S;
            in_programs |= BHI_DIS_S;
        }

        // The microcode that clears the buffers gives `VERW` a second job. Without it, the
        // instruction does nothing, but a virtual machine may just not have been told.
        let clears = cpu.has(Feature::MdClear);
        let clears_fill_buffers =
            cpu.declares(FB_CLEAR) || clears && cpu.may_have(Mds) && cpu.has(Feature::L1dFlush);
        let unprotected = [
            ("spectre-v2", !has_ibrs),
            ("bhi", uses_history && !cpu.has(Feature::BhiCtrl)),
            ("mds", cpu.may_have(Mds) && !clears),
            ("taa", cpu.may_have(Taa) && !clears),
            ("mmio-stale-data", cpu.may_have(MmioStaleData) && !clears_fill_buffers),
            ("rfds", cpu.may_have(Rfds) && !cpu.declares(RFDS_CLEAR)),
            // A program can only see its own data with this one. The protection is slow, and
            // it is for those that run code that they do not trust, like web browsers.
            ("ssb", cpu.may_have(Ssb)),
            // The microcode protects by itself, if it is new enough to have a switch for it.
            ("gds", cpu.may_have(Gds) && !cpu.declares(GDS_CTRL)),
        ];
        Self {
            hide_kernel: cpu.may_have(Meltdown),
            clear_buffers: [Mds, Taa, MmioStaleData, Rfds].iter().any(|v| cpu.may_have(*v)),
            in_kernel,
            in_programs,
            barrier: has_ibrs, // the same bit announces both (vol. 4, table 2-2, 49H)
            unprotected: unprotected.map(|(name, is)| if is { name } else { "" }),
        }
    }
}

/// Report for the log, on one line.
impl fmt::Display for Protection {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let has = |bit| self.in_kernel & bit != 0;
        let changes = self.in_kernel != self.in_programs;
        let used = [
            ("hidden kernel", self.hide_kernel),
            ("cleared buffers", self.clear_buffers),
            ("ibrs always", has(IBRS) && !changes),
            ("ibrs at every entry", has(IBRS) && changes),
            ("stibp", has(STIBP)),
            ("bhi-dis", has(BHI_DIS_S)),
            ("barrier between programs", self.barrier),
        ];
        let mut separator = "";
        for (name, _) in used.iter().filter(|(_, is_used)| *is_used) {
            write!(f, "{separator}{name}")?;
            separator = ", ";
        }
        if separator.is_empty() {
            write!(f, "none")?;
        }
        separator = "; unprotected if affected: ";
        for name in self.unprotected.iter().filter(|name| !name.is_empty()) {
            write!(f, "{separator}{name}")?;
            separator = " ";
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::cpu::tests::{Fake, hp, lenovo, msi};
    use std::string::{String, ToString};

    fn protection(fake: &Fake) -> Protection {
        Protection::of(&Cpu::detect(fake))
    }

    fn unprotected(fake: &Fake) -> String {
        let text = protection(fake).to_string();
        text.split_once("; unprotected if affected: ").map_or("", |(_, rest)| rest).into()
    }

    /// Its CPU cannot keep IBRS on: it must be turned on each time that the kernel is entered.
    #[test]
    fn the_hp_needs_every_protection() {
        let hp = protection(&hp());
        assert!(hp.hide_kernel && hp.clear_buffers && hp.barrier);
        assert_eq!((hp.in_kernel, hp.in_programs), (IBRS | STIBP, STIBP));
    }

    #[test]
    fn the_other_laptops_need_less_and_never_change_the_register() {
        for laptop in [lenovo(0x40), lenovo(0x20), msi(0x40), msi(0x20)] {
            let laptop = protection(&laptop);
            assert!(!laptop.hide_kernel && laptop.clear_buffers && laptop.barrier);
            assert_eq!(laptop.in_kernel, laptop.in_programs);
        }
        assert_eq!(protection(&lenovo(0x40)).in_kernel, IBRS);
        let mut updated = lenovo(0x40);
        updated.add(&[Feature::BhiCtrl]);
        assert_eq!(protection(&updated).in_kernel, IBRS | BHI_DIS_S);
    }

    /// Writing a bit that the CPU does not have is an error.
    #[test]
    fn only_what_the_cpu_has_is_used() {
        let mut old = hp();
        old.set(7, 0, [0; 4]);
        old.capabilities = None;
        let old = protection(&old);
        assert!(old.hide_kernel && !old.barrier);
        assert_eq!((old.in_kernel, old.in_programs), (0, 0));
        // It costs little, and a virtual machine may not know what the real CPU can do.
        assert!(old.clear_buffers);

        // Without that kind of IBRS, the history is not a problem, and the bit does nothing.
        let mut cpu = hp();
        cpu.add(&[Feature::BhiCtrl]);
        assert_eq!(protection(&cpu).in_kernel, IBRS | STIBP);
        // With one CPU in each core, some do not have the other bit.
        let mut cpu = hp();
        cpu.set(7, 0, [0; 4]);
        cpu.add(&[Feature::Ibrs]);
        cpu.capabilities = None;
        assert_eq!((protection(&cpu).in_kernel, protection(&cpu).in_programs), (IBRS, 0));
    }

    #[test]
    fn a_cpu_without_these_flaws_does_nothing_for_them() {
        let mut cpu = lenovo(0x40);
        cpu.capabilities = Some(!0);
        let cpu = protection(&cpu);
        assert!(!cpu.hide_kernel && !cpu.clear_buffers);
        // No CPU declares fixed what this is for.
        assert!(cpu.barrier);
    }

    #[test]
    fn each_leak_through_the_buffers_is_enough_to_clear_them() {
        for fixed in [5, 8, 13, 14, 15, 27] {
            let mut cpu = lenovo(0x40);
            cpu.capabilities = Some(!(1 << fixed));
            assert!(protection(&cpu).clear_buffers, "bit {fixed}");
        }
    }

    #[test]
    fn what_is_left_without_protection_is_said() {
        assert_eq!(unprotected(&hp()), "mmio-stale-data rfds ssb gds");
        let mut updated = hp();
        updated.add(&[Feature::L1dFlush]);
        assert_eq!(unprotected(&updated), "rfds ssb gds");
        assert_eq!(unprotected(&lenovo(0x40)), "bhi ssb");
        let mut updated = lenovo(0x40);
        updated.add(&[Feature::BhiCtrl]);
        assert_eq!(unprotected(&updated), "ssb");
        let mut updated = hp();
        updated.add(&[Feature::L1dFlush]);
        updated.capabilities = Some(1 << 25);
        assert_eq!(unprotected(&updated), "rfds ssb");
        // Microcode from before all this.
        let mut old = hp();
        old.set(7, 0, [0; 4]);
        old.capabilities = None;
        assert_eq!(unprotected(&old), "spectre-v2 mds taa mmio-stale-data rfds ssb gds");
        // This one announces one protection with a bit for each flaw.
        let mut cpu = lenovo(0x40);
        cpu.capabilities = Some(1 << 1 | 1 << 20);
        assert_eq!(unprotected(&cpu), "mds taa mmio-stale-data rfds ssb gds");
        cpu.capabilities = Some(!(1 << 13));
        assert_eq!(unprotected(&cpu), "");
        cpu.capabilities = Some(!(1 << 13 | 1 << 17));
        assert_eq!(unprotected(&cpu), "mmio-stale-data");
        cpu.capabilities = Some(!0);
        assert_eq!(unprotected(&cpu), "");
    }

    #[test]
    fn the_report_fits_on_a_line() {
        assert_eq!(
            protection(&hp()).to_string(),
            "hidden kernel, cleared buffers, ibrs at every entry, stibp, barrier between programs; \
             unprotected if affected: mmio-stale-data rfds ssb gds"
        );
        let mut cpu = lenovo(0x40);
        cpu.add(&[Feature::BhiCtrl]);
        assert_eq!(
            protection(&cpu).to_string(),
            "cleared buffers, ibrs always, bhi-dis, barrier between programs; unprotected if affected: ssb"
        );
    }
}
