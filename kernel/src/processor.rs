//! Asks the running CPU what it is.

use alisio_arch::cpu;
use alisio_kcore::cpu::{Cpu, Registers};

pub fn identify() -> Cpu {
    Cpu::detect(&RunningCpu)
}

/// Private, so that only [`Cpu::detect`] uses it.
struct RunningCpu;

impl Registers for RunningCpu {
    fn cpuid(&self, leaf: u32, subleaf: u32) -> [u32; 4] {
        cpu::cpuid(leaf, subleaf)
    }

    fn capabilities(&self) -> u64 {
        // SAFETY: `Cpu::detect` only asks if the CPU has announced it.
        unsafe { cpu::capabilities() }
    }

    fn feature_control(&self) -> u64 {
        // SAFETY: as above.
        unsafe { cpu::feature_control() }
    }

    fn microcode(&self) -> u32 {
        // SAFETY: `Cpu::detect` only asks if the CPU is Intel's.
        unsafe { cpu::microcode() }
    }
}
