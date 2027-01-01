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

//! What this CPU is, what it offers, and which known vulnerabilities it rules out.
//!
//! Section and table numbers are from the Intel SDM, order number 325462-093 (all volumes).

use core::fmt;

/// Reads what the CPU says about itself. [`Cpu::detect`] only uses the registers that the
/// CPU has announced, because reading any other one is an error.
pub trait Registers {
    /// EAX, EBX, ECX and EDX, as `CPUID` leaves them.
    fn cpuid(&self, leaf: u32, subleaf: u32) -> [u32; 4];
    /// `IA32_ARCH_CAPABILITIES` (table 2-2 of vol. 4).
    fn capabilities(&self) -> u64;
    /// `IA32_FEATURE_CONTROL` (table 2-2 of vol. 4).
    fn feature_control(&self) -> u64;
    /// Revision of the microcode of an Intel CPU, 0 if it was never updated.
    fn microcode(&self) -> u32;
}

const EAX: usize = 0;
const EBX: usize = 1;
const ECX: usize = 2;
const EDX: usize = 3;

macro_rules! features {
    ($($feature:ident $name:literal $leaf:literal $subleaf:literal $register:ident $bit:literal;)*) => {
        /// Something that not every CPU has and that the kernel uses, or will soon.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Feature { $($feature),* }

        /// Name, leaf, subleaf, register and bit.
        const FEATURES: &[(Feature, &str, u32, u32, usize, u32)] =
            &[$((Feature::$feature, $name, $leaf, $subleaf, $register, $bit)),*];
    };
}

// Vol. 1, tables 21-9, 21-16, 21-19 to 21-21, 21-26, 21-90 and 21-97.
features! {
    HugePages "1gb-pages" 0x8000_0001 0 EDX 26;
    X2apic "x2apic" 1 0 ECX 21;
    TscDeadline "tsc-deadline" 1 0 ECX 24;
    InvariantTsc "invariant-tsc" 0x8000_0007 0 EDX 8;
    TscAdjust "tsc-adjust" 7 0 EBX 1;
    Pcid "pcid" 1 0 ECX 17;
    Invpcid "invpcid" 7 0 EBX 10;
    Smep "smep" 7 0 EBX 7;
    Smap "smap" 7 0 EBX 20;
    Umip "umip" 7 0 ECX 2;
    Fsgsbase "fsgsbase" 7 0 EBX 0;
    Xsave "xsave" 1 0 ECX 26;
    Avx "avx" 1 0 ECX 28;
    Avx2 "avx2" 7 0 EBX 5;
    Hybrid "hybrid" 7 0 EDX 15;
    Hwp "hwp" 6 0 EAX 7;
    ThreadDirector "thread-director" 6 0 EAX 23;
    Vmx "vmx" 1 0 ECX 5;
    // Tools against the vulnerabilities below.
    MdClear "md-clear" 7 0 EDX 10;
    Ibrs "ibrs" 7 0 EDX 26;
    Stibp "stibp" 7 0 EDX 27;
    L1dFlush "l1d-flush" 7 0 EDX 28;
    Ssbd "ssbd" 7 0 EDX 31;
    BhiCtrl "bhi-ctrl" 7 2 EDX 4;
    ArchCapabilities "arch-capabilities" 7 0 EDX 29;
}

macro_rules! vulnerabilities {
    ($($vulnerability:ident $name:literal $($bit:literal)*;)*) => {
        /// A design flaw that lets programs see data that is not theirs, and that newer CPUs
        /// can declare fixed. Spectre v1 and v2 are missing: no CPU declares those fixed.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Vulnerability { $($vulnerability),* }

        /// Name, and the bits of `IA32_ARCH_CAPABILITIES` that together rule it out.
        const VULNERABILITIES: &[(Vulnerability, &str, u64)] =
            &[$((Vulnerability::$vulnerability, $name, $(1 << $bit)|*)),*];
    };
}

// Vol. 4, table 2-2. Bit 62 (ITS_NO) is left out: only hypervisors set it, and despite its
// name it means that the CPU may be vulnerable.
vulnerabilities! {
    Meltdown "meltdown" 0;
    Ssb "ssb" 4;
    Mds "mds" 5;
    ItlbMultihit "itlb-multihit" 6;
    Taa "taa" 8;
    MmioStaleData "mmio-stale-data" 13 14 15;
    Bhi "bhi" 20;
    Pbrsb "pbrsb" 24;
    Gds "gds" 26;
    Rfds "rfds" 27;
}

/// Kind of core, in the CPUs that mix two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreType {
    /// Intel calls them P-cores.
    Performance,
    /// Intel calls them E-cores.
    Efficient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Virtualization {
    Available,
    /// The CPU has it, but the user has to enable it in the firmware settings.
    DisabledByFirmware,
    /// The CPU does not have Intel's. The kernel does not look for AMD's.
    Missing,
}

/// The core that runs [`Cpu::detect`]: in some CPUs not all of them are the same.
#[derive(Clone, Copy, Debug)]
pub struct Cpu {
    vendor: [u8; 12],
    /// Commercial name, padded with zeros.
    brand: [u8; 48],
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    /// `None` if the CPU is not Intel's.
    microcode: Option<u32>,
    /// One bit for each [`Feature`].
    features: u32,
    capabilities: Option<u64>,
    feature_control: Option<u64>,
    native_model: u32,
    clock_hz: Option<u64>,
    /// How many of the low bits of an APIC identifier tell apart the CPUs of a core.
    bits_within_core: u32,
}

const _: () = assert!(FEATURES.len() <= u32::BITS as usize);

impl Cpu {
    pub fn detect(registers: &impl Registers) -> Self {
        let [highest, vendor @ ..] = registers.cpuid(0, 0);
        let [highest_extended, ..] = registers.cpuid(0x8000_0000, 0);
        // For a leaf that does not exist, CPUs answer with the data of another one (21.1.3).
        let cpuid = |leaf, subleaf| {
            let exists = match leaf {
                0x8000_0000.. => leaf <= highest_extended,
                7 if leaf <= highest => subleaf <= registers.cpuid(7, 0)[EAX],
                _ => leaf <= highest,
            };
            if exists { registers.cpuid(leaf, subleaf) } else { [0; 4] }
        };
        let vendor = bytes([vendor[EBX - 1], vendor[EDX - 1], vendor[ECX - 1]]);

        // Table 21-6 and the rules after it.
        let signature = cpuid(1, 0)[EAX];
        let field = |low: u32, bits: u32| signature >> low & ((1 << bits) - 1);
        let (mut family, mut model) = (field(8, 4), field(4, 4));
        if family == 6 || family == 0xf {
            model |= field(16, 4) << 4;
        }
        if family == 0xf {
            family += field(20, 8);
        }

        let mut cpu = Self {
            vendor,
            brand: bytes([0x8000_0002, 0x8000_0003, 0x8000_0004].map(|leaf| cpuid(leaf, 0)).as_flattened()),
            family,
            model,
            stepping: field(0, 4),
            microcode: (vendor == *b"GenuineIntel").then(|| registers.microcode()),
            features: 0,
            capabilities: None,
            feature_control: None,
            native_model: cpuid(0x1a, 0)[EAX],
            clock_hz: clock_hz(cpuid(0x15, 0)),
            bits_within_core: [0x1f, 0xb]
                .into_iter()
                .find_map(|leaf| bits_within_core(cpuid(leaf, 0)))
                .unwrap_or(0),
        };
        for &(feature, _, leaf, subleaf, register, bit) in FEATURES {
            cpu.features |= (cpuid(leaf, subleaf)[register] >> bit & 1) << feature as u32;
        }
        cpu.capabilities = cpu.has(Feature::ArchCapabilities).then(|| registers.capabilities());
        cpu.feature_control = cpu.has(Feature::Vmx).then(|| registers.feature_control());
        cpu
    }

    pub fn has(&self, feature: Feature) -> bool {
        self.features >> feature as u32 & 1 != 0
    }

    /// Whether the kernel must protect itself. True unless the CPU says that it is not
    /// necessary: old microcode does not know the vulnerabilities found after it.
    pub fn may_have(&self, vulnerability: Vulnerability) -> bool {
        let (.., fixed) = VULNERABILITIES[vulnerability as usize];
        self.capabilities.unwrap_or(0) & fixed != fixed
    }

    /// Whether it has set a bit of `IA32_ARCH_CAPABILITIES`.
    pub(crate) fn declares(&self, bit: u32) -> bool {
        self.capabilities.unwrap_or(0) >> bit & 1 != 0
    }

    /// Frequency of the time-stamp counter, if the CPU declares it.
    pub fn clock_hz(&self) -> Option<u64> {
        self.clock_hz
    }

    /// `None` if all cores are the same, or if this kernel does not know the kind.
    pub fn core_type(&self) -> Option<CoreType> {
        // Table 21-63 only tells the design apart. In the hybrid CPUs that this kernel is
        // for, Intel Core is the fast one and Intel Atom the one that saves energy.
        match self.native_model >> 24 {
            0x40 if self.has(Feature::Hybrid) => Some(CoreType::Performance),
            0x20 if self.has(Feature::Hybrid) => Some(CoreType::Efficient),
            _ => None,
        }
    }

    /// Number of the core that the CPU with that APIC identifier is part of.
    pub fn core_of(&self, apic_id: u32) -> u32 {
        apic_id >> self.bits_within_core
    }

    pub fn virtualization(&self) -> Virtualization {
        const LOCKED: u64 = 1 << 0;
        const ENABLED: u64 = 1 << 2;
        match self.feature_control {
            None => Virtualization::Missing,
            Some(control) if control & (LOCKED | ENABLED) == LOCKED => Virtualization::DisabledByFirmware,
            Some(_) => Virtualization::Available,
        }
    }

    fn name(&self) -> &str {
        let text = |bytes| str::from_utf8(bytes).ok().map(|t: &str| t.trim_matches(['\0', ' ']));
        text(&self.brand).filter(|t| !t.is_empty()).or(text(&self.vendor)).unwrap_or("unknown")
    }
}

/// Table 21-53: a crystal, and how many times faster than it the counter is.
fn clock_hz([denominator, numerator, crystal_hz, _]: [u32; 4]) -> Option<u64> {
    let hz = u64::from(crystal_hz) * u64::from(numerator);
    hz.checked_div(denominator.into()).filter(|hz| *hz != 0)
}

/// Tables 21-31 and 21-70, which describe a leaf and the newer version of it.
fn bits_within_core([shift, cpus, domain, _]: [u32; 4]) -> Option<u32> {
    const LOGICAL_PROCESSOR: u32 = 1;
    (cpus & 0xffff != 0 && domain >> 8 & 0xff == LOGICAL_PROCESSOR).then_some(shift & 0x1f)
}

/// The text that CPUs keep in their registers.
fn bytes<const N: usize>(words: impl AsRef<[u32]>) -> [u8; N] {
    let mut text = [0; N];
    for (bytes, word) in text.chunks_mut(4).zip(words.as_ref()) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    text
}

/// Report for the log, on several lines.
impl fmt::Display for Cpu {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { family, model, stepping, .. } = self;
        write!(f, "cpu: {}, family {family} model {model} stepping {stepping}", self.name())?;
        if let Some(microcode) = self.microcode {
            write!(f, ", microcode {microcode:#x}")?;
        }
        write!(f, "\ncpu features:")?;
        for (_, name, ..) in FEATURES.iter().filter(|(feature, ..)| self.has(*feature)) {
            write!(f, " {name}")?;
        }
        write!(f, "\ncpu vulnerabilities assumed: spectre-v1 spectre-v2")?;
        for (_, name, _) in VULNERABILITIES.iter().filter(|(v, ..)| self.may_have(*v)) {
            write!(f, " {name}")?;
        }
        if let Some(capabilities) = self.capabilities {
            write!(f, "\ncpu capabilities: {capabilities:#x}")?;
        }
        let virtualization = match self.virtualization() {
            Virtualization::Available => "available",
            Virtualization::DisabledByFirmware => "disabled in the firmware settings",
            Virtualization::Missing => "missing",
        };
        write!(f, "\ncpu virtualization: {virtualization}")?;
        match self.core_type() {
            Some(CoreType::Performance) => write!(f, "\ncpu core: performance"),
            Some(CoreType::Efficient) => write!(f, "\ncpu core: efficient"),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;
    use std::vec::Vec;

    /// A CPU that answers like a real one: for leaves it does not have, with nonsense
    /// (vol. 1, 21.1.3), and for registers it does not have, with an exception.
    #[derive(Clone, Default)]
    pub(crate) struct Fake {
        leaves: Vec<(u32, u32, [u32; 4])>,
        pub capabilities: Option<u64>,
        feature_control: Option<u64>,
        microcode: Option<u32>,
    }

    impl Registers for Fake {
        fn cpuid(&self, leaf: u32, subleaf: u32) -> [u32; 4] {
            let known = self.leaves.iter().find(|(l, s, _)| (*l, *s) == (leaf, subleaf));
            known.map_or([!0; 4], |(_, _, values)| *values)
        }
        fn capabilities(&self) -> u64 {
            self.capabilities.expect("this CPU has no IA32_ARCH_CAPABILITIES")
        }
        fn feature_control(&self) -> u64 {
            self.feature_control.expect("this CPU has no IA32_FEATURE_CONTROL")
        }
        fn microcode(&self) -> u32 {
            self.microcode.expect("this CPU does not tell its microcode like Intel's")
        }
    }

    impl Fake {
        /// `highest` are the last basic and extended leaves.
        fn new(vendor: &[u8; 12], highest: [u32; 2], signature: u32) -> Self {
            let word = |i: usize| u32::from_le_bytes(vendor[i..i + 4].try_into().unwrap());
            let mut cpu = Self::default();
            cpu.set(0, 0, [highest[0], word(0), word(8), word(4)]);
            cpu.set(0x8000_0000, 0, [highest[1], 0, 0, 0]);
            cpu.set(1, 0, [signature, 0, 0, 0]);
            for leaf in [6, 7, 0xb, 0x15, 0x1a, 0x1f, 0x8000_0001, 0x8000_0007] {
                cpu.set(leaf, 0, [0; 4]);
            }
            cpu.brand("");
            cpu
        }

        pub fn set(&mut self, leaf: u32, subleaf: u32, values: [u32; 4]) {
            self.leaves.retain(|(l, s, _)| (*l, *s) != (leaf, subleaf));
            self.leaves.push((leaf, subleaf, values));
        }

        fn brand(&mut self, name: &str) {
            let mut text = [0; 48];
            text[..name.len()].copy_from_slice(name.as_bytes());
            for (leaf, part) in (0x8000_0002..).zip(text.chunks(16)) {
                let mut words = part.chunks(4).map(|w| u32::from_le_bytes(w.try_into().unwrap()));
                self.set(leaf, 0, core::array::from_fn(|_| words.next().unwrap()));
            }
        }

        pub fn add(&mut self, features: &[Feature]) {
            for wanted in features {
                let &(.., leaf, subleaf, register, bit) =
                    FEATURES.iter().find(|(f, ..)| f == wanted).unwrap();
                if subleaf > self.cpuid(leaf, 0)[EAX] && leaf == 7 {
                    let [_, others @ ..] = self.cpuid(leaf, 0);
                    self.set(leaf, 0, [subleaf, others[0], others[1], others[2]]);
                    self.set(leaf, subleaf, [0; 4]);
                }
                let mut values = self.cpuid(leaf, subleaf);
                values[register] |= 1 << bit;
                self.set(leaf, subleaf, values);
            }
        }
    }

    use Feature::*;
    use Vulnerability::*;

    /// Signature and features confirmed by the inventory of the laptop (docs/HARDWARE.md) and
    /// by the log of another EliteBook 840 G5 with the same board and an i5-8250U, which has
    /// the same signature: <https://www.opensuse-forum.de/wcf/attachment/15360>.
    /// Microcode and vulnerabilities, from Intel's list of affected processors (April 2025):
    /// <https://www.intel.com/content/www/us/en/developer/topic-technology/software-security-guidance/processors-affected-consolidated-product-cpu-model.html>
    pub(crate) fn hp() -> Fake {
        let mut cpu = Fake::new(b"GenuineIntel", [0x16, 0x8000_0008], 0x806ea);
        cpu.brand("Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz");
        cpu.add(&[HugePages, X2apic, TscDeadline, Hwp, Xsave, Avx, Vmx]);
        cpu.add(&[MdClear, Ibrs, Stibp, Ssbd, ArchCapabilities]);
        cpu.microcode = Some(0xf6);
        cpu.feature_control = Some(0b101);
        cpu.capabilities = Some(0);
        cpu
    }

    /// Vulnerabilities that Intel's list says that 12th and 13th generation CPUs do not have,
    /// and the two protections that the log below shows in use.
    const HYBRID_CAPABILITIES: u64 =
        1 << 0 | 1 << 1 | 1 << 5 | 1 << 6 | 1 << 8 | 0b111 << 13 | 1 << 26 | 1 << 28;

    /// The CPUs of a core have consecutive identifiers in all of Intel's designs so far, but
    /// how many bits that takes is for the CPU to say.
    #[test]
    fn cpus_that_share_a_core_are_told_apart() {
        let cores = |cpu: &Fake| {
            let cpu = Cpu::detect(cpu);
            [0, 1, 2, 3, 0x10, 0x11, 0x103].map(|apic_id| cpu.core_of(apic_id))
        };
        let mut cpu = hp();
        assert_eq!(cores(&cpu), [0, 1, 2, 3, 0x10, 0x11, 0x103], "it does not say");
        cpu.set(0xb, 0, [1, 2, 0x100, 0]);
        assert_eq!(cores(&cpu), [0, 0, 1, 1, 8, 8, 0x81]);
        // Without two CPUs in a core, both answers are allowed.
        cpu.set(0xb, 0, [0, 1, 0x100, 0]);
        assert_eq!(cores(&cpu), [0, 1, 2, 3, 0x10, 0x11, 0x103]);
        cpu.set(0x1f, 0, [2, 4, 0x100, 0]);
        assert_eq!(cores(&cpu), [0, 1, 2, 3, 0x10, 0x11, 0x103], "this CPU does not have that leaf");

        let mut cpu = lenovo(0x40);
        cpu.set(0xb, 0, [1, 2, 0x100, 0]);
        assert_eq!(cores(&cpu), [0, 0, 1, 1, 8, 8, 0x81]);
        // The newer leaf is the good one, if it says something.
        cpu.set(0x1f, 0, [2, 4, 0x100, 0]);
        assert_eq!(cores(&cpu), [0, 0, 0, 0, 4, 4, 0x40]);
        cpu.set(0x1f, 0, [2, 4, 0x200, 0]); // the first level is not that of the CPUs
        assert_eq!(cores(&cpu), [0, 0, 1, 1, 8, 8, 0x81]);
    }

    /// Signature, features and mitigations confirmed by the log of a LOQ 15IAX9 with an
    /// i5-12450HX: <https://bbs.archlinux.org/viewtopic.php?id=309085>. The inventory of the
    /// laptop, with an i5-12600HX, has the same signature.
    pub(crate) fn lenovo(core_type: u32) -> Fake {
        let mut cpu = Fake::new(b"GenuineIntel", [0x20, 0x8000_0008], 0x90672);
        cpu.brand("12th Gen Intel(R) Core(TM) i5-12600HX");
        cpu.add(&[HugePages, X2apic, TscDeadline, Umip, Hwp, Xsave, Avx, Hybrid]);
        cpu.add(&[Ibrs, Stibp, Ssbd, ArchCapabilities]);
        cpu.set(0x1a, 0, [core_type << 24 | 1, 0, 0, 0]);
        // The log has the result, 2688 MHz. The first two numbers are a guess.
        cpu.set(0x15, 0, [2, 140, 38_400_000, 0]);
        cpu.microcode = Some(0x3a);
        cpu.capabilities = Some(HYBRID_CAPABILITIES);
        cpu
    }

    /// Only from Intel's list: the inventory of this laptop is still missing.
    pub(crate) fn msi(core_type: u32) -> Fake {
        let mut cpu = Fake::new(b"GenuineIntel", [0x20, 0x8000_0008], 0xb06a2);
        cpu.brand("13th Gen Intel(R) Core(TM) i7-13620H");
        cpu.add(&[Hybrid, Ibrs, ArchCapabilities]);
        cpu.set(0x1a, 0, [core_type << 24 | 1, 0, 0, 0]);
        cpu.microcode = Some(0x6136);
        cpu.capabilities = Some(HYBRID_CAPABILITIES);
        cpu
    }

    fn vulnerabilities(cpu: &Cpu) -> Vec<Vulnerability> {
        VULNERABILITIES.iter().map(|(v, ..)| *v).filter(|v| cpu.may_have(*v)).collect()
    }

    fn features(cpu: &Cpu) -> Vec<Feature> {
        FEATURES.iter().map(|(f, ..)| *f).filter(|f| cpu.has(*f)).collect()
    }

    #[test]
    fn the_three_laptops_are_identified() {
        let identity = |fake| {
            let cpu = Cpu::detect(&fake);
            (cpu.family, cpu.model, cpu.stepping)
        };
        assert_eq!(identity(hp()), (6, 142, 10));
        assert_eq!(identity(lenovo(0x40)), (6, 0x97, 2));
        assert_eq!(identity(msi(0x40)), (6, 0xba, 2));
    }

    /// The two rules after table 21-6.
    #[test]
    fn the_extended_fields_only_count_in_some_families() {
        let identity = |signature| {
            let cpu = Cpu::detect(&Fake::new(b"SomebodyElse", [2, 0x8000_0000], signature));
            (cpu.family, cpu.model)
        };
        assert_eq!(identity(0x12f_0f34), (0xf + 0x12, 0xf3));
        assert_eq!(identity(0x12f_0634), (6, 0xf3));
        assert_eq!(identity(0x12f_0534), (5, 3));
    }

    #[test]
    fn some_cpus_declare_the_frequency_of_their_clock() {
        let frequency = |fake| Cpu::detect(&fake).clock_hz();
        assert_eq!(frequency(lenovo(0x40)), Some(2_688_000_000));
        // Many leave the third number out (22.7.3).
        let hp_with = |clock| {
            let mut cpu = hp();
            cpu.set(0x15, 0, clock);
            cpu
        };
        for incomplete in [[2, 158, 0, 0], [2, 0, 24_000_000, 0], [0, 158, 24_000_000, 0], [0; 4]] {
            assert_eq!(frequency(hp_with(incomplete)), None, "{incomplete:?}");
        }
        // More than 4 GHz, and a division that is not exact.
        assert_eq!(frequency(hp_with([3, 400, 38_400_001, 0])), Some(5_120_000_133));
        let old = Fake::new(b"GenuineIntel", [0x14, 0x8000_0008], 0x806ea);
        assert_eq!(frequency(Fake { microcode: Some(0), ..old }), None);
    }

    #[test]
    fn performance_and_efficient_cores_are_told_apart() {
        for laptop in [lenovo, msi] {
            assert_eq!(Cpu::detect(&laptop(0x40)).core_type(), Some(CoreType::Performance));
            assert_eq!(Cpu::detect(&laptop(0x20)).core_type(), Some(CoreType::Efficient));
            assert_eq!(Cpu::detect(&laptop(0x30)).core_type(), None);
        }
        assert_eq!(Cpu::detect(&hp()).core_type(), None);
        // This leaf may also be present when all cores are the same (21.4, "CPUID.1AH").
        let mut uniform = lenovo(0x40);
        uniform.set(7, 0, [0; 4]);
        assert_eq!(Cpu::detect(&uniform).core_type(), None);
    }

    #[test]
    fn only_what_the_cpu_declares_fixed_is_taken_as_fixed() {
        let all: Vec<_> = VULNERABILITIES.iter().map(|(v, ..)| *v).collect();
        assert_eq!(vulnerabilities(&Cpu::detect(&hp())), all);
        for laptop in [lenovo(0x40), lenovo(0x20), msi(0x40), msi(0x20)] {
            assert_eq!(vulnerabilities(&Cpu::detect(&laptop)), [Ssb, Bhi, Pbrsb, Rfds]);
        }
        // It takes all three bits: each one is about a part of the problem.
        for bit in 13..16 {
            let mut cpu = lenovo(0x40);
            cpu.capabilities = Some(HYBRID_CAPABILITIES & !(1 << bit));
            assert!(Cpu::detect(&cpu).may_have(MmioStaleData));
        }
    }

    /// Like an i7-8550U, with the same signature as the HP, whose firmware was never updated:
    /// <https://forum.manjaro.org/t/retbleed-warning/151893>.
    #[test]
    fn a_cpu_with_old_microcode_is_assumed_to_have_every_vulnerability() {
        let mut old = Fake::new(b"GenuineIntel", [0x16, 0x8000_0008], 0x806ea);
        old.microcode = Some(0x64);
        let cpu = Cpu::detect(&old);
        assert_eq!(vulnerabilities(&cpu).len(), VULNERABILITIES.len());
        assert_eq!(features(&cpu), []);
    }

    #[test]
    fn every_feature_is_read_from_its_own_bit() {
        for &(feature, ..) in FEATURES {
            let mut cpu = Fake::new(b"GenuineIntel", [0x20, 0x8000_0008], 0x806ea);
            cpu.set(7, 0, [2, 0, 0, 0]);
            cpu.set(7, 2, [0; 4]);
            (cpu.microcode, cpu.capabilities, cpu.feature_control) = (Some(0), Some(0), Some(0));
            assert_eq!(features(&Cpu::detect(&cpu)), []);
            cpu.add(&[feature]);
            assert_eq!(features(&Cpu::detect(&cpu)), [feature]);
        }
    }

    #[test]
    fn leaves_that_the_cpu_does_not_have_are_not_believed() {
        // `Fake` answers these with all bits set.
        let mut cpu = Fake::new(b"GenuineIntel", [2, 0x8000_0000], 0x806ea);
        cpu.leaves.retain(|(leaf, ..)| [0, 1, 0x8000_0000].contains(leaf));
        cpu.microcode = Some(0);
        assert_eq!(features(&Cpu::detect(&cpu)), []);
        // Very old CPUs do not have the extended ones either, and answer with something else.
        cpu.set(0x8000_0000, 0, [0x0100_0100, 0, 0, 0]);
        assert_eq!(features(&Cpu::detect(&cpu)), []);
        // The third page of leaf 7 exists if the first one says so.
        let mut cpu = Fake::new(b"GenuineIntel", [7, 0x8000_0000], 0x806ea);
        cpu.set(7, 0, [1, 0, 0, 0]);
        cpu.microcode = Some(0);
        assert_eq!(features(&Cpu::detect(&cpu)), []);
    }

    #[test]
    fn virtualization_depends_on_the_firmware_too() {
        let with = |feature_control| {
            Cpu::detect(&Fake { feature_control: Some(feature_control), ..hp() }).virtualization()
        };
        assert_eq!(with(0b101), Virtualization::Available);
        assert_eq!(with(0b001), Virtualization::DisabledByFirmware);
        // Not locked: the kernel can still enable it.
        assert_eq!(with(0b000), Virtualization::Available);
        assert_eq!(Cpu::detect(&msi(0x40)).virtualization(), Virtualization::Missing);
    }

    /// As in the log <https://bbs.archlinux.org/viewtopic.php?id=311333>.
    #[test]
    fn an_amd_cpu_is_identified_without_reading_registers_that_only_intel_has() {
        let mut amd = Fake::new(b"AuthenticAMD", [0x10, 0x8000_0028], 0xa70f52);
        amd.brand("AMD Ryzen 9 8945HS w/ Radeon 780M Graphics     ");
        let cpu = Cpu::detect(&amd);
        assert_eq!((cpu.family, cpu.model, cpu.stepping), (0x19, 0x75, 2));
        assert_eq!(vulnerabilities(&cpu).len(), VULNERABILITIES.len());
        let report = cpu.to_string();
        let first_line = "cpu: AMD Ryzen 9 8945HS w/ Radeon 780M Graphics, family 25 model 117 stepping 2";
        assert_eq!(report.lines().next(), Some(first_line));
    }

    #[test]
    fn the_report_says_it_all() {
        assert_eq!(
            Cpu::detect(&hp()).to_string(),
            "cpu: Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz, family 6 model 142 stepping 10, microcode 0xf6\n\
             cpu features: 1gb-pages x2apic tsc-deadline xsave avx hwp vmx md-clear ibrs stibp ssbd \
             arch-capabilities\n\
             cpu vulnerabilities assumed: spectre-v1 spectre-v2 meltdown ssb mds itlb-multihit taa \
             mmio-stale-data bhi pbrsb gds rfds\n\
             cpu capabilities: 0x0\n\
             cpu virtualization: available"
        );
        assert_eq!(
            Cpu::detect(&lenovo(0x20)).to_string(),
            "cpu: 12th Gen Intel(R) Core(TM) i5-12600HX, family 6 model 151 stepping 2, microcode 0x3a\n\
             cpu features: 1gb-pages x2apic tsc-deadline umip xsave avx hybrid hwp ibrs stibp ssbd \
             arch-capabilities\n\
             cpu vulnerabilities assumed: spectre-v1 spectre-v2 ssb bhi pbrsb rfds\n\
             cpu capabilities: 0x1400e163\n\
             cpu virtualization: missing\n\
             cpu core: efficient"
        );
    }

    #[test]
    fn a_cpu_without_a_name_is_called_by_its_maker() {
        let mut cpu = Fake::new(b"GenuineIntel", [2, 0x8000_0000], 0x806ea);
        cpu.microcode = Some(0);
        assert!(Cpu::detect(&cpu).to_string().starts_with("cpu: GenuineIntel, family 6 "));
        // Neither may a damaged one break the report.
        let mut cpu = hp();
        cpu.set(0x8000_0002, 0, [!0; 4]);
        assert!(Cpu::detect(&cpu).to_string().starts_with("cpu: GenuineIntel, family 6 "));
    }
}
