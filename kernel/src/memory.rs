//! Takes over the memory of the computer: hands out what is free, and replaces the page
//! tables of the loader with the kernel's own.

use core::ops::Range;
use core::ptr::NonNull;

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, FRAMEBUFFER_BASE, MemoryRegion, PAGE_SIZE, ram_ranges};
use alisio_arch::cpu;
use alisio_heap::PageSource;
use alisio_kcore::cpu::{Cpu, Feature};
use alisio_kcore::memory::without;
use alisio_kcore::page_allocator::{LOWEST, Layout, PageAllocator};
use alisio_paging::{Access, Caching, FrameSource, MapError, PageTables, for_each_table};

use crate::console::println;
use crate::lock::Lock;
use crate::stack;

const DATA: Access = Access { writable: true, executable: false, caching: Caching::Normal };
const CONSTANTS: Access = Access { writable: false, ..DATA };
const CODE: Access = Access { executable: true, ..CONSTANTS };
const SCREEN: Access = Access { caching: Caching::WriteCombining, ..DATA };
const REGISTERS: Access = Access { caching: Caching::Uncached, ..DATA };

/// All the memory that is free. `None` until [`take_over`].
pub static PAGES: Lock<Option<PageAllocator<'static>>> = Lock::new(None);

/// # Safety
/// Only once, on the boot stack. `info` and `regions` must be what the loader left, already
/// checked, and nothing else may be using the memory they call usable.
pub unsafe fn take_over(info: &BootInfo, regions: &[MemoryRegion], processor: &Cpu) {
    // SAFETY: promised by the caller.
    let mut pages = unsafe { free_memory(regions) };
    let before = pages.free_pages();
    let root = build_tables(info, regions, &mut pages, processor).expect("the kernel must fit in memory");
    let ours = before - pages.free_pages();

    let old_root = cpu::page_tables();
    // SAFETY: `build_tables` has mapped the kernel, its stacks, RAM and the screen where they
    // already were. The loader left global pages disabled.
    unsafe { cpu::use_page_tables(root) };
    let mut freed = 0;
    let mut free = |table| {
        if table >= LOWEST {
            pages.free(table, 0).expect("the loader's tables must be in its own memory");
            freed += 1;
        }
    };
    // SAFETY: the loader built these tables in RAM, and the CPU has just stopped using them.
    // Each one is freed after the last time it is read.
    unsafe { for_each_table(old_root, direct_map, &mut free) };
    println!("page tables: {} KiB, {} KiB from the loader freed", ours * 4, freed * 4);
    println!("free memory: {} MiB", (pages.free_pages() * PAGE_SIZE) >> 20);
    *PAGES.try_lock().expect("nothing else runs yet") = Some(pages);
}

/// Makes `size` bytes of registers of a device accessible, for good. They get the address
/// that they would have if they were RAM, so nothing else can have it.
pub fn map_device(address: u64, size: u64) -> Result<*mut u32, MapError> {
    let start = address / PAGE_SIZE * PAGE_SIZE;
    let len = (address + size - start).next_multiple_of(PAGE_SIZE);
    let mut pages = PAGES.try_lock().ok_or(MapError::OutOfMemory)?;
    let frames = Frames(pages.as_mut().ok_or(MapError::OutOfMemory)?);
    // SAFETY: these are the kernel's tables, and only whoever holds the lock changes them.
    let mut tables = unsafe { PageTables::open(cpu::page_tables(), frames, false) };
    tables.map(DIRECT_MAP_BASE + start, start, len, REGISTERS)?;
    Ok(direct_map(address).cast())
}

/// Where the kernel sees a physical address, if it is RAM.
fn direct_map(address: u64) -> *mut u64 {
    (DIRECT_MAP_BASE + address) as *mut u64
}

/// # Safety
/// `regions` must be true, and nothing else may be using the memory they call usable.
unsafe fn free_memory(regions: &[MemoryRegion]) -> PageAllocator<'static> {
    let layout = Layout::new(regions).expect("there must be room to keep track of the memory");
    // SAFETY: `layout` is in usable memory, which is in the direct map and, as the caller
    // promises, has no other use. The allocator never hands it out.
    let storage = unsafe { core::slice::from_raw_parts_mut(direct_map(layout.address), layout.words()) };
    PageAllocator::new(regions, &layout, storage)
}

/// Returns the root of tables with everything the kernel uses at the same addresses as in
/// those of the loader, which are described in `alisio_abi::boot`, and nothing else.
fn build_tables(
    info: &BootInfo,
    regions: &[MemoryRegion],
    pages: &mut PageAllocator,
    processor: &Cpu,
) -> Result<u64, MapError> {
    let mut tables = PageTables::new(Frames(pages), processor.has(Feature::HugePages))?;
    let image = info.kernel_image;
    for ram in ram_ranges(regions) {
        // Not the kernel: it would be a way around the permissions of its own mapping.
        for (start, end) in without(ram, (image.addr, image.addr + image.len)) {
            tables.map(DIRECT_MAP_BASE + start, start, end - start, DATA)?;
        }
    }
    let base = address_of(&raw const __text_start);
    for (part, access) in kernel_parts() {
        tables.map(part.start, image.addr + (part.start - base), part.end - part.start, access)?;
    }
    let screen = info.framebuffer;
    if screen.is_usable() {
        let size = screen.size_in_bytes().next_multiple_of(PAGE_SIZE);
        tables.map(FRAMEBUFFER_BASE, screen.addr, size, SCREEN)?;
    }
    Ok(tables.root())
}

// From the linker script, all of them at the start of a page.
unsafe extern "C" {
    static __text_start: u8;
    static __rodata_start: u8;
    static __data_start: u8;
    static __data_end: u8;
}

fn address_of(symbol: *const u8) -> u64 {
    symbol as u64
}

/// Everything but the guard pages of the stacks.
fn kernel_parts() -> impl Iterator<Item = (Range<u64>, Access)> {
    let [text, rodata, data, end] =
        [&raw const __text_start, &raw const __rodata_start, &raw const __data_start, &raw const __data_end]
            .map(address_of);
    [(text..rodata, CODE), (rodata..data, CONSTANTS), (data..end, DATA)]
        .into_iter()
        .chain(stack::all().map(|stack| (stack, DATA)))
}

/// [`PAGES`], as the heap needs them.
pub struct KernelPages;

// SAFETY: the allocator hands out each block of RAM once, aligned to its size, and all of
// them are in the direct map.
unsafe impl PageSource for KernelPages {
    fn allocate(&mut self, order: usize) -> Option<NonNull<u8>> {
        let block = PAGES.try_lock()?.as_mut()?.allocate(order)?;
        NonNull::new(direct_map(block).cast())
    }

    unsafe fn free(&mut self, block: NonNull<u8>, order: usize) {
        let address = block.as_ptr() as u64 - DIRECT_MAP_BASE;
        if let Some(mut pages) = PAGES.try_lock()
            && let Some(pages) = &mut *pages
        {
            pages.free(address, order).expect("memory freed twice");
        }
    }
}

struct Frames<'a, 'b>(&'a mut PageAllocator<'b>);

// SAFETY: the allocator hands out each page of RAM once, aligned, and here it is zeroed. All
// of them are in the direct map, both the loader's and ours.
unsafe impl FrameSource for Frames<'_, '_> {
    fn zeroed_frame(&mut self) -> Option<u64> {
        let frame = self.0.allocate(0)?;
        // SAFETY: as above.
        unsafe { direct_map(frame).cast::<u8>().write_bytes(0, PAGE_SIZE as usize) };
        Some(frame)
    }

    fn pointer(&self, frame: u64) -> *mut u64 {
        direct_map(frame)
    }
}
