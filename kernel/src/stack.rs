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

//! Kernel entry point and the stacks of each CPU.

use core::arch::naked_asm;
use core::cell::UnsafeCell;
use core::ops::Range;

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::segments::EMERGENCY_STACKS;

const SIZE: usize = 64 * 1024;
/// Only run the crash report.
const EMERGENCY_SIZE: usize = 16 * 1024;

#[repr(C, align(4096))]
struct Stack<const SIZE: usize>(UnsafeCell<[u8; SIZE]>);

// SAFETY: only used as stacks, never through references.
unsafe impl<const SIZE: usize> Sync for Stack<SIZE> {}

/// The kernel leaves the guard page unmapped, once it has its own page tables.
#[repr(C)]
struct EmergencyStack {
    _guard: [u8; PAGE_SIZE as usize],
    stack: Stack<EMERGENCY_SIZE>,
}

// Those of the CPU that starts the system. The linker script leaves an unmapped page right
// below the first one.
#[unsafe(link_section = ".stack")]
static STACK: Stack<SIZE> = Stack(UnsafeCell::new([0; SIZE]));
#[unsafe(link_section = ".emergency_stacks")]
static EMERGENCY: [EmergencyStack; EMERGENCY_STACKS] = [const {
    EmergencyStack { _guard: [0; PAGE_SIZE as usize], stack: Stack(UnsafeCell::new([0; EMERGENCY_SIZE])) }
}; EMERGENCY_STACKS];

/// Virtual address of the stacks of the other CPUs, above the screen.
const OTHERS_BASE: u64 = 0xffff_d000_0000_0000;

/// Virtual address of the stacks of the threads.
const THREADS_BASE: u64 = 0xffff_d800_0000_0000;
const THREAD_SIZE: u64 = 32 * 1024;
pub const THREAD_PAGES: u64 = THREAD_SIZE / PAGE_SIZE;

/// Where the stack of a thread goes, with as much unmapped memory right below. The caller has
/// to map it.
pub fn of_thread(number: usize) -> Range<u64> {
    starting_at(THREADS_BASE + (number as u64 * 2 + 1) * THREAD_SIZE)
}

/// The stack of a thread that starts there.
pub fn starting_at(start: u64) -> Range<u64> {
    start..start + THREAD_SIZE
}

/// Addresses of the stacks of a CPU, each one with an unmapped page right below.
pub struct Stacks {
    pub main: Range<u64>,
    pub emergency: [Range<u64>; EMERGENCY_STACKS],
}

impl Stacks {
    pub fn of_first_cpu() -> Self {
        let range = |start: *mut u8, size: usize| start as u64..start as u64 + size as u64;
        Self {
            main: range(STACK.0.get().cast(), SIZE),
            emergency: EMERGENCY.each_ref().map(|e| range(e.stack.0.get().cast(), EMERGENCY_SIZE)),
        }
    }

    /// Where those of any other CPU go. The caller has to map them.
    pub fn of_other_cpu(number: usize) -> Self {
        const GUARD: u64 = PAGE_SIZE;
        const ALL: u64 = GUARD + SIZE as u64 + EMERGENCY_STACKS as u64 * (GUARD + EMERGENCY_SIZE as u64);
        let mut next = OTHERS_BASE + number as u64 * ALL;
        let mut stack = |size: usize| {
            let start = next + GUARD;
            next = start + size as u64;
            start..next
        };
        Self { main: stack(SIZE), emergency: [(); EMERGENCY_STACKS].map(|()| stack(EMERGENCY_SIZE)) }
    }

    /// Addresses just past the end of each emergency stack.
    pub fn emergency_tops(&self) -> [u64; EMERGENCY_STACKS] {
        self.emergency.each_ref().map(|stack| stack.end)
    }

    pub fn all(&self) -> [Range<u64>; 1 + EMERGENCY_STACKS] {
        let [a, b, c] = &self.emergency;
        [&self.main, a, b, c].map(Range::clone)
    }
}

/// Entry state is described in `alisio_abi::boot`. `rdi` is passed through untouched.
#[unsafe(naked)]
#[unsafe(no_mangle)]
extern "sysv64" fn _start() -> ! {
    naked_asm!(
        "lea rsp, [rip + {stack} + {size}]",
        "xor ebp, ebp", // ends the frame-pointer chain
        "call {main}",
        "ud2",
        stack = sym STACK,
        size = const SIZE,
        main = sym crate::kernel_main,
    )
}
