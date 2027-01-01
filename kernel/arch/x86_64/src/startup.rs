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

//! Starting the other CPUs. They wake up like the first PCs, in 16-bit mode and below 1 MiB,
//! and have to go through every later mode to reach the kernel.
//!
//! Section, table and figure numbers are from the Intel SDM, order number 325462-093 (all
//! volumes).

use core::arch::{asm, naked_asm};
use core::mem::offset_of;

use crate::msr;
use crate::segments::TablePointer;

/// Offsets in the page that the CPU starts on. The 16-bit code is at the beginning.
const PROTECTED_MODE: usize = 0x40;
const LONG_MODE: usize = 0xa0;
const PARAMETERS: usize = 0x100;

/// Selectors: byte offsets into [`Parameters::gdt`].
const CODE_32: u16 = 0x08;
const DATA: u16 = 0x10;
const CODE_64: u16 = 0x18;

/// `IA32_PAT` (vol. 3A, 14.12.2).
const PAGE_ATTRIBUTE_TABLE: u32 = 0x277;
/// `IA32_EFER` (vol. 4, table 2-2), with long mode and pages that cannot be executed.
const EFER: u32 = 0xc000_0080;
const EFER_ENABLE: u32 = 1 << 8 | 1 << 11;
/// Vol. 3A, 2.5.
const CR0_PROTECTED: u32 = 1 << 0;
const CR4_PHYSICAL_ADDRESS_EXTENSION: u32 = 1 << 5;
const CR4_MACHINE_CHECK: u64 = 1 << 6;

/// Operand of a far jump: where to, and with which code segment.
#[repr(C)]
struct FarPointer {
    offset: u32,
    selector: u16,
}

/// What the code below reads.
#[repr(C)]
struct Parameters {
    gdt: [u64; 4],
    gdt_pointer: TablePointer,
    protected_mode: FarPointer,
    long_mode: FarPointer,
    page_attributes: u64,
    cr0: u32,
    /// Page tables for the way, below 4 GiB.
    first_root: u32,
    cr4: u64,
    root: u64,
    arrive: u64,
    stack: u64,
    entry: u64,
    argument: u64,
}

const _: () = assert!(PARAMETERS + size_of::<Parameters>() <= 4096);

/// A page ready for other CPUs to start on, one at a time.
#[derive(Debug)]
pub struct StartupPage {
    page: *mut u8,
}

impl StartupPage {
    /// The CPUs will have the same settings as this one, except for hardware errors: those
    /// need a handler first. `address` is the physical one of the page, `page` is where this
    /// CPU sees it, and `first_root` that of the page tables for the way.
    ///
    /// # Safety
    /// `page` must be 4 KiB below 1 MiB, writable and for this use only. `first_root` must be
    /// that of tables that map, at least, everything that the tables in use now do, and the
    /// page at its own physical address, executable.
    pub unsafe fn new(page: *mut u8, address: u32, first_root: u32) -> Self {
        let (cr0, cr3, cr4): (u64, u64, u64);
        // SAFETY: ring 0, and reading these has no effects.
        unsafe {
            asm!("mov {}, cr0", "mov {}, cr3", "mov {}, cr4", out(reg) cr0, out(reg) cr3, out(reg) cr4,
                options(nomem, nostack, preserves_flags));
        }
        let parameters = Parameters {
            // Everything from address 0, as code or data of ring 0 (vol. 3A, figure 3-8).
            gdt: [0, 0x00cf_9b00_0000_ffff, 0x00cf_9300_0000_ffff, 0x00af_9b00_0000_ffff],
            gdt_pointer: TablePointer {
                limit: size_of::<[u64; 4]>() as u16 - 1,
                base: u64::from(address) + (PARAMETERS + offset_of!(Parameters, gdt)) as u64,
            },
            protected_mode: FarPointer { offset: address + PROTECTED_MODE as u32, selector: CODE_32 },
            long_mode: FarPointer { offset: address + LONG_MODE as u32, selector: CODE_64 },
            // SAFETY: the loader has checked that the CPU has it.
            page_attributes: unsafe { msr::read(PAGE_ATTRIBUTE_TABLE) },
            cr0: cr0 as u32, // the upper half is reserved
            first_root,
            cr4: cr4 & !CR4_MACHINE_CHECK,
            root: cr3,
            arrive: arrive as *const () as u64,
            stack: 0,
            entry: 0,
            argument: 0,
        };
        // SAFETY: the page is ours, as promised by the caller, and there is room for both.
        // The code takes exactly `PARAMETERS` bytes.
        unsafe {
            page.copy_from_nonoverlapping(start as *const u8, PARAMETERS);
            page.add(PARAMETERS).cast::<Parameters>().write(parameters);
        }
        Self { page }
    }

    /// Makes the next CPU that starts here call `entry(argument)`, on the stack that ends at
    /// `stack`. It has interrupts off, and no tables for exceptions yet.
    ///
    /// # Safety
    /// The previous CPU must have finished with the page. All of this must be valid with the
    /// page tables in use now, and `stack` a multiple of 16.
    pub unsafe fn lead_to<T>(
        &mut self,
        stack: u64,
        entry: extern "sysv64" fn(*const T) -> !,
        argument: *const T,
    ) {
        // SAFETY: `new` wrote the parameters there, and nobody else uses the page now.
        // Volatile because another CPU reads them.
        unsafe {
            let parameters = self.page.add(PARAMETERS).cast::<Parameters>();
            (&raw mut (*parameters).stack).write_volatile(stack);
            (&raw mut (*parameters).entry).write_volatile(entry as *const () as u64);
            (&raw mut (*parameters).argument).write_volatile(argument as u64);
        }
    }
}

/// The CPU starts here (vol. 3A, 11.4.4), at address 0 of a code segment that is the page.
/// Follows 12.9.1 to switch to protected mode, and 12.8.5 to switch from it to long mode.
#[unsafe(naked)]
extern "sysv64" fn start() -> ! {
    naked_asm!(
        ".code16",
        "2:",
        "cli",
        "cld",
        "movw %cs, %ax",
        "movw %ax, %ds",
        "movzwl %ax, %ebx",
        "shll $4, %ebx", // address of the page, from here on
        "lgdtl {gdt_pointer}",
        "movl %cr0, %eax",
        "orl ${protected}, %eax",
        "movl %eax, %cr0",
        "ljmpl *{protected_mode}",
        ".org 2b + {protected_mode_code}, 0xcc",
        ".code32",
        "movw ${data}, %ax",
        "movw %ax, %ds",
        "movw %ax, %es",
        "movw %ax, %ss",
        // Before paging, so that no memory is used with the wrong attributes (14.12.4).
        "movl ${pat}, %ecx",
        "movl {page_attributes}(%ebx), %eax",
        "movl {page_attributes}+4(%ebx), %edx",
        "wrmsr",
        "movl ${pae}, %eax",
        "movl %eax, %cr4",
        "movl {first_root}(%ebx), %eax",
        "movl %eax, %cr3",
        "movl ${efer}, %ecx",
        "rdmsr",
        "orl ${efer_enable}, %eax",
        "wrmsr",
        "movl {cr0}(%ebx), %eax",
        "movl %eax, %cr0", // paging and caches, as in the first CPU
        "ljmpl *{long_mode}(%ebx)",
        ".org 2b + {long_mode_code}, 0xcc",
        ".code64",
        "movl %ebx, %ebx", // the upper half may be anything
        "movq {stack}(%rbx), %rsp",
        "movq {argument}(%rbx), %rdi",
        "movq {entry}(%rbx), %rsi",
        "movq {root}(%rbx), %rax",
        "movq {cr4}(%rbx), %rdx",
        "jmpq *{arrive}(%rbx)",
        ".org 2b + {parameters}, 0xcc",
        gdt_pointer = const PARAMETERS + offset_of!(Parameters, gdt_pointer),
        protected = const CR0_PROTECTED,
        protected_mode = const PARAMETERS + offset_of!(Parameters, protected_mode),
        protected_mode_code = const PROTECTED_MODE,
        data = const DATA,
        pat = const PAGE_ATTRIBUTE_TABLE,
        page_attributes = const PARAMETERS + offset_of!(Parameters, page_attributes),
        pae = const CR4_PHYSICAL_ADDRESS_EXTENSION,
        first_root = const PARAMETERS + offset_of!(Parameters, first_root),
        efer = const EFER,
        efer_enable = const EFER_ENABLE,
        long_mode_code = const LONG_MODE,
        stack = const PARAMETERS + offset_of!(Parameters, stack),
        argument = const PARAMETERS + offset_of!(Parameters, argument),
        entry = const PARAMETERS + offset_of!(Parameters, entry),
        root = const PARAMETERS + offset_of!(Parameters, root),
        cr4 = const PARAMETERS + offset_of!(Parameters, cr4),
        arrive = const PARAMETERS + offset_of!(Parameters, arrive),
        cr0 = const PARAMETERS + offset_of!(Parameters, cr0),
        long_mode = const PARAMETERS + offset_of!(Parameters, long_mode),
        parameters = const PARAMETERS,
        options(att_syntax),
    )
}

/// The first code that runs in the kernel itself. The page of [`start`] is not mapped in its
/// tables, so only from here on can they be used. CR4 comes last because some of its bits
/// depend on CR0 (vol. 3A, 2.5).
#[unsafe(naked)]
extern "sysv64" fn arrive() -> ! {
    naked_asm!(
        "mov cr3, rax",
        "mov cr4, rdx",
        "xor ebp, ebp", // ends the frame-pointer chain
        "call rsi",
        "ud2",
    )
}
