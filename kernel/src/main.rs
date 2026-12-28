//! Alisio kernel.
//!
//! For now: checks what the loader handed over, reports it and stops.
#![no_std]
#![no_main]

mod console;
mod crash;
mod lock;
mod restart;
#[cfg(feature = "qemu")]
mod selftest;
mod stack;

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, MemoryRegion, PAGE_SIZE, PhysSlice};
use alisio_abi::qemu::EXIT_SUCCESS;
use alisio_arch::{cpu, qemu};
use alisio_kcore::page_allocator::{Layout, PageAllocator};
use alisio_kcore::{cmdline, memory};

use console::println;

/// Time to take a photo of a crash, in case the report cannot be saved. `crash-delay=` on
/// the command line changes it.
const CRASH_DELAY_S: u32 = 60;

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
    unsafe {
        console::save_log_in(info.crash_log);
        console::attach_screen(screen);
    }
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
    let delay = cmdline::value(cmdline, "crash-delay").and_then(|v| v.parse().ok()).unwrap_or(CRASH_DELAY_S);
    // SAFETY: everything comes from `info`, and `usable_bytes` has checked the map.
    let can_restart = unsafe { restart::prepare(info.acpi_root, regions, delay) };
    println!(
        "crash reports: {}",
        match (can_restart, info.crash_log.len) {
            (true, 1..) => "saved on the USB drive",
            (false, 1..) => "only on screen, this computer cannot restart itself",
            _ => "only on screen, there is nowhere to save them",
        }
    );
    // SAFETY: the map comes from the loader and was checked. The kernel starts using free
    // memory here, and only through this allocator.
    let mut pages = unsafe { take_free_memory(regions) };
    println!("free memory: {} MiB", (pages.free_pages() * PAGE_SIZE) >> 20);
    #[cfg(feature = "qemu")]
    selftest::run(cmdline, &mut pages);
    #[cfg(not(feature = "qemu"))]
    let _ = &mut pages; // nobody needs memory yet

    println!("boot complete, nothing else to do yet");
    qemu::exit(EXIT_SUCCESS);
    println!("Hold the power button for 10 seconds to turn the computer off.");
    cpu::halt_forever()
}

/// # Safety
/// `regions` must be true, and nothing else may be using the memory they call usable.
unsafe fn take_free_memory(regions: &[MemoryRegion]) -> PageAllocator<'static> {
    let layout = Layout::new(regions).expect("there must be room to keep track of the memory");
    let storage = (DIRECT_MAP_BASE + layout.address) as *mut u64;
    // SAFETY: `layout` is in usable memory, which is in the direct map and, as the caller
    // promises, has no other use. The allocator never hands it out.
    let storage = unsafe { core::slice::from_raw_parts_mut(storage, layout.words()) };
    PageAllocator::new(regions, &layout, storage)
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
