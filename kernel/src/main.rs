//! Alisio kernel.
//!
//! Phase 0: check what the loader handed over, report over the serial port and stop.
#![no_std]
#![no_main]

mod console;
#[cfg(feature = "qemu")]
mod selftest;
mod stack;

use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, MemoryRegion, PhysSlice};
use alisio_abi::qemu::{EXIT_FAILURE, EXIT_SUCCESS};
use alisio_arch::{cpu, qemu};
use alisio_kcore::memory;

use console::println;

/// Called by [`stack::_start`] on the kernel's own stack.
extern "sysv64" fn kernel_main(boot_info: *const BootInfo) -> ! {
    console::init();
    println!(
        "Alisio kernel {} ({})",
        env!("CARGO_PKG_VERSION"),
        option_env!("ALISIO_COMMIT").unwrap_or("dev")
    );

    // SAFETY: the loader passes a direct-map pointer to memory it never reuses. Every bit
    // pattern is a valid `BootInfo`, and `validate` runs before any field is trusted.
    let info = unsafe { &*boot_info };
    if let Err(e) = info.validate() {
        panic!("the loader does not match this kernel: {e:?}");
    }
    // SAFETY: `info` is valid, so it describes arrays the loader placed in RAM.
    let (regions, cmdline) =
        unsafe { (from_loader::<MemoryRegion>(info.memory_map), from_loader::<u8>(info.cmdline)) };
    let usable = memory::usable_bytes(regions).expect("the loader must provide a sane memory map");
    println!("memory: {} MiB usable in {} regions", usable >> 20, regions.len());
    println!("kernel: {} KiB at physical {:#x}", info.kernel_image.len >> 10, info.kernel_image.addr);

    let cmdline = core::str::from_utf8(cmdline).expect("the command line must be UTF-8");
    println!("command line: {:?}", cmdline.trim());
    #[cfg(feature = "qemu")]
    selftest::run(cmdline);

    println!("boot complete, nothing else to do yet");
    qemu::exit(EXIT_SUCCESS);
    cpu::halt_forever()
}

/// # Safety
/// `slice` must describe an array of `T` in RAM that nobody writes to any more.
unsafe fn from_loader<T>(slice: PhysSlice) -> &'static [T] {
    if slice.len == 0 {
        return &[];
    }
    // SAFETY: promised by the caller; the loader maps all RAM at `DIRECT_MAP_BASE`.
    unsafe { core::slice::from_raw_parts((DIRECT_MAP_BASE + slice.addr) as *const T, slice.len as usize) }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    static PANICKING: AtomicBool = AtomicBool::new(false);
    // A second panic while reporting the first one must not recurse.
    if !PANICKING.swap(true, Ordering::Relaxed) {
        println!("KERNEL PANIC: {info}");
        qemu::exit(EXIT_FAILURE);
    }
    cpu::halt_forever()
}
