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

//! Segment descriptors and the task state segment, which 64-bit mode reduces to a few
//! leftovers: who the code belongs to, and where the CPU finds a stack when it cannot use
//! the current one.
//!
//! Section, table and figure numbers are from the Intel SDM vol. 3A, order number 253668-093.

use core::arch::asm;

/// Selectors: byte offsets into [`CpuTables::gdt`].
pub const KERNEL_CODE: u16 = 0x08;
pub(crate) const KERNEL_DATA: u16 = 0x10;
/// Those of programs come after an empty place, in the order that `SYSRET` wants them (6.8.8).
/// It is for the code of 32-bit programs. The lowest two bits are who can use them (3.4.2).
pub(crate) const PROGRAM_BASE: u16 = 0x18 | 3;
pub(crate) const PROGRAM_DATA: u16 = PROGRAM_BASE + 8;
pub(crate) const PROGRAM_CODE: u16 = PROGRAM_BASE + 16;
const TASK_STATE: u16 = 0x30;

/// Descriptor bits (figure 3-8; types from tables 3-1 and 3-2). 64-bit mode ignores
/// base and limit of code and data segments.
const PRESENT: u64 = 1 << 47;
const CODE_OR_DATA: u64 = 1 << 44;
const LONG_MODE_CODE: u64 = 1 << 53;
const FOR_PROGRAMS: u64 = 3 << 45;
const TYPE_CODE: u64 = 0b1011 << 40; // execute, read, accessed
const TYPE_DATA: u64 = 0b0011 << 40; // read, write, accessed
const TYPE_TSS: u64 = 0b1001 << 40; // available 64-bit TSS

/// Stacks the CPU can switch to by itself, one per kind of emergency.
pub const EMERGENCY_STACKS: usize = 3;

/// Figure 10-11.
#[derive(Debug)]
#[repr(C, packed(4))]
struct TaskState {
    reserved_0: u32,
    privilege_stacks: [u64; 3],
    reserved_1: u64,
    interrupt_stacks: [u64; 7],
    reserved_2: u64,
    reserved_3: u16,
    io_map_base: u16,
}

/// Tables that every CPU needs its own copy of.
#[derive(Debug)]
#[repr(C, align(16))]
pub struct CpuTables {
    gdt: [u64; 8],
    task_state: TaskState,
}

/// Operand of `lgdt` and `lidt` (figure 3-11). Outside 64-bit mode, the CPU only reads the
/// first half of the address.
#[repr(C, packed)]
pub(crate) struct TablePointer {
    pub limit: u16,
    pub base: u64,
}

impl CpuTables {
    /// To be completed by [`Self::load`].
    pub const EMPTY: Self = Self {
        gdt: [
            0,
            PRESENT | CODE_OR_DATA | TYPE_CODE | LONG_MODE_CODE,
            PRESENT | CODE_OR_DATA | TYPE_DATA,
            0,
            PRESENT | CODE_OR_DATA | TYPE_DATA | FOR_PROGRAMS,
            PRESENT | CODE_OR_DATA | TYPE_CODE | LONG_MODE_CODE | FOR_PROGRAMS,
            0, // task state segment, filled in by `load`: it contains an address
            0,
        ],
        task_state: TaskState {
            reserved_0: 0,
            privilege_stacks: [0; 3],
            reserved_1: 0,
            interrupt_stacks: [0; 7],
            reserved_2: 0,
            reserved_3: 0,
            // Past the end of the segment: no I/O permission map (10.2.1).
            io_map_base: size_of::<TaskState>() as u16,
        },
    };

    /// Makes this CPU use these tables. The stacks are given as the address just past their
    /// end: the emergency ones, and the one for whatever interrupts a program.
    ///
    /// # Safety
    /// Ring 0 with interrupts off, and the stacks must be mapped, writable, large enough for
    /// what the handlers put there, and used by nothing else, ever.
    pub unsafe fn load(&'static mut self, emergency_stacks: [u64; EMERGENCY_STACKS], program_stack: u64) {
        let mut stacks = [0; 7];
        stacks[..EMERGENCY_STACKS].copy_from_slice(&emergency_stacks);
        self.task_state.interrupt_stacks = stacks;
        self.task_state.privilege_stacks[0] = program_stack;
        let descriptor = tss_descriptor((&raw const self.task_state) as u64);
        let place = usize::from(TASK_STATE / 8);
        self.gdt[place..place + 2].copy_from_slice(&descriptor);

        let pointer =
            TablePointer { limit: size_of_val(&self.gdt) as u16 - 1, base: self.gdt.as_ptr() as u64 };
        // SAFETY: the tables are complete and, being borrowed for good, never move or change
        // under the CPU. The far return only reloads CS with an equivalent segment. Nothing
        // uses the data segments, whose base and limit do not matter (3.4.4). After an INIT,
        // the CPU believes that there is a local table at address 0 (table 12-1), where a
        // program could put descriptors of its own.
        unsafe {
            asm!(
                "lgdt [{pointer}]",
                "push {code}",
                "lea {scratch}, [rip + 2f]",
                "push {scratch}",
                "retfq",
                "2:",
                "mov ss, {data:e}",
                "xor {scratch:e}, {scratch:e}",
                "mov ds, {scratch:e}",
                "mov es, {scratch:e}",
                "mov fs, {scratch:e}",
                "mov gs, {scratch:e}",
                "lldt {scratch:x}",
                "ltr {task_state:x}",
                pointer = in(reg) &raw const pointer,
                code = const KERNEL_CODE,
                scratch = out(reg) _,
                data = in(reg) u32::from(KERNEL_DATA),
                task_state = in(reg) TASK_STATE,
            );
        }
    }
}

/// Figure 10-4.
const fn tss_descriptor(base: u64) -> [u64; 2] {
    let limit = size_of::<TaskState>() as u64 - 1;
    let low = limit | (base & 0xff_ffff) << 16 | TYPE_TSS | PRESENT | (base >> 24 & 0xff) << 56;
    [low, base >> 32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_state_has_the_layout_the_cpu_expects() {
        assert_eq!(core::mem::offset_of!(TaskState, privilege_stacks), 4);
        assert_eq!(core::mem::offset_of!(TaskState, interrupt_stacks), 36);
        assert_eq!(core::mem::offset_of!(TaskState, io_map_base), 102);
        assert_eq!(size_of::<TaskState>(), 104);
    }

    #[test]
    fn programs_have_their_own_segments_where_the_cpu_looks_for_them() {
        let [_, code, data, empty, program_data, program_code, ..] = CpuTables::EMPTY.gdt;
        // Level 0, and 3, in bits 45 and 46.
        assert_eq!((code, data), (0x0020_9b00_0000_0000, 0x0000_9300_0000_0000));
        assert_eq!((program_code, program_data), (0x0020_fb00_0000_0000, 0x0000_f300_0000_0000));
        assert_eq!(empty, 0);
        assert_eq!((PROGRAM_DATA, PROGRAM_CODE), (4 * 8 + 3, 5 * 8 + 3));
    }

    #[test]
    fn the_tss_descriptor_scatters_the_base_address_as_the_cpu_expects() {
        // Limit 103 (0x67), type 9, present.
        assert_eq!(tss_descriptor(0), [0x0000_8900_0000_0067, 0]);
        assert_eq!(tss_descriptor(0x1122_3344_5566_7788), [0x5500_8966_7788_0067, 0x1122_3344]);
    }
}
