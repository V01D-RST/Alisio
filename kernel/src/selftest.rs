//! Deliberate failures, requested with `test=<name>` on the command line of test builds.
//!
//! They prove that the test runner notices failures and that memory protection set up by
//! the loader really works. There is no fault handler yet, so a blocked access ends in a
//! triple fault, which QEMU reports as a reset. Reaching the end means no protection.

use core::arch::asm;

use alisio_kcore::cmdline;

use crate::console::println;
use crate::stack;

pub fn run(line: &str) {
    let Some(test) = cmdline::value(line, "test") else { return };
    println!("self-test: {test}");
    match test {
        "panic" => panic!("requested on the command line"),
        "stack-guard" => write_to(stack::bottom().wrapping_sub(1)),
        "write-code" => write_to(crate::kernel_main as *const () as *mut u8),
        "write-constant" => write_to(test_constant()),
        "null" => write_to(core::ptr::null_mut()),
        "execute-data" => {
            // SAFETY: jumps to a `ret` on the unused end of the stack. If data could be
            // executed it would simply return here.
            unsafe {
                let code = stack::bottom();
                code.write_volatile(0xc3);
                asm!("call {}", in(reg) code, clobber_abi("sysv64"));
            }
        }
        _ => panic!("unknown self-test {test:?}"),
    }
    panic!("memory protection is missing: {test}");
}

fn write_to(address: *mut u8) {
    // SAFETY: not safe by design, the access must fault. `mov` is used directly so that the
    // compiler cannot assume anything about the address. If it does not fault we panic next.
    unsafe { asm!("mov byte ptr [{}], 0", in(reg) address, options(nostack, preserves_flags)) };
}

fn test_constant() -> *mut u8 {
    static CONSTANT: [u8; 16] = *b"read-only data..";
    CONSTANT.as_ptr().cast_mut()
}
