//! Alisio kernel.
//!
//! Phase 0: check what the loader handed over, report over the serial port and stop.
#![no_std]
#![no_main]

mod console;
mod crash;
mod lock;
#[cfg(feature = "qemu")]
mod selftest;
mod stack;

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, MemoryRegion, PhysSlice};
use alisio_abi::qemu::EXIT_SUCCESS;
use alisio_arch::{cpu, qemu};
use alisio_kcore::memory;

use console::println;

/// Called by [`stack::_start`] on the kernel's own stack.
extern "sysv64" fn kernel_main(boot_info: *const BootInfo) -> ! {
    console::init();
    // SAFETY: this is the boot CPU, and it comes through here once.
    unsafe { crash::catch_exceptions() };
    // SAFETY: the loader passes a direct-map pointer to memory it never reuses. Every bit
    // pattern is a valid `BootInfo`, and `validate` runs before any field is trusted.
    let info = unsafe { &*boot_info };
    if let Err(e) = info.validate() {
        panic!("the loader does not match this kernel: {e:?}");
    }
    let screen = info.framebuffer;
    // SAFETY: this only happens once, and `info` comes from the loader and is valid.
    unsafe { console::attach_screen(screen) };
    println!(
        "Alisio kernel {} ({})",
        env!("CARGO_PKG_VERSION"),
        option_env!("ALISIO_COMMIT").unwrap_or("dev")
    );
    println!("screen: {}x{}", screen.width, screen.height);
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
    println!("Hold the power button for 10 seconds to turn the computer off.");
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
