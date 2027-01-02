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
