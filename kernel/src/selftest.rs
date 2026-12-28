//! Checks requested with `test=<name>` on the command line of test builds.
//!
//! Most are deliberate failures. They prove that the test runner notices failures, that
//! memory protection really works, and that the kernel can report each kind of crash.
//! Reaching the end of [`run`] means that something forbidden went through.

use core::arch::{asm, naked_asm};

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, PAGE_SIZE};
use alisio_arch::cpu;
use alisio_kcore::cmdline;
use alisio_kcore::page_allocator::PageAllocator;

use crate::console::{self, println};
use crate::stack;

pub fn run(line: &str, info: &BootInfo, pages: &mut PageAllocator) {
    let Some(test) = cmdline::value(line, "test") else { return };
    println!("self-test: {test}");
    match test {
        "all-memory" => return use_all_memory(pages),
        "lower-half" => return check_lower_half(),
        "panic" => panic!("requested on the command line"),
        "stack-guard" => write_to(stack::bottom().wrapping_sub(1)),
        "busy-screen" => {
            let _screen = console::SCREEN.try_lock();
            panic!("while the screen was in use");
        }
        "stack-overflow" => {
            recurse(0);
        }
        "registers" => crash_with_known_registers(),
        // SAFETY: neither returns, because the kernel stops on both. Without a valid stack
        // this only works if the CPU switches to an emergency one.
        "nmi" => unsafe { asm!("xor esp, esp", "int 2", options(noreturn)) },
        // SAFETY: as above.
        "machine-check" => unsafe { asm!("xor esp, esp", "int 18", options(noreturn)) },
        "write-code" => write_to(crate::kernel_main as *const () as *mut u8),
        "code-alias" => write_to((DIRECT_MAP_BASE + info.kernel_image.addr) as *mut u8),
        "emergency-guard" => write_to(stack::emergency_bottoms()[1].wrapping_sub(1)),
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

/// Takes every free page and writes its own address on it, at both ends, and the address of
/// the page before. If any page were handed out twice, or were not really memory, the way
/// back would not lead through all of them.
fn use_all_memory(pages: &mut PageAllocator) {
    const LAST_WORD: usize = PAGE_SIZE as usize / 8 - 1;
    let page_at = |address: u64| (DIRECT_MAP_BASE + address) as *mut u64;
    let total = pages.free_pages();
    let mut previous = 0;
    while let Some(address) = pages.allocate(0) {
        let page = page_at(address);
        // SAFETY: the page is RAM, in the direct map, and has just been given to us.
        unsafe {
            page.write_volatile(address);
            page.add(1).write_volatile(previous);
            page.add(LAST_WORD).write_volatile(!address);
        }
        previous = address;
    }
    assert_eq!(pages.free_pages(), 0);
    let mut count = 0;
    while previous != 0 {
        let page = page_at(previous);
        // SAFETY: as above; it is not freed until it has been read.
        let (first, next, last) = unsafe {
            (page.read_volatile(), page.add(1).read_volatile(), page.add(LAST_WORD).read_volatile())
        };
        assert_eq!((first, last), (previous, !previous), "the page at {previous:#x} changed");
        pages.free(previous, 0).expect("it was allocated");
        previous = next;
        count += 1;
    }
    assert_eq!((count, pages.free_pages()), (total, total));
    println!("self-test: used and freed {count} pages");
}

/// Programs will live there. Nothing of the kernel's or the loader's may be left.
fn check_lower_half() {
    let root = (DIRECT_MAP_BASE + cpu::page_tables()) as *const [u64; 256];
    // SAFETY: the CPU is using this table, which is in the direct map. Its first half, 256
    // entries, is for the lower half of the addresses (Intel SDM vol. 3A, 5.5.4).
    let entries = unsafe { root.read_volatile() };
    assert_eq!(entries, [0; 256]);
    println!("self-test: the lower half is empty");
}

fn write_to(address: *mut u8) {
    // SAFETY: not safe by design, the access must fault. `mov` is used directly so that the
    // compiler cannot assume anything about the address. If it does not fault we panic next.
    unsafe { asm!("mov byte ptr [{}], 0", in(reg) address, options(nostack, preserves_flags)) };
}

#[expect(unconditional_recursion, reason = "running out of stack is the point")]
fn recurse(depth: u64) -> u64 {
    core::hint::black_box(recurse(core::hint::black_box(depth) + 1)) + 1
}

#[unsafe(naked)]
extern "sysv64" fn crash_with_known_registers() -> ! {
    naked_asm!(
        "movabs rax, 0x1010101010101010",
        "movabs rbx, 0x1111111111111111",
        "movabs rcx, 0x1212121212121212",
        "movabs rdx, 0x1313131313131313",
        "movabs rsi, 0x1414141414141414",
        "movabs rdi, 0x1515151515151515",
        "movabs rbp, 0x1616161616161616",
        "movabs r8,  0x1717171717171717",
        "movabs r9,  0x1818181818181818",
        "movabs r10, 0x1919191919191919",
        "movabs r11, 0x1a1a1a1a1a1a1a1a",
        "movabs r12, 0x1b1b1b1b1b1b1b1b",
        "movabs r13, 0x1c1c1c1c1c1c1c1c",
        "movabs r14, 0x1d1d1d1d1d1d1d1d",
        "movabs r15, 0x1e1e1e1e1e1e1e1e",
        "ud2",
    )
}

fn test_constant() -> *mut u8 {
    static CONSTANT: [u8; 16] = *b"read-only data..";
    CONSTANT.as_ptr().cast_mut()
}
