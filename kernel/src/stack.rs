//! Kernel entry point and the stacks it starts with.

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

// The linker script leaves an unmapped page right below each of these sections.
#[unsafe(link_section = ".stack")]
static STACK: Stack<SIZE> = Stack(UnsafeCell::new([0; SIZE]));
#[unsafe(link_section = ".emergency_stacks")]
static EMERGENCY: [Stack<EMERGENCY_SIZE>; EMERGENCY_STACKS] =
    [const { Stack(UnsafeCell::new([0; EMERGENCY_SIZE])) }; EMERGENCY_STACKS];

/// Lowest address of the stack; the byte before it is on the guard page.
pub fn bottom() -> *mut u8 {
    STACK.0.get().cast()
}

pub fn guard_page() -> Range<u64> {
    let end = bottom() as u64;
    end - PAGE_SIZE..end
}

/// Addresses just past the end of each emergency stack.
pub fn emergency_tops() -> [u64; EMERGENCY_STACKS] {
    EMERGENCY.each_ref().map(|stack| stack.0.get() as u64 + EMERGENCY_SIZE as u64)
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
