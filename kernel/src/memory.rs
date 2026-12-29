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
use crate::stack::Stacks;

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
    *PAGES.lock() = Some(pages);
}

/// Runs `change` on the tables that the kernel uses, which are the same in all the CPUs. It
/// may add to them, because no CPU remembers that something was missing, but not change what
/// is there.
fn with_tables(change: impl FnOnce(&mut PageTables<Frames>) -> Result<(), MapError>) -> Result<(), MapError> {
    let mut pages = PAGES.lock();
    let frames = Frames(pages.as_mut().ok_or(MapError::OutOfMemory)?);
    // SAFETY: these are the kernel's tables, and only whoever holds the lock changes them.
    change(&mut unsafe { PageTables::open(cpu::page_tables(), frames, false) })
}

/// Makes `size` bytes of registers of a device accessible, for good. They get the address
/// that they would have if they were RAM, so nothing else can have it.
pub fn map_device(address: u64, size: u64) -> Result<*mut u32, MapError> {
    let start = address / PAGE_SIZE * PAGE_SIZE;
    let len = (address + size - start).next_multiple_of(PAGE_SIZE);
    with_tables(|tables| tables.map(DIRECT_MAP_BASE + start, start, len, REGISTERS))?;
    Ok(direct_map(address).cast())
}

/// Puts memory where a stack goes, for good. Its size must be a power of 2, and a single table
/// must be enough for it.
pub fn map_stack(stack: &Range<u64>) -> Result<(), MapError> {
    let len = stack.end - stack.start;
    let order = (len / PAGE_SIZE).ilog2() as usize;
    let block = PAGES.lock().as_mut().and_then(|pages| pages.allocate(order));
    let block = block.ok_or(MapError::OutOfMemory)?;
    // Nothing of what was there before may be mistaken for part of the stack. Besides, where
    // there was code of the firmware, QEMU without KVM takes microseconds for each write
    // until all of it has been replaced.
    // SAFETY: it is RAM, in the direct map, and it has just been given to us.
    unsafe { direct_map(block).write_bytes(0, len as usize / 8) };
    with_tables(|tables| tables.map(stack.start, block, len, DATA)).inspect_err(|_| {
        // There was no memory for that table, so nothing uses the block.
        let mut pages = PAGES.lock();
        pages.as_mut().expect("it came from there").free(block, order).expect("it was not mapped");
    })
}

/// Prepares page tables for a CPU that is starting: everything that the kernel sees, and also
/// the page at `code`, executable, at its own physical address.
///
/// # Safety
/// `root` must be a page of RAM for this use only. The tables must not be used after
/// [`unmap_startup`], or after the kernel changes its own.
pub unsafe fn map_startup(root: u64, code: u64) -> Result<(), MapError> {
    let mut pages = PAGES.lock();
    let frames = Frames(pages.as_mut().ok_or(MapError::OutOfMemory)?);
    let ours = direct_map(cpu::page_tables());
    // SAFETY: the page is for this use, and an empty table is valid. The upper half of the
    // addresses, 256 entries of 512, is the kernel's.
    unsafe {
        let table = direct_map(root);
        table.write_bytes(0, 512);
        table.add(256).copy_from_nonoverlapping(ours.add(256), 256);
        PageTables::open(root, frames, false).map(code, code, PAGE_SIZE, CODE)
    }
}

/// Frees the tables of [`map_startup`], but not `root`, which never was in the allocator.
///
/// # Safety
/// No CPU may be using them.
pub unsafe fn unmap_startup(root: u64) {
    let mut pages = PAGES.lock();
    let pages = pages.as_mut().expect("they came from there");
    // SAFETY: promised by the caller. The upper half has the kernel's own tables, which stay.
    unsafe {
        direct_map(root).add(256).write_bytes(0, 256);
        for_each_table(root, direct_map, &mut |table| {
            if table != root {
                pages.free(table, 0).expect("they came from there");
            }
        });
    }
}

/// Where the kernel sees a physical address, if it is RAM.
pub fn direct_map(address: u64) -> *mut u64 {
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
        .chain(Stacks::of_first_cpu().all().map(|stack| (stack, DATA)))
}

/// [`PAGES`], as the heap needs them.
pub struct KernelPages;

// SAFETY: the allocator hands out each block of RAM once, aligned to its size, and all of
// them are in the direct map.
unsafe impl PageSource for KernelPages {
    fn allocate(&mut self, order: usize) -> Option<NonNull<u8>> {
        let block = PAGES.lock().as_mut()?.allocate(order)?;
        NonNull::new(direct_map(block).cast())
    }

    unsafe fn free(&mut self, block: NonNull<u8>, order: usize) {
        let address = block.as_ptr() as u64 - DIRECT_MAP_BASE;
        if let Some(pages) = &mut *PAGES.lock() {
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
