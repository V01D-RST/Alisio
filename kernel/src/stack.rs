//! Kernel entry point and boot stack.

use core::arch::naked_asm;
use core::cell::UnsafeCell;

const SIZE: usize = 64 * 1024;

#[repr(C, align(4096))]
struct Stack(UnsafeCell<[u8; SIZE]>);

// SAFETY: only used as the boot CPU's stack, never through references.
unsafe impl Sync for Stack {}

// The linker script leaves an unmapped page right below this section.
#[unsafe(link_section = ".stack")]
static STACK: Stack = Stack(UnsafeCell::new([0; SIZE]));

/// Lowest address of the stack; the byte before it is on the guard page.
#[cfg(feature = "qemu")]
pub fn bottom() -> *mut u8 {
    STACK.0.get().cast()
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
